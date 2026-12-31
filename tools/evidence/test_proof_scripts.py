"""The planted-bug scripts of the libraries (*/scripts/mutate.py), what they count as refused (refusal.py), and
tools/contracts/mutate.py, with a stand-in for Bazel.

    python3 -B -m unittest discover -s tools/evidence -p test_proof_scripts.py

Runs on copies under $TMPDIR. The stand-in is also first on PATH, so no real build is started. Nothing is proved here:
the tests say what a script does with an answer of Bazel, not that a planted bug is refused.
"""
import ast
import hashlib
import json
import os
import re
import shutil
import subprocess
import sys
import tempfile
import time
import unittest

ROOT = os.path.dirname(os.path.dirname(os.path.dirname(os.path.abspath(__file__))))

# The stand-in proves a crate that is as it is in $TREE. If a file differs, a planted bug, it names a failed proof of the
# target whose package has that file: `planted_N` for the N-th such build, or for jobs what planted.json expects. It writes
# down every build: the targets and the digests of the crate's files. $BIN/mode says what is otherwise:
STAND_IN = r'''#!/usr/bin/env python3
import hashlib, json, os, sys, time
HERE = os.path.dirname(os.path.abspath(sys.argv[0]))
TREE = os.path.join(os.path.dirname(HERE), "tree")
mode = open(os.path.join(HERE, "mode")).read().strip()
verb, args = sys.argv[1], sys.argv[2:]
targets = [a for a in args if a.startswith("//")]

def end(code, *lines):
    print("\n".join(lines), file=sys.stderr if verb == "build" else sys.stdout)   # as Bazel does
    sys.exit(code)

if verb == "aquery":
    if mode == "noquery":     # the query fails
        end(1)
    if mode == "emptyquery":  # Bazel's answer when there is no such action
        end(0, "{}")
    ours = "//money:cascabel_money"
    owner = {'mnemonic("RattleTheorem", %s)' % ours: ours,
             'inputs("^money/src/lib\\.rt$", mnemonic("RattleTheorem", %s))' % ours: "//other:crate" if mode == "wrong_owner" else ours}
    label = owner.get(args[1])
    end(0, json.dumps({"targets": [{"id": 1, "label": label}], "actions": [{"targetId": 1, "mnemonic": "RattleTheorem"}]} if label else {}))
if verb != "build":
    end(0)

if os.environ.get("EDIT"):
    open(os.environ["EDIT"], "a").write("\n")
crate = targets[0][2:].split(":")[0].split("/")[0]
log = os.path.join(HERE, "builds")
before = [json.loads(line) for line in open(log)] if os.path.exists(log) else []

if mode == "hold":            # waits for $BIN/go
    until = time.monotonic() + 20
    while not os.path.exists(os.path.join(HERE, "go")) and time.monotonic() < until:
        time.sleep(0.02)
elif mode in ("swap", "swap_second") and len(before) == (mode == "swap_second"):   # somebody replaces the copy
    os.rename(crate, crate + ".was")
    os.makedirs(crate + "/src")
    open(crate + "/src/lib.rt", "w").write("mine\n")
elif mode == "swap_src" and not before:                                            # or a folder in it
    os.rename(crate + "/src", crate + "/saved")
    os.mkdir(crate + "/src")
    open(crate + "/src/lib.rt", "w").write("mine\n")
elif mode == "in_place" and len(before) == 1:                                      # or edits a file of it
    open(crate + "/BUILD.bazel", "a").write("# edited\n")

files = {}
for folder, _, names in os.walk(crate):
    for name in names:
        path = os.path.join(folder, name)
        files[path] = hashlib.sha256(open(path, "rb").read()).hexdigest()
def original(path):
    path = os.path.join(TREE, path)
    return hashlib.sha256(open(path, "rb").read()).hexdigest() if os.path.exists(path) else None
changed = sorted(path for path in files if files[path] != original(path))
open(log, "a").write(json.dumps({"targets": targets, "files": files, "changed": changed}) + "\n")
count = sum(1 for b in before if b["changed"]) + 1

def built():
    end(0, *("Target %s up-to-date:" % t for t in targets), "INFO: Build completed successfully, 1 total action")
def step(target, kind="theorem"):
    return "ERROR: /m/x/BUILD.bazel:1:1: Checking the %s of %s failed: (Exit 1): rattle failed" % (kind, target)
def goal(name):
    return "error: `%s` has goals that its tactic doesn't prove\n    goal returns, line %d : x" % (name, count)
def refused(path, message, line="planted = 1"):
    return "error: %s\n  --> %s:1:1\n   |\n 1 | %s\n   | ^\n" % (message, path, line)
def package(path):
    path = os.path.dirname(path)
    while path and not os.path.exists(os.path.join(path, "BUILD.bazel")):
        path = os.path.dirname(path)
    return path

# What does not depend on the planted bug
if mode == "failed":          # every build fails, and no proof is named
    end(1, "ERROR: build failed")
if mode == "killed":
    end(37)
if mode == "nothing":         # exit 0, and nothing is built
    end(0, "INFO: Build completed successfully, 0 total actions")
if mode == "accepted":        # every bug is accepted
    built()
if mode == "always":          # a proof of the unchanged crate fails too
    end(1, step(targets[0]), goal("planted"), "found 1 error")
if not changed:
    if mode == "build_%d" % (len(before) + 1):   # this build of an unchanged crate fails, and no other
        end(1, step(targets[0]), goal("planted"), "found 1 error")
    if mode in ("late", "late_accepted") and count > 1:   # the unchanged crate is not proved any more
        end(1, step(targets[0]), goal("planted"), "found 1 error")
    if mode == "late_disk" and count > 1:   # or a build of it fails and names no proof
        end(1, "ERROR: x: Running the interface step of %s failed: (Exit 1): rattle failed" % targets[0], "error: No space left on device", "found 1 error")
    if mode == "late_kill" and count > 1:
        end(37)
    # As planted.build asks: a bazelrc can ask for less than the proof, and Bazel still exits 0
    options = ["--build", "--build_tag_filters=", "--nobuild_tests_only", "--run_validations", "--output_groups=default", "--show_result=%d" % len(targets)]
    if args[:len(options)] != options:
        end(0, "INFO: Build completed successfully, 0 total actions")
    built()

# A planted bug
ours = [t for t in targets if t[2:].split(":")[0] == package(changed[0])] or end(1, "ERROR: the bug is in no crate that is built")
names = ["planted_%d" % count]
if crate == "jobs":
    entries = json.load(open(os.path.join(TREE, "jobs/planted.json")))
    texts = [(b, open(os.path.join(TREE, "jobs", b["file"])).read().replace(b["old"], b["new"])) for b in entries]
    names = sorted({b["refused_by"] for b, text in texts if changed == ["jobs/" + b["file"]] and open(changed[0]).read() == text})
    names = names or ["none"]
def proof(name):
    file, colon, line = name.partition(": ")
    return refused(file, "the goal does not follow", line) if colon else goal(name)
proofs = [proof(n) for n in names]
answer = [step(ours[0]), *proofs, "found %d error%s" % (len(proofs), "s"[len(proofs) == 1:])]
if mode in ("second_accepted", "late_accepted") and count == 2 or mode == "accept_%d" % count:
    built()
if mode == "unbuilt":         # exit 0, but the target is not built
    end(0, "INFO: Build completed successfully, 0 total actions")
if mode == "late_killed":
    end(37, *answer)
if mode == "disk" or mode == "then_disk" and count > 1:
    end(1, "ERROR: x: Running the interface step of %s failed: (Exit 1): rattle failed" % ours[0], "error: No space left on device", "found 1 error")
if mode == "disk_in_proof":
    end(1, step(ours[0]), "error: can't write x: No space left on device", "found 1 error")
if mode == "other_target":
    end(1, step("//other:crate"), *answer[1:])
if mode == "listed_proof":     # the expected proof of another bug
    end(1, step(ours[0]), proof(next(b["refused_by"] for b in entries if b["refused_by"] not in names)), "found 1 error")
if mode == "other_proof":
    end(1, step(ours[0]), proof(names[0] + "_too"), "found 1 error")   # nearly the expected name
if mode == "syntax":          # an open goal, but beside it a proof file that cannot be read
    end(1, step(ours[0]), refused(package(changed[0]) + "/proofs/Lib.antt", "expected `=`, found `in`"), *proofs, "found 2 errors")
if mode == "cut":             # the output ends before "found N errors"
    end(1, *answer[:-1])
if mode == "other_forms":
    # 1: in a specs/ file that the bug left alone. 2: two claims of the crate do not match. 3: another target fails first,
    # and then two proofs of ours
    if count == 1:
        end(1, step(ours[0], "contracts"), refused(package(changed[0]) + "/specs/Other.antt", "`grind` found no proof"), "found 1 error")
    if count == 2:
        end(1, step(ours[0]), refused(package(changed[0]) + "/proofs/Own.antt", "expected type `Mine`, but this has type `Yours`"), "found 1 error")
    if count == 3:
        end(1, step("//other:crate"), goal("not_ours"), "found 1 error", step(ours[0]), goal("also"), *proofs, "found %d errors" % (len(proofs) + 1))
if mode == "in_specs":
    end(1, step(ours[0], "contracts"), refused(package(changed[0]) + "/specs/Lib.antt", "`grind` found no proof"), "found 1 error")
end(1, *answer)
'''


def write(path, text, mode=None):
    os.makedirs(os.path.dirname(path), exist_ok=True)
    with open(path, "w", encoding="utf-8") as fh:
        fh.write(text)
    if mode is not None:
        os.chmod(path, mode)


def read(path):
    with open(path, encoding="utf-8") as fh:
        return fh.read()


def planted_in(tree, crate):
    """[(name, [(file, old, new)])] of the crate's bugs, read from its list and not by the script."""
    def listed(folder):
        return [(b["name"], [(os.path.normpath(os.path.join(folder, b["file"])), b["old"], b["new"])])
                for b in json.loads(read(os.path.join(tree, crate, folder, "planted.json")))]
    if crate == "civil":
        return listed("") + listed("tz")
    if crate in ("files", "jobs", "money"):
        return listed("")
    names = {}
    for node in ast.parse(read(os.path.join(tree, crate, "scripts/mutate.py"))).body:
        if isinstance(node, ast.Assign) and ast.unparse(node.targets[0]) in ("MUTANTS", "EXTRA", "L", "S", "(FETCH, HOOK)"):
            exec(ast.unparse(node), names)
    bugs = names["MUTANTS"]
    if crate == "ratelimit":
        return bugs
    if crate in ("crypto", "mail"):
        return [(name, [(file, old, new), *((file, *more) for more in names.get("EXTRA", {}).get(name, []))]) for name, file, old, new in bugs]
    if crate == "fetch":
        return [(name, [(where[0], old, new)]) for where, name, old, new in bugs]
    if crate == "observe":
        return [(name, [("src/" + file, old, new)]) for file, name, old, new in bugs]
    return [(name, [("src/lib.rt", old, new)]) for name, old, new in bugs]   # authz, testkit, ws


# The line that counts the bugs, for {r} refused and {a} accepted of {n}. The scripts that are not here print none.
SUMMARY = {"civil": "mutants: {r} refused, {a} accepted", "fetch": "mutants: {r} refused of {n}", "files": "{r} of {n} mutants refused",
           "jobs": "planted bugs: {r} of {n} refused by the expected proof", "observe": "{r} of {n} planted bugs refused",
           "ratelimit": "{r} of {n} planted bugs refused"}
RESULTS = ("crypto", "jobs", "money")   # they write a JSON file
# What each script builds; every build is one of these lists.
TARGETS = {"civil": [["//civil:cascabel_civil", "//civil/tz:cascabel_civil_tz"]],
           "fetch": [["//fetch:cascabel_fetch"], ["//fetch/webhook:cascabel_webhook"]]}


class ProofScripts(unittest.TestCase):
    PLANTED = (("authz", ()), ("civil", ()), ("crypto", ()), ("fetch", ("core", "authz")), ("files", ("authz", "ws")), ("jobs", ()),
               ("mail", ("core",)), ("money", ()), ("observe", ("json", "authz")), ("ratelimit", ()), ("testkit", ("db",)), ("ws", ()))

    def setUp(self):
        self.work = os.path.realpath(tempfile.mkdtemp(prefix="proof-scripts."))
        self.addCleanup(shutil.rmtree, self.work, True)
        self.bin, self.tree = os.path.join(self.work, "bin"), os.path.join(self.work, "tree")
        self.bazel = os.path.join(self.bin, "bazel")
        write(self.bazel, STAND_IN, 0o755)
        for tool in ("evidence", "agent", "contracts"):
            shutil.copytree(os.path.join(ROOT, "tools", tool), os.path.join(self.tree, "tools", tool), ignore=shutil.ignore_patterns("__pycache__"))
        write(os.path.join(self.tree, "MODULE.bazel"), "")

    def mode(self, name):
        for left in ("builds", "go"):
            if os.path.exists(os.path.join(self.bin, left)):
                os.unlink(os.path.join(self.bin, left))
        write(os.path.join(self.bin, "mode"), name + "\n")

    def builds(self):
        path = os.path.join(self.bin, "builds")
        return [json.loads(line) for line in read(path).splitlines()] if os.path.exists(path) else []

    def copy_crate(self, *names):
        for name in names:
            if not os.path.exists(os.path.join(self.tree, name)):
                shutil.copytree(os.path.join(ROOT, name), os.path.join(self.tree, name), ignore=shutil.ignore_patterns("__pycache__"))

    def make_module(self, name, *links):
        module = os.path.join(self.work, name)
        for file in (".bazelrc", ".bazelversion", "MODULE.bazel"):
            write(os.path.join(module, file), "")
        for link in links:
            if link != "db":   # testkit's script makes that one
                os.symlink(os.path.join(self.tree, link), os.path.join(module, link))
        return module

    def environment(self, **more):
        env = {k: os.environ[k] for k in ("HOME", "TMPDIR", "LANG") if k in os.environ}
        env.update(PATH=self.bin + os.pathsep + os.environ.get("PATH", ""), BAZEL=self.bazel, PYTHONDONTWRITEBYTECODE="1")
        return {**env, **more}   # an empty PYTHONDONTWRITEBYTECODE is as good as none

    def run_(self, *command, **env):
        ran = subprocess.run(command, cwd=self.work, env=self.environment(**env), stdout=subprocess.PIPE, stderr=subprocess.STDOUT, text=True, timeout=60)
        return ran.returncode, ran.stdout

    def setup_planted(self, crate, links):
        """The script, its module, its result file and its environment."""
        self.copy_crate(crate, *links)
        for package in (crate, "civil/tz", "fetch/webhook"):   # the claims of a mismatch, see other_forms
            if package.split("/")[0] == crate:
                write(os.path.join(self.tree, package, "proofs/Own.antt"), "data Mine : Type 0 where\ndata Yours : Type 0 where\n")
        module = self.make_module("broken-" + crate, *links)
        results = os.path.join(self.work, f"out-{crate}.json")
        env = {"MOD": module, "LANE": self.make_module("lane-" + crate), "CASCABEL_SCRATCH": os.path.join(self.work, "scratch-" + crate), "OUT": results}
        if crate == "jobs":
            env["OUT_JSON"] = results
        return os.path.join(self.tree, crate, "scripts/mutate.py"), module, results, env

    def proved_files(self, crate):
        """BUILD.bazel and the files of src/, specs/ and proofs/, of the crate and of those in it that are built too."""
        found = set()
        for package in (crate, "civil/tz", "fetch/webhook"):
            if package.split("/")[0] == crate:
                found.add(package + "/BUILD.bazel")
                for part in ("src", "specs", "proofs"):
                    for folder, _, names in os.walk(os.path.join(self.tree, package, part)):
                        found |= {os.path.relpath(os.path.join(folder, name), self.tree) for name in names}
        return found

    def test_planted_bugs(self):
        for crate, links in self.PLANTED:
            with self.subTest(crate=crate):
                self.planted_bugs(crate, links)

    def planted_bugs(self, crate, links):
        script, module, results, given = self.setup_planted(crate, links)
        bugs = planted_in(self.tree, crate)
        names = [name for name, _ in bugs]
        baselines = 2 if crate == "fetch" else 1   # fetch has two crates, each with builds of its own
        self.assertGreater(len(bugs), 2)
        self.assertEqual(len(set(names)), len(names))

        def run(mode, *args, **env):
            """The exit status, the output, and [(REFUSED or ACCEPTED, name)] as the script printed it."""
            self.mode(mode)
            write(results, "[]")   # of an earlier run
            code, out = self.run_("python3", script, *([results] if crate == "money" else []), *args, **{**given, **env})
            said = []
            for word, rest in re.findall(r"(?m)^(REFUSED |ACCEPTED) (\S.*)$", out):
                found = [n for n in names if rest == n or rest.startswith(n + " ")]
                said.append((word.strip(), max(found, key=len) if found else rest))
            self.assertNotIn("Traceback", out)
            return code, out, said

        def finished(code, out, said, wanted):
            """The script came to its end, and every place where it says so says the same."""
            refused = sum(word == "REFUSED" for word, _ in wanted)
            self.assertEqual(said, wanted, out[-3000:])
            self.assertEqual(code, 0 if wanted and refused == len(wanted) else 1, out[-3000:])
            self.assertFalse(os.path.lexists(os.path.join(module, crate)), "it left its copy")
            if crate in SUMMARY:
                self.assertEqual(out.splitlines()[-1], SUMMARY[crate].format(r=refused, a=len(wanted) - refused, n=len(wanted)))
            if crate == "mail":
                self.assertEqual(json.loads(out.splitlines()[-1].removeprefix("MUTANTS ")),
                                 {"planted": len(wanted), "refused": refused, "names": [n for word, n in wanted if word == "REFUSED"]})
            if crate in RESULTS:
                self.assertEqual([("REFUSED" if x["refused"] else "ACCEPTED", x["mutant"]) for x in json.loads(read(results))], wanted)

        def stopped(code, out, status=2):
            """It ended before that: nothing is left that could be taken for its result."""
            self.assertEqual(code, status, out[-3000:])
            self.assertNotRegex(out, r"(?m)^(MUTANTS |mutants: |planted bugs: |\d+ of \d+ )")
            if crate in RESULTS:
                self.assertFalse(os.path.exists(results), "the results of an earlier run are still there")

        def digest(edits):
            texts = {}
            for file, old, new in edits:
                texts[file] = texts.get(file, read(os.path.join(self.tree, crate, file))).replace(old, new)
            return {f"{crate}/{file}": hashlib.sha256(text.encode()).hexdigest() for file, text in texts.items()}

        def built(tried):
            """The unchanged crate was built first and last, and in between each bug of TRIED alone, in a copy that has nothing else."""
            seen = self.builds()
            self.assertEqual(len(seen), len(tried) + 2 * baselines)
            targets = TARGETS.get(crate, [[f"//{crate}:cascabel_{crate}"]])
            self.assertEqual([b["targets"] for b in seen[:baselines]], targets)
            for b in seen:
                self.assertIn(b["targets"], targets)
            first = {b["targets"][0]: b["files"] for b in seen[:baselines]}
            self.assertEqual(len(first), baselines)
            self.assertEqual(first, {b["targets"][0]: b["files"] for b in seen[-baselines:]})
            self.assertEqual([b["changed"] for b in seen[:baselines] + seen[-baselines:]], [[]] * 2 * baselines)
            for b in seen[:baselines]:   # nothing that is proved is left out
                self.assertEqual(self.proved_files(crate) - b["files"].keys(), set())
            for (name, edits), b in zip(tried, seen[baselines:-baselines]):
                whole = first[b["targets"][0]]
                self.assertEqual(b["files"], {**whole, **digest(edits)}, name)
                self.assertNotEqual(b["files"], whole, name)
                self.assertFalse([path for path in b["files"] if "/tests/" in path])

        with self.subTest(mode="good"):
            code, out, said = run("good", PYTHONDONTWRITEBYTECODE="")
            finished(code, out, said, [("REFUSED", n) for n in names])
            built(bugs)
            self.assertEqual([folder for folder, _, _ in os.walk(self.tree) if folder.endswith("__pycache__")], [], "it writes into the checkout")
            goals = [f"goal returns, line {i} : x" for i in range(1, len(bugs) + 1)]   # the stand-in's, one for each bug
            if crate == "crypto":
                self.assertEqual(json.loads(read(results)), [{"mutant": n, "file": e[0][0], "refused": True, "evidence": g} for (n, e), g in zip(bugs, goals)])
            if crate == "money":
                self.assertEqual(json.loads(read(results)), [{"mutant": n, "refused": True, "goal": g} for n, g in zip(names, goals)])
            if crate == "jobs":
                proofs = {b["name"]: b["refused_by"] for b in json.loads(read(os.path.join(self.tree, "jobs/planted.json")))}
                for x in json.loads(read(results)):
                    self.assertEqual((sorted(x), x["result"]), (["mutant", "refused", "refused_by", "result"], "refused"))
                    self.assertIn(proofs[x["mutant"]], x["refused_by"])
                    self.assertIn(f"REFUSED  {x['mutant']}\n    {', '.join(x['refused_by'])[:300]}\n", out)
            else:   # files prints the first lines of Bazel's output that say error
                said = r"error: `planted_(\d+)` has goals" if crate == "files" else r"goal returns, line (\d+)"
                self.assertEqual(re.findall(said, out), [str(i) for i in range(1, len(bugs) + 1)])
            if crate != "jobs":   # it compares the name, see other_proof
                self.assertEqual(re.findall(r"(?m)^    refused by: (.*)$", out), [f"planted_{i}" for i in range(1, len(bugs) + 1)])
        with self.subTest(mode="accepted"):
            finished(*run("accepted"), [("ACCEPTED", n) for n in names])
        with self.subTest(mode="second_accepted"):
            finished(*run("second_accepted"), [("ACCEPTED" if n == names[1] else "REFUSED", n) for n in names])
        for at in (1, len(bugs)):
            with self.subTest(accepted=at):
                finished(*run(f"accept_{at}"), [("ACCEPTED" if n == names[at - 1] else "REFUSED", n) for n in names])
        with self.subTest(mode="other_forms"):
            code, out, said = run("other_forms")
            if crate == "jobs":   # refused, but not by the proofs that it expects
                self.assertEqual((code, said), (1, [("REFUSED", n) for n in names[2:]]), out[-3000:])
                self.assertEqual(re.findall("(?m)^REFUSED BY ANOTHER PROOF (.*)$", out), names[:2])
            else:
                finished(code, out, said, [("REFUSED", n) for n in names])
                where = [os.path.dirname(edits[0][0]).removesuffix("src").strip("/") for _, edits in bugs[:2]]
                self.assertEqual(re.findall(r"(?m)^    refused by: (.*)$", out)[:3],
                                 [os.path.normpath(f"{crate}/{where[0]}/specs/Other.antt") + ": planted = 1",
                                  os.path.normpath(f"{crate}/{where[1]}/proofs/Own.antt") + ": planted = 1", "also, planted_3"])
        if crate == "ratelimit":   # its last bug changes the spec, so a refusal in that file says nothing
            with self.subTest(mode="in_specs"):
                code, out, said = run("in_specs")
                stopped(code, out)
                self.assertEqual(said, [("REFUSED", n) for n in names[:-1]])

        # The unchanged crate is not proved: at first, or any more at the end
        for mode in ("always", "failed", "killed"):
            with self.subTest(mode=mode):
                code, out, said = run(mode)
                stopped(code, out, 1 if crate == "jobs" else 2)
                self.assertEqual((said, len(self.builds())), ([], 1))
        for mode, bazel in (("late", "`planted` has goals"), ("late_disk", "No space left on device"), ("late_kill", "")):
            with self.subTest(mode=mode):
                code, out, said = run(mode)
                stopped(code, out, 1 if crate == "jobs" else 2)
                self.assertEqual(said, [("REFUSED", n) for n in names])
                self.assertRegex(out, "the unchanged crate (is not proved|no longer builds)|the unmutated crate is not proved at the end")
                self.assertIn(bazel, out)

        with self.subTest(mode="late_accepted"):   # the same, when a bug was accepted
            code, out, said = run("late_accepted")
            stopped(code, out, 1 if crate == "jobs" else 2)
            self.assertEqual(said, [("ACCEPTED" if n == names[1] else "REFUSED", n) for n in names])
        if crate == "fetch":   # one of its two crates is not proved, and the other is
            for at in (1, 2, len(bugs) + 3, len(bugs) + 4):
                with self.subTest(failed_build=at):
                    code, out, said = run(f"build_{at}")
                    stopped(code, out)
                    self.assertEqual((said, len(self.builds())), ([("REFUSED", n) for n in names] if at > 2 else [], at))

        # A build that fails without a failed proof is no refusal, whatever came before it
        for mode in ("disk", "disk_in_proof", "other_target", "syntax", "cut", "late_killed", "then_disk"):
            with self.subTest(mode=mode):
                code, out, said = run(mode)
                self.assertEqual(said, [("REFUSED", names[0])] if mode == "then_disk" else [])
                if "disk" in mode:
                    self.assertIn("No space left on device", out)
                if crate == "jobs":   # it goes on with the next bug
                    self.assertEqual(code, 1, out[-3000:])
                    self.assertEqual(re.findall("(?m)^FAILED FOR ANOTHER REASON (.*)$", out), names[len(said):])
                    self.assertEqual([x["refused"] for x in json.loads(read(results))], [n == names[0] and bool(said) for n in names])
                else:
                    stopped(code, out)
                    self.assertIn("names no failed proof of //" + crate, out)
        if crate == "jobs":
            for mode in ("other_proof", "listed_proof"):
                with self.subTest(mode=mode):
                    code, out, said = run(mode)
                    self.assertEqual((code, said), (1, []), out[-3000:])
                    self.assertEqual(re.findall("(?m)^REFUSED BY ANOTHER PROOF (.*)$", out), names)

        for mode, builds in (("nothing", 1), ("unbuilt", baselines + 1)):
            with self.subTest(mode=mode):
                code, out, said = run(mode)
                stopped(code, out)
                self.assertIn("Bazel exits 0 without building //" + crate, out)
                self.assertEqual((said, len(self.builds())), ([], builds))

        # A list of names, or for files of numbers: only those, and the unchanged crate all the same
        if crate in ("civil", "fetch", "files", "mail", "observe"):
            word = "1" if crate == "files" else names[1]
            chosen = bugs[1:2] if crate == "files" else [b for b in bugs if word in b[0]]
            with self.subTest(only=word):
                finished(*run("good", word), [("REFUSED", n) for n, _ in chosen])
                built(chosen)
                code, out, _ = run("late", word)
                stopped(code, out)
            with self.subTest(only="no bug"):
                finished(*run("good", "no such bug"), [])
        elif crate != "testkit":   # an empty list; for testkit see test_testkit_no_mutants
            with self.subTest("no bug in the list"):
                bugs_in = os.path.join(self.tree, crate, "planted.json") if crate in ("jobs", "money") else script
                listed = read(bugs_in)
                write(bugs_in, "[]\n" if bugs_in != script else re.sub(r"(?s)MUTANTS = \[.*?\n\]\n", "MUTANTS = []\n", listed, count=1))
                left = planted_in(self.tree, crate)
                code, out, said = run("good")
                write(bugs_in, listed)
                self.assertEqual(left, [])
                finished(code, out, said, [])
                built([])

        # What the script needs is not there
        source = os.path.join(self.tree, crate, bugs[0][1][0][0])
        text = read(source)
        old = bugs[0][1][0][1]
        for why, other in (("is not there", text.replace(old, "")), ("is there twice", text + old)):
            with self.subTest("the text of the first bug " + why):
                write(source, other)
                code, out, said = run("good")
                write(source, text)
                if crate == "testkit":   # it goes on with the next bug
                    self.assertEqual((code, said), (1, [("REFUSED", n) for n in names[1:]]))
                    self.assertIn("SKIPPED  " + names[0], out)
                else:
                    stopped(code, out)
                    self.assertRegex(out, "(?i)not apply: ")
                    self.assertEqual(said, [])
        with self.subTest("no source file"):
            os.unlink(source)
            code, out, said = run("good")
            write(source, text)
            stopped(code, out)
            self.assertIn("missing file in copy: " + bugs[0][1][0][0], out)
        with self.subTest("no Bazel"):
            code, out, _ = run("good", BAZEL="/nonexistent/bazel")
            stopped(code, out)
            self.assertIn("cannot run /nonexistent/bazel", out)
        for needed in () if crate == "testkit" else ("MODULE.bazel", *links):   # testkit's script brings its own
            with self.subTest(missing=needed):
                os.rename(os.path.join(module, needed), os.path.join(self.work, "away"))
                code, out, _ = run("good")
                os.rename(os.path.join(self.work, "away"), os.path.join(module, needed))
                stopped(code, out)
                self.assertEqual(self.builds(), [])

        with self.subTest("a source changes during the run"):
            new = os.path.join(self.tree, crate, "src/new.rt")
            code, out, said = run("good", EDIT=new)
            os.unlink(new)
            stopped(code, out)
            self.assertIn("a source changed during this run", out)
            self.assertEqual(said, [])
        with self.subTest("somebody's folder stands where the copy goes"):
            self.assertFalse(os.path.lexists(os.path.join(module, crate)), "a run before left its copy")
            for name in ("BUILD.bazel", "keep"):
                write(os.path.join(module, crate, name), "mine\n")
            code, out, _ = run("good")
            stopped(code, out)
            self.assertEqual((sorted(os.listdir(os.path.join(module, crate))), self.builds()), (["BUILD.bazel", "keep"], []))
            for name in ("BUILD.bazel", "keep"):
                self.assertEqual(read(os.path.join(module, crate, name)), "mine\n")

    # Two runs meet just before they make the copy
    TOGETHER = """
import os, runpy, sys, time
place, me, other = sys.argv[1:4]
del sys.argv[:4]
make = os.mkdir
def mkdir(path, *a, **k):
    if os.path.realpath(str(path)) == place and not os.path.exists(me):
        open(me, "w").close()
        end = time.monotonic() + 20
        while not os.path.exists(other) and time.monotonic() < end:
            time.sleep(0.01)
    return make(path, *a, **k)
os.mkdir = mkdir
runpy.run_path(sys.argv[0], run_name="__main__")
"""

    def test_planted_bugs_own_copy(self):
        script, module, _, given = self.setup_planted("mail", ("core",))
        place, a, b = os.path.join(module, "mail"), os.path.join(self.work, "a"), os.path.join(self.work, "b")
        self.mode("hold")
        runs = [subprocess.Popen(["python3", "-B", "-c", self.TOGETHER, place, *marks, script], cwd=self.work, env=self.environment(**given),
                                 stdout=subprocess.PIPE, stderr=subprocess.STDOUT, text=True) for marks in ((a, b), (b, a))]
        end = time.monotonic() + 20
        while not (os.path.exists(a) and os.path.exists(b)) and time.monotonic() < end:
            time.sleep(0.02)
        write(os.path.join(self.bin, "go"), "")
        said = [run.communicate(timeout=60)[0] for run in runs]
        self.assertTrue(os.path.exists(a) and os.path.exists(b), "the runs did not meet")
        self.assertEqual(sorted(run.returncode for run in runs), [0, 2], said)
        self.assertFalse(os.path.lexists(place))

        self.copy_crate("authz")
        for mode, kept in (("swap", "src/lib.rt"), ("swap_second", "src/lib.rt"), ("swap_src", "src/lib.rt"), ("in_place", None)):
            with self.subTest(mode=mode):
                other = self.make_module("module-" + mode)
                self.mode(mode)
                code, out = self.run_("python3", "-B", os.path.join(self.tree, "authz/scripts/mutate.py"), MOD=other)
                self.assertEqual(code, 2, out[-500:])
                self.assertRegex(out, "is no longer the (folder|copy) that this run made")
                self.assertNotRegex(out, "(?m)^(REFUSED|ACCEPTED) ")
                if kept:
                    self.assertEqual(read(os.path.join(other, "authz", kept)), "mine\n")

        with self.subTest("a dependency of another checkout"):
            other = os.path.join(self.work, "other-core")
            shutil.copytree(os.path.join(self.tree, "core"), other)
            write(os.path.join(other, "src/lib.rt"), read(os.path.join(other, "src/lib.rt")) + "\n")
            os.unlink(os.path.join(module, "core"))
            os.symlink(other, os.path.join(module, "core"))
            self.mode("good")
            code, out = self.run_("python3", "-B", script, **given)
            self.assertEqual((code, self.builds()), (2, []), out[-500:])
            self.assertIn("is not that of the checkout", out)

    def refusal(self, call, *arguments):
        """What refusal.CALL gives for the arguments, or the exit status."""
        code, out = self.run_("python3", "-B", "-c", "import json, sys\nsys.path.insert(0, sys.argv[1])\nimport refusal\na, k = json.loads(sys.argv[3])\n"
                              "print('RESULT', json.dumps(getattr(refusal, sys.argv[2])(*a, **k)))", os.path.join(self.tree, "tools/evidence"), call, json.dumps(arguments))
        self.assertNotIn("Traceback", out)
        return json.loads(out.rpartition("RESULT ")[2]) if code == 0 else code

    def test_refusal(self):
        step = "ERROR: /m/crypto/BUILD.bazel:1:1: Checking the theorem of //crypto:c failed: (Exit 1): rattle failed\n"
        goal = step + "error: `f` has goals that its tactic doesn't prove\n    goal returns, line 1 : x\nfound 1 error\n"
        def at(file, message="`grind` found no proof", below=""):
            return step + f"error: {message}\n  --> crypto/{file}:7:3\n   |\n 7 |   p = grind (a)\n   |   ^\n{below}found 1 error\n"
        source, spec, other = "crypto/src/lib.rt", "crypto/specs/S.antt", "crypto/specs/T.antt"
        in_proofs, in_spec, in_other, in_third = (
            "crypto/%s: p = grind (a)" % x for x in ("proofs/A.antt", "specs/S.antt", "specs/T.antt", "specs/U.antt"))
        cases = (
            ("built", 0, "Target //crypto:c up-to-date:\n", source, []),
            ("built, whatever is printed", 0, goal, source, []),
            ("an open goal", 1, goal, source, ["f"]),
            ("two open goals", 1, goal.replace("found 1 error\n", "") + goal.removeprefix(step).replace("`f`", "`g`").replace("1 error", "2 errors"), source, ["f", "g"]),
            ("a long report", 1, step + "".join(goal.removeprefix(step).replace("`f`", f"`f{i}`").replace("found 1 error\n", "") for i in range(60)) + "found 60 errors\n", source, [f"f{i}" for i in range(60)]),
            ("in the contracts step", 1, goal.replace("theorem", "contracts"), source, ["f"]),
            ("in colour", 1, "\x1b[31m\x1b[1mERROR: \x1b[0m" + goal.removeprefix("ERROR: "), source, ["f"]),
            ("a refused proof", 1, at("proofs/A.antt"), source, [in_proofs]),
            ("in a spec that the bug left alone", 1, at("specs/S.antt"), source, [in_spec]),
            ("in the spec that it changed", 1, at("specs/S.antt"), spec, 2),
            ("the same, written another way", 1, at("specs/S.antt"), "crypto/src/../specs/S.antt", 2),
            ("in a spec, and the change is not known", 1, at("specs/S.antt"), None, 2),
            ("the same, an empty list", 1, at("specs/S.antt"), [], 2),
            ("an open goal, and the change is not known", 1, goal, [], ["f"]),
            ("one of two changed files, first", 1, at("specs/S.antt"), [spec, source], 2),
            ("one of two changed files, last", 1, at("specs/S.antt"), [source, spec], 2),
            ("two changed specs", 1, at("specs/T.antt"), [spec, other], 2),
            ("two changed specs, and a third refused", 1, at("specs/U.antt"), [spec, other], [in_third]),
            ("two changed sources", 1, at("specs/S.antt"), [source, "crypto/src/a.rt"], [in_spec]),
            ("a spec beside the changed one", 1, at("specs/T.antt"), [spec, source], [in_other]),
            ("a proof, with a changed spec", 1, at("proofs/A.antt"), [spec, source], [in_proofs]),
            ("cut short", 1, goal.replace("found 1 error\n", ""), source, 2),
            ("a proof file that cannot be read, beside a goal", 1, at("proofs/A.antt", "expected `=`, found `in`") + goal, source, 2),
            ("a tactic that stopped", 1, at("proofs/A.antt", below="      `grind` stopped at its own limit of 4000000 steps, so the goal may hold\n"), source, 2),
            ("an error in src", 1, at("src/lib.rt"), source, 2),
            ("Bazel ended with another status than 1", 3, goal, source, 2),
            ("Bazel was killed", 37, goal, source, 2),
            ("a signal", -9, goal, source, 2),
            ("another step", 1, goal.replace("theorem", "interface"), source, 2),
            ("another target", 1, goal.replace("//crypto:c", "//json:c"), source, 2),
            ("the target's tests", 1, goal.replace("//crypto:c", "//crypto:c.tests"), source, 2),
        )
        for name, status, output, edited, wanted in cases:
            with self.subTest(name):
                self.assertEqual(self.refusal("proof_refused", [status, output, "//crypto:c"], {"edited": edited}), wanted)
        with self.subTest("one of two targets"):
            self.assertEqual(self.refusal("proof_refused", [1, goal, "//json:c", "//crypto:c"], {"edited": source}), ["f"])
        with self.subTest("two claims that do not match: they are the crate's own only as far as its files are read"):
            module = os.path.join(self.work, "claims")
            write(os.path.join(module, "crypto/BUILD.bazel"), 'rattle_library(name = "c")\n')
            write(os.path.join(module, "crypto/proofs/A.antt"), "data Mine : Type 0 where\ndata Yours : Type 0 where\n")
            output = at("proofs/A.antt", "expected type `Mine`, but this has type `Yours`")
            self.assertEqual(self.refusal("proof_refused", [1, output, "//crypto:c"], {"edited": source, "module": module}), [in_proofs])
            write(os.path.join(module, "json/BUILD.bazel"), 'rattle_library(name = "c")\n')
            self.assertEqual(self.refusal("proof_refused", [1, output, "//json:c", "//crypto:c"], {"edited": source, "module": module}), [in_proofs])
            self.assertEqual(self.refusal("proof_refused", [1, output, "//crypto:c"], {"edited": source}), 2)

    def test_no_old_result(self):
        old, link = os.path.join(self.work, "old.json"), os.path.join(self.work, "link.json")
        write(old, "[]")
        self.assertIsNone(self.refusal("no_old_result", [old], {}))
        self.assertFalse(os.path.exists(old))
        self.assertIsNone(self.refusal("no_old_result", [old], {}))
        write(old, "[]")
        os.symlink(old, link)
        self.assertIsNone(self.refusal("no_old_result", [link], {}))
        self.assertTrue(os.path.islink(link))
        self.assertEqual(read(old), "")
        self.assertIsNone(self.refusal("no_old_result", [os.devnull], {}))
        self.assertTrue(os.path.exists(os.devnull))
        if os.geteuid():   # root can remove it
            folder = os.path.join(self.work, "closed")
            write(os.path.join(folder, "old.json"), "[]")
            os.chmod(folder, 0o555)
            self.addCleanup(os.chmod, folder, 0o755)
            self.assertEqual(self.refusal("no_old_result", [os.path.join(folder, "old.json")], {}), 2)

    def test_testkit_module(self):
        script, module, _, given = self.setup_planted("testkit", ("db",))
        self.mode("good")
        write(os.path.join(given["LANE"], "MODULE.bazel"), "# lane\n")
        os.unlink(os.path.join(module, "MODULE.bazel"))
        self.assertEqual(self.run_("python3", "-B", script, **given)[0], 0)
        self.assertEqual(read(os.path.join(module, "MODULE.bazel")), "# lane\n")
        self.mode("good")
        write(os.path.join(module, "MODULE.bazel"), "# mine\n")
        code, out = self.run_("python3", "-B", script, **given)
        self.assertEqual((code, self.builds()), (2, []), out[-500:])
        self.assertIn("this script does not replace it", out)
        self.assertEqual(read(os.path.join(module, "MODULE.bazel")), "# mine\n")
        write(os.path.join(module, "MODULE.bazel"), "# lane\n")
        link = os.path.join(module, "db/schema")
        os.path.lexists(link) and os.unlink(link)
        os.makedirs(os.path.dirname(link), exist_ok=True)
        os.symlink(self.bin, link)
        code, out = self.run_("python3", "-B", script, **given)
        self.assertEqual((code, self.builds()), (2, []), out[-500:])
        self.assertIn("is not a link to", out)
        self.assertEqual(os.readlink(link), self.bin)
        self.assertFalse(os.path.lexists(os.path.join(module, "testkit")))

    def test_testkit_no_mutants(self):
        script, _, _, given = self.setup_planted("testkit", ("db",))
        text = re.sub(r"MUTANTS = \[.*?\n\]\n", "MUTANTS = []\n", read(script), count=1, flags=re.S)
        self.assertIn("MUTANTS = []\n", text)
        write(script, text)
        self.mode("good")
        code, out = self.run_("python3", "-B", script, **given)
        self.assertEqual((code, self.builds()), (2, []), out[-500:])
        self.assertIn("no planted bug", out)

    def test_contract_mutants(self):
        self.copy_crate("money")
        module = self.make_module("contracts")
        script, crate = os.path.join(self.tree, "tools/contracts/mutate.py"), os.path.join(self.tree, "money")
        run = [script, crate, "--module", module, "--subdir", "money", "--target", "//money:cascabel_money", "--fn", "round_div", "--max", "2"]
        log, report = os.path.join(self.work, "mutants.jsonl"), os.path.join(self.work, "mutants.md")
        self.mode("good")
        code, out = self.run_("python3", "-B", *run, "--log", log, "--report", report)
        self.assertEqual(code, 0, out[-800:])
        self.assertIn("| 2 | 2 | 0 |", read(report))
        self.assertFalse(os.path.lexists(os.path.join(module, "money")))
        self.assertEqual(self.run_("python3", "-B", script, crate, "--from-log", log)[0], 0)
        source = os.path.join(crate, "src/lib.rt")
        text = read(source)
        write(source, text + "\n")
        self.assertEqual(self.run_("python3", "-B", script, crate, "--from-log", log)[0], 2)
        write(source, text)
        for mode, why in (("noquery", "Bazel ended with 1"), ("emptyquery", "has no theorem of its own"), ("wrong_owner", "does not read money/src/lib.rt")):
            with self.subTest(mode=mode):
                self.mode(mode)
                code, out = self.run_("python3", "-B", *run)
                self.assertEqual(code, 2, out[-500:])
                self.assertIn(why, out)
                self.assertFalse(os.path.lexists(os.path.join(module, "money")))


if __name__ == "__main__":
    unittest.main()
