"""What testkit's own scripts say about planted bugs. Bazel and Rattle are stand-ins: nothing is proved here."""
import ast
import json
import os
from pathlib import Path
import shutil
import subprocess
import tempfile
import unittest

ROOT = Path(__file__).resolve().parents[2]

# Refuses the crate when its source is not the original one, in the compiler's words. ACCEPT=1: accepts everything.
BAZEL = """#!/bin/bash
[ "$1" = build ] || exit 0
echo "$*" >> "$BUILDS"
if [ -z "$ACCEPT" ] && ! cmp -s testkit/src/lib.rt "$ORIGINAL"; then
    echo "ERROR: testkit/BUILD.bazel:7:15: Checking the theorem of ${!#} failed: (Exit 1): rattle failed"
    echo "error: \\`f\\` has goals that its tactic doesn't prove"
    echo "    goal returns, line 1 : x"
    echo "found 1 error"
    exit 1
fi
echo "Target ${!#} up-to-date:"
echo "INFO: Build completed successfully, 1 total action"
"""

# Every step succeeds, a linked program prints a passing report, a demo of broken/ gets the error it expects.
RATTLE = r"""#!/bin/bash
while [ $# -gt 0 ]; do
    case $1 in
    --output) out=$2; : > "$2"; shift 2;;
    --codegen-output|--export-output) : > "$2"; shift 2;;
    *) last=$1; shift;;
    esac
done
case $last in
demo=*) file=${last#demo=}; sed -n 's,^// expect: ,error: ,p' "${file%%,*}"; exit 1;;
testkit_*=*|board_kit=*)
    cat > "$out" <<'END'
#!/bin/bash
report='{"passed": 9, "failed": 0, "skipped": 0}'
if [ "$1" = --json ]; then echo "$report" > "$2"; else echo "$report"; fi
END
    chmod +x "$out";;
esac
"""


class PlantedBugs(unittest.TestCase):
    def setUp(self):
        temporary = tempfile.TemporaryDirectory(dir=ROOT)
        self.addCleanup(temporary.cleanup)
        self.work = Path(temporary.name)
        self.tree = self.work / "tree"
        shutil.copytree(ROOT / "testkit", self.tree / "testkit")
        shutil.copytree(ROOT / "db/schema", self.tree / "db/schema")
        shutil.copytree(ROOT / "tools/evidence", self.tree / "tools/evidence")
        shutil.copytree(ROOT / "tools/agent", self.tree / "tools/agent")
        shutil.copytree(ROOT / "tools/contracts", self.tree / "tools/contracts")
        self.script = self.tree / "testkit/scripts/mutate.py"
        for folder in ("bin", "lane"):
            (self.work / folder).mkdir()
        (self.work / "lane/MODULE.bazel").touch()
        self.program("bin/bazel", BAZEL)
        self.builds = self.work / "builds"
        # The stand-in is also first on PATH, so that no script here can start a real build.
        self.env = dict(os.environ, BAZEL=str(self.work / "bin/bazel"),
                        PATH=f"{self.work / 'bin'}{os.pathsep}{os.environ['PATH']}",
                        LANE=str(self.work / "lane"), MOD=str(self.work / "mod"), OUT=str(self.work / "out"),
                        BUILDS=str(self.builds), ORIGINAL=str(self.tree / "testkit/src/lib.rt"),
                        ACCEPT="", PROOF_LOG="", RATTLE_FLAGS="")

    def program(self, name, text):
        path = self.work / name
        path.write_text(text)
        path.chmod(0o755)

    def run_script(self, *command, **env):
        return subprocess.run([str(part) for part in command], env=dict(self.env, **env), text=True,
                              stdout=subprocess.PIPE, stderr=subprocess.STDOUT)

    def bugs(self, change=None):
        """The list MUTANTS of the copied script; CHANGE, a function, replaces it."""
        text = self.script.read_text()
        node, = (n for n in ast.parse(text).body if isinstance(n, ast.Assign) and ast.unparse(n.targets[0]) == "MUTANTS")
        bugs = ast.literal_eval(node.value)
        if change:
            lines = text.splitlines(keepends=True)
            lines[node.lineno - 1:node.end_lineno] = [f"MUTANTS = {change(bugs)!r}\n"]
            self.script.write_text("".join(lines))
        return bugs

    def mutate(self, **env):
        """The exit status, the first word of each line about a bug, and the number of builds."""
        ran = self.run_script("python3", self.script, **env)
        words = [line.split()[0] for line in ran.stdout.splitlines()
                 if line.startswith(("REFUSED", "ACCEPTED", "SKIPPED"))]
        builds = len(self.builds.read_text().splitlines()) if self.builds.exists() else 0
        return ran.returncode, words, builds

    def test_every_bug_refused(self):
        bugs = self.bugs()
        self.assertTrue(bugs)
        self.assertEqual(self.mutate(), (0, ["REFUSED"] * len(bugs), len(bugs) + 2))

    def test_an_accepted_bug_fails(self):
        bugs = self.bugs()
        self.assertEqual(self.mutate(ACCEPT="1"), (1, ["ACCEPTED"] * len(bugs), len(bugs) + 2))

    def test_an_empty_list_fails_before_any_build(self):
        self.bugs(lambda bugs: [])
        self.assertEqual(self.mutate(), (2, [], 0))

    def test_a_list_that_no_longer_applies_fails(self):
        bugs = self.bugs(lambda bugs: [(name, "gone " + old, new) for name, old, new in bugs])
        self.assertEqual(self.mutate(), (1, ["SKIPPED"] * len(bugs), 1))

    def test_one_bug_that_no_longer_applies_fails(self):
        bugs = self.bugs(lambda bugs: [(bugs[0][0], "gone " + bugs[0][1], bugs[0][2])] + bugs[1:])
        self.assertEqual(self.mutate(), (1, ["SKIPPED"] + ["REFUSED"] * (len(bugs) - 1), len(bugs) + 1))

    def old_log(self):
        """OUT/testkit/mutants.log as an earlier run, or a person, could have left it."""
        out = self.work / "out/testkit"
        out.mkdir(parents=True)
        (out / "mutants.log").write_text("REFUSED  a bug of an earlier run   f: goal returns, line 1\n")
        return out

    def test_status_does_not_count_an_old_log(self):
        ran = self.run_script("python3", self.tree / "testkit/scripts/status.py", self.old_log(), "4")
        self.assertEqual(ran.returncode, 0, ran.stdout)
        self.assertEqual(json.loads(ran.stdout)["tested"]["planted_bugs"], "none run")

    def test_the_check_does_not_publish_a_count_from_an_old_log(self):
        self.old_log()
        main = self.tree / "examples/board/src/main.rs"
        main.parent.mkdir(parents=True)
        shutil.copy(ROOT / "examples/board/src/main.rs", main)
        self.program("bin/rattle", RATTLE)
        self.program("tree/build.sh", f"#!/bin/bash\nmkdir -p \"$OUT/crates\"\necho '{self.work}/bin/rattle' > \"$OUT/rattle.path\"\n")
        ran = self.run_script("bash", self.tree / "testkit/check-with-rattle.sh")
        self.assertEqual(ran.returncode, 0, ran.stdout)
        self.assertIn("testkit check: all passed", ran.stdout)
        self.assertFalse(self.builds.exists(), "the check asked Bazel for a build")
        status = json.loads((self.tree / "testkit/status.json").read_text())
        self.assertEqual(status["tested"]["planted_bugs"], "none run")


if __name__ == "__main__":
    unittest.main()
