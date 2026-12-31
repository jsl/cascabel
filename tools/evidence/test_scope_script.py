"""What scope/check-with-rattle.sh takes for a pass: the runs that it must refuse, and those that it must not.

    python3 -B -m unittest discover -s tools/evidence -p test_scope_script.py

Runs the real script in a small checkout under $TMPDIR, with stand-ins for Rattle and cc. The stand-in's self-check passes
on a scope/src that is as it was, and else fails the checks that the planted bug names. Most tests plant two bugs. Nothing is compiled or proved here.
"""
import json
import os
from pathlib import Path
import shutil
import subprocess
import tempfile
import unittest

ROOT = Path(__file__).resolve().parents[2]
LAST = "within_view_escapes.rs refused as expected\n"

# $PRISTINE is a copy of the checkout as it was. The commands in $DURING run once, after the first call whose arguments
# contain $AT. $LAZY: a backend on which no planted bug is noticed. $OTHER_ERROR: what is wrong with each demo instead.
# $BUG: Python that changes the lines or the exit code of the self-check of a planted bug. $ACCEPT: the demos compile.
# $NOT_RUN: a backend of which the unchanged self-check says nothing.
RATTLE = r'''#!/bin/bash
echo "$*" >> "$WORK/calls"
case " $* " in
    *" link "*|*" interface "*"-name cascabel_scope "*|*" bodies "*"-name demo "*|*"${AT:-link}"*) exec python3 "$WORK/answer.py" "$@";;
esac
while [ "$1" != --output ]; do shift; done
: > "$2"
'''
ANSWER = r'''
import json, os, re, subprocess, sys
args, pristine, work = sys.argv[1:], os.environ["PRISTINE"], os.environ["WORK"]
verb, source = args[0], args[-1]
out = args[args.index("--output") + 1]
name = args[args.index("--crate-name") + 1]
code = 0
open(out, "w").close()
if verb == "interface" and name == "cascabel_scope":
    copy = os.path.dirname(source)
    same = subprocess.run(["diff", "-r", copy, pristine + "/scope/src"], stdout=subprocess.DEVNULL).returncode == 0
    code = 1 if not same and os.environ.get("UNBUILT") else 0
    open(work + "/bug", "w").write("" if same else re.search(r"/planted(\d+)/", copy).group(1))
elif verb == "bodies" and name == "demo":
    text = open(os.path.join(pristine, "scope/broken", os.path.basename(source))).read()
    print("error: " + (os.environ.get("OTHER_ERROR") or re.search("(?m)^// expect: (.*)", text).group(1)))
    code = 0 if os.environ.get("ACCEPT") else 1
elif verb == "link":
    lines = ["5 checks, 0 failed"]
    end = 0
    if name == "tenant_jobs":
        lines = open(pristine + "/scope/usage/tenant_jobs.expected").read().splitlines()
        exec(os.environ.get("CHECK", ""))
    elif name == "scoped_check":
        bug = open(work + "/bug").read()
        backends = ["memory", "sqlite"] + ["postgres"] * ("CASCABEL_PG_HOST" in os.environ)
        if bug:
            fails = json.load(open(pristine + "/scope/planted-selfcheck.json"))[int(bug)].get("fails", ["part: a check"])
            lines = ["FAIL [%s %s] %s" % (w.split(": ", 1)[0], b, w.split(": ", 1)[1])
                     for b in backends if b != os.environ.get("LAZY") for w in fails]
            lines.append("scoped transactions (all): FAILED %d" % len(lines))
            end = 1
            exec(os.environ.get("BUG", ""))
        else:
            lines = ["scoped transactions on %s: 5 checks, 0 failed" % b for b in backends if b != os.environ.get("NOT_RUN")]
        if not bug:
            exec(os.environ.get("CHECK", ""))
    else:
        exec(os.environ.get("CHECK", ""))
    os.chmod(out, 0o755)
    open(out, "w").write("#!/bin/sh\ncat <<'END'\n%s\nEND\nexit %d\n" % ("\n".join(lines), end))
if os.environ.get("AT") and os.environ["AT"] in " ".join(args) and not os.path.exists(work + "/once"):
    open(work + "/once", "w").close()
    subprocess.run(["bash", "-ec", os.environ["DURING"]], cwd=os.environ["CHECKOUT"], check=True)
sys.exit(code)
'''
CC = '''#!/bin/bash
while [ "$1" != -o ]; do shift; done
: > "$2"
'''


class ScopeScript(unittest.TestCase):
    def setUp(self):
        in_tmp = os.path.realpath(tempfile.gettempdir()).startswith("/tmp")   # where the script refuses to work
        # With the dot, sources.py does not look into it when a real run of the script goes on in this checkout.
        temporary = tempfile.TemporaryDirectory(prefix=".scope-script.", dir=ROOT if in_tmp else None)
        self.addCleanup(temporary.cleanup)
        self.work = Path(temporary.name).resolve()
        if str(self.work).startswith("/tmp/"):
            self.skipTest("the script refuses to work in /tmp")
        self.tree = self.work / "tree"
        shutil.copytree(ROOT / "scope", self.tree / "scope")
        (self.tree / "tools/evidence").mkdir(parents=True)
        shutil.copy(ROOT / "tools/evidence/sources.py", self.tree / "tools/evidence")
        (self.tree / "core/src").mkdir(parents=True)
        (self.tree / "core/src/lib.rt").write_text("core\n")
        (self.tree / "README.md").write_text("text\n")
        self.list = self.tree / "scope/planted-selfcheck.json"
        self.whole = json.loads(self.list.read_text())
        self.bugs = [bug for bug in self.whole if "fails" not in bug][:1] + [bug for bug in self.whole if "fails" in bug][:1]
        self.list.write_text(json.dumps(self.bugs))
        shutil.copytree(self.tree, self.work / "pristine")
        (self.work / "bin").mkdir()
        for name, text in (("rattle", RATTLE), ("cc", CC), ("../answer.py", ANSWER)):
            (self.work / "bin" / name).write_text(text)
            (self.work / "bin" / name).chmod(0o755)
        self.demo = self.tree / "scope/broken/forge_tenant_key.rs"
        self.out = self.work / "out"
        # Nothing of the caller's reaches the script: no server, no other compiler.
        self.env = {k: v for k, v in os.environ.items() if not k.startswith(("CASCABEL_", "RATTLE", "PLANTED", "LIBSQLITE3"))}
        self.env.update(RATTLE=str(self.work / "bin/rattle"), RATTLE_CHECKOUT=str(self.work / "no-rattle"),
                        PATH=f"{self.work / 'bin'}{os.pathsep}{os.environ['PATH']}", OUT=str(self.out),
                        PRISTINE=str(self.work / "pristine"), WORK=str(self.work), CHECKOUT=str(self.tree))

    def run_script(self, script=None, cwd=None, **env):
        (self.work / "once").unlink(missing_ok=True)
        return subprocess.run([str(script or self.tree / "scope/check-with-rattle.sh")], cwd=cwd or self.tree, text=True,
                              env=dict(self.env, **env), stdout=subprocess.PIPE, stderr=subprocess.STDOUT)

    def passes(self, ran, planted=False):
        total = f"planted bugs: {len(self.bugs)} of {len(self.bugs)} refused on each of: memory sqlite\n"
        self.assertEqual(ran.returncode, 0, ran.stdout)
        self.assertTrue(ran.stdout.endswith(total if planted else LAST), ran.stdout)
        self.assertNotIn("FAIL", ran.stdout)

    def refuses(self, ran, why, code=1):
        self.assertEqual(ran.returncode, code, ran.stdout)
        self.assertIn(why, ran.stdout)
        self.assertNotRegex(ran.stdout, r"(?m)^planted bugs: ")

    # What must pass

    def test_healthy_runs(self):
        self.bugs = self.whole
        for tree in (self.tree, self.work / "pristine"):
            shutil.copy(ROOT / "scope/planted-selfcheck.json", tree / "scope")
        self.passes(self.run_script())
        self.passes(self.run_script(PLANTED="1"), planted=True)   # right after the first, in the same OUT
        self.assertEqual(list((self.out / "scoped").iterdir()), [])

    def test_healthy_from_another_folder_and_through_a_link(self):
        link = self.work / "link"
        link.symlink_to(self.tree)
        self.passes(self.run_script(cwd=self.work, PLANTED="1"), planted=True)
        self.passes(self.run_script(link / "scope/check-with-rattle.sh", cwd=self.work, PLANTED="1"), planted=True)
        self.passes(self.run_script("scope/check-with-rattle.sh", cwd=link, PLANTED="1", OUT=str(link / "o")), planted=True)

    def test_healthy_with_out_in_the_checkout(self):
        """The planted copies of the run, and those of a run beside it, are sources in the checkout, but not of it."""
        for out in ("build", "mine", "scope/mine"):
            with self.subTest(out):
                beside = f"mkdir -p {out}/scoped/run.other && echo x > {out}/scoped/run.other/lib.rs"
                self.passes(self.run_script(OUT=out, PLANTED="1", AT="--crate-name demo", DURING=beside), planted=True)

    def test_healthy_when_a_file_changes_that_the_run_does_not_read(self):
        self.passes(self.run_script(AT="--crate-name demo", DURING="echo x >> README.md; echo '[]' > scope/planted-selfcheck.json"))

    def test_no_list_is_needed_when_none_is_asked_for(self):
        self.list.unlink()
        self.passes(self.run_script())

    # A list of planted bugs that has none

    def test_planted_without_a_bug(self):
        for text in ("[]", "{}", '""'):
            with self.subTest(text):
                self.list.write_text(text)
                self.refuses(self.run_script(PLANTED="1"), "FAIL: PLANTED=1, but there is no planted bug in ")
        self.list.unlink()
        self.refuses(self.run_script(PLANTED="1"), "planted-selfcheck.json: No such file")
        self.assertFalse((self.work / "calls").exists(), "something was built")

    def test_a_bug_must_be_refused_on_each_backend(self):
        self.refuses(self.run_script(PLANTED="1", LAZY="sqlite"), "FAIL: planted bug survived the self-check on sqlite: ")

    def test_the_postgresql_part(self):
        pg = dict(CASCABEL_PG_HOST="127.0.0.1", CASCABEL_PG_DATABASE="cascabel_disposable")
        ran = self.run_script(PLANTED="1", **pg)
        self.assertEqual(ran.returncode, 0, ran.stdout)
        self.assertTrue(ran.stdout.endswith("planted bugs: 2 of 2 refused on each of: memory sqlite postgres\n"), ran.stdout)
        self.refuses(self.run_script(NOT_RUN="postgres", **pg), "FAIL: scoped_check reports no passed checks on postgres")
        self.refuses(self.run_script(PLANTED="1", LAZY="postgres", **pg), "FAIL: planted bug survived the self-check on postgres: ")
        self.refuses(self.run_script(**dict(pg, CASCABEL_PG_DATABASE="another")), "refusing this server", code=2)

    def test_what_does_not_count_as_a_caught_bug(self):
        for bug, why in (
            ("end = 134", "did not run to its end (exit 134)"),
            ("lines.pop()", "did not run to its end (exit 1)"),
            ("end = 0", "survived the self-check: "),
            ("lines[0] = lines[0].replace(': ', ': another ')", "on sqlite other checks fail than on memory: "),
            ("lines = [x.replace(fails[-1].split(': ')[1], 'another') for x in lines] if bug == '1' else lines",
             "this check passes with the planted bug "),
        ):
            with self.subTest(bug):
                self.refuses(self.run_script(PLANTED="1", BUG=bug), why)
        self.list.write_text(json.dumps([dict(self.bugs[0], old="not in the source")]))
        self.refuses(self.run_script(PLANTED="1"), "planted bug does not apply exactly once: ")

    # A demo that does not say what the error must be

    def test_a_demo_without_its_expected_text(self):
        text = self.demo.read_text()
        line, = (x for x in text.splitlines(True) if x.startswith("// expect: "))
        for now in ("", "// expect:\n", "// expect: \t \n", "// expect:\n" + line):
            with self.subTest(now):
                self.demo.write_text(text.replace(line, now))
                self.refuses(self.run_script(), "forge_tenant_key.rs has no text after // expect:")

    def test_a_demo_refused_for_another_reason(self):
        self.refuses(self.run_script(OTHER_ERROR="mismatched types"), "forge_tenant_key.rs: expected 1 error(s) with: has no visible field")

    def test_a_demo_with_a_second_error_or_none(self):
        text = "has no visible field `account`"
        self.refuses(self.run_script(OTHER_ERROR=text + "\nerror: another"), "forge_tenant_key.rs: expected 1 error(s) with: ")
        self.refuses(self.run_script(ACCEPT="1"), "FAIL: Rattle accepted ")

    def test_a_self_check_that_fails(self):
        for check in ("if name == 'conformance_check': end = 1", "if name == 'tenant_jobs': end = 1", "if name == 'scoped_check': end = 1",
                      "if name == 'scoped_check': lines[0] = lines[0].replace('5', '0')",
                      "if name == 'scoped_check': lines[0] = lines[0].replace(', 0', ', 1')"):
            with self.subTest(check):
                ran = self.run_script(CHECK=check)
                self.assertEqual(ran.returncode, 1, ran.stdout)
                self.assertNotIn("refused as expected", ran.stdout)

    def test_a_planted_bug_that_does_not_compile(self):
        ran = self.run_script(PLANTED="1", UNBUILT="1")
        self.assertEqual(ran.returncode, 1, ran.stdout)
        self.assertNotIn("planted bug", ran.stdout)

    def test_no_demos(self):
        for demo in (self.tree / "scope/broken").iterdir():
            demo.unlink()
        self.refuses(self.run_script(), "broken/*.rs", code=2)

    # What the plain run needs

    def test_a_backend_that_did_not_run_and_another_output(self):
        self.refuses(self.run_script(NOT_RUN="sqlite"), "FAIL: scoped_check reports no passed checks on sqlite")
        with open(self.tree / "scope/usage/tenant_jobs.expected", "a") as f:
            f.write("another\n")
        self.refuses(self.run_script(), "FAIL: tenant_jobs output differs from ")

    # A file that changes during the run

    def test_a_source_beside_the_scripts_own_folder_changes(self):
        ran = self.run_script(OUT="scope", AT="--crate-name demo", DURING="echo // >> scope/src/scoped.rs")
        self.refuses(ran, "FAIL: a file that this check is of changed during the run")

    def test_a_file_changes_during_the_run(self):
        last = f"planted{len(self.bugs) - 1}/scoped_check"   # the last call of a run with PLANTED=1
        for at, during, named in (
            ("--crate-name core", "echo // >> core/src/lib.rt", "core/src/lib.rt"),
            ("--crate-name conformance_check", "echo // >> scope/src/scoped.rs", "scope/src/scoped.rs"),
            ("--crate-name conformance_check", "echo // >> scope/tests/scoped.rs", "scope/tests/scoped.rs"),
            ("--crate-name conformance_check", "rm scope/broken/forge_tenant_key.rs", "scope/broken/forge_tenant_key.rs"),
            ("broken/within_view_escapes.rs", "echo // > scope/broken/a_new_one.rs", "scope/broken/a_new_one.rs"),
            ("broken/within_view_escapes.rs", "echo x >> scope/usage/tenant_jobs.expected", "usage/tenant_jobs.expected"),
            ("broken/within_view_escapes.rs", "sed -i 's/^# scope/# Scope/' scope/check-with-rattle.sh", "check-with-rattle.sh"),
            ("broken/within_view_escapes.rs", "echo '#' >> tools/evidence/sources.py", "tools/evidence/sources.py"),
            (last, "echo // >> scope/src/scoped.rs", "scope/src/scoped.rs"),
            (last, "echo >> scope/planted-selfcheck.json", "planted-selfcheck.json"),
        ):
            with self.subTest(during):
                shutil.rmtree(self.tree)
                shutil.copytree(self.work / "pristine", self.tree)
                ran = self.run_script(AT=at, DURING=during, **({"PLANTED": "1"} if at == last else {}))
                self.assertTrue((self.work / "once").exists(), "nothing was changed")
                self.refuses(ran, "FAIL: a file that this check is of changed during the run")
                self.assertIn(named, ran.stdout.split(LAST)[1])
        # The changed text itself is no worse than the first one.
        self.list.write_text(json.dumps(self.bugs))
        self.passes(self.run_script(PLANTED="1"), planted=True)


if __name__ == "__main__":
    unittest.main()
