"""Negative tests of the strict release check: each wrong input must fail it early, with a clear
message, and leave no manifest.json.

Usage: python3 -I tests/qualify_negative.py UNICODE_DIR WORK_DIR

with UNICODE_UCD_DIR and UNICODE_UPGRADE_UCD_DIR naming the real Unicode 15.0.0 and 18.0.0 files
(as for check-with-rattle.sh), RATTLE (or RATTLE_CHECKOUT) and CASCABEL_SCRATCH. WORK_DIR must not
exist. Each case runs `UNICODE_DIR/qualify.py strict` with one thing wrong and requires: exit
status 1, the expected message on its error output, a failed.json saying "failed" and naming the
problem, no manifest.json and no manifest.json.sha256, and, for the input cases, that nothing ran
(no pass log written) within 60 seconds. The cases:

  upgrade-missing      UNICODE_UPGRADE_UCD_DIR lacks DerivedCoreProperties.txt (an 18.0.0 file)
  upgrade-unset        UNICODE_UPGRADE_UCD_DIR is not set
  word-missing-18      UNICODE_UPGRADE_UCD_DIR lacks WordBreakProperty.txt
  word-missing-15      UNICODE_UCD_DIR lacks WordBreakTest.txt
  wrong-version-file   UNICODE_UPGRADE_UCD_DIR holds the 15.0.0 GraphemeBreakTest.txt
  swapped-directories  UNICODE_UPGRADE_UCD_DIR names the 15.0.0 files
  build-version        a copy of the repository whose generate_ucd.py writes UNICODE_VERSION 15.0.0
                       into the 18.0.0 lib.rs (committed, so the copy is clean): every input is
                       right, so the run starts, and the smoke pass must stop at the generated
                       18.0.0 output before any build (smoke.log written, no full.log), within 120 s;
                       generate_grapheme.py's own guard refuses here (the lib.rs it writes beside
                       states another version).
  dirty-tree           an unchanged committed copy of the repository with one uncommitted file:
                       the strict check runs on a clean tree only, so nothing may run.
  build-version-late   the same, but generate_ucd.py rewrites the 18.0.0 lib.rs with the 15.0.0 one
                       after the grapheme and word crates are written, past every generator guard:
                       qualify.py's own check of the generated output must refuse it.

The fixture directories are built from symbolic links to the real files, so nothing real changes.
The Bazel variables are set to placeholders (a missing binary, empty directories): no case may
reach the proof pass, and one that did would fail there too.
"""

import json
import os
from pathlib import Path
import shutil
import subprocess
import sys
import time


def fail(message):
    raise SystemExit(f"qualify_negative: FAILED: {message}")


def linked(work, name, source, drop=(), replace=None):
    d = work / name
    d.mkdir()
    for f in Path(source).iterdir():
        if f.name not in drop:
            (d / f.name).symlink_to(f.resolve())
    for file, other in (replace or {}).items():
        (d / file).unlink()
        (d / file).symlink_to(Path(other).resolve())
    return d


def run_case(work, name, qualify, env, needle, limit, nothing_ran=True, cwd=None):
    out = work / name / "run"
    start = time.monotonic()
    try:
        done = subprocess.run([sys.executable, "-I", str(qualify), "strict", "--out", str(out)], env=env,
                              stdout=subprocess.PIPE, stderr=subprocess.PIPE, text=True, timeout=limit * 3, cwd=cwd)
    except subprocess.TimeoutExpired:
        fail(f"{name}: still running after {limit * 3} s; the strict check did not fail early")
    seconds = time.monotonic() - start
    if done.returncode != 1:
        fail(f"{name}: exit {done.returncode}, not 1: {done.stderr.strip()[-600:]}")
    if needle not in done.stderr:
        fail(f"{name}: the error output does not say {needle!r}: {done.stderr.strip()[-600:]}")
    if seconds > limit:
        fail(f"{name}: failed after {seconds:.0f} s, not within {limit} s")
    if (out / "manifest.json").exists() or (out / "manifest.json.sha256").exists():
        fail(f"{name}: a manifest.json was written for a failed run")
    record = json.loads((out / "failed.json").read_text())
    if record["result"] != "failed" or not any(needle in p for p in record["problems"]):
        fail(f"{name}: failed.json does not record the failure: {record['result']} {record['problems']}")
    logs = sorted(p.name for p in out.glob("*.log"))
    if nothing_ran and logs:
        fail(f"{name}: a pass ran ({logs}) although an input was wrong")
    print(f"qualify_negative: {name}: exit 1 after {seconds:.1f} s; {needle}; no manifest.json"
          f"{'; nothing ran' if nothing_ran else '; logs ' + ', '.join(logs)}")
    return out, logs


def repository_copy(unicode_dir, work, name, old, new):
    """A committed copy of MODULE.bazel and unicode/ with OLD replaced by NEW in generate_ucd.py."""
    repo = work / name / "repo"
    repo.mkdir(parents=True)
    shutil.copy2(unicode_dir.parent / "MODULE.bazel", repo / "MODULE.bazel")
    shutil.copytree(unicode_dir, repo / "unicode", ignore=shutil.ignore_patterns("__pycache__"))
    generator = repo / "unicode" / "generate_ucd.py"
    text = generator.read_text()
    if old is not None:
        if text.count(old) != 1:
            fail(f"{name}: {old!r} does not occur once in generate_ucd.py")
        generator.write_text(text.replace(old, new))
    git = ["git", "-C", str(repo), "-c", "user.name=qualify", "-c", "user.email=qualify@invalid",
           "-c", "commit.gpgsign=false"]
    for args in (["init", "-q"], ["add", "-A"], ["commit", "-q", "-m", f"qualification copy: {name}"]):
        subprocess.run(git + args, check=True, stdout=subprocess.DEVNULL)
    return repo


def main():
    unicode_dir, work = Path(sys.argv[1]).resolve(), Path(sys.argv[2]).resolve()
    real15, real18 = os.environ.get("UNICODE_UCD_DIR"), os.environ.get("UNICODE_UPGRADE_UCD_DIR")
    if not real15 or not real18:
        fail("set UNICODE_UCD_DIR and UNICODE_UPGRADE_UCD_DIR to the real 15.0.0 and 18.0.0 files")
    work.mkdir(parents=True)
    qualify = unicode_dir / "qualify.py"
    placeholder = work / "no-bazel-output-base"
    placeholder.mkdir()
    base = dict(os.environ, UNICODE_UCD_DIR=real15, UNICODE_UPGRADE_UCD_DIR=real18, BAZEL=str(work / "no-bazel"),
                BAZEL_OUTPUT_BASE=str(placeholder), BAZEL_REPOSITORY_CACHE=str(placeholder),
                CASCABEL_SCRATCH=str(work / "scratch"), PYTHONDONTWRITEBYTECODE="1")
    cases = [
        ("upgrade-missing", {"UNICODE_UPGRADE_UCD_DIR": linked(work, "ucd18-no-dcp", real18,
                                                                 drop=("DerivedCoreProperties.txt",))},
         "lacks DerivedCoreProperties.txt (listed in versions/18.0.0/sources.sha256)"),
        ("upgrade-unset", {"UNICODE_UPGRADE_UCD_DIR": None}, "UNICODE_UPGRADE_UCD_DIR is not set"),
        ("word-missing-18", {"UNICODE_UPGRADE_UCD_DIR": linked(work, "ucd18-no-wbp", real18,
                                                                 drop=("WordBreakProperty.txt",))},
         "lacks WordBreakProperty.txt (listed in versions/18.0.0/sources.sha256)"),
        ("word-missing-15", {"UNICODE_UCD_DIR": linked(work, "ucd15-no-wbt", real15, drop=("WordBreakTest.txt",))},
         "lacks WordBreakTest.txt (listed in versions/15.0.0/fixtures.sha256)"),
        ("wrong-version-file", {"UNICODE_UPGRADE_UCD_DIR": linked(
            work, "ucd18-gbt15", real18, replace={"GraphemeBreakTest.txt": Path(real15, "GraphemeBreakTest.txt")})},
         "UNICODE_UPGRADE_UCD_DIR/GraphemeBreakTest.txt is the file of Unicode 15.0.0, but UNICODE_UPGRADE_UCD_DIR "
         "is selected as Unicode 18.0.0"),
        ("swapped-directories", {"UNICODE_UPGRADE_UCD_DIR": real15},
         "UNICODE_UPGRADE_UCD_DIR/CaseFolding.txt is the file of Unicode 15.0.0, but UNICODE_UPGRADE_UCD_DIR is "
         "selected as Unicode 18.0.0"),
    ]
    repo = repository_copy(unicode_dir, work, "dirty-tree", None, None)
    (repo / "unicode" / "uncommitted.txt").write_text("not committed\n")
    run_case(work, "dirty-tree", repo / "unicode" / "qualify.py", base, "the strict check runs on a clean tree only", 60)
    shutil.rmtree(repo)
    for name, changes, needle in cases:
        env = dict(base)
        for key, value in changes.items():
            if value is None:
                env.pop(key, None)
            else:
                env[key] = str(value)
        (work / name).mkdir()
        run_case(work, name, qualify, env, needle, 60)
    builds = [
        ("build-version", "VERSION_LINE.format(version))", 'VERSION_LINE.format("15.0.0"))',
         "its lib.rs states Unicode 15.0.0"),
        ("build-version-late", "        word_module.generate(out, Path(directory), version)\n",
         "        word_module.generate(out, Path(directory), version)\n    (out / \"lib.rs\").write_text(source)\n",
         "lib.rs states UNICODE_VERSION 15.0.0, but Unicode 18.0.0 was selected"),
    ]
    for name, old, new, needle in builds:
        repo = repository_copy(unicode_dir, work, name, old, new)
        out, logs = run_case(work, name, repo / "unicode" / "qualify.py", base, needle, 120, nothing_ran=False)
        if logs != ["smoke.log"]:
            fail(f"{name}: logs {logs}, not only smoke.log")
        smoke = (out / "smoke.log").read_text()
        if "@@ section smoke-generate-18.0.0" not in smoke or "@@ section smoke-tiny-15.0.0" in smoke:
            fail(f"{name}: the smoke pass did not stop at the generated 18.0.0 output")
        shutil.rmtree(repo)
    print(f"qualify_negative: all {len(cases) + len(builds) + 1} cases failed early as required (no manifest.json)")


if __name__ == "__main__":
    main()
