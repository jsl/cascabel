#!/usr/bin/env python3
"""Benchmarks `shed_zip32` throughput (bytes/sec, MiB/s), peak RSS, and Bazel proof times.

Usage:
    PYTHONDONTWRITEBYTECODE=1 python3 -I -B zip32/scripts/bench.py <BIN_DIR>
"""

import os
import pathlib
import re
import resource
import subprocess
import sys
import time


def run_with_ru(argv, cwd=None):
    """Runs argv and returns (returncode, stdout, stderr, wall_s, child_max_rss_kib)."""
    t0 = time.perf_counter()
    # Use /usr/bin/time -v when available for exact per-process peak RSS
    if os.path.exists("/usr/bin/time"):
        proc = subprocess.run(
            ["/usr/bin/time", "-v", *argv],
            cwd=cwd,
            capture_output=True,
            text=True,
        )
        wall = time.perf_counter() - t0
        m = re.search(r"Maximum resident set size \(kbytes\):\s*(\d+)", proc.stderr)
        rss_kib = int(m.group(1)) if m else 0
        return proc.returncode, proc.stdout, proc.stderr, wall, rss_kib
    proc = subprocess.run(argv, cwd=cwd, capture_output=True, text=True)
    wall = time.perf_counter() - t0
    ru = resource.getrusage(resource.RUSAGE_CHILDREN)
    return proc.returncode, proc.stdout, proc.stderr, wall, int(ru.ru_maxrss)


def main():
    if len(sys.argv) != 2:
        print("usage: bench.py <BIN_DIR>", file=sys.stderr)
        sys.exit(2)
    bin_dir = pathlib.Path(sys.argv[1])
    bench_exe = bin_dir / "zip32_bench"
    zip32_dir = pathlib.Path(__file__).resolve().parent.parent
    repo_root = zip32_dir.parent

    print("=== Runtime Benchmarks (tools/agent/build unproved binary; default rattle build flags) ===")
    print("  (1 MiB and 10 MiB report median over 3 runs; 32 MiB is 1 run)")
    for mib in [1, 10, 32]:
        nruns = 3 if mib in (1, 10) else 1
        for op in ["crc", "write", "parse"]:
            samples = []
            for _ in range(nruns):
                rc, out, err, wall, rss_kib = run_with_ru([str(bench_exe), str(mib), op])
                if rc != 0:
                    print(f"FAIL {op} {mib} MiB: rc={rc} out={out} err={err}")
                    sys.exit(1)
                m = re.search(r"BENCH\s+(\w+)\s+size_bytes=(\d+).*elapsed_ns=(\d+)", out)
                if not m:
                    print(f"FAIL unexpected output: {out}")
                    sys.exit(1)
                size_bytes = int(m.group(2))
                elapsed_ns = int(m.group(3))
                elapsed_s = elapsed_ns / 1e9 if elapsed_ns > 0 else 1e-9
                bps = size_bytes / elapsed_s
                mibs = bps / (1024 * 1024)
                samples.append((elapsed_s, bps, mibs, rss_kib))
            samples.sort(key=lambda t: t[0])
            elapsed_s, bps, mibs, rss_kib = samples[len(samples) // 2]
            rss_mib = rss_kib / 1024.0
            tag = f"median/{nruns}" if nruns > 1 else "1 run"
            print(
                f"  {op:5s} {mib:2d} MiB ({tag:8s}): {elapsed_s:8.4f} s | {bps:14.0f} B/s | {mibs:7.2f} MiB/s | peak_rss={rss_kib} KiB ({rss_mib:.2f} MiB)"
            )

    print("\n=== Bazel Proof Check Timing (//zip32:shed_zip32) ===")
    print("  (Note: /usr/bin/time -v peak_rss measures the Bazel client process, NOT the background Bazel server or Rattle verifier)")
    bazel = os.environ.get("BAZEL") or "bazel"
    rattle_checkout = os.environ.get("RATTLE_CHECKOUT")
    base_argv = [bazel, "build"]
    if rattle_checkout:
        base_argv.append(f"--override_module=rattle={rattle_checkout}")

    # Fresh uncached theorem check using temporary subpackage inside zip32/ (no global bazel clean needed)
    import shutil
    tmp_pkg = zip32_dir / "bench_proof_tmp"
    try:
        shutil.rmtree(tmp_pkg, ignore_errors=True)
        shutil.copytree(
            zip32_dir,
            tmp_pkg,
            ignore=shutil.ignore_patterns("tests", "broken", "scripts", "planted_tmp", "bench_proof_tmp", "status.json"),
        )
        # Touch a comment in src/lib.rt so Bazel cannot reuse cached action result for //zip32:shed_zip32
        lib_rt = tmp_pkg / "src" / "lib.rt"
        lib_rt.write_text(lib_rt.read_text(encoding="utf-8") + "\n// bench uncached proof timing marker\n", encoding="utf-8")
        rc_clean, _, err_clean, wall_clean, rss_clean = run_with_ru(
            [*base_argv, "//zip32/bench_proof_tmp:shed_zip32"], cwd=str(repo_root)
        )
        print(f"  clean_uncached_proof: rc={rc_clean} wall={wall_clean:.2f}s peak_rss={rss_clean} KiB")
        rc_warm, _, err_warm, wall_warm, rss_warm = run_with_ru(
            [*base_argv, "//zip32/bench_proof_tmp:shed_zip32"], cwd=str(repo_root)
        )
        print(f"  warm_replay_proof:    rc={rc_warm} wall={wall_warm:.2f}s peak_rss={rss_warm} KiB")
        if rc_clean != 0 or rc_warm != 0:
            print("FAIL proof timing run failed")
            print(err_clean[-1000:])
            sys.exit(1)
    finally:
        shutil.rmtree(tmp_pkg, ignore_errors=True)


if __name__ == "__main__":
    main()
