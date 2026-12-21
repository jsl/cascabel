"""Peak RSS of refusals of the bounded API against bounds derived from the documented formula.

Usage: python3 -I tests/alloc.py UNICODE_CHECK [N]

Runs `UNICODE_CHECK --alloc CASE N [MAX_OUTPUT_BYTES [TRANSFORM]]` in fresh processes. Every case
first builds the same input, N copies of U+FDFA (3 bytes; 1 scalar under NFD, 18 under NFKD;
default N = 349,525, about 1 MiB), then:

- floor:     nothing more (the reference peak);
- input:     every transform with max_input_bytes one byte under the input;
- utf8:      every transform through bounded_utf8 on the input followed by one invalid byte;
- output 0:  every transform with max_output_bytes = 0;
- output S:  every transform with a small nonzero max_output_bytes, S = 65,536;
- edge T:    one normalizing transform T with max_output_bytes = ceil(D_T / 4) - 1, D_T its number
             of decomposed scalars (counted here with CPython): the largest limit the early check
             (D > 4 x B) must refuse before any scratch exists;
- late T:    one normalizing transform T with max_output_bytes = ceil(D_T / 4). The early check
             passes, so this refusal comes only after the scratch, when the output length is
             checked.

Every case must be refused (UNICODE_CHECK asserts the error). The expected peak above the floor
comes from the documented bounds in src/lib.rs, not from an observed number:
  input, utf8:  nothing is allocated, so 0;
  edge T:       refused before any scratch, so 0;
  output B:     the scratch is at most 64 x B bytes (16 bytes per decomposed scalar, and D <= 4 x B
                whenever a scratch exists); a refusal returns no output, so none is allocated.
Each peak must stay within that bound plus MARGIN_KIB, the RSS noise allowance (allocator and page
granularity, runtime). The late cases must also reach the scratch itself, 16 x D_T bytes, less
MARGIN_KIB, so a library that refused them before allocating fails. With S = 65,536 the bound is 4,096 KiB + MARGIN_KIB. RSS cannot see
allocations much smaller than the margin; those rest on reading src/lib.rs. Peak RSS is
the child's own VmHWM (from /proc/self/status, printed by UNICODE_CHECK), which starts at zero at
exec. Where that is unavailable it falls back to ru_maxrss from os.wait4, which Linux also raises
to this Python process's peak at fork (printed as "parent"), so a smaller child reads as the
parent. The fixed tests that every UNICODE_CHECK mode runs first leave freed memory that a later
allocation can reuse without raising the peak (the floor includes that peak). Both effects make
the check looser, never stricter.

The script also reports, from CPython counts, which refusals the early check (D > 4 x B) makes
before any scratch exists. For U+FDFA input and B = 65,536 that is Nfc once N > 262,144 and Nfkc
and NfkcThenCasefold once N > 14,563, so at the default N every output S refusal is early, and
Casefold never allocates a scratch. The edge cases sit one byte under the early check's
boundary: a looser check (for example 5 scalars per output byte instead of 4) lets them allocate
the scratch, 16 x 6,291,450 bytes (about 96 MiB) for Nfkc and NfkcThenCasefold at the default N,
far above the margin. For Nfc the scratch at the default N is 5,461 KiB, under the margin, so
neither its edge case nor the lower bound of its late case can see it; those two rest on Nfkc
and NfkcThenCasefold. The late cases check that a refusal after the early check allocates the
scratch (lower bound) and that the scratch stays within 64 x B (upper bound).
"""

import os
import resource
import subprocess
import sys
import unicodedata

MARGIN_KIB = 16 * 1024
RUNS = 3
SMALL_OUTPUT_BYTES = 65536
SCRATCH_BYTES_PER_DECOMPOSED = 16  # one (u64, char) entry per decomposed scalar
SCRATCH_BYTES_PER_OUTPUT_BYTE = 64  # 16 bytes per decomposed scalar x at most 4 scalars per output byte
TRANSFORMS = ["Nfc", "Nfkc", "NfkcThenCasefold", "Casefold"]


def peak_kib(binary, args):
    """The child's own VmHWM when it can report one, else ru_maxrss from os.wait4."""
    child = subprocess.Popen([binary, "--alloc", *args], stdout=subprocess.PIPE, stderr=subprocess.DEVNULL)
    out = child.stdout.read()
    _, status, usage = os.wait4(child.pid, 0)
    code = os.waitstatus_to_exitcode(status)
    if code != 0:
        raise SystemExit(f"alloc: case {' '.join(args)} exited with {code}")
    own = int(out.split()[-1]) if out.split() else 0
    return own if own > 0 else usage.ru_maxrss


def decomposed(transform, n):
    form = "NFD" if transform == "Nfc" else "NFKD"
    return n * len(unicodedata.normalize(form, "\ufdfa"))


def output_bytes_per_copy(transform):
    # Counted on a few copies: no composition joins two copies of U+FDFA, so the output of N
    # copies is N times as long. Large strings are never built here: Linux carries the parent's
    # peak RSS at fork into the child's ru_maxrss, so this process must stay small.
    def apply(text):
        out = unicodedata.normalize("NFC" if transform == "Nfc" else "NFKC", text)
        return out.casefold() if transform == "NfkcThenCasefold" else out
    one = len(apply("\ufdfa").encode())
    if len(apply("\ufdfa" * 3).encode()) != 3 * one:
        raise SystemExit(f"alloc: copies of U+FDFA interact under {transform}")
    return one


def main():
    binary = sys.argv[1]
    n = int(sys.argv[2]) if len(sys.argv) > 2 else 349525
    floor = max(peak_kib(binary, ["floor", str(n)]) for _ in range(RUNS))
    print(f"alloc: parent {resource.getrusage(resource.RUSAGE_SELF).ru_maxrss} KiB, floor {floor} KiB")
    # (name, arguments, upper bound in bytes above the floor, lower bound in bytes above the floor)
    cases = [("input", ["input", str(n)], 0, 0), ("utf8", ["utf8", str(n)], 0, 0),
             ("output 0", ["output", str(n), "0"], 0, 0),
             (f"output {SMALL_OUTPUT_BYTES}", ["output", str(n), str(SMALL_OUTPUT_BYTES)],
              SCRATCH_BYTES_PER_OUTPUT_BYTE * SMALL_OUTPUT_BYTES, 0)]
    for transform in ("Nfc", "Nfkc", "NfkcThenCasefold"):
        d = decomposed(transform, n)
        budget = -(-d // 4)
        expected_output = n * output_bytes_per_copy(transform)
        if expected_output <= budget:
            raise SystemExit(f"alloc: late {transform} would not be refused")
        # Refused before any scratch: nothing above the floor beyond the margin.
        cases.append((f"edge {transform}", ["output", str(n), str(budget - 1), transform], 0, 0))
        # Refused after the scratch: at most 64 x B, at least the scratch of 16 x D bytes.
        cases.append((f"late {transform}", ["output", str(n), str(budget), transform],
                      SCRATCH_BYTES_PER_OUTPUT_BYTE * budget, SCRATCH_BYTES_PER_DECOMPOSED * d))
    for transform in TRANSFORMS[:3]:
        d = decomposed(transform, n)
        early = -(-d // 4) > SMALL_OUTPUT_BYTES
        print(f"alloc: {transform} D = {d}; with max_output_bytes {SMALL_OUTPUT_BYTES} the refusal comes "
              f"{'before the scratch (D > 4 x limit)' if early else 'after the scratch'}")
    failures = 0
    for name, args, upper, lower in cases:
        peak = max(peak_kib(binary, args) for _ in range(RUNS))
        bound_kib, least_kib = upper / 1024, lower / 1024
        above = peak - floor
        verdict = ("TOO HIGH" if above > bound_kib + MARGIN_KIB
                   else "TOO LOW" if lower and above < least_kib - MARGIN_KIB else "ok")
        failures += verdict != "ok"
        least = f", scratch {least_kib:.0f} KiB - margin" if lower else ""
        print(f"alloc: {name:22} max_output_bytes {args[2] if len(args) > 2 else '-'}: peak {peak} KiB, "
              f"floor {floor} KiB, above floor {above} KiB; documented scratch bound {bound_kib:.0f} KiB "
              f"+ margin {MARGIN_KIB} KiB{least} {verdict}")
    if failures:
        raise SystemExit(f"alloc: {failures} refusal(s) peaked outside the documented bounds with margin {MARGIN_KIB} KiB")
    print(f"alloc: input {3 * n} bytes; every refusal stayed within its documented bound plus {MARGIN_KIB} KiB, "
          f"and every late refusal reached its scratch less {MARGIN_KIB} KiB")


if __name__ == "__main__":
    main()
