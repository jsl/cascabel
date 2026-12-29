"""Tests of tools/agent: parsers against real compiler, prover and Bazel output (fixtures/,
each captured from a real run; see fixtures/README.md), the crate tables against the real
build.sh, the scaffolds, the status reader, every committed sample report against the JSON
Schema, and `check --fast` on real crates of this checkout.

    python3 -m unittest discover -s tools/agent/tests -v

Builds go to $CASCABEL_AGENT_OUT (default ROOT/build/agent, git-ignored), temporary files
to tools/agent/.tmp; never /tmp. AGENTKIT_E2E=1 adds the slow end-to-end test: `new crate`
in a scratch Bazel module, then the full check with the verified build and planted bugs.
"""

from __future__ import annotations

import json
import os
import shutil
import subprocess
import sys
import tempfile
import unittest

HERE = os.path.dirname(os.path.abspath(__file__))
AGENT = os.path.dirname(HERE)
ROOT = os.path.dirname(os.path.dirname(AGENT))
sys.path.insert(0, AGENT)

from agentkit import buildtable as bt  # noqa: E402
from agentkit import check as ak_check  # noqa: E402
from agentkit import hostpaths as hp
from agentkit import diag, new, status  # noqa: E402
from agentkit import rattlebuild as rb  # noqa: E402
from agentkit import schema as js  # noqa: E402
from agentkit.check import demo_counts, demo_header, render_md  # noqa: E402

FIX = os.path.join(HERE, "fixtures")
TMP = os.environ.get("AGENTKIT_TMP") or os.path.join(AGENT, ".tmp")
CHECKOUT = hp.checkout()
SCRATCH_ROOT = hp.scratch("agent", "tests")


def fx(name: str) -> str:
    with open(os.path.join(FIX, name), encoding="utf-8") as fh:
        return fh.read()


class CompilerDiagnostics(unittest.TestCase):
    def test_theorem_goal_with_counterexample(self):
        ds = diag.parse_rattle(fx("bazel-theorem-returns.log"), "/workspace/scratch/lanes/lib-agentkit/mod")
        self.assertEqual(len(ds), 1)
        d = ds[0]
        self.assertEqual((d["kind"], d["step"], d["target"], d["function"]), ("open-goals", "theorem", "//ws:cascabel_ws", "close_code_ok"))
        self.assertEqual((d["file"], d["line"], d["column"]), ("ws/src/lib.rt", 486, 1))
        self.assertEqual([(g["name"], g["line"]) for g in d["goals"]], [("returns", 489)])
        self.assertTrue(d["goals"][0]["counterexample"])
        self.assertIn("specs.close_code_ok", d["goals"][0]["statement"])
        self.assertIn("change the statement", d["goals"][0]["advice"])

    def test_loop_invariant_goal_without_counterexample(self):
        d = diag.parse_rattle(fx("bazel-theorem-overflow.log"))[0]
        self.assertEqual(d["function"], "unmask")
        self.assertEqual([g["name"] for g in d["goals"]], ["loop-b-preserved"])
        self.assertFalse(d["goals"][0]["counterexample"])

    def test_contracts_step_unknown_spec_name(self):
        d = diag.parse_rattle(fx("bazel-contracts-unknown-name.log"))[0]
        self.assertEqual((d["kind"], d["step"], d["file"], d["line"], d["column"]), ("contract-name", "contracts", "ws/src/lib.rt", 157, 24))
        self.assertEqual(d["hint"], "did you mean `b64_char`?")

    def test_theorem_step_antt_name_in_proofs(self):
        d = diag.parse_rattle(fx("bazel-antt-unknown-name.log"))[0]
        self.assertEqual((d["kind"], d["file"], d["line"]), ("unresolved-name", "ws/proofs/Lib.antt", 19))
        self.assertEqual(d["hint"], "did you mean `base64-length`?")

    def test_linearity_with_note(self):
        d = diag.parse_rattle(fx("build-linearity.txt"), "/workspace/scratch/lanes/lib-agentkit")[0]
        self.assertEqual((d["kind"], d["file"], d["line"], d["column"]), ("linearity", "probe/a/src/lib.rt", 5, 16))
        self.assertEqual(d["hint"], "the value is at probe/a/src/lib.rt:4:9")

    def test_private_field_type_mismatch_unresolved_layout(self):
        self.assertEqual(diag.parse_rattle(fx("build-private-field.txt"))[0]["kind"], "private-field")
        kinds = [d["kind"] for d in diag.parse_rattle(fx("bodies-types.txt"))]
        self.assertEqual(kinds, ["type-mismatch", "unresolved-name"])
        self.assertEqual(diag.parse_rattle(fx("interface-layout.txt"))[0]["kind"], "contract-layout")

    def test_dev_trial_two_functions(self):
        ds = diag.parse_rattle(fx("dev-two-functions.log"))
        self.assertEqual([d["function"] for d in ds], ["unmask", "close_code_ok"])
        self.assertTrue(all(d["step"] is None for d in ds))

    def test_unknown_message_is_kept(self):
        ds = diag.parse_rattle("error: something new\n --> a.rt:1:2\n\nfound 1 error\n")
        self.assertEqual((ds[0]["kind"], ds[0]["message"], ds[0]["line"]), ("error", "something new", 1))


class AnttDiagnostics(unittest.TestCase):
    def test_check_output(self):
        ds = diag.parse_antt(fx("antt-check.txt"))
        self.assertEqual([(d["code"], d["file"], d["line"], d["column"], d["declaration"]) for d in ds],
                         [("TypeMismatch", "src/Probe.antt", 9, 7, "two"), ("Scope", "src/Probe.antt", 12, 9, "three")])
        self.assertIn("does not unfold here", ds[0]["hint"])
        self.assertTrue(ds[0]["notes"])
        self.assertEqual(diag.antt_summary(fx("antt-check.txt")), {"admitted": 1, "rejected": 2, "with_holes": 1})


class VerifyAndSelfChecks(unittest.TestCase):
    def test_verify_table_every_verdict(self):
        rows = {r["target"]: r for r in diag.parse_verify_table(fx("verify-table.txt"))}
        self.assertEqual(rows["//ws:cascabel_ws"]["verdict"], "proved")
        self.assertEqual((rows["//json:cascabel_json"]["verdict"], rows["//json:cascabel_json"]["failed_step"]), ("fails", "theorem"))
        self.assertEqual(rows["//server:cascabel"]["failed_step"], "contracts,theorem")
        self.assertEqual(rows["//examples/board:board"]["verdict"], "not_analysed")
        r = rows["//client/runtime:client_runtime"]
        self.assertEqual(r["verdict"], "blocked")
        self.assertIn("//server:cascabel", r["blocked_by"])
        self.assertEqual(r["axioms"], [])

    def test_not_analysed_log_has_no_rattle_diagnostic(self):
        self.assertEqual(diag.parse_rattle(fx("bazel-not-analysed.log")), [])

    def test_selfcheck_counts(self):
        self.assertEqual(diag.parse_selfcheck(fx("selfcheck-ws.txt"))["checks"], 42147)
        a = diag.parse_selfcheck(fx("selfcheck-authz.txt"))
        self.assertEqual((a["checks"], a["failed"]), (274, 0))
        b = diag.parse_selfcheck(fx("selfcheck-board.txt"))
        self.assertEqual((b["checks"], b["all_passed_line"]), (None, True))
        f = diag.parse_selfcheck(fx("selfcheck-failing.txt"))
        self.assertEqual((f["checks"], f["failed"], len(f["failures"])), (42147, 5, 5))

    def test_library_passed_failed_lines(self):
        c = diag.parse_selfcheck(fx("selfcheck-crypto.txt"))   # per-group lines are not added in
        self.assertEqual((c["checks"], c["failed"]), (1983, 0))
        self.assertEqual(diag.parse_selfcheck(fx("selfcheck-ratelimit.txt"))["checks"], 972)
        self.assertEqual(diag.parse_selfcheck(fx("selfcheck-testkit.txt"))["checks"], 74)
        f = diag.parse_selfcheck("x_check: 10 passed, 2 failed\n")
        self.assertEqual((f["checks"], f["failed"]), (12, 2))


class Tables(unittest.TestCase):
    def setUp(self):
        os.makedirs(TMP, exist_ok=True)

    def test_build_sh_tables(self):
        t = bt.read_build_sh(ROOT, os.path.join(CHECKOUT, "library"))
        self.assertEqual(t.crates["cascabel_ws"].root, os.path.join(ROOT, "ws/src/lib.rt"))
        self.assertEqual(t.crates["cascabel_ws"].deps, ["core", "std"])
        self.assertEqual(t.binaries["ws_check"].deps, ["core", "std", "cascabel_ws"])
        self.assertIn("db_runtime", bt.closure(t, ["cascabel_scope"]))
        self.assertEqual([b.name for b in bt.binaries_under(t, os.path.join(ROOT, "ws"))], ["ws_check"])
        self.assertEqual(bt.default_args(t.binaries["board"], ROOT), ["--self-check"])
        self.assertFalse(bt.is_selfcheck(t.binaries["json_bench"], ROOT))

    def test_crates_txt(self):
        d = os.path.join(TMP, "cratestxt")
        shutil.rmtree(d, ignore_errors=True)
        os.makedirs(d)
        with open(os.path.join(d, "crates.txt"), "w") as fh:
            fh.write("# c\ncascabel_x x/src/lib.rt core std\nbin x_check x/tests/self_check.rs core std cascabel_x\n"
                     "x_demo x/demo/main.rs core std cascabel_x\n#! selfcheck x_demo --demo 3\n#! expect x_check x self-check:\n")
        cs, bs = bt.read_crates_txt(d, ROOT)
        self.assertEqual([c.name for c in cs], ["cascabel_x"])
        self.assertEqual([(b.name, b.args, b.expect) for b in bs],
                         [("x_check", None, ["x self-check:"]), ("x_demo", ["--demo", "3"], [])])

    def test_server_check_gets_its_argument_from_its_folder(self):
        lib = os.path.join(CHECKOUT, "library")
        b = bt.merged(ROOT, lib, os.path.join(ROOT, "server")).binaries["server_check"]
        self.assertTrue(bt.is_selfcheck(b, ROOT))
        self.assertEqual(bt.default_args(b, ROOT), ["--self-check"])
        in_root = bt.read_build_sh(ROOT, lib).binaries["server_check"]      # the repeated line says the same
        self.assertEqual((b.root, b.deps), (in_root.root, in_root.deps))

    def test_dependencies_come_first_for_every_crates_txt(self):
        lib = os.path.join(CHECKOUT, "library")
        listed = subprocess.run(["git", "-C", ROOT, "ls-files", "*crates.txt"], capture_output=True, text=True).stdout.split()
        folders = [os.path.dirname(f) for f in listed if "/templates/" not in f]
        self.assertGreater(len(folders), 30)
        moved, said = 0, {}
        for d in folders:
            t = bt.merged(ROOT, lib, os.path.join(ROOT, d))
            for n, c in t.crates.items():
                self.assertEqual(said.setdefault(n, (c.root, c.deps)), (c.root, c.deps), f"{d}: {n}")  # a repeated line says the same
                if not all(x in t.crates for x in c.deps):
                    self.assertEqual(d, "tls/client", f"{n} needs a crate in no table that check reads")   # cascabel_tls
                    continue
                order = bt.closure(t, [n])
                self.assertEqual((order[-1], len(set(order))), (n, len(order)), d)
                for i, x in enumerate(order):
                    self.assertLessEqual(set(t.crates[x].deps), set(order[:i]), f"{d}: {x}")
                moved += order != [x for x in t.crates if x in order]
        self.assertGreater(moved, 0)                                        # table order alone would not do

    def test_closure_keeps_a_good_order_and_refuses_a_cycle(self):
        def table(*lines):
            return bt.Table({n: bt.Crate(n, n, deps.split()) for n, deps in lines}, {}, "")
        self.assertEqual(bt.closure(table(("a", ""), ("c", ""), ("b", "a"), ("d", "c b"), ("e", "")), ["d"]), ["a", "c", "b", "d"])
        self.assertEqual(bt.closure(table(("d", "b c"), ("b", "a"), ("c", "a"), ("a", "")), ["d"]), ["a", "b", "c", "d"])
        with self.assertRaisesRegex(ValueError, "a -> b -> a"):
            bt.closure(table(("a", "b"), ("b", "a"), ("c", "a")), ["c"])
        self.assertEqual(bt.closure(table(("a", "b"), ("b", "a"), ("c", "")), ["c"]), ["c"])
        with self.assertRaises(KeyError):
            bt.closure(table(("a", "nope")), ["a"])


class Scaffolds(unittest.TestCase):
    def setUp(self):
        self.root = os.path.join(TMP, "root")
        shutil.rmtree(self.root, ignore_errors=True)
        os.makedirs(os.path.join(self.root, "tools"))
        open(os.path.join(self.root, "build.sh"), "w").close()

    def test_new_crate_files_and_placeholders(self):
        self.assertEqual(new.main(["crate", "gauge", "--root", self.root]), 0)
        d = os.path.join(self.root, "gauge")
        for f in ["src/lib.rt", "specs/Lib.antt", "proofs/Lib.antt", "BUILD.bazel", "tests/self_check.rs", "broken/forge_level.rs",
                  "planted.json", "crates.txt", "check-with-rattle.sh", "PROOF-STATUS.md", "USAGE.md", "status.json"]:
            p = os.path.join(d, f)
            self.assertTrue(os.path.exists(p), f)
            self.assertNotIn("{{", open(p, encoding="utf-8").read(), f)
        self.assertTrue(os.access(os.path.join(d, "check-with-rattle.sh"), os.X_OK))
        self.assertIn("crate cascabel_gauge gauge/src/lib.rt core std", open(os.path.join(d, "crates.txt")).read())
        self.assertEqual(json.load(open(os.path.join(d, "status.json")))["verdict"], "not_run")
        self.assertEqual(len(json.load(open(os.path.join(d, "planted.json")))), 3)
        lib = open(os.path.join(d, "src/lib.rt"), encoding="utf-8").read()
        for want in ("#[total]", "ensures", "ghost bounded", "pub fn code"):
            self.assertIn(want, lib)
        self.assertEqual(new.main(["crate", "gauge", "--root", self.root]), 2)   # never overwrites
        self.assertEqual(new.main(["crate", "Bad-Name", "--root", self.root]), 2)
        self.assertEqual(new.main(["crate", "core", "--root", self.root]), 2)

    def test_new_app_files(self):
        self.assertEqual(new.main(["app", "notes", "--root", self.root]), 0)
        d = os.path.join(self.root, "examples", "notes")
        main = open(os.path.join(d, "src/main.rs"), encoding="utf-8").read()
        self.assertNotIn("{{", main)
        for decl in ("fn note_def", "fn policy", "fn config_decl", "fn registrations", "fn create_proc", "fn notes_channel", "--self-check"):
            self.assertIn(decl, main)
        self.assertIn("#! selfcheck notes --self-check", open(os.path.join(d, "crates.txt")).read())


class Status(unittest.TestCase):
    def test_reads_and_reports_problems(self):
        d = os.path.join(TMP, "status")
        shutil.rmtree(d, ignore_errors=True)
        for name, text in [("good", json.dumps({"crate": "c", "proved": ["f"], "open": [], "tested": {"x": 1}, "axioms": [], "unproved_modules": []})),
                           ("partial", json.dumps({"crate": "p", "proved": []})), ("broken", "{nope")]:
            os.makedirs(os.path.join(d, name))
            open(os.path.join(d, name, "status.json"), "w").write(text)
        rows = {os.path.basename(r["dir"]): r for r in (status.read_one(os.path.join(d, n), d) for n in ("good", "partial", "broken"))}
        self.assertEqual((rows["good"]["crate"], rows["good"]["proved"], rows["good"]["problems"]), ("c", ["f"], []))
        self.assertIn("lacks open, tested, axioms, unproved_modules", rows["partial"]["problems"][0])
        self.assertIn("does not parse", rows["broken"]["problems"][0])
        self.assertIn("| `good` | c | status.json |", status.render_md(list(rows.values())))

    def test_real_checkout(self):
        rows = {r["dir"]: r for r in (status.read_one(d, ROOT) for d in status.candidate_dirs(ROOT))}
        for d in ("core", "ws", "authz", "json"):
            self.assertIn(d, rows)
        self.assertEqual(rows["ws"]["crate"], "cascabel_ws")


class Samples(unittest.TestCase):
    def test_every_sample_report_matches_the_schema(self):
        sch = json.load(open(os.path.join(AGENT, "report.schema.json")))
        samples = os.path.join(AGENT, "samples")
        n = 0
        for f in sorted(os.listdir(samples)):
            if f.endswith(".json") and not f.startswith("status"):
                rep = json.load(open(os.path.join(samples, f)))
                self.assertEqual(js.errors(rep, sch), [], f)
                self.assertTrue(render_md(rep).startswith("# check"))
                n += 1
        self.assertGreaterEqual(n, 5)

    def test_schema_checker_catches_a_bad_report(self):
        sch = json.load(open(os.path.join(AGENT, "report.schema.json")))
        self.assertTrue(js.errors({"schema": "other"}, sch))


@unittest.skipUnless(os.path.exists(os.path.join(CHECKOUT, "build", "rattle")), "no Rattle compiler")
class CheckOnRealCrates(unittest.TestCase):
    def run_check(self, *args):
        env = dict(os.environ)
        env.setdefault("CASCABEL_AGENT_OUT", os.path.join(SCRATCH_ROOT, "test-out") if os.path.isdir(SCRATCH_ROOT)
                       else os.path.join(ROOT, "build", "agent"))
        r = subprocess.run([sys.executable, os.path.join(AGENT, "check"), *args], capture_output=True, text=True, env=env, timeout=1800)
        return r.returncode, json.loads(r.stdout)

    def test_ws_fast(self):
        code, rep = self.run_check(os.path.join(ROOT, "ws"), "--fast")
        self.assertEqual(code, 0, rep["next_actions"])
        steps = {s["name"]: s for s in rep["steps"]}
        self.assertEqual(steps["build"]["status"], "passed")
        self.assertEqual(steps["selfcheck"]["results"][0]["binary"], "ws_check")
        self.assertGreater(steps["selfcheck"]["results"][0]["checks"], 40000)
        self.assertEqual(steps["verify"]["status"], "skipped")
        self.assertEqual(rep["proof"][0]["verdict"], "not_run")
        self.assertEqual(js.errors(rep, json.load(open(os.path.join(AGENT, "report.schema.json")))), [])

    def test_a_folder_with_nothing_to_build_fails_the_gate(self):
        code, rep = self.run_check(os.path.join(ROOT, "docs"), "--fast")
        self.assertEqual(code, 1)
        self.assertEqual(rep["next_actions"][0]["action"], "nothing-to-build")


class ExplicitTableAndRoot(unittest.TestCase):
    """`rattlebuild.build(..., table=...)` and `check.check(..., root=..., table=...)` use
    the caller's table and root directly without calling `buildtable.merged` or `repo_root`."""

    def test_rattlebuild_uses_explicit_table_without_calling_merged(self):
        d = os.path.join(TMP, "explicit-table-dir")
        out = os.environ.get("CASCABEL_AGENT_OUT") or os.path.join(ROOT, "build", "agent")
        os.makedirs(d, exist_ok=True)
        saved = bt.merged

        def fail_merged(*_a, **_kw):
            raise AssertionError("bt.merged must not be called when table= is passed")

        bt.merged = fail_merged
        try:
            custom = bt.Table(crates={}, binaries={}, library=os.path.join(CHECKOUT, "library"))
            res = rb.build(ROOT, d, out, CHECKOUT, table=custom)
            self.assertEqual(res["status"], "skipped")
            self.assertIs(res["table"], custom)
        finally:
            bt.merged = saved
            shutil.rmtree(d, ignore_errors=True)

    def test_check_uses_explicit_root_and_table_for_outside_dir(self):
        d = os.path.join(TMP, "outside-check-dir")
        os.makedirs(d, exist_ok=True)
        saved_merged, saved_root = bt.merged, ak_check.repo_root
        bt.merged = lambda *_a, **_kw: (_ for _ in ()).throw(AssertionError("bt.merged must not be called"))
        ak_check.repo_root = lambda *_a, **_kw: (_ for _ in ()).throw(AssertionError("repo_root must not be called"))
        old_out = os.environ.get("CASCABEL_AGENT_OUT")
        os.environ.setdefault("CASCABEL_AGENT_OUT", os.path.join(ROOT, "build", "agent"))
        try:
            custom = bt.Table(crates={}, binaries={}, library=os.path.join(CHECKOUT, "library"))
            rep = ak_check.check(d, fast=True, root=ROOT, table=custom)
            self.assertEqual(rep["root"], ROOT)
            self.assertFalse(rep["gate"]["passed"])
            self.assertEqual(rep["next_actions"][0]["action"], "nothing-to-build")
            self.assertEqual(js.errors(rep, json.load(open(os.path.join(AGENT, "report.schema.json")))), [])
        finally:
            bt.merged, ak_check.repo_root = saved_merged, saved_root
            if old_out is None:
                os.environ.pop("CASCABEL_AGENT_OUT", None)
            shutil.rmtree(d, ignore_errors=True)


class DemoHeaders(unittest.TestCase):
    """The `// expect:` header format of broken/ demos (tools/agent/README.md). Sibling lanes
    write headers against this format: these tests pin it."""

    def test_the_documented_form(self):
        h = demo_header("// Must NOT compile: why.\n// expect: has no visible field `value`\n"
                        "// expect: second text\n// errors: 1\n// deps: core std cascabel_x\nuse x;\n")
        self.assertEqual(h, {"expect": ["has no visible field `value`", "second text"], "errors": 1,
                             "deps": ["core", "std", "cascabel_x"], "problems": []})

    def test_spacing_is_free_but_text_is_verbatim(self):
        h = demo_header("//expect:a  b\t\n//\texpect:   `x` y  \n")
        self.assertEqual(h["expect"], ["a  b", "`x` y"])
        self.assertEqual(h["problems"], [])

    def test_no_header_is_not_a_problem_here_but_unchecked(self):
        h = demo_header("// Must NOT compile: why.\n// Expected: an error, see below.\nfn main() {}\n")
        self.assertEqual((h["expect"], h["problems"]), ([], []))

    def test_empty_expect_does_not_swallow_the_next_line(self):
        h = demo_header("// expect:\n// errors: 1\nfn main() {}\n")
        self.assertEqual(h["expect"], [])
        self.assertTrue(any("malformed header line '// expect:'" in p for p in h["problems"]), h["problems"])

    def test_malformed_lines_are_problems(self):
        for line in ("// EXPECT: x", "// Expect: x", "// expect : x", "// errors: one", "// errors:", "// deps:"):
            h = demo_header(f"{line}\n// expect: y\n")
            self.assertTrue(h["problems"], line)
        self.assertTrue(demo_header("// expect: a\n// errors: 1\n// errors: 2\n")["problems"])
        self.assertTrue(demo_header("// errors: 1\nfn main() {}\n")["problems"])

    def test_counts(self):
        rs = [{"status": s} for s in ("refused", "refused", "unchecked", "bad-header", "wrong-error")]
        self.assertEqual(demo_counts(rs), {"total": 5, "refused": 2, "accepted": 0, "wrong_error": 1,
                                           "unchecked": 1, "bad_header": 1, "error": 0})


@unittest.skipUnless(os.path.exists(os.path.join(CHECKOUT, "build", "rattle")), "no Rattle compiler")
class BrokenStepNeverSkipsADemo(unittest.TestCase):
    """`check --fast` on a scaffolded crate whose broken/ holds one demo of every kind: each is
    built or counted, and any demo that is not refused as its header says fails the gate."""

    def test_every_demo_is_accounted_for(self):
        mod = os.path.join(TMP, "demo-module")
        shutil.rmtree(mod, ignore_errors=True)
        os.makedirs(mod)
        for f in os.listdir(ROOT):
            if f in (".git", "build") or f.startswith("bazel-") or f == "MODULE.bazel.lock":
                continue
            os.symlink(os.path.join(ROOT, f), os.path.join(mod, f))
        try:
            self.assertEqual(new.main(["crate", "demos", "--root", mod]), 0)
            bdir = os.path.join(mod, "demos", "broken")
            forge = open(os.path.join(bdir, "forge_level.rs"), encoding="utf-8").read()
            body = forge[forge.index("use "):]
            demos = {
                "no_header.rs": "// Must NOT compile, but nothing says why.\n" + body,
                "upper_case.rs": "// EXPECT: has no visible field `value`\n" + body,
                "wrong_text.rs": "// expect: this text is not in any error\n// deps: core std cascabel_demos\n" + body,
                "wrong_count.rs": "// expect: has no visible field `value`\n// errors: 2\n// deps: core std cascabel_demos\n" + body,
                "compiles.rs": "// expect: anything\n// deps: core std\nfn main() {}\n",
                "unknown_dep.rs": "// expect: anything\n// deps: core std no_such_crate\nfn main() {}\n",
                "notes.txt": "not a demo: ignored\n",
            }
            for name, text in demos.items():
                with open(os.path.join(bdir, name), "w", encoding="utf-8") as fh:
                    fh.write(text)
            env = dict(os.environ)
            env.setdefault("CASCABEL_AGENT_OUT", os.path.join(ROOT, "build", "agent"))
            r = subprocess.run([sys.executable, os.path.join(AGENT, "check"), os.path.join(mod, "demos"), "--fast"],
                               capture_output=True, text=True, env=env, timeout=1800)
            rep = json.loads(r.stdout)
            self.assertEqual(js.errors(rep, json.load(open(os.path.join(AGENT, "report.schema.json")))), [])
            self.assertEqual(r.returncode, 1)
            st = next(s for s in rep["steps"] if s["name"] == "broken")
            got = {os.path.basename(x["file"]): x["status"] for x in st["results"]}
            self.assertEqual(got, {"forge_level.rs": "refused", "no_header.rs": "unchecked", "upper_case.rs": "bad-header",
                                   "wrong_text.rs": "wrong-error", "wrong_count.rs": "wrong-error",
                                   "compiles.rs": "accepted", "unknown_dep.rs": "error"})
            self.assertEqual(st["counts"], {"total": 7, "refused": 1, "accepted": 1, "wrong_error": 2,
                                            "unchecked": 1, "bad_header": 1, "error": 1})
            self.assertEqual(st["status"], "failed")
            self.assertIn("broken", rep["gate"]["failed_steps"])
            self.assertTrue(st["summary"].startswith("1 of 7 must-not-compile demos refused"), st["summary"])
            acts = {a["action"] for a in rep["next_actions"]}
            self.assertTrue({"demo-unchecked", "demo-bad-header", "demo-wrong-error", "demo-accepted", "demo-error"} <= acts, acts)
            # Only the headed, refused demo left: the step passes.
            for name in demos:
                os.remove(os.path.join(bdir, name))
            r = subprocess.run([sys.executable, os.path.join(AGENT, "check"), os.path.join(mod, "demos"), "--fast"],
                               capture_output=True, text=True, env=env, timeout=1800)
            rep = json.loads(r.stdout)
            st = next(s for s in rep["steps"] if s["name"] == "broken")
            self.assertEqual((r.returncode, st["status"], st["counts"]["total"], st["counts"]["refused"]), (0, "passed", 1, 1),
                             rep["next_actions"])
        finally:
            shutil.rmtree(mod, ignore_errors=True)


class DemoDependencies(unittest.TestCase):
    """The crates a demo needs and its folder's build does not step, with stand-ins for the
    compiler and build.sh: these tests say nothing about Rattle, only what the tool asks of it."""

    # Steps write their outputs and stop at an input that is missing, as the compiler does.
    # A crate whose source says BAD-CRATE fails; a demo whose source says FORGES is refused.
    RATTLE = """#!{python}
import os, sys
a = sys.argv[1:]
def die(m):
    print("error: " + m); sys.exit(1)
def need(p):
    os.path.exists(p) or die("can't read " + p + ": No such file or directory (os error 2)")
opt = lambda k: [a[i + 1] for i, x in enumerate(a) if x == k]
with open({log!r}, "a") as fh:
    fh.write(a[0] + " " + opt("--crate-name")[0] + "\\n")
src = a[-1]
if a[0] == "build":
    for x in a:
        if x.endswith(".rti"):
            need(x.split("=")[1]); need(x.split("=")[1][:-1] + "s")
    src = src.split("=")[1].split(",")[0]
    "FORGES" in open(src).read() and die("no visible field `x`")
for p in opt("--interface") + opt("--codegen-interface"):
    need(p)
if a[0] == "object":
    [need(p) for p in a if p.endswith((".rtb", ".rtg"))]
elif "BAD-CRATE" in open(src).read():
    die("this crate is bad")
for p in opt("--output") + opt("--codegen-output") + opt("--export-output"):
    open(p, "w").close()
"""
    # `mine` is the folder checked; its demos use `top`, which needs `low` and `mine`.
    BUILD_SH = """#!/usr/bin/env bash
CRATES=(
    "core $lib/core"
    "std $lib/std core"
    "mine $here/mine/src/lib.rt core std"
    "low $here/low/src/lib.rt core std"
    "top $here/top/src/lib.rt core std low mine"
    "other $here/other/src/lib.rt core std"
)
mkdir -p "$OUT/crates"
for c in core std; do for e in rti rtc rtb rtg rts; do : > "$OUT/crates/$c.$e"; done; done
"""
    FORGE = "// expect: no visible field `x`\n// errors: 1\n// deps: core std top\nFORGES\n"

    def setUp(self):
        os.makedirs(TMP, exist_ok=True)
        self.root = tempfile.mkdtemp(dir=TMP)
        self.addCleanup(shutil.rmtree, self.root, ignore_errors=True)
        self.log = os.path.join(self.root, "steps.txt")
        self.write("build.sh", self.BUILD_SH, 0o755)
        os.makedirs(os.path.join(self.root, "tools"))
        self.write("rattle", self.RATTLE.replace("{python}", sys.executable).replace("{log!r}", repr(self.log)), 0o755)
        for c in ("mine", "low", "top", "other"):
            self.write(c + "/src/lib.rt", "")
        self.write("mine/broken/forge.rs", self.FORGE)

    def write(self, path, text, mode=0o644):
        path = os.path.join(self.root, path)
        os.makedirs(os.path.dirname(path), exist_ok=True)
        with open(path, "w", encoding="utf-8") as fh:
            fh.write(text)
        os.chmod(path, mode)

    def check(self, *args):
        """(exit status, report, broken step, steps the compiler was asked for)."""
        if os.path.exists(self.log):
            os.remove(self.log)
        env = dict(os.environ, RATTLE=os.path.join(self.root, "rattle"), CASCABEL_AGENT_OUT=os.path.join(self.root, "out"))
        r = subprocess.run([sys.executable, os.path.join(AGENT, "check"), os.path.join(self.root, "mine"), "--fast", *args],
                           capture_output=True, text=True, env=env, timeout=120)
        self.assertTrue(r.stdout, r.stderr)
        rep = json.loads(r.stdout)
        self.assertEqual(js.errors(rep, json.load(open(os.path.join(AGENT, "report.schema.json")))), [])
        self.assertEqual(rep["steps"][0]["status"], "passed", rep["steps"][0])
        with open(self.log, encoding="utf-8") as fh:
            return r.returncode, rep, next(s for s in rep["steps"] if s["name"] == "broken"), fh.read().splitlines()

    def test_what_a_demo_needs_is_stepped_first(self):
        self.write("mine/broken/second.rs", self.FORGE)
        code, rep, st, steps = self.check()
        self.assertEqual((code, st["status"], st["counts"]["refused"]), (0, "passed", 2), st)
        self.assertEqual((rep["steps"][0]["crates"], st["crates"]), (["mine"], ["low", "top"]))
        # Each crate once, dependencies first; `other`, which nothing needs, never.
        self.assertEqual(steps, [f"{s} {c}" for c in ("mine", "low", "top") for s in ("interface", "bodies", "object")]
                         + ["build demo"] * 2)
        with open(st["log"], encoding="utf-8") as fh:
            self.assertEqual(fh.read().count("# exit 0"), 6)

    def test_nothing_more_is_stepped_when_the_build_made_it_all(self):
        self.write("mine/broken/forge.rs", self.FORGE.replace(" top", " mine"))
        code, _, st, steps = self.check()
        self.assertEqual((code, st["crates"], len(steps)), (0, [], 4), st)

    def test_a_repeated_crate_is_still_stepped_before_what_needs_it(self):
        # As crypto/crates.txt does: it repeats a build.sh crate that a crate in a subfolder needs.
        self.write("build.sh", self.BUILD_SH.replace("\n)", '\n    "sub $here/mine/sub/src/lib.rt core std mine"\n)', 1), 0o755)
        self.write("mine/sub/src/lib.rt", "")
        self.write("mine/crates.txt", "crate mine mine/src/lib.rt core std\n")
        code, rep, _, steps = self.check()
        self.assertEqual((code, rep["steps"][0]["crates"]), (0, ["mine", "sub"]))
        self.assertEqual(steps[:6], [f"{s} {c}" for c in ("mine", "sub") for s in ("interface", "bodies", "object")])

    def test_a_demo_still_needs_its_own_error(self):
        self.write("mine/broken/forge.rs", self.FORGE.replace("field `x`", "field `y`"))
        self.write("mine/broken/compiles.rs", self.FORGE.replace("FORGES", ""))
        code, _, st, _ = self.check()
        self.assertEqual((code, [x["status"] for x in st["results"]]), (1, ["accepted", "wrong-error"]))

    def test_a_dependency_that_does_not_build_is_an_error_and_never_a_refusal(self):
        self.assertEqual(self.check()[0], 0)               # leaves good, now stale, files of `low` behind
        self.write("low/src/lib.rt", "BAD-CRATE")
        # Expecting the dependency's own error, or the missing file's, must not make it a refusal.
        self.write("mine/broken/greedy.rs", "// expect: this crate is bad\n// deps: core std low\nFORGES\n")
        self.write("mine/broken/greedy2.rs", "// expect: can't read\n// deps: core std top\nFORGES\n")
        self.write("mine/broken/apart.rs", self.FORGE.replace(" top", " other"))
        code, rep, st, steps = self.check()
        self.assertEqual(code, 1)
        self.assertEqual({os.path.basename(x["file"]): x["status"] for x in st["results"]},
                         {"apart.rs": "refused", "forge.rs": "error", "greedy.rs": "error", "greedy2.rs": "error"})
        self.assertIn("broken", rep["gate"]["failed_steps"])
        self.assertIn("crates that do not build: low", st["summary"])
        acts = [a["text"] for a in rep["next_actions"] if a["action"] == "demo-error"]
        self.assertEqual(len(acts), 3)
        self.assertTrue(all("low (this crate is bad)" in t for t in acts), acts)
        self.assertEqual([(d["crate"], d["step"], d["phase"]) for d in rep["diagnostics"]], [("low", "interface", "broken")])
        self.assertEqual(steps.count("interface low"), 1)
        self.assertNotIn("interface top", steps)           # above the failed crate: not tried
        self.assertEqual(steps.count("build demo"), 1)     # only the demo that does not need it


class PlantedBuild(unittest.TestCase):
    """What `--planted` counts as built, refused and accepted, with a stand-in for Bazel."""

    GOAL = ("ERROR: /m/{pkg}/BUILD.bazel:1:12: Checking the theorem of {target} failed: (Exit 1)\n"
            "error: `spend` has goals that its tactic doesn't prove\n  --> {pkg}/src/lib.rt:3:1\n"
            "  goal ensures, line 3 : a = b\n")
    PROOF = ("ERROR: /m/{pkg}/BUILD.bazel:1:12: Checking the theorem of {target} failed: (Exit 1)\n"
             "error: grind found no proof\n  --> {pkg}/proofs/P.antt:7:3\n  |\n7 |   key = grind (a)\n  |   ^\n")

    def planted(self, unchanged, mutated, code=1, **entry):
        """The step's status, and the status of its one bug (None: nothing counted)."""
        os.makedirs(SCRATCH_ROOT, exist_ok=True)
        mod = tempfile.mkdtemp(dir=SCRATCH_ROOT)
        crate = os.path.join(mod, "c")
        os.makedirs(crate)
        bug = dict({"name": "b", "file": "lib.rt", "old": "good", "new": "bad"}, **entry)
        for path, text in (("MODULE.bazel", ""), ("verify.sh", ""), ("c/lib.rt", "good"), ("c/planted.json", json.dumps([bug])),
                           ("c/BUILD.bazel", 'rattle_library(\n    name = "c",\n)\n'),
                           ("build/agent-planted/mine", "keep")):
            os.makedirs(os.path.dirname(os.path.join(mod, path)), exist_ok=True)
            open(os.path.join(mod, path), "w").write(text)

        def bazel(argv, cwd, **_):
            target = argv[-1]
            pkg = target[2:].split(":")[0]
            is_bug = open(os.path.join(cwd, pkg, "lib.rt")).read() == "bad"
            text = (mutated if is_bug else unchanged).replace("{target}", target).replace("{pkg}", pkg)
            return {"exit": code if is_bug else 0, "output": text, "seconds": 0}
        old = ak_check.rb.run
        ak_check.rb.run = bazel
        try:
            s = {}
            ak_check.run_planted(s, mod, crate, mod, "/rattle")
        finally:
            ak_check.rb.run = old
        mine = os.path.join(mod, "build", "agent-planted")
        self.left = os.listdir(mine) if os.path.isdir(mine) else []
        shutil.rmtree(mod)
        return s["status"], s["results"][0]["status"] if "results" in s else None

    def test_what_counts_as_refused(self):
        built = "Target {target} up-to-date:\n"
        theorem = "ERROR: /m/{pkg}/BUILD.bazel:1:12: Checking the theorem of {target} failed: (Exit 1)\n"
        ok, bad = ("passed", "refused"), ("failed", "invalid")
        self.assertEqual(self.planted(built, self.GOAL), ok)
        self.assertEqual(self.planted(built, self.GOAL, refused_by="spend"), ok)
        with self.subTest("another proof"):
            self.assertEqual(self.planted(built, self.GOAL, refused_by="other"), bad)
        self.assertEqual(self.planted(built, self.PROOF, refused_by="c/proofs/P.antt: key = grind (a)"), ok)
        self.assertEqual(self.planted(built, built, code=0), ("failed", "accepted"))
        for other in ("Build completed\n",):
            self.assertEqual(self.planted(built, other, code=0), bad, other)
        for other in ("warning: slow disk\nServer terminated abruptly\n",
                      theorem + "error: expected `u64`, found `bool`\n",
                      theorem + "error: could not write x: No space left on device\n",
                      theorem + self.GOAL.split("\n", 1)[1].replace("error:", "warning:"),
                      self.GOAL.replace("{target}", "//crypto:crypto"),
                      self.GOAL.replace("theorem", "codegen"),
                      self.GOAL.split("\n", 1)[1]):
            with self.subTest(other):
                self.assertEqual(self.planted(built, other), bad)
        for code in (37, "timeout", "error"):
            with self.subTest(code):
                self.assertEqual(self.planted(built, self.GOAL, code=code), bad)
        self.assertEqual(self.left, ["mine"])

    def test_nothing_counts_without_a_proved_unchanged_copy(self):
        self.assertEqual(self.planted("Build completed\n", self.GOAL), ("failed", None))

    def test_only_a_named_target_counts_as_built(self):
        target = "//a:a"
        for output, code, built in ((f"Target {target} up-to-date:\n", 0, True), ("Build completed\n", 0, False),
                                    (f"Target {target} up-to-date:\n", 1, False)):
            seen = []
            old = ak_check.rb.run
            ak_check.rb.run = lambda argv, **_: seen.append(argv) or {"exit": code, "output": output, "seconds": 0}
            try:
                r = ak_check.bazel_build("/nowhere", target, "/rattle")
            finally:
                ak_check.rb.run = old
            self.assertEqual(r["built"], built, output)
            for flag in ("--build", "--build_tag_filters=", "--run_validations", "--output_groups=default"):
                self.assertIn(flag, seen[0])


@unittest.skipUnless(os.environ.get("AGENTKIT_E2E") == "1", "set AGENTKIT_E2E=1 for the end-to-end verified-build test")
class EndToEnd(unittest.TestCase):
    def test_new_crate_proves_in_a_scratch_module(self):
        mod = os.path.join(SCRATCH_ROOT, "e2e-module")
        shutil.rmtree(mod, ignore_errors=True)
        os.makedirs(mod)
        for f in os.listdir(ROOT):
            if f in (".git", "build") or f.startswith("bazel-") or f == "MODULE.bazel.lock":
                continue
            os.symlink(os.path.join(ROOT, f), os.path.join(mod, f))
        self.assertEqual(new.main(["crate", "e2e", "--root", mod]), 0)
        env = dict(os.environ, CASCABEL_AGENT_OUT=os.path.join(SCRATCH_ROOT, "e2e-out"))
        r = subprocess.run([sys.executable, os.path.join(AGENT, "check"), os.path.join(mod, "e2e"), "--planted", "--write-status"],
                           capture_output=True, text=True, env=env, timeout=3600)
        rep = json.loads(r.stdout)
        self.assertEqual(r.returncode, 0, rep["next_actions"])
        self.assertEqual(rep["proof"][0]["verdict"], "proved")
        planted = next(s for s in rep["steps"] if s["name"] == "planted")
        self.assertEqual([x["status"] for x in planted["results"]], ["refused"] * 3)
        st = json.load(open(os.path.join(mod, "e2e", "status.json")))
        self.assertEqual(st["verdict"], "proved")
        self.assertEqual(len(st["proved"]), 5)
        subprocess.run([hp.bazel(), "shutdown"], cwd=mod, capture_output=True)
        shutil.rmtree(mod, ignore_errors=True)


if __name__ == "__main__":
    unittest.main()
