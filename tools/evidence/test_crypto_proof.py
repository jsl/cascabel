"""crypto/scripts/prove.sh and status.py: what they record of a run, with a stand-in for Bazel.

    python3 -B -m unittest discover -s tools/evidence -p test_crypto_proof.py

Runs on a copy of the crate under $TMPDIR, whose proof-results.json the test writes itself. The stand-in is also first on
PATH, so no real build is started. Nothing is proved here.
"""
import ast
import json
import os
import shutil
import subprocess
import sys
import tempfile
import unittest

ROOT = os.path.dirname(os.path.dirname(os.path.dirname(os.path.abspath(__file__))))
TARGET = "//crypto:cascabel_crypto"

# It proves a crate whose files are those of $ORIG and names a failed proof of any other. $MODE, one or more words:
#   refuse     no crate is proved             off        up-to-date and exit 0, but without a proof (proved = False)
#   nothing    exit 0 and nothing is built    noquery    aquery fails             emptyquery  aquery shows no theorem
#   axiom      aquery shows an axiom              module    aquery shows an unproved module
#   accept     a changed src/ct.rt is proved      trial     the trial (.dev) fails
# $EDIT: a file that changes while the crate itself is built. $EDIT_PLANTED: while a planted bug is built. $EDIT_AFTER: in aquery.
BAZEL = r'''#!/usr/bin/env python3
import os, sys
verb, args, orig = sys.argv[1], sys.argv[2:], os.environ["ORIG"]
mode = os.environ.get("MODE", "").split()
target = next((a for a in args if a.startswith("//")), "")
with open(os.path.join(os.path.dirname(os.path.abspath(__file__)), "calls"), "a") as f:
    f.write("%s %s %s\n" % (verb, os.path.basename(os.getcwd()), target))
if verb == "run":
    print("trial")
    sys.exit("trial" in mode)
def edited(path):
    if path:
        with open(path, "a") as f:
            f.write("\n")
if verb == "aquery":
    edited(os.environ.get("EDIT_AFTER"))
    if "noquery" in mode:
        sys.exit(1)
    if "emptyquery" not in mode and args == ['mnemonic("RattleTheorem", //crypto:cascabel_crypto)']:
        print("action 'Checking the theorem'\n  Mnemonic: RattleTheorem\n  Command Line: (exec rattle \\")
        if "axiom" in mode:
            print("    --axiom \\\n    'mine::of' \\")
        if "module" in mode:
            print("    --unproved-module \\\n    keys \\")
if verb != "build":
    sys.exit(0)
sys.stdout = sys.stderr   # as Bazel does
def files(top):
    found = {}
    for part in ("BUILD.bazel", "src", "specs", "proofs"):
        path = os.path.join(top, part)
        for at, _, names in os.walk(path) if os.path.isdir(path) else [(top, [], [part])]:
            for name in names:
                with open(os.path.join(at, name), "rb") as f:
                    found[os.path.relpath(os.path.join(at, name), top)] = f.read()
    return found
here, there = files("crypto"), files(orig)
changed = sorted(p for p in here.keys() | there.keys() if here.get(p) != there.get(p))
edited(os.environ.get("EDIT_PLANTED" if changed else "EDIT"))
if "nothing" in mode:
    print("INFO: Build completed successfully, 0 total actions"); sys.exit(0)
if "refuse" in mode or changed and not ("accept" in mode and changed == ["src/ct.rt"]):
    print("ERROR: /m/crypto/BUILD.bazel:1:1: Checking the theorem of %s failed: (Exit 1): rattle failed" % target)
    print("error: `f` has goals that its tactic doesn't prove\n    goal returns, line 1 : \"x\" \\ %s\nfound 1 error" % ("'" * 3))   # hard to quote
    sys.exit(1)
own = "  bazel-bin/" + target[2:].replace(":", "/")
print("Target %s up-to-date:" % target, own + ".rtb", own + ".rti", *[own + ".typing"] * ("off" not in mode), sep="\n")
print("INFO: Build completed successfully, 1 total action")
'''


def write(path, text, mode=None):
    os.makedirs(os.path.dirname(path), exist_ok=True)
    with open(path, "w", encoding="utf-8") as f:
        f.write(text)
    if mode is not None:
        os.chmod(path, mode)


def read(path):
    with open(path, encoding="utf-8") as f:
        return f.read()


class CryptoProof(unittest.TestCase):
    def setUp(self):
        self.work = os.path.realpath(tempfile.mkdtemp(prefix="crypto-proof."))
        self.addCleanup(shutil.rmtree, self.work, True)
        self.tree, self.bin = os.path.join(self.work, "tree"), os.path.join(self.work, "bin")
        self.crate, self.orig = os.path.join(self.tree, "crypto"), os.path.join(self.work, "orig")
        self.module, self.broken = os.path.join(self.work, "module"), os.path.join(self.work, "broken")
        write(os.path.join(self.bin, "bazel"), BAZEL, 0o755)
        skip = shutil.ignore_patterns("__pycache__", ".tmp", "proof-results.json", "proof-failed.json", "status.json")
        shutil.copytree(os.path.join(ROOT, "crypto"), self.crate, ignore=skip)
        shutil.copytree(self.crate, self.orig)
        for tool in ("evidence", "agent", "contracts"):
            shutil.copytree(os.path.join(ROOT, "tools", tool), os.path.join(self.tree, "tools", tool), ignore=skip)
        write(os.path.join(self.tree, "MODULE.bazel"), "")
        for module in (self.module, self.broken):
            for name in ("MODULE.bazel", ".bazelrc", ".bazelversion"):
                write(os.path.join(module, name), "")
        os.symlink(self.crate, os.path.join(self.module, "crypto"))
        self.results, self.mark = os.path.join(self.crate, "proof-results.json"), os.path.join(self.crate, "proof-failed.json")
        self.mutants, self.only = os.path.join(self.broken, "mutants.json"), os.path.join(self.module, "proof-only-results.json")
        bugs = next(n.value for n in ast.parse(read(os.path.join(self.crate, "scripts/mutate.py"))).body
                    if isinstance(n, ast.Assign) and ast.unparse(n.targets[0]) == "MUTANTS")
        self.bugs = [ast.literal_eval(bug)[0] for bug in bugs.elts]
        self.assertGreater(len(self.bugs), 2)

    def run_(self, *command, **more):
        env = {k: os.environ[k] for k in ("HOME", "TMPDIR", "LANG") if k in os.environ}
        env.update(PATH=self.bin + os.pathsep + os.environ.get("PATH", ""), BAZEL=os.path.join(self.bin, "bazel"), ORIG=self.orig,
                   MOD=self.module, MOD_BROKEN=self.broken, PYTHONDONTWRITEBYTECODE="1")
        return subprocess.run(command, cwd=self.work, env={**env, **more}, stdout=subprocess.PIPE, stderr=subprocess.PIPE, text=True, timeout=60)

    def prove(self, code, *, skip=False, script=None, **more):
        """Runs prove.sh, which must end with CODE. The output, and what Bazel was asked for."""
        calls = os.path.join(self.bin, "calls")
        write(calls, "")
        before = set(os.listdir(self.crate))
        ran = self.run_("bash", script or os.path.join(self.crate, "scripts/prove.sh"), **({"SKIP_MUTANTS": "1"} if skip else {}), **more)
        out = ran.stdout + ran.stderr
        self.assertEqual(ran.returncode, code, out[-3000:])
        self.assertNotIn("Traceback", out)
        self.assertLessEqual(set(os.listdir(self.crate)) - before, {"proof-failed.json"} if skip or code else {"proof-results.json"})
        self.calls = read(calls).splitlines()
        return out

    def status(self):
        write(os.path.join(self.work, "self.json"), '{"checks": 5, "failed": 0}')
        write(os.path.join(self.work, "demos.json"), '{"broken_refused": 7}')
        ran = self.run_("python3", os.path.join(self.crate, "scripts/status.py"), os.path.join(self.work, "self.json"), os.path.join(self.work, "demos.json"))
        self.assertEqual(ran.returncode, 0, ran.stderr)
        self.said = ran.stderr
        return json.loads(ran.stdout)

    def assertProved(self, refused=None, accepted=0):
        refused = len(self.bugs) if refused is None else refused
        status = self.status()
        self.assertEqual((status["open"], self.said), ([], ""))
        self.assertTrue(status["proved"])
        self.assertEqual(status["tested"], {"checks": 5, "self_check_failed": 0, "broken_demos_refused": 7,
                                            "planted_bugs_refused": refused, "planted_bugs_accepted": accepted})
        self.assertEqual((status["build"], status["axioms"], status["unproved_modules"], status["proved_on"]),
                         tuple(json.loads(read(self.results))[k] for k in ("build", "axioms", "unproved_modules", "date")))
        return status

    def assertNothing(self, why, build=None, axioms=None, unproved=None):
        """The status lists every contract as open, repeats nothing of the old result, and says why."""
        status = self.status()
        self.assertEqual(status["proved"], [])
        self.assertTrue(status["open"])
        self.assertEqual(status["tested"], {"checks": 5, "self_check_failed": 0, "broken_demos_refused": 7, "planted_bugs": "none run"})
        self.assertEqual((status["build"], status["axioms"], status["unproved_modules"], status["proved_on"]), (build, axioms, unproved, None))
        self.assertIn(why, self.said)
        return status

    def kept(self):
        return [read(path) for path in (self.results, self.mutants)]

    def full(self):
        """A full run, so that there is a result; what it left."""
        self.prove(0)
        old = json.loads(read(self.results))   # as if of another day: a run that writes its own time into it shows
        old["date"], old["build"]["seconds"] = "2001-01-01T00:00Z", 987
        write(self.results, json.dumps(old, indent=1) + "\n")
        return self.kept()

    FAILED = {"command": "bazel build " + TARGET, "exit": 1}
    FAILS, OLD = "scripts/prove.sh did not prove the crate (proof-failed.json)", "proof-results.json is not a whole result of these sources"

    def test_full_run(self):
        write(self.only, "of an earlier run")
        self.prove(0)
        self.assertEqual(self.calls[:3], ["run module //crypto:cascabel_crypto.dev", "build module " + TARGET, "aquery module "])
        self.assertEqual(self.calls.count("build broken " + TARGET), len(self.bugs) + 2)
        self.assertEqual([c for c in self.calls if c.startswith("shutdown")], ["shutdown broken ", "shutdown module "])
        found = json.loads(read(self.results))
        self.assertRegex(found.pop("sources"), "^[0-9a-f]{64}$")
        self.assertRegex(found.pop("date"), r"^\d{4}-\d\d-\d\dT\d\d:\d\dZ$")
        self.assertIsInstance(found["build"].pop("seconds"), int)
        self.assertEqual(found.pop("mutants"), json.loads(read(self.mutants)))
        self.assertEqual(found, {"trial": {"command": "bazel run //crypto:cascabel_crypto.dev -- --threads 6", "exit": 0},
                                 "build": {"command": "bazel build " + TARGET, "exit": 0}, "axioms": [], "unproved_modules": []})
        planted = json.loads(read(self.mutants))
        self.assertEqual([(m["mutant"], m["refused"]) for m in planted], [(name, True) for name in self.bugs])
        self.assertIn("\"x\" \\ '''", planted[0]["evidence"])   # it is in the result as it was
        self.assertFalse(os.path.exists(self.mark) or os.path.exists(self.only))
        self.assertProved()

    def test_skip_run(self):
        """It leaves what earlier runs wrote as it was, and writes its own result elsewhere."""
        before = self.full()
        proved = self.assertProved()
        out = self.prove(0, skip=True)
        self.assertIn("planted bugs: none run", out)
        self.assertEqual(self.calls, ["run module //crypto:cascabel_crypto.dev", "build module " + TARGET, "aquery module ", "shutdown module "])
        self.assertEqual(self.kept(), before)
        own, old = json.loads(read(self.only)), json.loads(before[0])
        self.assertEqual(own["mutants"], "none run")
        self.assertEqual((own.keys(), own["sources"], own["build"]["exit"]), (old.keys(), old["sources"], 0))
        self.assertFalse(os.path.exists(self.mark))
        self.assertEqual(self.assertProved(), proved)
        # Without an earlier result there is none afterwards, also if somebody takes the one of this run for it.
        os.unlink(self.results)
        self.prove(0, skip=True)
        self.assertFalse(os.path.exists(self.results))
        self.assertNothing(self.OLD)
        shutil.copy(self.only, self.results)
        status = self.status()
        self.assertTrue(status["proved"])
        self.assertEqual({k: v for k, v in status["tested"].items() if "planted" in k}, {"planted_bugs": "none run"})

    def test_failed_build(self):
        before = self.full()
        proved = self.assertProved()
        for skip in (True, False):
            for again in (True, False):
                with self.subTest(skip=skip, again=again):
                    write(self.only, "of an earlier run")
                    self.assertIn("proof-failed.json says so", self.prove(1, skip=skip, MODE="refuse"))
                    self.assertFalse(any("broken" in c for c in self.calls), "it tried planted bugs in a crate that is not proved")
                    self.assertEqual(json.loads(read(self.mark)), {"sources": json.loads(before[0])["sources"], "build": self.FAILED})
                    self.assertEqual(self.kept(), before)
                    self.assertFalse(os.path.exists(self.only))
                    self.assertNothing(self.FAILS, self.FAILED)
                    self.prove(0, skip=again)   # the next build that succeeds, of either kind
                    self.assertFalse(os.path.exists(self.mark))
                    if again:
                        self.assertEqual(self.kept(), before)
                        self.assertEqual(self.assertProved(), proved)
                    else:
                        self.assertProved()
                        before, proved = self.kept(), self.status()
        # Of a changed source: the mark names that one, and stays when the change is undone without a build
        source = os.path.join(self.crate, "src/ct.rt")
        text = read(source)
        write(source, text + "// a bug\n")
        self.prove(1)
        self.assertNotEqual(json.loads(read(self.mark))["sources"], json.loads(before[0])["sources"])
        write(source, text)
        self.assertNothing(self.FAILS, self.FAILED)
        self.prove(0, skip=True)
        self.assertEqual(self.assertProved(), proved)

    def test_the_mark_counts_whatever_is_in_it(self):
        self.full()
        for text in ("", "{", "[]", "{}"):
            write(self.mark, text)
            self.assertNothing(self.FAILS)
        os.unlink(self.mark)
        os.symlink("nowhere", self.mark)
        self.assertNothing(self.FAILS)
        os.unlink(self.mark)
        self.assertProved()

    def test_a_mark_that_cannot_be_written(self):
        self.full()
        os.mkdir(self.mark)
        self.assertIn("proof-failed.json is not written", self.prove(1, skip=True, MODE="refuse"))

    def test_no_proof_ran(self):
        """That is no failed proof, and no result: nothing is written, and a mark that is there stays."""
        before = self.full()
        source = os.path.join(self.crate, "src/lib.rt")
        text = read(source)
        other = os.path.join(self.work, "other")
        shutil.copytree(self.module, other, symlinks=True)
        os.unlink(os.path.join(other, "crypto"))
        shutil.copytree(self.crate, os.path.join(other, "crypto"))
        write(os.path.join(other, "crypto/src/lib.rt"), text + "// other\n")
        empty = os.path.join(self.work, "empty")
        os.mkdir(empty)
        cases = {"no Bazel": {"BAZEL": "/no/bazel"}, "no module": {"MOD": empty}, "nothing built": {"MODE": "nothing"},
                 "the proof is off": {"MODE": "off"}, "a module with other sources": {"MOD": other}, "a source changed": {"EDIT": source},
                 "a source changed, and the build failed": {"EDIT": source, "MODE": "refuse"}}
        for skip in (True, False):   # after the proof, but before the result is written
            self.prove(2, skip=skip, EDIT_AFTER=source)
            self.assertEqual(read(self.results), before[0])
            self.assertFalse(os.path.exists(self.only))
            self.assertNothing(self.OLD)
            write(source, text)
            self.full()
            before = self.kept()
        for marked in (False, True):
            if marked:
                self.prove(1, skip=True, MODE="refuse")
                mark = read(self.mark)
            for name, more in cases.items():
                for skip in (True, False):
                    with self.subTest(name, marked=marked, skip=skip):
                        write(self.only, "of an earlier run")
                        self.prove(2, skip=skip, **more)
                        self.assertEqual(read(self.mark) if marked else os.path.exists(self.mark), mark if marked else False)
                        self.assertEqual(self.kept(), before)
                        self.assertFalse(any("broken" in c for c in self.calls))
                        if "EDIT" in more:   # the old result is not of what is there now
                            self.assertNothing(self.FAILS if marked else self.OLD, self.FAILED if marked else None)
                            write(source, text)
                        if "MOD" not in more:
                            self.assertFalse(os.path.exists(self.only))

    def test_a_result_of_other_sources(self):
        """Nothing is listed as proved once a file that is proved differs, also after a skip run that proves it."""
        before = self.full()
        proved = self.assertProved()
        for name in ("BUILD.bazel", "src/keys.rt", "src/vectors.rs", "specs/Lib.antt", "proofs/Lemmas.antt", "proofs/New.antt", "lemmas/New.antt"):
            with self.subTest(name):
                path = os.path.join(self.crate, name)
                old = read(path) if os.path.exists(path) else None
                write(path, (old or "") + "\n")
                self.assertNothing(self.OLD)
                if old is None:
                    os.unlink(path)
                else:
                    os.unlink(path)
                    self.assertNothing(self.OLD)
                    write(path, old)
                self.assertEqual(self.assertProved(), proved)
        source = os.path.join(self.crate, "src/keys.rt")
        text = read(source)
        for top in (self.crate, self.orig):
            write(os.path.join(top, "src/keys.rt"), text + "// proved too\n")
        self.prove(0, skip=True)
        self.assertEqual(self.kept(), before)
        self.assertNothing(self.OLD)
        self.prove(0)
        self.assertProved()
        # What is no part of the crate does not matter
        for name in ("tests/self_check.rs", "fernet/src/lib.rt", "shell/BUILD.bazel", "examples/minimal.rs", "USAGE.md", "new.rt"):
            with open(os.path.join(self.crate, name), "a", encoding="utf-8") as f:
                f.write("\n")
        self.assertProved()

    def test_a_result_that_names_no_sources(self):
        """The form of older results, and files that are no whole result."""
        self.full()
        old = json.loads(read(self.results))
        for text in (json.dumps({k: v for k, v in old.items() if k != "sources"}), json.dumps({**old, "sources": None}),
                     json.dumps({**old, "sources": "0" * 64}), "", "[]",
                     *(json.dumps({k: v for k, v in old.items() if k != part}) for part in ("build", "axioms", "unproved_modules", "mutants", "date"))):
            write(self.results, text)
            self.assertNothing(self.OLD)
        os.unlink(self.results)
        self.assertNothing(self.OLD)

    def test_planted_bugs(self):
        before = self.full()
        self.prove(1, MODE="accept")   # recorded, and no success
        self.assertEqual([m["refused"] for m in json.loads(read(self.results))["mutants"]].count(False), read(os.path.join(self.crate, "scripts/mutate.py")).count('"src/ct.rt"'))
        self.assertProved(len(self.bugs) - 1, 1)
        self.assertFalse(os.path.exists(self.mark), "the build of the crate itself did not fail")
        self.prove(0)
        before = read(self.results)
        os.unlink(os.path.join(self.broken, ".bazelrc"))
        self.assertIn("could not be tried", self.prove(2))
        self.assertEqual(read(self.results), before)
        write(os.path.join(self.broken, ".bazelrc"), "")
        script = os.path.join(self.crate, "scripts/mutate.py")
        text = read(script)
        for end in ("raise SystemExit(1)\n", "raise SystemExit(0)\n"):   # it stops at once, and an older mutants.json is there
            write(self.mutants, json.dumps([{"mutant": "old", "file": "x", "refused": True, "evidence": ""}]))
            write(script, end + text)
            self.assertIn("could not be tried", self.prove(2))
            self.assertEqual(read(self.results), before)
        write(script, text)
        source = os.path.join(self.crate, "src/lib.rt")
        text = read(source)
        self.prove(2, EDIT_PLANTED=source)
        self.assertEqual(read(self.results), before)
        self.assertNothing(self.OLD)
        write(source, text)
        self.assertProved()

    def test_axioms(self):
        """A proof that has one, or leaves a module out, is no proof of the crate: the recorded result must not answer for it."""
        before = self.full()
        for marked in (False, True):
            for skip in (True, False):
                for mode in ("noquery", "emptyquery"):   # not known: nothing is written, and a mark stays
                    with self.subTest(mode, marked=marked, skip=skip):
                        if marked:
                            self.prove(1, skip=skip, MODE="refuse")
                        self.assertIn("its axioms are not known", self.prove(2, skip=skip, MODE=mode))
                        self.assertEqual(self.kept(), before)
                        self.assertEqual((os.path.exists(self.mark), os.path.exists(self.only)), (marked, False))
                for mode, axioms, unproved in (("axiom", ["mine::of"], []), ("module", [], ["keys"]), ("axiom module", ["mine::of"], ["keys"])):
                    with self.subTest(mode, marked=marked, skip=skip):
                        if marked:
                            self.prove(1, skip=skip, MODE="refuse")
                        self.assertIn("proof-failed.json says so", self.prove(1, skip=skip, MODE=mode))
                        self.assertFalse(any("broken" in c for c in self.calls))
                        self.assertEqual(self.kept(), before)
                        self.assertFalse(os.path.exists(self.only))
                        built = {**self.FAILED, "exit": 0}
                        self.assertEqual(json.loads(read(self.mark)), {"sources": json.loads(before[0])["sources"], "build": built,
                                                                       "axioms": axioms, "unproved_modules": unproved})
                        self.assertNothing(self.FAILS, built, axioms, unproved)
                        self.prove(0, skip=True)
                        self.assertFalse(os.path.exists(self.mark))
                        self.assertProved()
        # A result that says so itself, as older ones may
        for part in ("axioms", "unproved_modules"):
            write(self.results, json.dumps({**json.loads(before[0]), part: ["x"]}))
            status = self.status()
            self.assertEqual((status["proved"], status[part]), ([], ["x"]))

    def test_a_failed_trial_is_recorded(self):
        before = self.full()
        self.prove(0, skip=True, MODE="trial")
        self.assertEqual(json.loads(read(self.only))["trial"]["exit"], 1)
        self.assertEqual(self.kept(), before)
        self.prove(0, MODE="trial")
        self.assertEqual(json.loads(read(self.results))["trial"]["exit"], 1)
        self.assertProved()

    def test_cdpath(self):
        """With CDPATH a relative start must not look at another checkout."""
        other = os.path.join(self.work, "other")
        shutil.copytree(self.tree, os.path.join(other, "tree"))
        self.prove(1, script="tree/crypto/scripts/prove.sh", CDPATH=other, MODE="refuse")
        self.assertTrue(os.path.exists(self.mark))
        self.prove(0, script="tree/crypto/scripts/prove.sh", CDPATH=other)
        self.assertProved()
        self.assertEqual([n for n in os.listdir(os.path.join(other, "tree/crypto")) if n.startswith("proof-") and n.endswith(".json")], [])

    def test_started_through_the_link_in_the_module(self):
        self.prove(0, script=os.path.join(self.module, "crypto/scripts/prove.sh"))
        self.assertProved()
        self.prove(1, skip=True, script=os.path.join(self.module, "crypto/scripts/prove.sh"), MODE="refuse")
        self.assertNothing(self.FAILS, self.FAILED)

    def test_the_readers(self):
        """The end of check-with-rattle.sh, and the readers of status.json."""
        lines = read(os.path.join(self.crate, "check-with-rattle.sh")).splitlines()
        tail = os.path.join(self.crate, "tail.sh")
        write(tail, "set -euo pipefail\nhere=$(cd \"$(dirname \"$0\")\" && pwd)\n" + "\n".join(lines[lines.index('echo "== status.json"'):]) + "\n")
        write(os.path.join(self.work, "selfcheck.json"), '{"checks": 5, "failed": 0}')
        write(os.path.join(self.work, "broken.json"), '{"broken_refused": 7}')
        sys.path[:0] = [os.path.join(ROOT, "tools/libraries"), os.path.join(ROOT, "tools/agent")]
        try:
            import table
            from agentkit import status as agent
        finally:
            del sys.path[:2]
        self.full()
        for more, planted, axioms in (({}, len(self.bugs), "none"), ({"MODE": "refuse"}, None, "?")):
            if more:
                self.prove(1, **more)
            ran = self.run_("bash", tail, out=self.work)
            self.assertEqual(ran.returncode, 0, ran.stderr)
            path = os.path.join(self.crate, "status.json")
            self.assertEqual(table.tested(json.loads(read(path))), (5, 7, planted))
            row = agent.read_one(self.crate, self.tree)
            self.assertEqual((bool(row["proved"]), bool(row["open"]), row["problems"]), (not more, bool(more), []))
            self.assertIn("| %s | %s | -" % (axioms, axioms), agent.render_md([row]))

    def test_git_does_not_ignore_the_mark(self):
        shutil.copy(os.path.join(ROOT, ".gitignore"), self.tree)
        self.assertEqual(self.run_("git", "init", "-q", self.tree).returncode, 0)
        self.assertEqual(self.run_("git", "-C", self.tree, "check-ignore", "-q", "crypto/proof-failed.json").returncode, 1)
        self.assertEqual(self.run_("git", "-C", self.tree, "check-ignore", "-q", "bazel-x").returncode, 0)


if __name__ == "__main__":
    unittest.main()
