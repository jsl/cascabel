#!/usr/bin/env python3
"""check_located.py removes only the folders that it created. No proof runs here.

Works in a disposable copy of zip32/ under the system's temporary folder, with a stand-in for
bazel. Usage: python3 -B zip32/scripts/test_check_located.py [RUNNER_TO_TEST]
"""
import os, pathlib, shutil, signal, subprocess, sys, tempfile, time
HERE = pathlib.Path(__file__).resolve().parent
runner = pathlib.Path(sys.argv[1]).resolve() if len(sys.argv) > 1 else HERE / "check_located.py"
FAKE = """#!/bin/sh
: > "$SYNC/ready"
n=0; while [ ! -e "$SYNC/release" ] && [ $n -lt 300 ]; do sleep 0.1; n=$((n+1)); done
exit 0
"""
bad = 0
def check(name, ok):
    global bad
    bad += not ok; print("ok  " if ok else "FAIL", name, flush=True)
with tempfile.TemporaryDirectory() as tmp:
    tree = pathlib.Path(tmp); z = tree / "zip32"
    shutil.copytree(HERE.parent, z, ignore=shutil.ignore_patterns("planted_tmp*", ".git"))
    fake = tree / "bazel"; fake.write_text(FAKE); fake.chmod(0o755)
    marks = [z / d / "owner.txt" for d in ("planted_tmp", "planted_tmp0", "planted_tmp1", "planted_tmp_old")]
    for m in marks: m.parent.mkdir(); m.write_text("existing")
    mine = {m.parent for m in marks}
    def temps(): return set(z.glob("planted_tmp*"))
    def intact(): return all(m.is_file() and m.read_text() == "existing" for m in marks)
    def start(tag, bazel, *names):
        sync = tree / ("sync-" + tag); sync.mkdir()
        env = dict(os.environ, BAZEL=str(bazel), RATTLE_CHECKOUT=str(tree), SYNC=str(sync))
        p = subprocess.Popen([sys.executable, "-B", str(runner), str(tree), str(tree / ("logs-" + tag)), *names],
                             env=env, stdout=subprocess.PIPE, stderr=subprocess.STDOUT, text=True)
        return p, sync
    def ready(p, sync):
        t = time.time()
        while not (sync / "ready").exists() and p.poll() is None and time.time() - t < 20: time.sleep(0.05)
        return (sync / "ready").exists()
    def files(ds): return {f: f.read_bytes() for d in ds for f in d.rglob("*") if f.is_file()}

    p, _ = start("missing", tree / "missing-bazel", "unchanged copy"); out = p.communicate(timeout=60)[0]
    check("early failure: the runner fails and names the cause", p.returncode != 0 and "missing-bazel" in out)
    check("early failure: existing folders are untouched", intact())
    check("early failure: nothing is left behind", temps() == mine)

    a, sa = start("a", fake); ok = ready(a, sa); da = temps() - mine; fa = files(da)
    check("first run is waiting in its build with 9 folders of its own", ok and len(da) == 9)
    p, _ = start("overlap-missing", tree / "missing-bazel"); p.communicate(timeout=60)
    check("an overlapping early failure leaves the first run's files alone", p.returncode != 0 and files(da) == fa and bool(fa))
    b, sb = start("b", fake); ok = ready(b, sb); db = temps() - mine - da
    check("an overlapping run gets 9 other folders", ok and len(db) == 9)
    check("starting it leaves the first run's files alone", files(da) == fa and bool(fa))
    (sb / "release").touch(); b.communicate(timeout=60)
    check("its cleanup removes only its own folders", temps() == mine | da and files(da) == fa and bool(fa))
    c, sc = start("c", fake, "unchanged copy"); ok = ready(c, sc); c.send_signal(signal.SIGTERM); (sc / "release").touch(); c.communicate(timeout=60)
    check("a stopped run removes only its own folder", ok and c.returncode == 143 and temps() == mine | da)
    (sa / "release").touch(); a.communicate(timeout=60)
    check("the first run then removes its own folders", temps() == mine)
    check("existing folders are untouched at the end", intact())
print("runner ownership:", "all passed" if not bad else f"{bad} FAILED"); sys.exit(bool(bad))
