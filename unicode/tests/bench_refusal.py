"""Every benchmark writer refuses to replace earlier output.

Usage: python3 -I tests/bench_refusal.py UNICODE_DIR WORK_DIR

UNICODE_DIR is a unicode/ folder (this one, or a planted copy from tests/planted.py --qualify);
WORK_DIR must not exist. For each writer in UNICODE_DIR/bench (corpus.py, short_corpus.py,
measure.py, measure_grapheme.py, measure_word.py, measure_short.py, measure_short_caseless.py,
summarize.py, compare_short.py, run.sh, run_short.sh, ab.py, ab_summary.py, cursor.py) its output path is made to
exist first, holding a sentinel file (for ab_summary.py, the summary.json of the run directory it is
given); the writer must exit 2 within 20 seconds, say that the path exists, and leave the
existing output byte for byte as it was (no file added, removed or changed). As a control,
corpus.py with a new directory must write it, and so must corpus.py --scripts. Stops at the first
failure. Needs no Rattle build: every writer refuses before it generates or builds anything.

Then ab.py's parity check (check_parity, loaded from UNICODE_DIR/bench/ab.py) is given digests of
two trees whose first tree has no `nfc`: it must check every build against CPython, so a wrong
`nfc` in every build of the second tree (which nothing else dumps, so no comparison between trees
can see it) must stop it as differing from CPython, and correct digests must pass with the count of
records each build had checked.
"""

import hashlib
import importlib.util
import os
from pathlib import Path
import subprocess
import sys


def snapshot(path):
    path = Path(path)
    if path.is_file():
        return {".": path.read_bytes()}
    return {str(p.relative_to(path)): p.read_bytes() for p in sorted(path.rglob("*")) if p.is_file()}


def fail(message):
    raise SystemExit(f"bench_refusal: FAILED: {message}")


def main():
    unicode_dir, work = Path(sys.argv[1]).resolve(), Path(sys.argv[2]).resolve()
    bench = unicode_dir / "bench"
    work.mkdir(parents=True)
    corpus = work / "corpus-control"
    py = [sys.executable, "-I"]
    done = subprocess.run(py + [str(bench / "corpus.py"), str(corpus), "4096"], stdout=subprocess.PIPE,
                          stderr=subprocess.STDOUT, text=True, timeout=60)
    if done.returncode != 0 or not (corpus / "ascii.txt").is_file():
        fail(f"corpus.py did not write a new directory: {done.stdout}")
    scripts = work / "corpus-scripts-control"
    done = subprocess.run(py + [str(bench / "corpus.py"), "--scripts", str(scripts), "4096"], stdout=subprocess.PIPE,
                          stderr=subprocess.STDOUT, text=True, timeout=60)
    if done.returncode != 0 or not (scripts / "math_alnum.txt").is_file():
        fail(f"corpus.py --scripts did not write a new directory: {done.stdout}")
    ucd = os.environ.get("UNICODE_UCD_DIR") or str(work)
    writers = [
        ("corpus.py", "dir", lambda out: py + [str(bench / "corpus.py"), out]),
        ("corpus.py --scripts", "dir", lambda out: py + [str(bench / "corpus.py"), "--scripts", out]),
        ("short_corpus.py", "dir", lambda out: py + [str(bench / "short_corpus.py"), out]),
        ("measure.py", "dir", lambda out: py + [str(bench / "measure.py"), str(unicode_dir), out, str(corpus), "1", "1"]),
        ("measure_grapheme.py", "dir",
         lambda out: py + [str(bench / "measure_grapheme.py"), str(unicode_dir), out, str(corpus), ucd, "1", "1"]),
        ("measure_word.py", "dir",
         lambda out: py + [str(bench / "measure_word.py"), str(unicode_dir), out, str(corpus), ucd, "1", "1"]),
        ("measure_short.py", "dir",
         lambda out: py + [str(bench / "measure_short.py"), str(unicode_dir), out, str(corpus), "1", "1", "1"]),
        ("measure_short_caseless.py", "dir",
         lambda out: py + [str(bench / "measure_short_caseless.py"), str(unicode_dir), out, str(corpus), "1", "1", "1"]),
        ("summarize.py", "file", lambda out: py + [str(bench / "summarize.py"), str(work / "empty-root"), out]),
        ("compare_short.py", "file", lambda out: py + [str(bench / "compare_short.py"), str(work / "empty-root"), out]),
        ("run.sh", "env", lambda out: ["bash", str(bench / "run.sh"), str(unicode_dir), "1", "1", "1"]),
        ("run_short.sh", "env", lambda out: ["bash", str(bench / "run_short.sh"), str(unicode_dir), "1", "1", "1", "1"]),
        ("ab.py", "dir", lambda out: py + [str(bench / "ab.py"), out, f"a={unicode_dir}", f"b={unicode_dir}"]),
        ("ab_summary.py", "summary", lambda out: py + [str(bench / "ab_summary.py"), out]),
        ("cursor.py", "dir", lambda out: py + [str(bench / "cursor.py"), out]),
    ]
    (work / "empty-root").mkdir()
    for name, kind, command in writers:
        out = work / f"existing-{name}"
        named = out
        if kind == "file":
            out.write_text("an earlier summary\n")
        elif kind == "summary":
            out.mkdir()
            named = out / "summary.json"
            named.write_text("an earlier summary\n")
        else:
            out.mkdir()
            (out / "measurements.json").write_text("an earlier measurement\n")
        before = snapshot(out)
        env = dict(os.environ, CASCABEL_SCRATCH=str(work), PYTHONDONTWRITEBYTECODE="1")
        if kind == "env":
            env["UNICODE_BENCH_OUT"] = str(out)
        try:
            done = subprocess.run(command(str(out)), stdout=subprocess.PIPE, stderr=subprocess.PIPE, text=True,
                                  env=env, timeout=20)
        except subprocess.TimeoutExpired:
            fail(f"{name}: still running after 20 s instead of refusing the existing {out.name}")
        if done.returncode != 2:
            fail(f"{name}: exit {done.returncode}, not 2 (refused): {done.stderr.strip()[-400:]}")
        if f"bench: {named} exists" not in done.stderr or "never replaces" not in done.stderr:
            fail(f"{name}: the refusal does not name {named}: {done.stderr.strip()[-400:]}")
        if snapshot(out) != before:
            fail(f"{name}: the existing output changed")
    leftovers = [p.name for p in work.iterdir() if p.name.startswith("unicode-measure")]
    if leftovers:
        fail(f"a refused run.sh left {leftovers}")
    if list(bench.glob("__pycache__")):
        fail("a writer left __pycache__ in bench/")
    parity_cases = check_ab_parity(bench)
    if list(bench.glob("__pycache__")):
        fail("loading ab.py left __pycache__ in bench/")
    print(f"bench_refusal: all {len(writers)} bench writers refused an existing output with exit 2 and changed "
          f"nothing; corpus.py wrote a new directory; ab.py's parity check passed {parity_cases} cases")


def check_ab_parity(bench):
    """ab.py checks every build of every tree against CPython, not only the first tree's first build."""
    sys.dont_write_bytecode = True  # loading ab.py must leave no __pycache__ in the tree
    spec = importlib.util.spec_from_file_location("bench_ab", bench / "ab.py")
    ab = importlib.util.module_from_spec(spec)
    spec.loader.exec_module(ab)
    import unicodedata
    items = ["A\u030a \ufb01", "\uff21\U0001d400 \u4e00"]
    sha = lambda text: hashlib.sha256(text.encode()).hexdigest()

    def records(functions):
        want = {"nfkc": lambda t: unicodedata.normalize("NFKC", t), "casefold": str.casefold,
                "nfc": lambda t: unicodedata.normalize("NFC", t)}
        return {(i, f): sha(want[f](t)) for i, t in enumerate(items) for f in functions}

    def per(wrong=None):
        digests = {("orig", "dev"): records(["nfkc", "casefold"]), ("orig", "O3"): records(["nfkc", "casefold"]),
                   ("cand", "dev"): records(["nfkc", "casefold", "nfc"]),
                   ("cand", "O3"): records(["nfkc", "casefold", "nfc"])}
        if wrong:
            tree, function = wrong
            for key in digests:
                if key[0] == tree:
                    digests[key][(0, function)] = sha("wrong")
        return digests

    cases = 0
    for wrong, why in ((("cand", "nfc"), "a wrong nfc in every build of the only tree that has nfc"),
                       (("cand", "nfkc"), "a wrong nfkc in every build of the second tree")):
        try:
            ab.check_parity(per(wrong), items, "planted")
        except SystemExit as stop:
            if "differs from CPython" not in str(stop):
                fail(f"ab.py check_parity stopped on {why} for another reason: {stop}")
        else:
            fail(f"ab.py check_parity accepted {why}")
        cases += 1
    checked, compared = ab.check_parity(per(), items, "control")
    want_checked = {"orig.dev": 4, "orig.O3": 4, "cand.dev": 6, "cand.O3": 6}
    if checked != want_checked or compared != 26:
        fail(f"ab.py check_parity: CPython checks per build {checked} and {compared} record pairs compared, "
             f"expected {want_checked} and 26")
    return cases + 1


if __name__ == "__main__":
    main()
