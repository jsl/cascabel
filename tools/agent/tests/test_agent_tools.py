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

import contextlib
import errno
import io
import json
import os
import re
import shutil
import signal
import subprocess
import sys
import tempfile
import types
import unittest
from pathlib import Path
from unittest import mock

HERE = os.path.dirname(os.path.abspath(__file__))
AGENT = os.path.dirname(HERE)
ROOT = os.path.dirname(os.path.dirname(AGENT))
sys.path.insert(0, AGENT)

from agentkit import buildtable as bt  # noqa: E402
from agentkit import check as ak_check  # noqa: E402
from agentkit import claims  # noqa: E402
from agentkit import hostpaths as hp
from agentkit import diag, new, status  # noqa: E402
from agentkit import rattlebuild as rb  # noqa: E402
from agentkit import schema as js  # noqa: E402
from agentkit import verify as vf  # noqa: E402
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
        lines = "ok   a\nFAIL b: why\nokay\n  ok   c\n"                 # only when asked to, and never beside a total
        self.assertEqual([diag.parse_selfcheck(lines, x)["checks"] for x in (False, True)], [None, 2])
        self.assertEqual(diag.parse_selfcheck(lines + "9 checks, 1 failed\n", True)["checks"], 9)
        for line in ("FAIL: b", "  FAIL b", "FAIL\tb", "FAIL"):            # each is listed as a failure, so each counts as one
            for total, checks in (("", 2), ("9 checks, 0 failed\n", 9)):
                c = diag.parse_selfcheck(f"ok   a\n{line}\n{total}", True)
                self.assertEqual((c["checks"], c["failed"], c["failures"]), (checks, 1, [line.strip()]), line)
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

    def test_reused_crates_get_unproved_build_defaults(self):
        """Record the source steps from build.sh (std and cascabel_core) and the agent (probe)."""
        with tempfile.TemporaryDirectory(dir=TMP) as d:
            compiler, log = os.path.join(d, "rattle"), os.path.join(d, "commands")
            with open(compiler, "w") as fh:
                fh.write(f"#!{sys.executable}\nimport json, sys\n"
                         f"with open({log!r}, 'a') as out: print(json.dumps(sys.argv[1:]), file=out)\n")
            os.chmod(compiler, 0o755)
            src = os.path.join(d, "lib.rt")
            open(src, "w").close()
            table = bt.Table({"probe": bt.Crate("probe", src, [])}, {}, d)
            with mock.patch.dict(os.environ, RATTLE=compiler, RATTLE_LIBRARY=d, RATTLE_FLAGS="", REUSE="1", WITH_TLS="0"):
                b = rb.Builder(ROOT, d, CHECKOUT)
                std = b.ensure_std()
                self.assertEqual(std["exit"], 0, std["output"])
                for step in b.step_crate(table, "probe"):
                    self.assertEqual(step["exit"], 0, step["output"])
            with open(log) as fh:
                calls = [json.loads(line) for line in fh]
        self.assert_source_flags(calls, [(step, name) for name in [*bt.STD, "cascabel_core", "probe"]
                                         for step in ("interface", "bodies")])

    def assert_source_flags(self, calls, expected):
        seen = []
        for args in calls:
            if args[0] not in ("interface", "codegen-interface", "bodies"):
                self.assertNotIn("--lossy-casts", args)
                self.assertNotIn("--checks", args)
                continue
            name = args[args.index("--crate-name") + 1]
            seen.append((args[0], name))
            self.assertEqual([args[i + 1] for i, arg in enumerate(args) if arg == "--lossy-casts"], [name], args)
            self.assertEqual([args[i + 1] for i, arg in enumerate(args) if arg == "--checks"],
                             [] if name in bt.STD else [name], args)
        self.assertCountEqual(seen, expected)

    def test_native_build_defaults(self):
        """Record the real scripts' arguments, stopping before any foreign link or service."""
        with tempfile.TemporaryDirectory(dir=TMP) as d:
            root = Path(d)
            checkout, out, log = root / "checkout", root / "out", root / "commands"
            tools, lib = checkout / "build", checkout / "library"
            tools.mkdir(parents=True)
            (lib / "core").mkdir(parents=True)
            (root / "onnxruntime_c_api.h").touch()
            (root / "tls").mkdir()
            (root / "tls/libcascabel_tls_shims.rlib").touch()

            def stub(name, body):
                (tools / name).write_text("#!/bin/bash\nset -eu\n" + body)
                (tools / name).chmod(0o700)

            stub("docker", '[[ "$1 $2" == "image inspect" ]]')
            stub("cc", """case "$1" in -fsanitize=*) exit 1;; esac
if [[ ${!#} == */lifecycle_test ]]; then
    ln -s /bin/true "${!#}"
    touch "$(dirname "${!#}")"/c_{retained,fresh}.bin
fi""")
            stub("rattle", r"""printf '%s\0' "$@" "" >> "$LOG"
case $1 in imports|link) exit 17;; esac""")
            env = dict(PATH=f"{tools}:{os.environ['PATH']}", HOME=d, RATTLE_CHECKOUT=checkout,
                       OUT=out, TLS_BASE=root, RUSTC="/bin/true", LOG=log)
            ffi = [tools / "rattle", lib, out]

            def sources(names, separate=False):
                steps = ("interface", "codegen-interface", "bodies") if separate else ("interface", "bodies")
                return [(step, name) for name in names for step in steps]

            pg = ["db_schema", "db_query", "db_postgres_wire", "db_postgres"]
            scoped = [*bt.STD, *pg, "cascabel_crypto", "db_runtime", "cascabel_authz", "cascabel_json",
                      "cascabel_observe", "cascabel_jobs", "cascabel_jobs_worker", "cascabel_scoped_jobs",
                      "pg16_scoped_outbox"]
            for script, args, expected in [
                ("gpu/cuda/scripts/build-ffi.sh", ffi, sources([*bt.STD, "gpu_cuda", "gpu_cuda_check"], True)),
                ("vision/fcos/scripts/build-ffi.sh", [*ffi, root, root], sources([*bt.STD, "fcos_native", "fde_d"], True)),
                ("vision/fcos/scripts/cpu-lifecycle.sh", [out, checkout], sources([*bt.STD, "fcos_native", "fde_life"], True)),
                ("db/postgres/scripts/build-tls.sh", [], sources(pg) + [("bodies", "pg_tls_check")]),
                ("link/scoped_jobs/check-pg16.sh", [], sources(scoped)),
            ]:
                with self.subTest(script=script):
                    log.write_text("")
                    result = subprocess.run([Path(ROOT) / script, *args], env=env, text=True,
                                            stdout=subprocess.PIPE, stderr=subprocess.STDOUT)
                    self.assertEqual(result.returncode, 1 if "cpu-lifecycle" in script else 17, result.stdout)
                    calls = [row.split("\0") for row in log.read_text().split("\0\0") if row]
                    self.assertIn(calls[-1][0], ("imports", "link"))
                    self.assert_source_flags(calls, expected)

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
        moved, said, absent = 0, {}, set()
        for d in folders:
            t = bt.merged(ROOT, lib, os.path.join(ROOT, d))
            for n, c in t.crates.items():
                self.assertEqual(said.setdefault(n, (c.root, c.deps)), (c.root, c.deps), f"{d}: {n}")  # a repeated line says the same
                if not all(x in t.crates for x in c.deps):
                    absent.add((d, n))
                    continue
                order = bt.closure(t, [n])
                self.assertEqual((order[-1], len(set(order))), (n, len(order)), d)
                for i, x in enumerate(order):
                    self.assertLessEqual(set(t.crates[x].deps), set(order[:i]), f"{d}: {x}")
                moved += order != [x for x in t.crates if x in order]
        self.assertGreater(moved, 0)                                        # table order alone would not do
        self.assertEqual(absent, set())                                     # no folder is passed over

    def test_a_binary_that_joins_foreign_code_names_its_scripts(self):
        lib = os.path.join(CHECKOUT, "library")
        listed = subprocess.run(["git", "-C", ROOT, "ls-files", "*crates.txt"], capture_output=True, text=True).stdout.split()
        linked = {}
        for d in [os.path.dirname(f) for f in listed if "/templates/" not in f]:
            t = bt.merged(ROOT, lib, os.path.join(ROOT, d))
            for x in t.left_out:
                self.assertTrue(os.path.exists(os.path.join(ROOT, x["what"])), f"{d}: {x['what']}")
            for b in t.binaries.values():
                for script in filter(None, (b.link, b.fixture)):
                    self.assertTrue(os.access(script, os.X_OK), f"{d}: {script}")
                if b.link:
                    linked[b.name] = d
                self.assertEqual("{fixture}" in " ".join(b.args or []), b.fixture is not None, f"{d}: {b.name}")
        # Every binary that a script builds is below cascabel_tls_ffi; `rattle build` makes all the others.
        self.assertEqual(linked, {"tls_self_check": "tls", "tls_client": "tls", "tls_client_check": "tls/client"})

    def test_malformed_script_lines_are_errors(self):
        d = os.path.join(TMP, "badlines")
        self.addCleanup(shutil.rmtree, d, ignore_errors=True)
        os.makedirs(d, exist_ok=True)
        for line in ("link x", "link x a.sh b", "fixture x", "count-lines", "left-out no reason", "left-out what:",
                     "count-lines y", "link y tls/scripts/build.sh", "fixture y tls/scripts/make-certs.sh"):   # y has no `bin` line
            with open(os.path.join(d, "crates.txt"), "w") as fh:
                fh.write(f"bin x x/main.rs core\n#! {line}\n")
            with self.assertRaises(ValueError, msg=line):
                bt.merged(ROOT, "", d)

    def test_a_name_declared_twice_in_one_file(self):
        """Of two crates or two binaries the second would hide the first, whose source nothing would build. A line for a name of build.sh is no second one."""
        d = os.path.join(TMP, "twice")
        self.addCleanup(shutil.rmtree, d, ignore_errors=True)
        os.makedirs(d, exist_ok=True)

        def read(*lines):
            with open(os.path.join(d, "crates.txt"), "w") as fh:
                fh.write("# c\n" + "".join(ln + "\n" for ln in lines))
            return bt.merged(ROOT, "", d)
        one = "bin x x/main.rs core"
        forms = (one, "bin x x/old/main.rs core", "binary x x/main.rs", "x x/main.rs", "crate x x/src/lib.rt core", "x x/src/lib.rs")
        for first in forms:
            for lines in ((first, second) for second in forms):
                with self.assertRaises(ValueError, msg=lines) as e:
                    read("bin y y/main.rs core", lines[0], "bin z z/main.rs core", lines[1])
                self.assertIn("crates.txt:5: `x` is declared twice (first on line 3)", str(e.exception))
        t = read(one, "bin y x/main.rs core", "# " + one, "bin X x/main.rs core", "crate cascabel_ws d/src/lib.rt core", "bin ws_check d/check.rs core")
        self.assertEqual([t.binaries[n].root for n in ("x", "y")], [os.path.join(ROOT, "x/main.rs")] * 2)
        self.assertEqual((t.crates["cascabel_ws"].root, t.binaries["ws_check"].root), (os.path.join(ROOT, "d/src/lib.rt"), os.path.join(ROOT, "d/check.rs")))

    def test_lines_without_effect_are_found(self):
        d = os.path.join(TMP, "ignoredlines")
        self.addCleanup(shutil.rmtree, d, ignore_errors=True)
        os.makedirs(d, exist_ok=True)
        lines = (("bin x x/main.rs core", None), ("#! links x a.sh", "unknown directive `links`"), ("#! LINK x a.sh", "unknown directive `LINK`"),
                 ("  #!count-line x", "unknown directive `count-line`"), ("#! selfcheck y", "no `bin y` line"), ("#! expect y t", "no `bin y` line"),
                 ("#! expect x", "malformed"), ("#! selfcheck", "malformed"), ("#! selfcheck x", None), ("#! expect x t", None),
                 ("#! count-lines x", None), ("#! left-out a: b", None), ("#! run x", None), ("#! port 1", None), ("#! dev-env A=1", None),
                 ("#! watch a", None), ("#! migrate x", None), ("#!", None), ("# links x", None))
        with open(os.path.join(d, "crates.txt"), "w") as fh:
            fh.write("".join(ln + "\n" for ln, _ in lines))
        found = {x["line"]: x for x in bt.merged(ROOT, "", d).ignored}
        for no, (ln, why) in enumerate(lines, 1):
            self.assertEqual(no in found, why is not None, ln)
            if why:
                self.assertIn(why, found[no]["why"])
                self.assertEqual(found[no]["text"], ln.strip())
        listed = subprocess.run(["git", "-C", ROOT, "ls-files", "*crates.txt"], capture_output=True, text=True).stdout.split()
        for f in listed:                                                    # none in the repository
            if "/templates/" not in f:
                self.assertEqual(bt.merged(ROOT, "", os.path.join(ROOT, os.path.dirname(f))).ignored, [])

    def test_a_script_is_a_file_inside_the_checkout_or_the_application(self):
        os.makedirs(TMP, exist_ok=True)
        top = tempfile.mkdtemp(dir=TMP)
        self.addCleanup(shutil.rmtree, top, ignore_errors=True)
        root, app = os.path.join(top, "root"), os.path.join(top, "app")
        for path in ("root/build.sh", "root/pkg/link.sh", "root-other/link.sh", "app/link.sh", "outside.sh"):
            os.makedirs(os.path.dirname(os.path.join(top, path)), exist_ok=True)
            with open(os.path.join(top, path), "w") as fh:
                fh.write("#!/bin/sh\n")
        os.symlink("../../outside.sh", os.path.join(root, "pkg", "away.sh"))
        os.symlink("../..", os.path.join(root, "pkg", "up"))
        os.symlink("link.sh", os.path.join(root, "pkg", "near.sh"))
        os.symlink("../outside.sh", os.path.join(app, "away.sh"))

        def script(directory, named, kind="link", name="x"):
            with open(os.path.join(directory, "crates.txt"), "w") as fh:
                fh.write(f"bin x x/main.rs core\n#! {kind} {name} {named}\n")
            b = bt.merged(root, "", directory).binaries["x"]
            return os.path.relpath(os.path.realpath(b.link if kind == "link" else b.fixture), top)
        pkg = os.path.join(root, "pkg")
        for kind in ("link", "fixture"):
            for directory, named, real in ((pkg, "pkg/link.sh", "root/pkg/link.sh"), (pkg, "$here/pkg/link.sh", "root/pkg/link.sh"),
                                           (pkg, "pkg/../pkg/link.sh", "root/pkg/link.sh"), (pkg, "pkg/near.sh", "root/pkg/link.sh"),
                                           (pkg, "$app/link.sh", "root/pkg/link.sh"), (app, "$app/link.sh", "app/link.sh"),
                                           (app, "${app}/link.sh", "app/link.sh"), (app, "pkg/link.sh", "root/pkg/link.sh")):
                self.assertEqual(script(directory, named, kind), real, named)
            outside = os.path.join(top, "outside.sh")
            for directory, named, why in ((pkg, outside, "outside the checkout"), (pkg, "../outside.sh", "outside the checkout"),
                                          (pkg, "../root-other/link.sh", "outside the checkout"), (pkg, "/bin/sh", "outside the checkout"),
                                          (pkg, "pkg/away.sh", "it leads to "), (pkg, "pkg/up/outside.sh", "it leads to "),
                                          (pkg, "../app/link.sh", "outside the checkout"),
                                          (app, outside, "outside the checkout and outside the application's folder"),
                                          (app, "$app/../outside.sh", "outside the application's folder"), (app, "$app/away.sh", "it leads to "),
                                          (pkg, "pkg", "is not a file"), (pkg, "pkg/none.sh", "is not a file"), (app, "link.sh", "is not a file")):
                with self.assertRaises(ValueError, msg=named) as e:
                    script(directory, named, kind)
                self.assertIn(why, str(e.exception), named)
                self.assertIn(f"`#! {kind} x {named}`", str(e.exception))
            for name in ("../x", "/x", "-x"):                                # it becomes a file name in the output folder
                with self.assertRaises(ValueError, msg=name):
                    script(pkg, "pkg/link.sh", kind, name)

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


class ForeignBinaries(unittest.TestCase):
    """A binary that a `#! link` script builds, its `#! fixture` folder and the `#! left-out` lines,
    with the stand-ins of DemoDependencies for the compiler and build.sh."""

    RATTLE, BUILD_SH, FORGE = DemoDependencies.RATTLE, DemoDependencies.BUILD_SH, DemoDependencies.FORGE
    write = DemoDependencies.write
    LINES = ("bin joined mine/tests/check.rs core std mine\n#! link joined mine/link.sh\n#! fixture joined mine/fill.sh\n"
             "#! selfcheck joined {fixture}/key\n#! count-lines joined\n#! left-out mine/live.sh: needs a server\n")
    LINK = "#!/bin/sh\necho \"link $*\" >> \"$OUT/calls\"\nfor n; do cp mine/joined.sh \"$OUT/$n\"; done\n"
    JOINED = '#!/bin/sh\necho "ok   reads $(cat "$1")"\necho "ok   second"\n'

    def setUp(self):
        DemoDependencies.setUp(self)
        shutil.rmtree(os.path.join(self.root, "mine/broken"))
        self.write("mine/tests/check.rs", "")
        self.write("mine/crates.txt", self.LINES)
        self.write("mine/link.sh", self.LINK.replace("mine/joined.sh", os.path.join(self.root, "mine/joined.sh")), 0o755)
        self.write("mine/fill.sh", '#!/bin/sh\n[ -z "$(ls -A "$1")" ] || exit 1\necho made > "$1/key"\n', 0o755)
        self.write("mine/joined.sh", self.JOINED, 0o755)

    def check(self):
        """(exit status, report, its steps by name)."""
        out = os.path.join(self.root, "out")
        env = dict(os.environ, RATTLE=os.path.join(self.root, "rattle"), CASCABEL_AGENT_OUT=out)
        r = subprocess.run([sys.executable, os.path.join(AGENT, "check"), os.path.join(self.root, "mine"), "--fast"],
                           capture_output=True, text=True, env=env, timeout=120)
        self.assertTrue(r.stdout, r.stderr)
        rep = json.loads(r.stdout)
        self.assertEqual(js.errors(rep, json.load(open(os.path.join(AGENT, "report.schema.json")))), [])
        fixtures = os.path.join(out, "agent-fixtures")
        self.assertEqual(os.listdir(fixtures) if os.path.isdir(fixtures) else [], [])      # removed after every run
        return r.returncode, rep, {s["name"]: s for s in rep["steps"]}

    def test_the_script_builds_it_and_it_runs_on_its_fixture(self):
        self.write("mine/crates.txt", self.LINES + "bin second mine/tests/check.rs core std mine\n"
                   "#! link second mine/link.sh\n#! selfcheck second skip\n")
        code, rep, st = self.check()
        self.assertEqual((code, st["build"]["binaries"]), (0, ["joined", "second"]), rep["next_actions"])
        with open(os.path.join(self.root, "out", "calls"), encoding="utf-8") as fh:
            self.assertEqual(fh.read(), "link joined second\n")                            # one run for both
        with open(self.log, encoding="utf-8") as fh:
            self.assertNotIn("build ", fh.read())                                          # never `rattle build`
        [x] = st["selfcheck"]["results"]
        self.assertEqual((x["binary"], x["passed"], x["checks"], x["failed"]), ("joined", True, 2, 0))
        with open(x["log"], encoding="utf-8") as fh:
            self.assertEqual(fh.read(), "ok   reads made\nok   second\n")

    def test_what_is_left_out_is_named(self):
        _, rep, st = self.check()
        self.assertEqual(st["selfcheck"]["left_out"], [{"what": "mine/live.sh", "why": "needs a server", "status": "skipped"}])
        self.assertIn("skipped, not run by this command: mine/live.sh", st["selfcheck"]["summary"])
        self.assertIn("checks left out: mine/live.sh", rep["gate"]["meaning"])
        self.assertIn("- mine/live.sh: needs a server", render_md(rep))

    def test_a_failed_check_fails_the_gate(self):
        for tail in ("exit 1", "exit 0"):
            self.write("mine/joined.sh", self.JOINED + f'echo "FAIL third: why"\n{tail}\n', 0o755)
            code, rep, st = self.check()
            [x] = st["selfcheck"]["results"]
            self.assertEqual((code, x["checks"], x["failed"], rep["gate"]["failed_steps"]), (1, 3, 1, ["selfcheck"]), tail)
            self.assertIn("FAIL third: why", rep["next_actions"][0]["text"])

    def test_a_script_that_fails_or_skips_never_passes(self):
        self.assertEqual(self.check()[0], 0)                                               # leaves a good binary behind
        for script, why in (("echo 'no cargo; skipped' >&2\nexit 3", "exit 3: no cargo; skipped"), ("exit 0", "did not write joined")):
            self.write("mine/link.sh", "#!/bin/sh\n" + script + "\n", 0o755)
            code, rep, st = self.check()
            self.assertEqual((code, st["build"]["status"], rep["gate"]["failed_steps"]), (1, "failed", ["build"]), script)
            self.assertIn(why, rep["next_actions"][0]["text"])
            self.assertIn("not built, so not run: joined", st["selfcheck"]["summary"])

    def test_a_check_that_prints_nothing_to_count_fails_and_says_so(self):
        for text, why in (("echo hello", "exit 0: hello"), (":", "exit 0: (no output)"), ("echo '0 checks, 0 failed'", "exit 0: 0 checks, 0 failed"),
                          ("echo crash\nexit 7", "exit 7: crash")):
            self.write("mine/joined.sh", f"#!/bin/sh\n{text}\n", 0o755)
            code, rep, st = self.check()
            self.assertEqual((code, rep["gate"]["failed_steps"]), (1, ["selfcheck"]), text)
            self.assertIn("printed no check to count (`#! count-lines`), " + why, rep["next_actions"][0]["text"])
            self.assertNotIn("judged by exit status", st["selfcheck"]["summary"])

    def test_a_compiler_error_of_the_script_names_its_file_and_its_compiler(self):
        folder = os.path.join(self.root, "mine", "rust")
        self.write("mine/rust/src/lib.rs", "// one\npub fn a() -> u8 { nope }\n")
        self.write("mine/other/src/lib.rs", "// one\n// two\n")
        self.write("mine/src/lib.rt", "\n// the crate's own file\n")
        self.write("mine/rust/Cargo.toml", "bad bad\n")
        rustc = "error[E0425]: cannot find value `nope` in this scope\n --> {}:2:23\n  |\n2 | pub fn a() -> u8 {{ nope }}\n  |                    ^^^^\n\n"
        cargo = (f"   Compiling other v0.1.0 ({self.root}/mine/other)\n   Compiling wrapper v0.1.0 ({folder})\nwarning: unused\n --> src/lib.rs:1:1\n\n"
                 + rustc.format("src/lib.rs") + "error: could not compile `wrapper` (lib) due to 1 previous error\n"
                 "warning: build failed, waiting for other jobs to finish...\nmine: cargo build failed\n")
        shims = f"   Compiling wrapper v0.1.0 ({folder})\n" + rustc.format(folder + "/src/lib.rs") + "error: aborting due to 1 previous error\n"
        rattle = f"error: nothing named `nope` is in scope\n --> {folder}/src/lib.rs:2:23\n  |\n2 | pub fn a() -> u8 {{ nope }}\n\nfound 1 error\n"
        member = cargo.replace(f"({folder})", f"({folder}/src)")               # a member of a workspace: paths from the folder above
        for text, tool in ((cargo, "rustc"), (member, "rustc"), (shims, "rustc"), (rattle, "rattle")):
            self.write("mine/link.sh", f"#!/bin/sh\ncat >&2 <<'END'\n{text}END\nexit 1\n", 0o755)
            code, rep, st = self.check()
            [d] = st["build"]["diagnostics"]
            self.assertEqual((code, d["tool"], d["file"], d["line"], d["column"]), (1, tool, "mine/rust/src/lib.rs", 2, 23), text)
            self.assertEqual(st["build"]["summary"], "1 compiler errors in joined")
            self.assertIn("fix 1 compiler error(s) first; the first: mine/rust/src/lib.rs:2: ", rep["next_actions"][0]["text"])
        # A path that leads to no file with that line is not given as the place.
        self.write("mine/link.sh", f"#!/bin/sh\ncat >&2 <<'END'\n{cargo.replace('2 | pub fn a', '2 | pub fn b')}END\nexit 1\n", 0o755)
        _, rep, st = self.check()
        [d] = st["build"]["diagnostics"]
        self.assertEqual((d["tool"], d["file"], d["line"]), ("rustc", None, None))
        self.assertIn("(printed for src/lib.rs:2)", d["message"])

    def test_a_place_that_does_not_exist_is_never_named(self):
        self.write("mine/a.sh", "one\ntwo\n")
        for number, place in ((2, ("mine/a.sh", 2)), (9999, (None, None)), (0, (None, None))):      # no source line is quoted
            [d] = diag.parse_script(f"error: bad\n --> mine/a.sh:{number}:1\n\nfound 1 error\n", self.root)
            self.assertEqual((d["file"], d["line"]), place)
        self.assertIn("(printed for mine/a.sh:0)", d["message"])
        self.write("mine/link.sh", "#!/bin/sh\nprintf 'error: bad key\\n --> gone/Cargo.toml:3:1\\n' >&2\nexit 1\n", 0o755)
        code, rep, _ = self.check()
        self.assertEqual((code, rep["next_actions"][0]["action"]), (1, "fix-build-script"))
        self.assertEqual(rep["next_actions"][0]["text"], "cargo refused a Cargo file: bad key (printed for gone/Cargo.toml:3)")
        self.assertNotIn("None", json.dumps(rep["next_actions"]))

    def test_a_binary_named_like_a_folder_of_the_output_folder_is_refused(self):
        for name in ("crates", "agent_things"):
            os.makedirs(os.path.join(self.root, "out", name), exist_ok=True)
            self.write("mine/crates.txt", self.LINES.replace("joined", name))
            code, rep, st = self.check()
            self.assertEqual((code, st["build"]["status"], rep["gate"]["failed_steps"]), (1, "failed", ["build"]))
            self.assertIn(f"not started: the output folder holds a folder named {name}; give the binary another name", rep["next_actions"][0]["text"])
            self.assertTrue(os.path.isdir(os.path.join(self.root, "out", name)))
            self.assertFalse(os.path.exists(os.path.join(self.root, "out", "calls")))      # the script did not run

    def test_a_line_that_does_nothing_is_a_next_action(self):
        self.write("mine/crates.txt", self.LINES + "#! counts-lines joined\n")
        code, rep, st = self.check()
        n = self.LINES.count("\n") + 1
        self.assertEqual(code, 0, rep["next_actions"])
        self.assertEqual(st["build"]["ignored_lines"], [{"file": "mine/crates.txt", "line": n, "text": "#! counts-lines joined",
                                                         "why": "unknown directive `counts-lines`"}])
        [a] = [x for x in rep["next_actions"] if x["action"] == "ignored-line"]
        self.assertEqual((a["file"], a["line"]), ("mine/crates.txt", n))
        self.assertIn("`#! counts-lines joined` does nothing", render_md(rep))

    def test_a_script_that_fails_for_another_reason_is_not_a_compiler_error(self):
        toml = "error: key with no value, expected `=`\n --> mine/rust/Cargo.toml:1:5\n  |\n1 | bad bad\n  |     ^\nmine: cargo fetch failed\n"
        self.write("mine/rust/Cargo.toml", "bad bad\n")
        for text, tools, why in (("mine: no cargo; skipped\n", ["script"], "exit 3: mine: no cargo; skipped"),
                                 ("error: no such command: `x`\n", ["script"], "exit 3: error: no such command: `x`"),
                                 (toml, ["cargo", "script"], "exit 3: mine: cargo fetch failed")):
            self.write("mine/link.sh", f"#!/bin/sh\ncat >&2 <<'END'\n{text}END\nexit 3\n", 0o755)
            code, rep, st = self.check()
            ds = st["build"]["diagnostics"]
            self.assertEqual((code, [d["tool"] for d in ds]), (1, tools), text)
            self.assertEqual((ds[-1]["file"], ds[-1]["message"]), ("mine/link.sh", why))
            self.assertEqual(st["build"]["summary"], f"the script mine/link.sh, which builds joined, failed: {why}")
            acts = rep["next_actions"][:len(ds)]
            self.assertEqual({a["action"] for a in acts}, {"fix-build-script"})
            self.assertIn(f"mine/link.sh: {why}", render_md(rep))                          # a file without a line
            self.assertNotIn("compiler error", json.dumps([acts, st["build"]["summary"]]))
        self.assertEqual((ds[0]["file"], ds[0]["line"]), ("mine/rust/Cargo.toml", 1))

    def test_a_refused_script_is_reported_and_nothing_runs(self):
        ran = os.path.join(self.root, "ran")
        with tempfile.TemporaryDirectory(dir=TMP) as away:
            for name in ("link", "fixture"):
                with open(os.path.join(away, "x.sh"), "w") as fh:
                    fh.write(f"#!/bin/sh\n: > {ran}\n")
                os.chmod(fh.name, 0o755)
                self.write("mine/crates.txt", self.LINES.replace(f"#! {name} joined mine/{'link' if name == 'link' else 'fill'}.sh", f"#! {name} joined {fh.name}"))
                code, rep, st = self.check()
                self.assertEqual((code, st["build"]["status"], st["build"]["commands"], os.path.exists(ran)), (1, "error", [], False))
                self.assertIn(f"refused, {fh.name} is outside the checkout", rep["next_actions"][0]["text"])

    def test_a_script_is_run_without_a_shell(self):
        os.rename(os.path.join(self.root, "mine/link.sh"), os.path.join(self.root, "mine/link;$(touch${IFS}ran).sh"))
        self.write("mine/crates.txt", self.LINES.replace("mine/link.sh", "mine/link;$(touch${IFS}ran).sh"))
        code, rep, _ = self.check()
        self.assertEqual((code, os.path.exists(os.path.join(self.root, "ran"))), (0, False), rep["next_actions"])

    def test_without_its_fixture_the_check_fails_and_does_not_run(self):
        self.write("mine/fill.sh", "#!/bin/sh\necho 'no openssl' >&2\nexit 3\n", 0o755)
        code, rep, st = self.check()
        [x] = st["selfcheck"]["results"]
        self.assertEqual((code, x["passed"], x["checks"]), (1, False, None))
        self.assertIn("fill.sh failed (exit 3): no openssl", rep["next_actions"][0]["text"])


class Sources(claims.Crates):
    """The crates that `target` is built from, with their sources by path in `files` and not on the disk."""

    def __init__(self, target, files):
        self.files = files
        super().__init__("/", target)

    def _read(self, path):
        return self.files.get(path)


def sources_of(target):
    """What the crate of a fixture declares of the types that its log prints; the crate's own files, shortened."""
    package, name = target[2:].split(":")
    ratelimit = {"src/lib.rt": "pub struct Key {\n    a: u64,\n}\npub enum State { A }\n",
                 "specs/Lib.antt": "from Rattle.cascabel_ratelimit.types use Key, State\n",
                 "proofs/Trace.antt": """from RattleGenerated.Prelude use ℕ, List, ◌≡◌, ◌≤◌
from Rattle.cascabel_ratelimit.types use Key, State

abbrev pub SwInv : ℕ → ℕ → List ℕ → List ℕ → Type 0
SwInv n w L h = (desc h ≡ true) × (head_or L ≡ head_or h)
    × ((u : ℕ) → head_or h ≤ u → live w u L ≡ live w u h) × (windowed n w h ≡ true)

abbrev pub AtMost : ℕ → ℕ → Type 0
AtMost b c = (b ≤ c) × (0 ≤ c)

abbrev pub Within : ℕ → ℕ → ℕ → Type 0
Within a b c = (a ≤ c) × (0 ≤ c)

data Small : ℕ → Type 0 where
  one : Small 1

record Room (n : ℕ) : Type 0 where
  left : n ≤ 9

data Seen : Option ℕ → Type 0 where
  seen : (a : ℕ) → Seen (Some a)

data Buffer : ℕ → Type 0 where
  more : (n : ℕ) → Buffer n

data May : Role → ℕ → Type 0 where
  may : (r : Role) (n : ℕ) → May r n

data Good : Option ℕ → Type 0 where
  good : (a : ℕ) → Good (Some a)

data Code : Type 0 → Type 0 where
  num : Code ℕ

record Box (A : Type 0) : Type 0 where
  held : A
"""}
    core = {"specs/Lib.antt": "pub data IsMarkup : List ℕ → Type 0 where\n  empty : IsMarkup []\n",
            "proofs/Lib.antt": "from Rattle.cascabel_core.specs use IsMarkup\n"}
    richtext = {"specs/Lib.antt": "from Rattle.cascabel_richtext.types use Policy\npub data IsRich (p : Policy) : List ℕ → Type 0 where\n  empty : IsRich p []\n",
                "proofs/Answers.antt": "from Rattle.cascabel_richtext.specs use IsRich, CodeElement\n"}
    own = {"cascabel_ratelimit": ratelimit, "cascabel_core": core, "cascabel_richtext": richtext}.get(name, {})
    return Sources(target, {f"{package}/{file}": text for file, text in [("BUILD.bazel", f'rattle_library(\n    name = "{name}",\n)\n'), *own.items()]})


class ClaimsOfCrates(unittest.TestCase):
    """What claims.py finds in the sources of the crates that a target is built from."""

    LIB = 'rattle_library(\n    name = "{}",\n    deps = [{}],\n)\n'
    HERE = "a/proofs/Main.antt"
    FILES = {
        "a/BUILD.bazel": LIB.format("a", '":a.more", "//b", "//deep/c:c", "@rattle//library/std"') + LIB.format("a.more", '"//e:e.part"') + '# "//gone:gone"\n',
        "b/BUILD.bazel": LIB.format("b", ""), "deep/c/BUILD.bazel": LIB.format("c", ""), "e/BUILD.bazel": LIB.format("e.part", ""), "gone/BUILD.bazel": LIB.format("gone", ""),
        "a/src/lib.rt": "pub struct Key {\n}\n// struct Commented {\npub(crate) enum State { A }\n/*\nstruct Hidden {}\n*/\nmod openapi;\nlet s = \"\nstruct Quoted {}\n\";\n",
        "a/src/openapi.rt": "pub struct FieldDecl {\n}\n", "a/src/deep/mod.rs": "pub enum Inner { A }\n",
        "a/specs/Lib.antt": """from RattleGenerated.Prelude use ℕ, List, ◌≤◌, ◌≡◌
from Rattle.a.types use Key
pub data Even : ℕ → Type 0 where
  zero : Even 0

abbrev pub Within : ℕ → ℕ → Type 0
Within a b = (a ≤ b) × (0 ≤ b)

abbrev pub Millis : Type 0
Millis = ℕ

abbrev pub Rows : Type 0
Rows = List Key × ℕ

abbrev pub Keyed : Type 0
Keyed = Key × ℕ

abbrev pub Size : Type 0
Size = Type 0 × Key

abbrev Loop : Type 0
Loop = Pool

abbrev Pool : Type 0
Pool = Loop

abbrev pub Same {A : Type 0} : A → A → Type 0
Same a b = a ≡ b

unsigned : Type 0

abbrev pub Picked {n : ℕ} : Type 0
Picked {n = k} = Key

abbrev mutual
  Odd : ℕ → Type 0
  Odd (suc n) = Even n
  data Inside : Type 0 where
    x : Inside

-- data Commented : Type 0 where
text = "
data Quoted : Type 0 where
"
{-
data Hidden : Type 0 where
-}
""",
        "a/specs/Lemmas.antt": "pub data Lemma : Type 0 where\n", "a/lemmas/Sums.antt": "pub data Sum : Type 0 where\n",
        "a/specs/Part/One.antt": "pub record Part (n : ℕ) : Type 0 where\n",
        "a/proofs/Lib.antt": "mod Main\nmod Names\nfrom RattleGenerated.Prelude use ℕ\n",
        "a/proofs/Names.antt": """pub from RattleGenerated.Prelude use ℕ as Count, List as Seq
pub from Rattle.a.specs use Even as Fine
pub from Rattle.a.proofs.Main use Round as Trip
""",
        HERE: """from RattleGenerated.Prelude use ℕ, List, ◌≤◌, ◌≡◌
from Rattle.a.types use Key, State as Mode, openapi-FieldDecl, deep-Inner, Commented, Hidden, Quoted, Ke
from Rattle.a.specs use Even, Within, Millis, Rows, Keyed, Size, Loop,
    Same, unsigned, Odd, Inside, Picked
from Rattle.a.specs use Commented as C1, Quoted as Q1, Hidden as H1
from Rattle.a.specs.Lemmas use Lemma
from Rattle.a.specs.Lemmas.Sums use Sum
from Rattle.a.specs.Part.One use Part
from Rattle.a.crate.proofs.Names use Count, Seq, Fine as Finer, Trip as Round
use Rattle.a.specs as S
use RattleGenerated.Prelude as P
from Rattle.b.specs use Even as Other, Missing, Even as Both
from Rattle.b.specs use *
from Rattle.c.specs use Deep
from Rattle.e.specs use Low
from Rattle.gone.specs use Gone
from std.vec use Vec
from Unknown.place use Thing

data Mine : Type 0 where
  mine : Mine

data Both : Type 0 where
data Twice : Type 0 where
Twice : Type 0
data Again : Type 0 where
data Again : Type 0 where

shadow : (Var : Type 0) → Var → Var
shadow Var x = x
data Var : Type 0 where
""",
        "b/specs/Lib.antt": "pub data Even : ℕ → Type 0 where\npub data Starred : Type 0 where\n",
        "deep/c/specs/Lib.antt": "pub data Deep : Type 0 where\n", "e/specs/Lib.antt": "pub data Low : Type 0 where\n",
        "gone/specs/Lib.antt": "pub data Gone : Type 0 where\n",
        "a/proofs/Signs.antt": "data ◌≤◌ : ℕ → ℕ → Type 0 where\nabbrev ◌≡◌ : ℕ → ℕ → Type 0\na ≡ b = ℕ\ndata ◌with◌ : ℕ → ℕ → Type 0 where\ndata Key : Type 0 where\n",
        "a/proofs/Nested.antt": "{- a {- b -}\ndata Mine : Type 0 where\n-}\n",
    }

    def check(self, terms, want, here=HERE, message="", computed=False, files=FILES, target="//a:a"):
        crates = Sources(target, files)
        for term in terms:
            with self.subTest(term):
                self.assertIs(crates.concerns(term, here, message, computed), want)

    def test_what_a_crate_defines(self):
        self.check(("Key", "Mode", "openapi-FieldDecl", "deep-Inner", "Mine", "Even 3", "Within 1 2", "Keyed", "Picked", "Same a b", "Odd 3", "Inside", "Lemma", "Sum", "Part 3", "Finer n", "S.Even 2",
                    "Other 3", "Starred", "Deep", "Low", "Rattle.a.specs.Even 3", "Rattle.a.types.Key", "Rattle.a.crate.proofs.Main.Mine", "Even (f (List ℕ))"), True)
        self.check(("Main.Mine", "Names.Fine 2"), True, here="a/proofs/Lib.antt")
        self.check(("Signs.Key",), False, here="a/proofs/Lib.antt")   # it has no `mod Signs`

    def test_a_function_a_pair_or_a_sum_with_one_as_a_part(self):
        self.check(("Key → ℕ", "ℕ → Key", "ℕ × Key", "Key ⊎ ⊤", "(k : Key) → ℕ", "(n m : ℕ) (k : Key) → ℕ", "{k : Key} → ℕ", "(Key)", "Even 3 ↔ a ≡ b", "a ≤ 3 → Even a", "⦃k : Key⦄ → ℕ"), True)
        self.check(("a ≤ b × b ≤ a", "(n : ℕ) → n ≤ 3", "a ≡ b ⊎ b ≡ a", "a ≡ b ↔ b ≡ a", "List Key", "Option (Even 3)", "ℕ × List Key", "(n : ℕ) → List Key"), False)
        self.check(("a ≤ b × b ≤ a", "(n : ℕ) → n ≤ 3", "a ≤ b → ⊥"), True, computed=True)

    def test_relations_of_the_language(self):
        self.check(("a ≡ b", "a ≢ b", "a ≤ b", "a < b", "a ≥ b", "a > b", "a ≤ℤ b", "a <ℤ b", "a ≥ℤ b", "a >ℤ b", "f a + 1 ≤ g (x ≡ y)", "List ℕ ≡ List Bool", "◌≡◌ {A = ℕ} a b", "Path ℕ a b",
                    's ≡ "a → b"', "xs ≡ []", "(a ≡ b)"), True)
        self.check(("a ∈ b", "a ≡ b ≡ c", "a ≅ b", "Path 1 2", "a + b", "Key + b", "λ a. a ≡ b"), False)
        # A sign of the crate's own that looks the same
        self.check(("a < b", "Key"), True, here="a/proofs/Signs.antt")
        self.check(("a ≤ b", "a ≡ b", "Key with b", "a with b"), False, here="a/proofs/Signs.antt")

    def test_what_is_not_known(self):
        self.check(("Type 0", "Type", "⊤", "⊥", "Unit {0}", "ℕ", "Bool", "List Key", "Vec", "Vec Key", "Fin 3", "Unknown", "Unknown 2", "S.Unknown", "Z.Key", "Rattle.a.specs.Unknown", "Rattle.none.specs.Even 3",
                    "Rattle.a.specs", "P.ℕ", "Thing", "x", "", "3"), False)
        self.check(("Millis", "Rows", "Size", "Count", "Seq Key", "unsigned", "Loop", "Round", "Missing", "Gone", "C1", "Q1", "H1", "Commented", "Hidden", "Quoted", "Twice", "Again", "Both", "Ke", "Var"), False)
        self.check(("Key × Type 0", "Type 0 → Key", "(A : Type 0) → Key", "Key × (ℕ → Type 1)"), False)
        self.check(("Mine", "a ≤ b", "a < b"), False, here="a/proofs/Nested.antt")
        self.check(("Mine", "Key"), False, here="a/proofs/None.antt")
        self.check(("Key", "Even 3"), False, files={})

    # A file that uses `Key` and `State`, which it imports, and binds or hides neither
    PLAIN = """from RattleGenerated.Prelude use ℕ, ◌≤◌
from Rattle.a.types use Key, State
from Rattle.a.specs use Even
infixl 20 ◌⊙◌
pub ◌⊙◌ : ℕ → Key → State → ℕ
n ⊙ k = λ s. n

plain : (k : Key) →
    State → ℕ
plain k s = go k where
  go : Key → State →
      Key
  go x y = let z : State = y in
    x
  other : State → Key
  other (y , z) = x
  third = let a = f Key State in let b = a in b
  named : Key {a = z} → State {a = z} {b = z} →
      Key {a = z}
  fourth = let z : ℕ
      → Key → State = y in z

data Row : Type 0 where
  row : Key → State → Row
"""

    def test_a_name_that_may_be_a_variable(self):
        """`State` in a file that also binds it, wherever that is, can mean the variable. `Key` means the struct."""
        here = "a/proofs/Var.antt"
        self.check(("Key", "State"), True, here=here, files={**self.FILES, here: self.PLAIN})
        for text in ("f : ℕ\nf = go where\n  go State x = x\n", "mod _ (n : ℕ) where\n  g : ℕ\n  g = n\n  go : ℕ → ℕ\n  go State x = x\n", "State ⊙ k = k\n", "mod _ where\n  State = ℕ\n", "f : ℕ\nf = go where\n  State = ℕ\n", "mod _ where\n  ◌⊕◌ : ℕ → ℕ\n  State ⊕ k = k\n",
                     "f : ℕ\nf = go where\n  go x\n    State = x\n", "f : ℕ\nf = go where\n  go State\n    x = x\n", "f : ℕ\nf = go where\n  go {A = ℕ} State\n    x = x\n", "f : ℕ\nf = go where\n  go {A = State} = x\n", "f : ℕ\nf x (State , y) = x\n", "f : ℕ\nf = a where go State = x\n", "f : ℕ\nf = a where go State {A = x} y = x\n", "f : ℕ\nf = a where go {A = State} = x\n",
                     "f : ℕ\nf = let (State , x) = p in x\n", "f : ℕ\nf = let (State ,\n  x) = p in x\n", "f : ℕ\nf = g (let a = b; (State , c) = p in x)\n", "f : ℕ\nf = do State ← p\n",
                     "f : ℕ\nf = λ (x : S.Even) State. x\n", "f : ℕ\nf = λ State. x\n", "f : (State : Type 0) → ℕ\n", "f : ℕ\nf = elim p [ (a , State) ↦ a | b ↦ b ]\n", "f : ℕ\nf = elim p [\n    a ↦ a\n  | inl State ↦ b ]\n",
                     "f : ℕ\nf = go where\n  go (x : ℕ) State = x\n"):
            with self.subTest(text):
                files = {**self.FILES, here: self.PLAIN + text}
                self.check(("State", "Key × State"), False, here=here, files={**files, here: files[here].replace("Key", "ℕ")})
                self.check(("Key",), True, here=here, files=files)
        # The clause of an operator can begin with a name that the file defines, and binds it
        mine = "from Rattle.a.types use Key\nState : Type 0\nState = Key\nmod _ where\n  ◌⊕◌ : ℕ → ℕ\n◌⊙◌ : ℕ → ℕ\n"
        for text, want in (("", True), ("State ⊙ k = k\n", False), ("  State ⊕ k = k\n", False), ("  (State , x) ⊕ k = k\n", False), ("f : ℕ\nf = let (State , x) = p in x\n", False),
                           ("f : ℕ\nf = let (State ,\n    x) = p in x\n", False), ("f : ℕ\nf =\n  State ← p\n", False), ("f : ℕ\nf = g; State = k\n", False), ("f : ℕ\nf = let State\n      = k in k\n", False), ("f : ℕ\nf = let State = k in k\n", False)):
            with self.subTest(text):
                self.check(("State",), want, here=here, files={**self.FILES, here: mine + text})
        # The type itself can bind it
        self.check(("(State : ℕ) → State", "(State : ℕ) → State → ℕ", "(a State : ℕ) → State", "{State : ℕ} → State × ℕ", "⦃State : ℕ⦄ → State", "(State : ℕ) → (State)"), False, here=here, files={**self.FILES, here: self.PLAIN})
        self.check(("(s : ℕ) → State", "(State : ℕ) → Key"), True, here=here, files={**self.FILES, here: self.PLAIN})
        # Read for safety as if they bound it, though they do not
        for text in ("f : ℕ\nf = λ (z : State). z\n", "f : ℕ\nf = elim p [ State.A ↦ a | b ↦ b ]\n"):
            with self.subTest(text):
                self.check(("State",), False, here=here, files={**self.FILES, here: self.PLAIN + text})

    def test_a_name_that_indented_text_hides(self):
        here = "a/proofs/Hides.antt"
        star = self.PLAIN.replace("types use Key, State", "types use Key") + "from Rattle.b.specs use *\nuse Rattle.a.specs as S\n"
        self.check(("Starred", "S.Even 1", "Key", "Even 1", "ℕ × Starred"), True, here=here, files={**self.FILES, here: star})
        for text in ("  abbrev pub Starred : Type 0\n  Starred = ℕ\n", "  Starred : Type 0\n", "  a Starred : Type 0\n", "  Starred {n : ℕ} : Type 0\n", "  unfoldable pub from RattleGenerated.Prelude use\n    ℕ as Starred\n", "  open R use Starred\n", "  open R use\n    a,\n\n    Starred\n", "  instance data Starred where\n", "  f = a where Starred : Type 0\n", "  f = a where x : ℕ; Starred : Type 0\n", "  data Starred where\n", "  pub record Starred\n    : Type 0 where\n",
                     "  from RattleGenerated.Prelude use ℕ as Starred\n", "  pub from RattleGenerated.Prelude use List,\n    ℕ as Starred\n", "  from Sub use *\n", "  use Rattle.b.specs as Starred\n"):
            with self.subTest(text):
                files = {**self.FILES, here: star + "mod _ where\n" + text}
                self.check(("Starred", "ℕ × Starred"), False, here=here, files=files)
                self.check(("Key",), "*" not in text, here=here, files=files)
                # and so for a file that has the name from there
                there = "a/proofs/There.antt"
                self.check(("Starred",), False, here=there, files={**files, there: "from Rattle.a.crate.proofs.Hides use Starred\n"})
        for text, name in (("mod _ where\n  use RattleGenerated.Prelude as S\n", "S.Even 1"), ("open R use Starred, ◌+◌\n", "Starred"), ("pub open R use a,\n  Starred\n", "Starred")):
            with self.subTest(text):
                self.check((name,), False, here=here, files={**self.FILES, here: star + text})
        self.check(("Even 1", "Key"), True, here=here, files={**self.FILES, here: star + "f : ℕ\nf = from where\n  from : Key → ℕ\n  from c = c\n"})   # a function called `from`

    def test_a_line_in_a_form_that_is_not_read(self):
        """It can bring or declare a name that covers what a `use *` brings. That name is not known then, and the others are."""
        here = "a/proofs/Forms.antt"
        star = "from Rattle.a.types use Key\nfrom Rattle.b.specs use *\n"
        self.check(("Starred", "Key"), True, here=here, files={**self.FILES, here: star + "ruleset rules = (Starred , Key)\nplain : Key\nunfolding Starred , Key\nplain = f Starred\ninfixl 6 ◌⊙◌\n"})
        for text in ("from Rattle.a.specs use Part.Starred\n", "from RattleGenerated.Prelude use List, ℕ as «Starred»\n", "from RattleGenerated.Prelude use syntax Starred\n", "use RattleGenerated.Prelude.{ℕ as Starred}\n",
                     "use RattleGenerated.Prelude.{\n  List,\n  ℕ as Starred}\n", "from Rattle.a.specs {0} use Starred\n", "from Rattle.a.specs (f 1) use a,\n    Starred\n", "unfoldable pub from Rattle.a.specs use Starred\n", "use Rattle.a.specs.Starred\n",
                     "abbrev pub «Starred» : Type 0\n«Starred» = ℕ\n", "instance abbrev pub Starred : Type 0\nStarred = ℕ\n", "axiom pub Starred : Type 0\n", "axiom Starred {ℓ} : Type ℓ\n", "Starred Other : Type 0\n",
                     "ruleset Starred = (a , b)\n", "instances Starred = (a , b)\n", "pub unfolding Starred = (a , b)\n", "mod Starred (n : ℕ) where\n  a : ℕ\n", "pub mod Starred where\n  a : ℕ\n", "instance data Starred : Type 0 where\n",
                     "instance record Starred (n : ℕ) : Type 0 where\n", "mod _ where\n  a : ℕ\n  Other Starred : Type 0\n", "mod _ where\n  a : ℕ\n  Starred {ℓ} : Type ℓ\n", "mod _ (n : ℕ) where Starred : Type 0\n",
                     "mod _ where\n  record Starred (n : ℕ) : Type 0 where\n"):
            with self.subTest(text):
                self.check(("Starred",), False, here="a/proofs/Else.antt", files={**self.FILES, here: star + text, "a/proofs/Else.antt": "from Rattle.a.crate.proofs.Forms use Starred\n"})
                self.check(("Starred", "ℕ × Starred"), False, here=here, files={**self.FILES, here: star + text})
                self.check(("Key",), True, here=here, files={**self.FILES, here: star + text})
        self.check(("Starred", "Key"), False, here=here, files={**self.FILES, here: star + "from Rattle.a.specs {0} use *\n"})   # it can bring any name
        self.check(("Starred", "Key"), True, here=here, files={**self.FILES, here: star + "mod _ where\n  from Rattle.a.specs {0} use Other\n  plain : f Starred Key\n"})
        self.check(("Rattle.a.types.Key",), True, here=here, files={**self.FILES, here: star})
        self.check(("Rattle.a.types.Key",), False, here=here, files={**self.FILES, here: star + "mod _ where\n  Rattle : Shape\n"})
        self.check(("a ≤ b", "a < b"), False, here=here, files={**self.FILES, here: "from Rattle.b.specs use ◌≤◌\nfrom RattleGenerated.Prelude use ◌+◌ as «<»\nuse M.{◌<◌}\n"})

    def test_what_a_glob_brings(self):
        """`from M use *` brings the names that M has with a `pub` in front, and no others."""
        here, there, deep = "a/proofs/Glob.antt", "a/proofs/Glob/Sub.antt", "a/proofs/Glob/Sub/Deep.antt"
        glob, known = "mod Sub\nfrom Sub use *\n", "pub data Name : Type 0 where\n"
        for text, want in ((known, True), ("pub record Name : Type 0 where\n", True), ("abbrev pub Name : Type 0\nName = 1 ≤ 2\n", True), ("abbrev mutual\n  first : ℕ\n  pub Name : Type 0\n  Name = 1 ≤ 2\n", True),
                           ("data Name : Type 0 where\n", False), ("record Name : Type 0 where\n  pub a : ℕ\n", False), ("abbrev Name : Type 0\nName = 1 ≤ 2\n", False), ("abbrev mutual\n  first : ℕ\n  Name : Type 0\n  Name = 1 ≤ 2\n", False),
                           ("pub from Rattle.a.types use Key as Name\n", True), ("from Rattle.a.types use Key as Name\n", False), ("mod Deep\npub from Deep use *\n", True), ("mod Deep\nfrom Deep use *\n", False)):
            with self.subTest(text):
                files = {**self.FILES, here: glob, there: text, deep: known}
                self.check(("Name", "ℕ × Name"), want, here=here, files=files)
                self.check(("Name",), True, here=there, files=files)
                self.check(("Name",), True, here="a/proofs/There.antt", files={**files, "a/proofs/There.antt": "from Rattle.a.crate.proofs.Glob.Sub use Name\n"})
        self.check(("a ≤ b",), False, here=here, files={**self.FILES, here: glob, there: "data ◌≤◌ : ℕ → ℕ → Type 0 where\n"})
        two = {**self.FILES, here: "mod Sub\nmod More\nfrom Sub use *\nfrom More use *\n", there: known, "a/proofs/Glob/More.antt": "pub data Other : Type 0 where\n"}
        self.check(("Name", "Other"), True, here=here, files=two)   # only one of the two has it
        self.check(("a ≤ b",), True, here=here, files={**self.FILES, here: glob, there: "mod Deep\nfrom Deep use *\n", deep: known})   # none of them has `◌≤◌`

    def test_an_operator_that_is_not_the_languages(self):
        """It can stand for either side and bind looser than `×`, so a type with one is not known."""
        here, there = "a/proofs/Ops.antt", "a/proofs/Ops/Sub.antt"
        head = "from RattleGenerated.Prelude use ℕ, ◌≤◌, ◌+◌, ◌⊎◌\nfrom Rattle.a.types use Key\n"
        ops = "infixl 1 ◌of◌\npub ◌of◌ : Type 0 → Type 0 → Type 0\nA of B = A\n"
        terms = ("Key of ℕ", "ℕ × Key of ℕ", "ℕ of Key × Key", "ℕ of 0 ≤ 1", "(ℕ of ℕ) × (ℕ of ℕ × Key)", "Key → ℕ of ℕ", "Key × (ℕ of ℕ)")
        self.check(terms[:5], True, here=here, files={**self.FILES, here: head})   # `of` is a name like others there
        for text, below in ((ops, ""), ("from Rattle.a.crate.proofs.Ops.Sub use ◌of◌\n", ops), ("mod Sub\nfrom Sub use *\n", ops), ("mod _ (◌of◌ : Type 0 → Type 0 → Type 0) where\n  infix 1 ◌of◌\n", ""), ("mod Sub\nfrom Sub use *\n", "mod _ where\n  infixl 1 ◌of◌\n  pub ◌of◌ : Type 0\n"),
                            ("mod Sub\nfrom Sub use *\n", "{- {- a -} -}\n" + ops)):
            with self.subTest(text, below=below):
                self.check(terms, False, here=here, files={**self.FILES, here: head + text, there: below})
                self.check(("Key", "f (Key of ℕ) ≤ 1"), True, here=here, files={**self.FILES, here: head + text, there: below})
        self.check(terms, False, here=here, files={**self.FILES, here: head, there: ops}, message="(to paste this, add: from Rattle.a.crate.proofs.Ops.Sub use ◌of◌)")
        for text in ("mod Sub\n", "use Rattle.a.crate.proofs.Ops.Sub as Sub\n"):   # the module in front of the operator's first part
            self.check(("ℕ Sub.of Key × Key",), False, here=here, files={**self.FILES, here: head + text, there: ops})
            self.check(("Key Sub.on × Key",), True, here=here, files={**self.FILES, here: head + text, there: ops})
        # The language's own signs, by another meaning
        self.check(("a + b ≤ c", "ℕ ⊎ Key", "Key × a ≤ b"), True, here=here, files={**self.FILES, here: head})
        for text, term in (("pub ◌+◌ : Type 0 → Type 0 → Type 0\nA + B = A\n", "ℕ + 0 ≤ 1"), ("from std.x use ◌on◌ as ◌+◌\n", "ℕ + 0 ≤ 1"), ("abbrev ◌⊎◌ : Type 0 → Type 0 → Type 0\nA ⊎ B = ℕ\n", "ℕ ⊎ Key"), ("from std.x use ◌≤◌ as ◌⊎◌\n", "ℕ ⊎ Key"), ("from std.x use ◌on◌ as ◌≤◌\n", "0 ≤ 1")):
            with self.subTest(text):
                self.check((term,), True, here=here, files={**self.FILES, here: "from Rattle.a.types use Key\n"})
                self.check((term,), False, here=here, files={**self.FILES, here: "from Rattle.a.types use Key\n" + text})
        self.check(("a ≤ b",), True, here=here, files={**self.FILES, here: "from RattleGenerated.Prelude use ◌<◌ as ◌≤◌\n"})

    def test_a_relation_that_may_be_a_variable(self):
        here = "a/proofs/Rel.antt"
        for text, terms in (("f : ℕ\nf ◌≤◌ x = x\n", ("0 ≤ 1", "◌≤◌ 0 1")), ("mod _ (◌≤◌ : ℕ → ℕ → Type 0) where\n  infix 50 ◌≤◌\n", ("0 ≤ 1", "◌≤◌ 0 1")), ("f : ℕ\nf Path x = x\n", ("Path 1 2 3",))):
            with self.subTest(text):
                self.check((*terms, "0 < 1"), True, here=here, files={**self.FILES, here: ""})
                self.check(terms, False, here=here, files={**self.FILES, here: text})
                self.check(("0 < 1",), True, here=here, files={**self.FILES, here: text})
        self.check(("(◌≤◌ : Shape) → 0 ≤ 1", "(◌≤◌ : ℕ → ℕ → Type 0) → 0 ≤ 1", "(Path : ℕ) → Path 1 2 3", "≤ 0 1"), False, here=here, computed=True, files={**self.FILES, here: ""})
        self.check(("(a : ℕ) → 0 ≤ 1", "(a : ℕ) → Path 1 2 3"), True, here=here, computed=True, files={**self.FILES, here: ""})

    def test_a_field_of_a_value(self):
        """`Sub.Starred` is a field if `Sub` is a value, though a module `Sub` has a type of that name."""
        here, there = "a/proofs/Field.antt", "a/proofs/Field/Sub.antt"
        files = {**self.FILES, there: "mod Low\npub data Starred : Type 0 where\n", "a/proofs/Field/Sub/Low.antt": "pub data Starred : Type 0 where\n"}
        for text in ("mod Sub\n", "use Rattle.a.crate.proofs.Field.Sub as Sub\n"):
            self.check(("Sub.Starred", "ℕ × Sub.Starred"), True, here=here, files={**files, here: text})
            for value in ("f : ℕ\nf Sub x = x\n", "f : ℕ\nf = λ Sub. x\n", "Sub : Shape\nSub = s\n", "from Rattle.a.specs use Even as Sub\n", "mod _ where\n  Sub : Shape\n"):
                with self.subTest(text + value):
                    self.check(("Sub.Starred", "ℕ × Sub.Starred"), False, here=here, files={**files, here: text + value})
            self.check(("(Sub : Shape) → Sub.Starred",), False, here=here, files={**files, here: text})
        low = "Rattle.a.crate.proofs.Field.Sub.Low.Starred"
        self.check((low, "Sub.Low.Starred"), True, here=here, files={**files, here: "mod Sub\n"})
        self.check((low, "Sub.Low.Starred"), False, here=here, files={**files, here: "mod Sub\n", there: "mod Low\npub Low : Shape\nLow = s\n"})

    def test_a_universe_under_a_name(self):
        here = "a/proofs/U.antt"
        text = "U : Type 1\nU = Type 0\nV : Type 1\nV = U\nW : ℕ → Type 1\nW 0 = U\nW n = Key\nfrom Rattle.a.types use Key, State\n"
        self.check(("U", "V", "W 0", "Key × U", "Key → V", "U → Key", "Key × W 0", "(k : Key) → U"), False, here=here, files={**self.FILES, here: text})
        self.check(("Key", "Key × ℕ"), True, here=here, files={**self.FILES, here: text})

    def test_definitions_that_are_not_known(self):
        """The right side of a clause has to be a claim or a type itself, or a function, a pair or a sum with one as a part."""
        here = "a/proofs/D.antt"
        text = "".join(f"{n} : ℕ → Type 0\n{n} {left} = {right}\n" for n, left, right in (
            ("Direct", "n", "n ≤ 4"), ("Cond", "n", "cond b (n ≤ 4) (n ≤ 9)"), ("Let", "n", "let m : ℕ = n in m ≤ 4"), ("Lets", "n", "let m : ℕ = n in m ≤ 4 × m ≤ 9"), ("Lams", "", "λ n. n ≤ 4 × n ≤ 9"), ("Where", "n", "n ≤ 4 × n ≤ m where\n  m = 4"), ("Lam", "", "λ n. n ≤ 4"), ("Not", "n", "¬ (n ≤ 4)"), ("All", "n", "Every (λ m. m ≤ n)"), ("Top", "0", "⊤")))
        text += "Top n = ⊥\nCell : ℕ → Type 0\nCell 0 = ℕ\nCell n = Direct n\nLocal : ℕ → Type 0\nLocal n = ℕ where\n  In : ℕ → Type 0\n  In m = m ≤ 4\n"
        self.check(("Direct 1", "Cell 0", "ℕ × Cell 0"), True, here=here, files={**self.FILES, here: text})   # one clause is enough
        self.check(("Cond 1", "Let 1", "Lets 1", "Lams 1", "Where 1", "Lam 1", "Not 1", "All 1", "Top 0", "In 1", "Equal {𝓁} ℕ a b"), False, here=here, files={**self.FILES, here: text})

    def test_a_type_that_was_cut(self):
        self.check(("Key , 1", "Key as x"), False)
        self.check(("Key…", "Even (1 …[90 bytes]… 2)", "a ≤ b + …[90 bytes]…", "Even (1", "Even 1)", 'a ≡ "bcd', "Key × …[9 bytes]… × ℕ"), False)

    def test_a_name_in_the_line_to_paste(self):
        line = "(to paste this, add: from Rattle.a.specs use Even as Fits,\n  Within; use Rattle.b.specs as B; from RattleGenerated.Prelude use ℕ as Tally)"
        self.check(("Fits 3", "Within 1 2", "B.Starred"), True, here="a/proofs/Names.antt", message=line)
        self.check(("Tally", "Even 3", "B.Even…"), False, here="a/proofs/Names.antt", message=line)
        self.check(("Fits 3",), False, here="a/proofs/Names.antt")
        self.check(("Fits 3", "Within 1 2", "B.Starred"), False, here="a/proofs/Nested.antt", message=line)   # nothing is known in that file
        self.check(("Lemma",), False, here="a/proofs/Names.antt", message="(to paste this, add: from Rattle.a.specs.Lemmas use Lemma, Sums.Lemma)")

    def test_which_crates_are_read(self):
        self.assertEqual(Sources("//a:a", self.FILES)._folders, {"a": "a", "b": "b", "c": "deep/c", "e": "e"})
        self.assertEqual(Sources("//a:none", self.FILES)._folders, {})
        two = {**self.FILES, "x/b/BUILD.bazel": self.LIB.format("b", ""), "x/b/specs/Lib.antt": "pub data Even : ℕ → Type 0 where\n", "e/BUILD.bazel": self.LIB.format("e.part", '"//x/b:b"')}
        self.check(("Other 3", "Starred"), False, files=two)   # two crates of one name: which one is meant is not known
        self.check(("Even 3", "Low"), True, files=two)
        # The copy of a crate that a planted bug is in has the name of the crate that the copy is of
        copied = {"build/run/" + path: text for path, text in self.FILES.items() if path.startswith("a/")}
        copied["build/run/a/BUILD.bazel"] = self.LIB.format("a", '"//e:e.part"')
        both = {**self.FILES, **copied, "e/BUILD.bazel": self.LIB.format("e.part", '"//a:a"')}
        both["build/run/a/proofs/Main.antt"] += "data New : Type 0 where\n"
        self.check(("New", "Rattle.a.crate.proofs.Main.New"), True, files=both, here="build/run/a/proofs/Main.antt", target="//build/run/a:a")

    def test_the_files_are_read_from_the_disk(self):
        os.makedirs(TMP, exist_ok=True)
        with tempfile.TemporaryDirectory(dir=TMP) as d:
            for path, text in (("a/BUILD.bazel", self.LIB.format("a", "")), ("a/proofs/A.antt", "data Mine : Type 0 where\n")):
                os.makedirs(os.path.dirname(os.path.join(d, path)), exist_ok=True)
                with open(os.path.join(d, path), "w", encoding="utf-8") as f:
                    f.write(text)
            with open(os.path.join(d, "a/proofs/Bytes.antt"), "wb") as f:
                f.write(b"data Mine : Type 0 where\n\xff")
            crates = claims.Crates(d, "//a:a")
            self.assertEqual([crates.concerns("Mine", f"a/proofs/{x}.antt") for x in ("A", "B", "Bytes")], [True, False, False])


class PlantedBuild(unittest.TestCase):
    """What `--planted` counts as built, refused and accepted, with a stand-in for Bazel."""

    GOAL = ("ERROR: /m/{pkg}/BUILD.bazel:1:12: Checking the theorem of {target} failed: (Exit 1)\n"
            "error: `spend` has goals that its tactic doesn't prove\n  --> {pkg}/src/lib.rt:3:1\n"
            "  goal ensures, line 3 : a = b\n\nfound 1 error\n")
    PROOF = ("ERROR: /m/{pkg}/BUILD.bazel:1:12: Checking the theorem of {target} failed: (Exit 1)\n"
             "error: grind found no proof\n  --> {pkg}/proofs/P.antt:7:3\n  |\n7 |   key = grind (a)\n  |   ^\n\nfound 1 error\n")

    def planted(self, unchanged, mutated, code=1, files=(), **entry):
        """The step's status, and the status of its one bug (None: nothing counted)."""
        os.makedirs(SCRATCH_ROOT, exist_ok=True)
        mod = tempfile.mkdtemp(dir=SCRATCH_ROOT)
        crate = os.path.join(mod, "c")
        os.makedirs(crate)
        bug = dict({"name": "b", "file": "lib.rt", "old": "good", "new": "bad"}, **entry)
        for path, text in (("MODULE.bazel", ""), ("verify.sh", ""), ("c/" + os.path.normpath(bug["file"]), "good"), ("c/planted.json", json.dumps([bug])),
                           ("c/BUILD.bazel", 'rattle_library(\n    name = "c",\n)\n'),
                           ("build/agent-planted/mine", "keep"), *files):
            os.makedirs(os.path.dirname(os.path.join(mod, path)), exist_ok=True)
            open(os.path.join(mod, path), "w").write(text)

        def bazel(argv, cwd, **_):
            target = argv[-1]
            pkg = target[2:].split(":")[0]
            is_bug = open(os.path.join(cwd, pkg, bug["file"])).read() == "bad"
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
        self.first = s["results"][0].get("first_goal_or_error") if "results" in s else None
        return s["status"], s["results"][0]["status"] if "results" in s else None

    def test_what_counts_as_refused(self):
        built = "Target {target} up-to-date:\n"
        theorem = "ERROR: /m/{pkg}/BUILD.bazel:1:12: Checking the theorem of {target} failed: (Exit 1)\n"
        ok, bad = ("passed", "refused"), ("failed", "invalid")
        self.assertEqual(self.planted(built, self.GOAL), ok)
        self.assertEqual(self.planted(built, self.GOAL, refused_by="spend"), ok)
        with self.subTest("another proof"):
            self.assertEqual(self.planted(built, self.GOAL, refused_by="other"), bad)
        two = self.GOAL.replace("\nfound 1 error\n", "\n" + self.GOAL.split("\n", 1)[1].replace("`spend`", "`refund`").replace("1 error", "2 errors"))
        for name, want in (("spend", ok), ("refund", ok), ("other", bad), ("spen", bad), ("spend, refund", bad)):   # any proof that failed, by its whole name
            with self.subTest("two proofs failed", name=name):
                self.assertEqual(self.planted(built, two, refused_by=name), want)
        self.assertEqual(self.planted(built, self.GOAL, refused_by="spen"), bad)
        self.assertEqual(self.planted(built, self.PROOF, refused_by="c/proofs/P.antt: key = grind (a)"), ok)
        self.assertEqual(self.planted(built, built, code=0), ("failed", "accepted"))
        self.assertEqual(self.planted(built, built, code=0, refused_by="spend"), ("failed", "accepted"))   # a name does not make an accepted bug refused
        for other in ("Build completed\n",):
            self.assertEqual(self.planted(built, other, code=0), bad, other)
        for other in ("", "warning: slow disk\nServer terminated abruptly\n",
                      theorem + "error: expected `u64`, found `bool`\n\nfound 1 error\n",
                      theorem + "error: could not write x: No space left on device\n\nfound 1 error\n",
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

    TARGET = "//b/money:m"

    def step(self, *errors, target=TARGET, step="theorem", ended="(Exit 1)", end="found 1 error\n"):
        """A composed failed step, laid out as in the fixtures."""
        return (f"ERROR: /m/b/money/BUILD.bazel:8:15: Checking the {step} of {target} failed: {ended}: rattle failed: error executing X\n"
                "\nUse --sandbox_debug to see verbose messages from the sandbox\n" + "".join(errors) + end)

    def error(self, message, *below, file="b/money/proofs/A.antt", line=48, source="let s = grind (h) in"):
        return (f"error: {message}\n  --> {file}:{line}:9\n   |\n{line} |     {source}\n   |         ^^^^^\n"
                + "".join(f"      {x}\n" for x in below) + "\n")

    # The crate of the composed errors, with one more below it
    CRATE = {
        "b/money/BUILD.bazel": 'rattle_library(\n    name = "m",\n    deps = ["@rattle//library/std", "//rules:rules"],\n)\n',
        "rules/BUILD.bazel": 'rattle_library(\n    name = "rules",\n)\n',
        "rules/specs/Lib.antt": "pub data Allowed : ℕ → Type 0 where\n  yes : (n : ℕ) → Allowed n\n",
        "b/money/src/lib.rt": "pub struct Key {\n    a: u64,\n}\npub enum Params { A }\n",
        "b/money/specs/Lib.antt": """from RattleGenerated.Prelude use ℕ, List, ◌≡◌, ◌≤◌
pub data Good : Option ℕ → Type 0 where
  good : (a : ℕ) → Good (Some a)

pub data Mark (s : String) : Type 0 where
  mark : Mark s

abbrev pub SwInv : ℕ → ℕ → Type 0
SwInv n a = (n ≤ a) × (0 ≤ a)
""",
        "b/money/proofs/A.antt": """from RattleGenerated.Prelude use ℕ, List, ◌≡◌, ◌≤◌
from Rattle.m.types use Key, Params
from Rattle.m.specs use Good, Mark, SwInv
from Rattle.rules.specs use Allowed
use Rattle.m.types as P

pub data IsSmall : ℕ → Type 0 where
  one : IsSmall 1

abbrev Two : Type 0
Two = IsSmall 2
"""}

    def refusals(self, output, code=1, target=TARGET, prefix="b/", edited=None, crates=None):
        output += "INFO: Found 1 target...\nUse --verbose_failures to see the command lines\nERROR: Build did NOT complete successfully\n"
        return ak_check.failed_proofs({"exit": code, "output": output}, target, prefix, edited, crates or Sources(self.TARGET, self.CRATE))

    OPEN = ("error: `spend` has goals that its tactic doesn't prove\n  --> b/money/src/lib.rt:3:1\n  |\n3 | fn spend()\n  | ^\n"
            "    goal returns, line 3 : a = b\n\n")
    LINE = "money/proofs/A.antt: let s = grind (h) in"
    ADVICE = "check the values shown by hand: change the goal if they break it, or list a lemma that rules them out"
    # From a real log, where an open goal stood beside it
    STOPPED = ("`grind` stopped at its own limit of 4000000 steps (`steps n` at the end of a call of `grind` sets it, up to 12800000), "
               "so the goal may hold")

    def test_real_refusals(self):
        for log, target, prefix, want in (
                ("bazel-theorem-continuation.log", "//build/sign/money:cascabel_money", "build/sign/",
                 ["money/proofs/Answers.antt: let sign : part.neg ≡ (neg && ltb 0 part.minor) = grind only (made) in"]),
                ("bazel-theorem-types-differ.log", "//crypto:cascabel_crypto", "",
                 ["crypto/proofs/Answers.antt: let bv : blk ≡ block known.args.key.now (known.args.counter + b) known.args.nonce.now"
                  " = known.block-ks.ensures.value in"]),
                ("bazel-theorem-does-not-follow.log", "//ratelimit:cascabel_ratelimit", "",
                 ["ratelimit/proofs/Trace.antt: let win : windowed n w (sw_time L t ∷ h) ≡ true = grind (ok, i0, inv.3) in",
                  "ratelimit/proofs/Trace.antt: ex-sliding = refl", "ratelimit/proofs/Trace.antt: ex-backwards = refl"]),
                ("bazel-theorem-omega.log", "//civil:cascabel_civil", "",
                 ["civil/proofs/Civil.antt: omega (early.1, a.y.is, a.y-is, b.shifted_month.is, b.shifted_month-is, known.m.is,"]),
                ("bazel-theorem-types-are.log", "//build/agent-planted/run-mwifpdu1/ratelimit:cascabel_ratelimit", "build/agent-planted/run-mwifpdu1/",
                 ["ratelimit/proofs/Trace.antt: ex-backoff = (refl, refl, refl)"]),
                ("bazel-theorem-types-short.log", "//build/probe/core:cascabel_core", "build/probe/",
                 ["core/proofs/Lib.antt: (λ _. same_elements known.args.a.now known.args.b.now at, λ _. refl)"]),
                ("bazel-theorem-types-short-relations.log", "//build/probe/ratelimit:cascabel_ratelimit", "build/probe/",
                 ["ratelimit/proofs/Trace.antt: " + x for x in ("r01-not-equal a b c h = h", "r02-greater a b h = h",
                                                                "r03-greater a b c h = h", "r04-at-least a b c h = h")]),
                ("bazel-theorem-claims.log", "//build/probe/ratelimit:cascabel_ratelimit", "build/probe/",
                 ["ratelimit/proofs/Trace.antt: " + x for x in (
                     "t03-weaker-relation a b h = h", "t04-equation-for-less a b h = h",
                     "t07-another-constructor a b h = h",
                     "t08-constructor-at-an-argument a b s = s",
                     "t10-one-named-claim-for-another a b c h = h")]),
                ("bazel-theorem-shapes.log", "//build/agent-planted/run-_efgi_w3/ratelimit:cascabel_ratelimit", "build/agent-planted/run-_efgi_w3/",
                 ["ratelimit/proofs/Trace.antt: " + x for x in (
                     "p01-index = Small.one", "p02-index-below n s = Small.next n s", "p04-rw-alone a b p = rw (p)",
                     "p06-data-predicate a b s = s", "p08-record-predicate a b r = r", "p11-record-by-grind n a b = grind")]),
                ("bazel-theorem-index-short.log", "//build/agent-planted/run-venq_tkn/core:cascabel_core", "build/agent-planted/run-venq_tkn/",
                 ["core/proofs/Lib.antt: record { markup = known.element_bytes.ensures.markup IsMarkup.empty }"]),
                ("bazel-theorem-index-long.log", "//build/agent-planted/run-3zutoj99/richtext:cascabel_richtext", "build/agent-planted/run-3zutoj99/",
                 ["richtext/proofs/Answers.antt: (IsRich.h2 known.args.child (grind (known.headings.ensures.value, known.if-not-headings.is))"]),
                ("bazel-theorem-predicate-short.log", "//build/agent-planted/run-cs5rjwfb/core:cascabel_core", "build/agent-planted/run-cs5rjwfb/",
                 ["core/proofs/Lib.antt: (rw (known.as_slice.ensures.value) known.invariant_of-legend.markup) in"]),
                ("bazel-theorem-omega-field.log", "//build/agent-planted/run-1eo57a_i/civil:cascabel_civil", "build/agent-planted/run-1eo57a_i/",
                 ["date-impl-Date-from_day_number", "date-impl-Date-max", "date-impl-Date-add_days"]),
                ("bazel-theorem-cut-in-the-imports.log", "//build/agent-planted/run-zhmsogmt/ratelimit:cascabel_ratelimit", "build/agent-planted/run-zhmsogmt/", ["slide", "find"]),
                ("bazel-theorem-types-first-differ.log", "//build/agent-planted/run-mwifpdu1/ratelimit:cascabel_ratelimit", "build/agent-planted/run-mwifpdu1/",
                 ["ratelimit/proofs/Trace.antt: sw-case n w t (sw_log n w ts) (sw_hist n w ts) (sw_ok n w (sw_log n w ts) t) refl (sw-run n w ts)"]),
                ("bazel-contracts-lemmas.log", "//build/probe/ratelimit:cascabel_ratelimit", "build/probe/",
                 ["ratelimit/lemmas/Sums.antt: two-and-two = refl"]),
                ("bazel-theorem-equivalent-and-signed.log", "//build/probe/ratelimit:cascabel_ratelimit", "build/probe/",
                 ["ratelimit/proofs/Trace.antt: " + x for x in (
                     "s05-signed-bound n h = h", "s06-signed-at-most n h = h")]),
                ("bazel-theorem-static-invariant.log", "//build/agent-planted/run-lkd6pgd3/tz:cascabel_civil_tz", "build/agent-planted/run-lkd6pgd3/",
                 ["tz/src/data.rt: pub static UTC: Zone = Zone {"]),
                ("bazel-theorem-derived-function.log", "//build/agent-planted/run-j8h0mj27/ratelimit:cascabel_ratelimit", "build/agent-planted/run-j8h0mj27/",
                 ["RetryAfter-impl-Default-default"]),
                ("bazel-theorem-returns.log", "//ws:cascabel_ws", "", ["close_code_ok"]),
                ("bazel-theorem-overflow.log", "//ws:cascabel_ws", "", ["unmask"])):
            with self.subTest(log):
                self.assertEqual(ak_check.failed_proofs({"exit": 1, "output": fx(log)}, target, prefix, None, sources_of(target)), want)
                self.assertEqual(ak_check.failed_proofs({"exit": 1, "output": fx(log)}, "//json:cascabel_json", prefix), [])

    # What the checker prints of a text that it cannot read: real messages first, then others from its source
    SYNTAX = """expected an expression, found end of file
expected `in`, found `)`
expected `→` after the binders (a binder `(x : A)` needs `→`, or `×` for a Σ type), found name `->` (note: a function type is written with `→`, `A → B`)
expected a λ binder
this line starts at column 1, at or left of the enclosing block's column 1, but the `(` opened at 6:12 is still open; indent it past column 1
the `(` at 22:11 is never closed (reached end of file)
this is neither a signature `f : A` nor a definition `f … = e`: no `:` right after `same` or after one group of levels, and no `=` before `let`
tab character (U+0009): write spaces
whitespace character U+2028: only space and newline are allowed
a name with a mark, `x@1`, cannot stand in a source file: if `x` is yours, rename it
unterminated block comment `{-`
this text has no closing quote on its line; a text ends on its line: write `\\n` for a newline in it
an operand is missing at the end
an operand is missing before `+`
a tuple has at least two components; `(e)` is just `e`
`data` is a reserved word and cannot name a binder; choose another name
name `goal` cannot continue the declaration here
`;` cannot continue the declaration here
`where` cannot continue the statement here; a clause's `where` begins a line
a `from` line stands at the top of its file, above every declaration, fixity line and block
`same` is declared but not defined: a definition follows its signature
this clause follows the signature of `slide-prove` but does not define it (a clause is `slide-prove` applied to patterns, in prefix or operator form)
a definition needs its signature first (`g : A` on the line before its clauses)
expected `)` to close the `(` at 3:9, found `]`
expected `else` to continue `if_then_else_` begun here
expected `=`: a cofibration is an equation `r = s`, a connective, or a name
this line, at column 3, would be read as part of the inner block above
this line is indented under the header at 4:1 as a member would be, but that header does not end in `where`
this line was read as a continuation of the declaration above, which cannot go on with `,` — a new declaration starts at the block's column
this line begins at a block that stands further down, at line 40: move it below that block
U+0378 is not a character in Unicode 16.0, the version antt reads text by
right-to-left character U+05D0: displays lay out such characters from right to left
unexpected character `@`
`--` right after `)` is not a comment, and no name begins with `--`
`--` begins a comment; put a space before it
`{-` is one token, which opens a comment, so `f {◌}` finds no `{` here
a dot is part of a qualified name `M.f`, a projection `r.f` or `(g x).f`, or ends a binder
a dot with a brace right after it, `f.{x, y}`, cannot stand here
an escape `«»` with no name in it
a `»` with no `«` before it: the two enclose an escaped name
`«…»` is a whole name, or a whole part of one: put a `◌` or a space before it
a space cannot stand in an escaped name
`;` cannot stand in an escaped name
`_` is no name, escaped or not: it stands for what is left out
no name begins with `?`, escaped or not
a name such as `f.@unfolding` is how antt shows the body of `f`, and no text can write it
a name with `.@` in it, such as `f.@3`, is one that antt made
a name with the mark `@0` does not paste back
`+◌◌` is no operator's name: `◌` marks an argument place
`x.t` reads as a qualified name; a binder's dot is followed by a space
`0b12` is read as a numeral in binary, since it begins `0b`
in a numeral each `_` must stand alone between two digits: write `1_0`
a numeral's prefix is written in lower case: write `0xff`
a numeral after a numeral and a dot: a numeral has no fractional part
the numeral `99999999999` is too large for a universe level
`\\x` takes two hexadecimal digits, up to 7F
`\\u` takes one to six hexadecimal digits in braces
this is no Unicode scalar value: those are 0 to D7FF and E000 to 10FFFF
no such escape; the escapes are `\\n`
this `«` is not closed by a `»` on its line
this `)` closes nothing: the antt text that it stands in should end at a `}`
the antt text that begins here never ends: it should end at a `}`
`[]` is a name; the cases with nothing in them are written `[ ]`, with a space
in this place `[ x ]` is a cofibration, which takes no comma
the cases are separated by `|`, not `,`
several names go in parentheses, with commas: `unfolding K = (f, g)`
a signature declares a plain name; numeral `3` cannot be declared
no declaration begins with `do`: `do` is a reserved word
a constructor declares no level parameters of its own
a field declares no level parameters of its own
an axiom has no body, so `abbrev` has nothing to speak of
`pub` is written once
the marks are written in the order `pattern unfoldable abbrev pub`
`axiom` stands in front of a signature, `axiom f : T`
only a definition has a body: `unfoldable` stands in front of a definition's signature
the `unfolding` line stands on a line of its own under the signature
`unfolding` takes only names, on a line of its own
`axiom` cannot appear in a `where` block, which holds fixity declarations
a `where` block has at least one declaration; drop the `where`
a `use` line in a block cannot bring syntax or have a glob or `..`
this block is empty: indent its declarations below this line
this block takes no `pub`, as only a named one does
to open a block again, give each implicit parameter braces of its own
a block has no braces: write `mod X where`
a block begins `mod X … where`, with a name that is no reserved word
the file's own line takes no `pub`
a file has one line for its parameters: put these on the first
the parameters of a whole module `a.M` stand on a line `mod M {ℓ} (A : Type ℓ) where`
a module is applied as in `from a.b {ℓ, 0} t use x, y`
to give a module another name write `use a.b as N`
`open` is for a record value; to bring names of a block `X`, write `from X use f, g`
this list has no field to open; name at least one
the list of a `from` line takes no braces: write `from a.b use c, d`
a bare `*` cannot stand with other names
`..` makes that module's parameters this file's, and gives them no names
in a record, `open f use …` stands directly under the field `f`
a group follows its path with no space round the dot: `f.{x, y}`
`package` cannot follow `package.`: a library named `package` is written escaped
in a file's header `package.` stands only where the path of a `use` line begins
`f {` already opens the syntax imported at 3:1
`f g` cannot name syntax: a name is wanted
`f` is reserved here: it opens the syntax `f {◌}` from module `a.b`
`from` begins an import here, because a `use` follows it
a hole cannot stand among the arguments of a module
an implicit binder `{x : A}` can only begin a function type, `{x : A} → B`
an instance binder `⦃x : A⦄` can only begin a function type
`λ` here needs parentheses: it reaches as far right as it can
`←` binds one name: `(x : A) ← e`
in a statement of a `do` block `←` has one thing before it
this `do` block has no statement; it takes at least one
the last statement of a `do` block is an expression, which the block stands for in the end
this `;` is not needed, and not allowed
this `;` has no statement after it
`→` cannot follow a `do` block that ends a sequence
`×` cannot continue a Π telescope; write `(x : A) → (y : B) × C`
a projection is written right after a name or a term in parentheses
a binder's dot is followed by a space: `λ (x : A). t`
this is a record TYPE, and a pattern is wanted here
outside a `use` line, `..` stands only at the end of a record's pattern
`hcom` takes its cap before the tubes
this cannot continue the expression
no operator matches here
the expression on the left binds looser than this operator takes; parenthesize it
`if` begins an application of `if◌then◌` here, which must be parenthesized to be an argument
`then` is a name part of `if◌then◌` and cannot stand here
this section of `◌+◌` must be parenthesized to be an argument
this section needs an operand on its left; parenthesize it together with one
`¬◌` (level 3) begins an operand here that a tighter operator takes
a Σ binder `(x : A) ×` cannot follow an operand; it begins a type
a Σ type `(x : A) × …` in an operand position that binds tighter; parenthesize it
a dependent pair type `(x : A) × …` extends to the end of the expression it stands in
non-associative operators of one level side by side; parenthesize
operators of one precedence level whose associativity does not let them stand side by side
an argument in braces or in `⦃ ⦄` follows the function it is given to
a restriction `[ φ ↦ u ]` follows the type it restricts""".split("\n")

    def test_a_syntax_error_in_the_proof_text_makes_the_bug_invalid(self):
        built = "Target {target} up-to-date:\n"
        for log, step, file, goals in (("bazel-theorem-syntax-open-bracket.log", "theorem", "proofs/Answers.antt", 2), ("bazel-theorem-syntax-cut-file.log", "theorem", "proofs/Answers.antt", 2),
                                       ("bazel-theorem-syntax-below-the-source-line.log", "theorem", "proofs/Answers.antt", 2), ("bazel-theorem-syntax-signature-lost.log", "theorem", "proofs/Answers.antt", 1),
                                       ("bazel-contracts-syntax-in-lemmas.log", "contracts", "lemmas/Sums.antt", 0),
                                       ("bazel-contracts-syntax-cut-in-a-signature.log", "contracts", "lemmas/Sums.antt", 0), ("bazel-contracts-syntax-in-specs.log", "contracts", "specs/Lib.antt", 0)):
            text = fx(log)
            target = re.search(rf"^ERROR: .* the {step} of (\S+) failed: \(Exit 1\)", text, re.M)[1]
            package = target[2:].split(":")[0]
            with self.subTest(log):
                message, own = re.search(rf"^error: (.*)\n *--> {package}/(\S+?):", text, re.M).groups()
                self.assertEqual(own, file)
                self.assertEqual(ak_check.syntax_error({"exit": 1, "output": text}, target), message)
                self.assertEqual(ak_check.failed_proofs({"exit": 1, "output": text}, target, "", f"{package}/src/lib.rt"), [])
                self.assertEqual(self.planted(built, text.replace(target, "{target}").replace(package + "/", "{pkg}/"), file=file), ("failed", "invalid"))
                self.assertEqual(self.first, message)
                # The open goals beside it would count without it
                self.assertEqual(len(ak_check.failed_proofs({"exit": 1, "output": text.replace(f"{package}/{file}", f"{package}/src/lib.rt")}, target, "")), goals)

    def test_every_wording_of_a_syntax_error(self):
        for message in self.SYNTAX:
            for name, error in (("on the error line", self.error(message)), ("below the source line", self.error("mend the text", message)), ("after advice", self.error("mend the text — " + message))):
                with self.subTest(message, at=name):
                    self.assertTrue(diag.is_syntax_error(error))
        for step in ("theorem", "contracts"):
            for file, syntax in (("b/money/proofs/B.antt", True), ("b/money/lemmas/deep/B.antt", True), ("b/money/specs/B.antt", True), ("b/money/src/lib.rt", False), ("json/proofs/B.antt", False),
                                 ("b/money/tests/B.antt", False), ("b/money/proofs", False)):
                broken = self.error("expected an expression, found end of file", file=file)
                for name, output in (("before", self.step(broken, self.OPEN, self.error("`grind` found no proof"), step=step)), ("after", self.step(self.OPEN, self.error("`grind` found no proof"), broken, step=step))):
                    with self.subTest(file, step=step, at=name):
                        self.assertEqual(self.refusals(output), [] if syntax else ["spend", self.LINE])
        with self.subTest("in the step of another target"):
            self.assertEqual(self.refusals(self.step(self.error("expected an expression, found end of file", file="json/proofs/B.antt"), target="//json:j") + self.step(self.OPEN)), ["spend"])
        with self.subTest("a file cut at its end, with no source line to show"):
            self.assertEqual(self.refusals(self.step("error: expected an expression, found end of file\n --> b/money/proofs/B.antt:9:1\n  |\n9 |\n  | ^\n\n", self.OPEN)), [])

    def test_what_is_no_syntax_error(self):
        for message in ("expected type `ℕ`, but this has type `List ℕ`", "expected a type, but `x` has type `ℕ`", "`x` is not in scope; did you mean `y`?", "module `a.b` has no `x` that can be named from here",
                        "record `k` has no field `if-x`", "`true` is not a constructor of `ℕ`: it is a constructor of `Bool`", "this `more` lands at index `1` (position 1) but the expected type `Buffer 3` has `3` there",
                        "`f` has goals that proofs/ doesn't answer", "this tuple has 2 components but its type has 3", "the numeral `3` is checked against `Bool`, which gives numerals no meaning",
                        "`~>` is used as an operator but no fixity for it is in scope; declare one where it is declared", "nothing named `an operand is missing` is in scope", "of this call an operand is missing", self.ADVICE + " — `grind` found no proof"):
            with self.subTest(message):
                self.assertFalse(diag.is_syntax_error(self.error(message)))
        with self.subTest("the words on the source line"):
            self.assertFalse(diag.is_syntax_error(self.error("`grind` found no proof", source="expected an expression, found end of file")))
            self.assertFalse(diag.is_syntax_error(self.error("`grind` found no proof", source="— an operand is missing")))
            self.assertEqual(self.refusals(self.step(self.error("`grind` found no proof")) + "\nan operand is missing\n"), [self.LINE])

    def test_real_failures_that_refuse_nothing(self):
        for log in ("bazel-antt-unknown-name.log", "bazel-contracts-unknown-name.log", "bazel-not-analysed.log"):
            with self.subTest(log):
                self.assertEqual(ak_check.failed_proofs({"exit": 1, "output": fx(log)}, "//ws:cascabel_ws", ""), [])
        for log in ("bazel-theorem-stopped.log", "bazel-theorem-step-limit.log", "bazel-theorem-killed.log", "bazel-compile-error.log"):
            with self.subTest(log):
                self.assertEqual(ak_check.failed_proofs({"exit": 1, "output": fx(log)}, "//build/probe/money:cascabel_money", "build/probe/"), [])
        for log, folder, crate in (("bazel-theorem-types-short-open.log", "probe", "ratelimit"), ("bazel-contracts-types-short-in-src.log", "probe", "ratelimit"),
                                   ("bazel-theorem-missing-arguments.log", "agent-planted/run-ci8vmkmm", "ratelimit"),
                                   ("bazel-theorem-function-for-less.log", "agent-planted/run-fu5reuia", "jobs")):
            with self.subTest(log):
                self.assertIn("but this has type `", fx(log))
                target = f"//build/{folder}/{crate}:cascabel_{crate}"
                self.assertIn(f" of {target} failed: (Exit 1)", fx(log))
                self.assertEqual(ak_check.failed_proofs({"exit": 1, "output": fx(log)}, target, ""), [])

    # Real logs with errors in a specs/ file; how many count if they stand in proofs/, and in a specs/ file that was not edited.
    # No declaration of the types in them is given, so of the mismatches only those of two relations count
    IN_SPECS = (("bazel-contracts-number-for-alias.log", 0, 0), ("bazel-contracts-types-as-arguments.log", 0, 0), ("bazel-contracts-types-of-submodule.log", 0, 0),
                ("bazel-contracts-data-by-tactics.log", 13, 13), ("bazel-contracts-does-not-follow.log", 1, 1), ("bazel-contracts-data-named-path.log", 1, 0),
                ("bazel-contracts-data-by-an-operator.log", 0, 0), ("bazel-contracts-data-by-search.log", 1, 1), ("bazel-contracts-data-named-either.log", 1, 1),
                ("bazel-contracts-text-with-a-backquote.log", 0, 0), ("bazel-contracts-constant-in-src.log", 8, 3), ("bazel-contracts-refl-and-grind.log", 6, 1),
                ("bazel-contracts-theorem-added.log", 1, 1))

    def test_an_error_in_the_specs_file_that_the_bug_edits_never_counts(self):
        for log, in_proofs, unedited in self.IN_SPECS:
            with self.subTest(log):
                text = fx(log)
                target = re.search(r"^ERROR: .* the contracts of (\S+) failed: \(Exit 1\)", text, re.M)[1]
                names = lambda output, edited=None: ak_check.failed_proofs({"exit": 1, "output": output}, target, "", edited)
                [file] = set(re.findall(r"\n *--> (\S+/specs/\w+\.antt):", text))
                self.assertEqual(names(text, file), [])
                self.assertEqual(names(text), [])   # the file is not known
                # The same words count where the bug did not edit, if they are a tactic's, and where proofs stand
                self.assertEqual(len(names(text, file.replace(".antt", "2.antt"))), unedited)
                self.assertEqual(len(names(text.replace("/specs/", "/proofs/"), file)), in_proofs)
                self.assertEqual(len(names(text.replace("/specs/", "/lemmas/"), file)), in_proofs)

    def test_a_theorem_in_specs_that_the_bug_reaches_from_another_file(self):
        built = "Target {target} up-to-date:\n"
        for log, edited, crate, line in (("bazel-contracts-does-not-follow.log", "specs/Core.antt", "money", "inl up ↦ grind (e, l, m, up)"),
                                         ("bazel-contracts-constant-in-src.log", "src/lib.rt", "body", "pipe_open_ok declared limit cap p hlim hopen = grind (hlim, hopen)")):
            text = fx(log)
            target = re.search(r"^ERROR: .* the contracts of (\S+) failed: \(Exit 1\)", text, re.M)[1]
            text = text.replace(target, "{target}").replace(target[2:].split(":")[0] + "/", "{pkg}/")
            own = re.search(r"--> \{pkg\}/(specs/\w+\.antt):", text)[1]
            with self.subTest(log):
                self.assertEqual(self.planted(built, text, file=edited), ("passed", "refused"))
                self.assertEqual(self.planted(built, text, file=edited, refused_by=f"c/{own}: {line}"), ("passed", "refused"))
                self.assertEqual(self.planted(built, text, file=edited, refused_by=f"c/{own}: other"), ("failed", "invalid"))
                for same in (own, "./" + own, own.replace("/", "//"), "specs/../" + own):
                    self.assertEqual(self.planted(built, text, file=same), ("failed", "invalid"), same)

    def test_what_a_specs_file_must_say(self):
        edited, no_proof = "b/money/src/lib.rt", "`grind` found no proof of `a ≤ 3`"
        error = lambda *words, file="b/money/specs/A.antt": self.step(self.error(*words, file=file), step="contracts")
        names = lambda *words, edited=edited, **place: self.refusals(error(*words, **place), edited=edited)
        line = "money/specs/A.antt: let s = grind (h) in"
        for words in ((no_proof,), (self.ADVICE, "`grind` found no proof, and could not check its values"), ("`omega`: the goal does not follow from what it read",),
                      ("`cc`: the equations do not join `a` to `4`, by congruence",), ("`search`: no proof of `a ≡ 4` was found. A deeper search would find nothing either",)):
            with self.subTest(words):
                self.assertEqual(names(*words), [line])
                self.assertEqual(names(*words, edited="b/money/specs/A.antt"), [])
                self.assertEqual(names(*words, edited=None), [])
        rw = "`rw` has no last argument, so what it leaves must be a path whose two ends are equal, and `b + 1 ≡ b + 2` is none"
        for words in ((self.mismatch("a ≤ 3", "a ≤ 4"),), (self.mismatch("a ≤ 3", "a ≤ 4"), no_proof), (no_proof, self.mismatch("a ≤ 3", "a ≤ 4")), ("x", rw),
                      ("this `S.one` lands at index `1` (position 1) but the expected type `IsSmall 2` has `2` there",),
                      (no_proof, "this `S.one` lands at index `1` (position 1)"),
                      (self.ADVICE, self.STOPPED), (no_proof, "so the goal may hold"), (no_proof, "`f` stands by its signature alone, since it was refused"),
                      ("`omega`: the goal does not follow from what it read. A last attempt stopped at a bound of its own",)):
            with self.subTest(words):
                self.assertEqual(names(*words), [])
        for file, counts in (("b/money/specs/A.antt", True), ("b/money/specs/B/A.antt", True), ("b/money/specs/proofs/A.antt", True), ("b/money/specs/../specs/A.antt", False),
                             ("b/money/specs/./A.antt", False), ("b/money/specs//A.antt", False), ("./b/money/specs/A.antt", False), ("b/money/specs.antt", False), ("b/money/specs", False),
                             ("b/money/specs-notes/A.antt", False), ("b/money/src/specs/A.antt", False), ("b/money/tax/specs/A.antt", False), ("b/money2/specs/A.antt", False),
                             ("b/json/specs/A.antt", False), ("money/specs/A.antt", False), ("/m/b/money/specs/A.antt", False), ("b/money/src/lib.rt", False), ("b/money/tests/A.antt", False)):
            for other in (edited, "b/money/specs/C.antt", "b/money/specs/a.antt", "specs/A.antt", "A.antt"):
                with self.subTest(file, edited=other):
                    self.assertEqual(names(no_proof, file=file, edited=other), [file.removeprefix("b/") + ": let s = grind (h) in"] if counts else [])
        # Position decides for each error alone
        both = self.step(self.error(no_proof, file="b/money/specs/A.antt"), self.error(no_proof, file="b/money/specs/B.antt"), step="contracts", end="found 2 errors\n")
        self.assertEqual(self.refusals(both, edited="b/money/specs/A.antt"), [line.replace("/A", "/B")])

    def test_ill_typed_text_in_a_proof_file_counts_by_definition(self):
        for log, counted, errors in (("bazel-theorem-ill-typed-long.log", 5, 17), ("bazel-theorem-ill-typed-more.log", 3, 7), ("bazel-theorem-data-in-proofs.log", 1, 1), ("bazel-theorem-data-by-grind-in-proofs.log", 1, 1)):
            with self.subTest(log):
                target = re.search(r"^ERROR: .* the theorem of (\S+) failed: \(Exit 1\)", fx(log), re.M)[1]
                names = lambda output: ak_check.failed_proofs({"exit": 1, "output": output}, target, "", None, sources_of(target))
                self.assertIn(f"found {errors} error", fx(log))
                self.assertEqual(len(names(fx(log))), counted)
                self.assertEqual(names(fx(log).replace("/proofs/", "/specs/")), [])

    def test_what_stands_in_the_proofs_of_the_crate(self):
        no_proof = "`grind` found no proof of `a ≤ 3`"
        for file, counts in (("b/money/proofs/A.antt", True), ("b/money/proofs/Impls/A.antt", True), ("b/money/lemmas/A.antt", True), ("b/money/lemmas/B/C.antt", True),
                             ("b/money/specs/A.antt", False), ("b/money/specs/proofs/A.antt", False), ("b/money/specs/proofs-notes/A.antt", False),
                             ("b/money/proofs-notes/A.antt", False), ("b/money/my-proofs/A.antt", False), ("b/money/proofs", False), ("b/money/proofs.antt", False),
                             ("b/money/src/lib.rt", False), ("b/money/src/proofs/A.antt", False), ("b/money/tests/A.antt", False), ("b/money/A.antt", False),
                             ("b/money/tax/proofs/A.antt", False), ("b/money2/proofs/A.antt", False), ("b/json/proofs/A.antt", False), ("json/proofs/A.antt", False),
                             ("money/proofs/A.antt", False), ("proofs/A.antt", False), ("a/b/money/proofs/A.antt", False), ("/m/b/money/proofs/A.antt", False),
                             ("external/rattle+/b/money/proofs/A.antt", False), ("b/money/proofs/../specs/A.antt", False), ("b/money/Proofs/A.antt", False)):
            for message in (no_proof, self.mismatch("a ≤ 3", "a ≤ 4")):
                with self.subTest(file, message=message):
                    self.assertEqual(self.refusals(self.step(self.error(message, file=file))), [file.removeprefix("b/") + ": let s = grind (h) in"] if counts else [])

    def test_a_crate_at_the_root_of_its_module(self):
        for file, counts in (("proofs/A.antt", True), ("lemmas/B/A.antt", True), ("money/proofs/A.antt", False), ("src/lib.rt", False), ("proofs", False)):
            with self.subTest(file):
                step = self.step(self.error("`grind` found no proof", file=file), target="//:m")
                self.assertEqual(bool(self.refusals(step, target="//:m", prefix="")), counts)

    def test_a_real_short_mismatch_must_stand_in_a_whole_failed_report(self):
        log, target = fx("bazel-theorem-types-short.log"), "//build/probe/core:cascabel_core"
        names = lambda output, code=1: ak_check.failed_proofs({"exit": code, "output": output}, target, "build/probe/")
        self.assertEqual(len(names(log)), 1)
        whole = log.index("found 1 error") + len("found 1 error")
        for end in range(log.index("ERROR: "), whole):
            self.assertEqual(names(log[:end]), [], log[end - 40:end])
        self.assertEqual(names(log.replace("error: expected", "warning: expected")), [])
        self.assertEqual(names(log.replace("error: expected", "warning: expected"), code=0), [])
        self.assertEqual(names(log, code=0), [])
        self.assertEqual(names(log.replace("(Exit 1)", "(Killed)")), [])
        self.assertEqual(names(log.replace("core/proofs/", "core/src/")), [])

    def test_the_invariants_of_a_static(self):
        log, target = fx("bazel-theorem-static-invariant.log"), "//build/agent-planted/run-lkd6pgd3/tz:cascabel_civil_tz"
        names = lambda output, code=1: ak_check.failed_proofs({"exit": code, "output": output}, target, "build/agent-planted/run-lkd6pgd3/")
        self.assertEqual(len(names(log)), 1)
        for end in range(log.index("ERROR: "), log.index("found 1 error") + len("found 1 error")):
            self.assertEqual(names(log[:end]), [], log[end - 40:end])
        words = "these invariants of its values aren't proved"
        for other in (log.replace("error: these", "warning: these"), log.replace("(Exit 1)", "(Killed)"), log.replace("the theorem of", "the codegen of"),
                      log.replace(words, "expected `u64`, found `bool`"), log.replace(words, f"no file `{words}`"), log.replace(words, "nothing is said of " + words),
                      log.replace(words, "expected `=`, found a string").replace("pub static UTC: Zone = Zone {", f'"{words}"')):
            self.assertEqual(names(other), [])
        self.assertEqual(names(log, code=0), [])

    def test_wordings_of_a_refusal(self):
        for message, *below in (
                ("`grind` found no proof",),
                (self.ADVICE, "`grind` found no proof, and could not check its values"),
                (self.ADVICE, "under `only` the hypotheses are few: `grind` found no", "proof of `a`"),
                ("change the statement — `grind`: the goal does not follow.",),
                ("change the statement", "`grind`: the goal does not follow."),
                ("`omega`: the part `x` of the goal does not follow from what it read.",),
                ("`omega`: the goal does not follow from what it read. A fact that it needs may stand in no hypothesis: hand it over in the list",),
                ("this `S.one` lands at index `1` (position 1) but the expected type `IsSmall 2` has `2` there — long terms are shown computed",),
                ("computed as far as they go, the two indices differ only where one has `1` (the constructor's) and the other has `2`",
                 "this `S.one` lands at index `1` (position 1) but the expected type `Two`, which is `IsSmall 2`,", "has `2` there"),
                ("give a proof of that as the last argument, `simp L t`", "`simp` has no last argument, so what it leaves must be a path whose",
                 "two ends are equal, and `a ≡ b` is none"),
                ("`search`: no proof of `a ≤ b` was found", "`omega` was tried too, since the list holds its set, and it found no proof. In its own words: "
                 "`omega`: the goal does not follow from what it read"),
                ("`search`: no proof of `a ≡ 4` was found. A deeper search would find nothing either",),
                ("list the missing equation with its arguments", "`cc`: the equations do not join `a` to `4`, by congruence"),
                ("list the fact that is missing", "`grind_qf` finds no proof of `a` from the facts alone"),
                ("`grind` found no proof of `IsMarkup (60 ∷ [])`; list a lemma or a constructor that proves it",),
                ("`grind`: the goal does not follow. The hypotheses hold, and the goal fails, where it asks for `Ticket 3`, at `n` = `2`",)):
            with self.subTest(message, below=below):
                self.assertEqual(self.refusals(self.step(self.error(message, *below))), [self.LINE])

    def mismatch(self, wanted, found):
        return f"expected type `{wanted}`, but this has type `{found}`"

    def test_a_mismatch_of_two_claims_in_a_proof_file(self):
        for wanted, found in (("a ≤ 4", "a ≤ 3"), ("List ℕ ≡ List Bool", "List ℕ ≡ List ℕ"), ("false ≡ true", "false ≡ false"), ("SwInv n a", "a ≤ 3"), ("Good None", "Good (Some a)"), ("b ≡ ?0 a b", "c ≡ d"),
                              ("Allowed 3", "Allowed 4"), ("Key", "Params"), ("P.Key", "Key × ℕ"), ("Key → ℕ", "(n : ℕ) (k : Key) → ℕ"), ("Two", "IsSmall 3")):
            omega = "`omega` may prove what is wanted"
            for error in (self.error(self.mismatch(wanted, found)),
                          self.error(self.mismatch(wanted, found) + " — " + omega),
                          self.error("write the step — " + self.mismatch(wanted, found)),
                          self.error("as printed, the two types differ only where one has `a` (expected) and the other has `b` (found): " + self.mismatch(wanted, found)),
                          self.error(self.mismatch(wanted, found), "computed as far as they go, the two types are `a ≤ 3 × 0 ≤ 3` (expected) and", "`Path ℕ a 4` (found)"),
                          self.error("write the step", "as printed, the two types agree until one ends", self.mismatch(wanted, found)),
                          self.error("write the step", f"expected type `{wanted}`", f"but this has type `{found}`", omega),
                          self.error("write the step", "expected type", f"  `{wanted}`,", "but this has type", f"  `{found}`")):
                with self.subTest(error):
                    self.assertEqual(self.refusals(self.step(error)), [self.LINE])
                    self.assertEqual(self.refusals(self.step(error.replace("/proofs/", "/specs/"))), [])

    def test_a_mismatch_needs_a_claim_on_both_sides(self):
        unknown = ("Type 0", "Type 1", "Type", "⊤", "⊥", "Unit {0}", "Unknown", "Unknown 3", "x", "P.Unknown", "Q.Key", "Fin 3", "Key × Type 0", "ℕ × ⊤", "ℕ", "List Key", "(a ≤ 3) × (b ≤ 3)", "(n : ℕ) → n ≤ 3",
                   "a ≤ 3 + (…[90 bytes]…)", "Good (Some a…", "Good a …[90 bytes]… b", "a ∈ xs", "a ≤ 3 ↔ b ≤ 3")
        for known in ("a ≤ 4", "Key", "Good None"):
            for other in unknown:
                for wanted, found in ((known, other), (other, known), (other, other)):
                    for error in (self.error(self.mismatch(wanted, found)), self.error("write the step", f"expected type `{wanted}`", f"but this has type `{found}`"),
                                  self.error("`grind` found no proof — " + self.mismatch(wanted, found))):
                        with self.subTest(error):
                            self.assertEqual(self.refusals(self.step(error)), [])
        # What the checker says that a type computes to is held to the same
        for words in ("computed as far as they go, the two types are `{}` (expected) and `a ≤ 3` (found)", "computed as far as they go, the two types are `a ≤ 3` (expected) and `{}` (found)"):
            for other in ("Type 0", "⊤", "Unknown 3", "List ℕ", "ℕ × ℕ", "a ≤ 3 …[90 bytes]… 4"):
                with self.subTest(words, other=other):
                    self.assertEqual(self.refusals(self.step(self.error(self.mismatch("SwInv n a", "a ≤ 3"), words.format(other)))), [])
        self.assertEqual(self.refusals(self.step(self.error(self.mismatch("SwInv n a", "a ≤ 3"), "computed as far as they go, the two types are", "`⊤` (expected) and `a ≤ 3` (found)"))), [])
        self.assertEqual(self.refusals(self.step(self.error("write the step", "expected type", "`⊤`", "but this has type", "`a ≤ 3`"))), [])
        # What stands behind a text that holds a backquote is not read as a type
        self.assertEqual(self.refusals(self.step(self.error(self.mismatch("a ≤ 4", "a ≤ 3") + ' at `Mark "` this has type `ℕ`"`'))), [self.LINE])
        # A name that is not in scope stands in the line to paste
        for name, counts in (("Good as Fits", True), ("Bad as Fits", False)):
            message = (self.mismatch("Key", "Fits 3"), f"(to paste this, add: from Rattle.m.specs use {name})")
            self.assertEqual(self.refusals(self.step(self.error(*message))), [self.LINE] if counts else [])
        # A constructor at another index: the expected type is that of both sides
        index = "this `S.one` lands at index `1` (position 1) but the expected type `{}` has `2` there"
        for wanted, counts in (("IsSmall 2", True), ("Unknown 2", False), ("Fin 2", False), ("IsSmall (2…[90 bytes]…)", False), ("Two`, which is `IsSmall 2`,", True), ("Two`, which is `Fin 2`,", False), ("Unknown`, which is `IsSmall 2`,", False)):
            message = index.format(wanted) if "which" not in wanted else index.replace("`{}` has", "`" + wanted + " has")
            with self.subTest(message):
                self.assertEqual(self.refusals(self.step(self.error(message))), [self.LINE] if counts else [])
        with self.subTest("no source is known"):
            for wanted, found, counts in (("a ≤ 4", "a ≤ 3", True), ("Key", "Params", False)):
                output = {"exit": 1, "output": self.step(self.error(self.mismatch(wanted, found)))}
                self.assertEqual(ak_check.failed_proofs(output, self.TARGET, "b/"), [self.LINE] if counts else [])

    def test_a_plain_value_given_or_wanted_is_a_misplaced_argument(self):
        for value in ("ℕ", "ℤ", "Bool", "String", "Poll ℕ", "Poll Entry", "List ℕ", "List Entry", "List (a ≡ b)", "Option (ℕ × Key)", "Result Key (List ℕ)", "List\n        (Option Key)", "ℕ → Bool",
                      "ℕ × Bool", "(ℕ → List ℕ) → ℕ ⊎ Bool", "List (Option (ℕ × …[90 bytes]… × ℕ))", "Option (List (ℕ × …[90 bytes]… Bool",
                      "List Key × ℕ", "ℕ × List Key", "Option Key ⊎ ℕ", "ℕ → List Key", "(List Key × ℕ) × Option Key", "ℕ × (Bool ⊎ List Key)", "List (Key × Key) × ℕ", "(n : ℕ) → List Key", "(m n : ℕ) (b : Bool) → ℕ",
                      "(ℕ)", "ℕ × …[90 bytes]… × List Key", "ℕ × List Key × …", "ℕ × List Key × Opti…", "ℕ × Bo…[90 bytes]… × ℕ", "ℕ × List (Key × …[90 bytes]… Key", "(List (ℕ × …[90 bytes]… Key", "P.ℕ", "std.Option.Option Key", "P.List Key × ℕ"):
            for other in ("a ≤ 4", "Params", "SwInv n a", "ℕ"):
                for wanted, found in ((value, other), (other, value)):
                    for message in ((self.mismatch(wanted, found),), ("write the step", f"expected type `{wanted}`", f"but this has type `{found}`")):
                        with self.subTest(message):
                            self.assertEqual(self.refusals(self.step(self.error(*message))), [])
        # The list of them is a second guard: these are found in no crate either
        for value in ("ℕ", "ℤ", "Bool", "String", "List (Option Key)", "Option Key", "Result Key ℕ", "Poll Key", "ℕ × List Key", "ℕ → Bool", "ℕ ⊎ Bool", "List (Key → Key)", "(ℕ × Bool)", "(n m : ℕ) (b : Bool) → ℕ", "P.ℕ"):
            with self.subTest(value):
                self.assertTrue(ak_check._is_value_type(value))
        for other in ("Key", "Key × ℕ", "ℕ → Key", "Bool ⊎ Key", "List ℕ ≡ List ℕ", "Listed ℕ", "Naturalℕ", "ℕ Key", "(Key)", "(n : ℕ) (k : Key) → ℕ", "Good (Some a)", "Good (ℕ)", "a ≤ 3"):
            with self.subTest(other):
                self.assertFalse(ak_check._is_value_type(other))
        # An alias, which the checker computes
        self.assertEqual(self.refusals(self.step(self.error(self.mismatch("Log", "Key"), "computed as far as they go, the two types are `List ℕ` (expected) and `Pair` (found)"))), [])
        self.assertEqual(self.refusals(self.step(self.error(self.mismatch("Log", "Key"), "computed as far as they go, the two types are `Pair` (expected) and", "`ℕ` (found)"))), [])
        # What a tactic did not prove is refused, whatever else the message quotes
        self.assertEqual(self.refusals(self.step(self.error("`grind` found no proof of `a ≤ 3`", "expected type `ℕ`"))), [self.LINE])

    def test_types_that_an_import_renames(self):
        """The checker prints a type by the name that the file has for it. `run_planted` reads the names from the changed copy."""
        for log, printed in (("bazel-theorem-value-types-renamed.log", "`Seq Key × Count`"), ("bazel-theorem-value-type-of-a-module.log", "`P.ℕ`"), ("bazel-theorem-value-type-renamed-twice.log", "`Tally`"),
                             ("bazel-theorem-list-renamed-twice.log", "`Row Tally`"), ("bazel-theorem-universe-for-key.log", "`Type 0`"), ("bazel-theorem-pair-with-a-universe.log", "`List Key × Type 0`"),
                             ("bazel-theorem-unit-for-key.log", "`⊤`")):
            with self.subTest(log):
                target = re.search(r"^ERROR: .* the theorem of (\S+) failed: \(Exit 1\)", fx(log), re.M)[1]
                self.assertRegex(fx(log), r"expected\) and " + re.escape(printed) + "|has type " + re.escape(printed))
                small = "\n".join(("from RattleGenerated.Prelude use ◌≡◌", "from Rattle.cascabel_ratelimit.types use Key, State", "from Rattle.cascabel_ratelimit.crate.proofs.Names use Count, Seq, Count as Tally, Seq as Row"))
                files = {"proofs/Names.antt": "pub from RattleGenerated.Prelude use ℕ as Count, List as Seq\n", "proofs/Small.antt": small, "proofs/Whole.antt": small + "\nuse RattleGenerated.Prelude as P\n"}
                crates = sources_of(target)
                crates.files.update({f"{target[2:].split(':')[0]}/{f}": text for f, text in files.items()})
                self.assertEqual(ak_check.failed_proofs({"exit": 1, "output": fx(log)}, target, "", None, crates), [])
                claim = fx(log)
                for x in re.findall(r"(?:has type|\(expected\) and) `([^`]*)`", claim):
                    claim = claim.replace(f"`{x}`", "`State`")
                self.assertGreater(len(ak_check.failed_proofs({"exit": 1, "output": claim}, target, "", None, crates)), 0)   # the crate's own types on both sides
        # Real calls of a lemma that takes its arguments in another order now. The words are those of a crate's types; what they mean is not
        head, spec = "from Rattle.cascabel_ratelimit.types use Key, State\n", "U : Type 1\nU = Type 0\n"
        for log, line, text, other in (
                ("variable-in-a-where", "go State x k = poly State x k", "w-poly n k = go ℕ n k where\n  go : (A : Type 0) → A → (k : Key) → ℕ\n  go State x k = poly State x k\n", ("State x", "S x")),
                ("variable-in-a-block", "b-poly State x k = poly State x k", "mod _ (n0 : ℕ) where\n\n  pub start : ℕ\n  start = n0\n\n  b-poly State x k = poly State x k\n", ("State x", "S x")),
                ("variable-before-an-operator", "State ⊙ p = poly State p.0 p.1", "pub ◌⊙◌ : (A : Type 0) (p : A × Key) → ℕ\nState ⊙ p = poly State p.0 p.1\n", ("State", "S")),
                ("variable-in-a-type", "c-two k = two pn pb k", "", None),
                ("name-hidden-in-a-block", "q2 n k = paired n k", "from Rattle.cascabel_ratelimit.specs use *\nmod _ (n0 : ℕ) where\n\n  abbrev pub Fits : Type 0\n  Fits = ℕ\n", ("Fits", "Fit")),
                ("pair-with-a-named-universe", "c-p-univ c k = p-univ c k", "from Rattle.cascabel_ratelimit.crate.proofs.Lemmas use U\n", ("Type 0", "Key")),
                ("function-into-a-named-universe", "c-preds k = preds pkey pst k", "", ("Type 0", "Key"))):
            out = fx(f"bazel-theorem-{log}.log")
            target = re.search(r"^ERROR: .* the theorem of (\S+) failed: \(Exit 1\)", out, re.M)[1]
            package, crates = target[2:].split(":")[0], sources_of(target)
            line = package + "/proofs/V.antt: " + line
            crates.files[f"{package}/specs/Lib.antt"] = "pub data Fits : Type 0 where\n"
            crates.files[f"{package}/proofs/Lemmas.antt"] = head + spec
            crates.files[f"{package}/proofs/V.antt"] = head + text
            with self.subTest(log):
                self.assertEqual(ak_check.failed_proofs({"exit": 1, "output": out}, target, "", None, crates), [])
            if other:   # without the variable, the hiding name or the universe it is a type of the crate that is given for another
                crates = sources_of(target)
                crates.files.update({f"{package}/specs/Lib.antt": "pub data Fits : Type 0 where\n", f"{package}/proofs/Lemmas.antt": head + spec.replace(*other), f"{package}/proofs/V.antt": head + text.replace(*other)})
                with self.subTest(log + ", a type of the crate"):
                    self.assertEqual(ak_check.failed_proofs({"exit": 1, "output": out}, target, "", None, crates), [line])
        # The same calls, where a name or a sign means something else than the crate's type, or the language's relation, that is written so
        head = "from RattleGenerated.Prelude use true, ◌≡◌\nfrom Rattle.cascabel_ratelimit.types use Key, State, Entry\n"
        glob = "pub mod Sub\nfrom Sub use *\n"
        fits = {"V/Sub": "from RattleGenerated.Prelude use ℕ\n\npub data Fits : Type 0 where\n  fits : ℕ → Fits\n", "Al": "from RattleGenerated.Prelude use ℕ\n\nabbrev pub Fits : Type 0\nFits = ℕ\n"}
        ops = "from RattleGenerated.Prelude use ℕ\n\ninfixl 10 ◌{0}◌\nabbrev pub ◌{0}◌ : Type 0 → Type 0 → Type 0\nA {0} B = {1}\n"
        for log, line, text, others, where, without in (
                ("variable-called-as-a-relation", "q ◌≤◌ x k = p2 ◌≤◌ x k", "\npub q : (◌≤◌ : ℕ → ℕ → Type 0) → ◌≤◌ 0 1 → (k : Key) → same_key k k ≡ true\nq ◌≤◌ x k = p2 ◌≤◌ x k\n", {}, "V", ("◌≤◌", "S")),
                ("section-over-a-relation", "q x k = p2 ◌≤◌ x k", "\nmod _ (◌≤◌ : ℕ → ℕ → Type 0) where\n  infix 50 ◌≤◌\n\n  pub q : 0 ≤ 1 → (k : Key) → same_key k k ≡ true\n  q x k = p2 ◌≤◌ x k\n", {}, "V", ("◌≤◌", "S")),
                ("variable-called-path", "q Path x k = p3 Path x k", "\npub q : (A : ℕ → ℕ → ℕ → Type 0) → A 1 2 3 → (k : Key) → same_key k k ≡ true\nq Path x k = p3 Path x k\n", {}, "V", ("Path", "P")),
                ("type-by-an-operator", "q1 c k = g1 c k", "from Rattle.cascabel_ratelimit.crate.proofs.Ops use ◌given◌\n", {"Ops": ops.format("given", "A")}, "V", ("◌given◌", "given")),
                ("pair-with-an-operator-of-a-glob", "q2 c k = n2 c k", "pub mod Ops\nfrom Ops use *\n", {"V/Ops": ops.format("of", "B")}, "V/Ops", ("◌of◌", "of")),
                ("older-import-form", "q1 c k = n1 c k", "use RattleGenerated.Prelude.{ℕ as Fits}\n" + glob, fits, "V", ("ℕ as Fits", "ℕ")),
                ("escaped-name", "q1 c k = n1 c k", "from RattleGenerated.Prelude use ℕ as «Fits»\n" + glob, fits, "V", (" as «Fits»", "")),
                ("import-by-a-path", "q2 c k = n2 c k", "from Rattle.cascabel_ratelimit.crate.proofs use Al.Fits\n" + glob, fits, "V", ("Al.Fits", "Al.other")),
                ("private-name-behind-a-glob", "q3 c k = n3 c k", glob, {"V/Sub": "data Unit : Type 0 where\n  unit : ℕ → Unit\n"}, "V/Sub", ("data Unit", "pub data Unit")),
                ("field-of-a-variable", "q Sub x k = p1 Sub x k", "pub mod Sub\n\npub q : (S : Shape) → S.Fits → (k : Key) → same_key k k ≡ true\nq Sub x k = p1 Sub x k\n", fits, "V", ("q Sub x", "q S x"))):
            out = fx(f"bazel-theorem-{log}.log")
            target = re.search(r"^ERROR: .* the theorem of (\S+) failed: \(Exit 1\)", out, re.M)[1]
            package, files = target[2:].split(":")[0], {"V": head + text, **others}
            for name, want in ((log, []), (log + ", without it", [package + "/proofs/V.antt: " + line])):
                crates = sources_of(target)
                crates.files.update({f"{package}/proofs/{f}.antt": x.replace(*without) if want and f == where else x for f, x in files.items()})
                with self.subTest(name):
                    self.assertEqual(ak_check.failed_proofs({"exit": 1, "output": out}, target, "", None, crates), want)
        log = fx("bazel-theorem-claim-renamed-twice.log")
        target = re.search(r"^ERROR: .* the theorem of (\S+) failed: \(Exit 1\)", log, re.M)[1]
        self.assertIn("expected type `Fine m`, but this has type `Fine n`", log)
        names, small = "pub from Rattle.cascabel_ratelimit.specs use Fits as Good\n", "from Rattle.cascabel_ratelimit.crate.proofs.Names use Good as Fine\n"
        for specs, counts in (("pub data Fits : ℕ → Type 0 where\n  fits : Fits 1\n", True), ("pub from RattleGenerated.Prelude use List as Fits\n", False), ("abbrev pub Fits : ℕ → Type 0\nFits n = List ℕ\n", False), ("", False)):
            crates = sources_of(target)
            crates.files.update({f"{target[2:].split(':')[0]}/{f}": text for f, text in (("specs/Lib.antt", specs), ("proofs/Names.antt", names), ("proofs/Small.antt", small))})
            with self.subTest(specs):
                self.assertEqual(ak_check.failed_proofs({"exit": 1, "output": log}, target, "build/", None, crates),
                                 [target[2:].split(":")[0].removeprefix("build/") + "/proofs/Small.antt: c-fitted n m p q = fitted n m p q"] if counts else [])
        built, imports = "Target {target} up-to-date:\n", "pub from RattleGenerated.Prelude use ℕ as Count,\n    List  as\n    Seq\nfrom Rattle.c.types use Key, Key as Own -- , Seq as Key\n"
        for found, status in (("Own", "refused"), ("Own × Count", "refused"), ("Count", "invalid"), ("Seq Own", "invalid"), ("Unknown", "invalid")):
            text = self.PROOF.replace("grind found no proof", self.mismatch("Key", found))
            with self.subTest(found):
                self.assertEqual(self.planted(built, text, files=[("c/proofs/P.antt", imports), ("c/src/lib.rt", "pub struct Key;\n")])[1], status)
                self.assertEqual(self.planted(built, text, files=[("c/proofs/P.antt", imports)])[1], "invalid")
        # The names are those of the changed copy
        text = self.PROOF.replace("grind found no proof", self.mismatch("Key", "Key × Key"))
        here = [("c/proofs/P.antt", "good"), ("c/proofs/Q.antt", "from Rattle.c.types use Key\n"), ("c/src/lib.rt", "pub struct Key;\n")]
        self.assertEqual(self.planted(built, text, files=here)[1], "invalid")
        self.assertEqual(self.planted(built, text.replace("P.antt", "Q.antt"), files=here)[1], "refused")
        self.assertEqual(self.planted(built, text.replace("P.antt", "Q.antt"), files=here, file="src/lib.rt", old="pub struct Key;\n", new="bad")[1], "invalid")

    def test_proofs_that_no_longer_fit_the_code(self):
        for log, words in (("bazel-theorem-arguments-in-another-order.log", "expected type `List ℕ`, but this has type `ℕ`"),
                           ("bazel-theorem-one-argument-less.log", "1 explicit argument more than `windowed` takes"),
                           ("bazel-theorem-one-argument-more.log", "expected type `ℕ`, but this has type `List ℕ`"),
                           ("bazel-theorem-poll-for-key.log", "expected type `Key`, but this has type `Poll ℕ`"),
                           ("bazel-theorem-pair-with-a-list.log", "expected type `Key`, but this has type `List Key × ℕ`"),
                           ("bazel-theorem-sum-with-an-option.log", "expected type `Key`, but this has type `Option Key ⊎ ℕ`"),
                           ("bazel-theorem-hole-by-omega.log", "the term in it doesn't fit: under `only` the hypotheses are just those that the goal binds: `omega`: the goal does not follow"),
                           ("bazel-theorem-number-for-proof.log", "expected type `a < s + w`, but this has type `ℕ`"),
                           ("bazel-theorem-ill-typed-short.log", "expected type `List ℕ`, but this has type `ℕ`")):
            with self.subTest(log):
                target = re.search(r"^ERROR: .* the theorem of (\S+) failed: \(Exit 1\)", fx(log), re.M)[1]
                self.assertIn(words, fx(log))
                self.assertRegex(fx(log), r"\n *--> \S+/proofs/\w+\.antt:")
                self.assertEqual(ak_check.failed_proofs({"exit": 1, "output": fx(log)}, target, ""), [])

    def test_a_term_in_a_hole(self):
        for below in ("the term in it doesn't fit: " + self.mismatch("a ≤ b + 1", "a ≤ b"), "the term in it doesn't fit: `grind` found no proof"):
            for message in (("this hole needs `a ≤ b + 1`", below), ("this hole needs `a ≤ b + 1` — " + below,), ("write the step", "this hole needs", "`a ≤ b + 1`", below)):
                with self.subTest(message):
                    self.assertEqual(self.refusals(self.step(self.error(*message))), [])

    def test_omega_at_a_named_field_does_not_say_whether_it_met_a_bound(self):
        """A true claim whose product `omega` does not multiply out reads like a false one."""
        log, target = fx("bazel-theorem-omega-field-product.log"), "//build/agent-planted/run-9u0be4tf/ratelimit:cascabel_ratelimit"
        self.assertIn(f"the theorem of {target} failed: (Exit 1)", log)
        self.assertIn("error: `omega` can't prove `product`: ", log)
        self.assertNotIn("multiplied out", log)
        self.assertEqual(ak_check.failed_proofs({"exit": 1, "output": log}, target, ""), [])
        self.assertEqual(self.refusals(self.step(self.error("`omega` can't prove `in_range`: n ≤ 9", "possible counterexample: n = 10"))), [])

    def test_a_tactic_at_a_bound_of_its_own(self):
        for log, words, want in (("bazel-theorem-omega-product-too-large.log", "monomials was not multiplied out", 0),
                                 ("bazel-theorem-omega-too-many-cases.log", "stopped at a bound of its own: more than 128 case splits", 0),
                                 ("bazel-theorem-omega-forgotten-piece.log", "the goal does not follow", 1),
                                 ("bazel-theorem-cc-instances.log", "More than 16 instances of `nil-right` fitted, and the first 16 were taken", 0),
                                 ("bazel-theorem-cc-false.log", "the equations do not join", 1)):
            with self.subTest(log):
                target = re.search(r"^ERROR: .* the theorem of (\S+) failed: \(Exit 1\)", fx(log), re.M)[1]
                self.assertIn(words, fx(log))
                self.assertRegex(fx(log), "the goal does not follow|the equations do not join")
                self.assertEqual(len(ak_check.failed_proofs({"exit": 1, "output": fx(log)}, target, "")), want)

    def test_a_tactic_that_says_that_it_met_a_bound(self):
        refusal = "`omega`: the goal does not follow from what it read"
        self.assertEqual(self.refusals(self.step(self.error(refusal, "It passed over 2 in reach that it does not read"))), [self.LINE])
        for bound in ("It did not look at every field: it enters at most 9 records", "`simp`: the search for a side condition stopped 9 lemmas deep, with lemmas still to try",
                      "`simp`: the search for a side condition stopped after 9 lemmas had fitted", "a part stands open, where the search met the call's depth of 9",
                      "a part stands open, where the search spent the call's count of 9", "`grind`, which it asks because the list holds `arith`, ran on in one computation and was broken off",
                      "Running the listed lemmas of one premise forward broke off", "The listed lemmas of one premise yield more than was tried",
                      "A fact that `f` yields, and maybe others, was left out: looking at it took over 9 steps"):
            with self.subTest(bound):
                self.assertEqual(self.refusals(self.step(self.error(refusal, bound))), [])

        for file in ("proofs/Answers.antt", "specs/Facts.antt"):
            for more, counts in (("", True), (". More than 16 instances of `nil-right`, `g` fitted, and the first 16 were taken. `cc` uses each equation as it stands", False)):
                with self.subTest(file, more=more):
                    error = self.error("list the missing equation", "`cc`: the equations do not join `f xs` to `xs`, by congruence; 16 equation(s) were taken: `nil-right {xs = xs}`" + more, file="b/money/" + file)
                    self.assertEqual(bool(ak_check.failed_proofs({"exit": 1, "output": self.step(error)}, self.TARGET, "b/", "b/money/src/lib.rt")), counts)

    def test_a_mismatch_that_decides_nothing(self):
        for below in ("this is a function: an argument may be missing, or parentheses around a call, as in `f (g x)`",
                      "a function is wanted here: an argument may stand at the wrong place; if this is a clause's whole body, name the function's argument left of the `=`",
                      "`_` (`?0`, introduced at 2:9) must be one term over the variables in scope there, and `x` is not among them, so no value for it can make the two sides agree",
                      "as printed, the two types are identical", "it stopped while comparing two types",
                      "this call also writes 2 explicit arguments more than `f` takes: an argument after an extra one stands at the wrong place",
                      "this call also writes 1 explicit argument more than `f` takes",
                      "`f` stands by its signature alone, since it was refused or left something undetermined, and it does not compute until that is mended",
                      "`f`, `g` stand by their signatures alone, since they have holes"):
            with self.subTest(below):
                self.assertEqual(self.refusals(self.step(self.error(self.mismatch("0 < k", "k ≢ 0"), below))), [])
                self.assertEqual(self.refusals(self.step(self.error(self.mismatch("0 < k", "k ≢ 0") + " — " + below))), [])
        # The end of the message is cut off, and with it what the checker may have said of a missing argument
        cut = self.mismatch("a ≡ b", "a ≡ c + (c").rstrip("`") + "…[+90 bytes]"
        self.assertEqual(self.refusals(self.step(self.error("write the step", cut))), [])
        self.assertEqual(self.refusals(self.step(self.error("`grind` found no proof of `a", "+ b…[+90 bytes]"))), [])

    def test_values_that_break_the_goal_are_cut(self):
        """`grind` ends its search where it finds them, so what is cut off takes nothing back."""
        for log, step, own in (("bazel-theorem-grind-values-cut.log", "theorem", "proofs/Trace.antt"), ("bazel-contracts-grind-values-cut.log", "contracts", "specs/Reach.antt")):
            with self.subTest(log):
                target = re.search(rf"^ERROR: .* the {step} of (\S+) failed: \(Exit 1\)", fx(log), re.M)[1]
                package = target[2:].split(":")[0]
                self.assertRegex(fx(log), r"…\[\+\d+ bytes\]\n\nfound 1 error\n")
                [name] = ak_check.failed_proofs({"exit": 1, "output": fx(log)}, target, package + "/", f"{package}/src/lib.rt")
                self.assertTrue(name.startswith(own + ": ls12 "), name)
        fails, cut = ": the goal does not follow. The hypotheses hold, and the goal fails, at ", "`xs` = `1 ∷ 2…[+90 bytes]"
        for message, counts in (("`grind`" + fails, True), ("`grind_qf`" + fails, True), ("`omega`" + fails, False), ("`grind` found no proof, so these may not break the goal: ", False),
                                ("`cc`: the equations do not join `a` to `b`, at ", False), ('`grind` found no proof at `"`grind`: the goal does not follow"`, at ', False), ('`omega` at `"`grind`: the goal does not follow"`' + fails, False), ("so the goal may hold — `grind`" + fails, False)):
            for error in (self.error(message + cut), self.error("change the statement — " + message, cut), self.error("change the statement", message + "`n` = `4`, …[+9 bytes]")):
                with self.subTest(error):
                    self.assertEqual(self.refusals(self.step(error)), [self.LINE] if counts else [])
        self.assertEqual(self.refusals(self.step(self.error("`grind`" + fails + "`x…[+9 bytes]", "it stopped"))), [])
        self.assertEqual(self.refusals(self.step(self.error("`grind`" + fails + "…[+9 bytes] `n` = `4`"))), [])

    def test_a_text_that_holds_a_backquote(self):
        for wanted, counts in (('Mark "x"', True), ('Mark "` does not follow `"', False), ('Mark "\\"` found no proof `"', False)):
            for message in (self.mismatch(wanted, 'Mark "y"'), f"`{wanted}` is not in scope"):
                with self.subTest(message):
                    self.assertEqual(self.refusals(self.step(self.error(message))), [self.LINE] if counts and "expected" in message else [])

    def test_a_long_text_is_cut_and_has_no_closing_quote(self):
        for log, line in (("bazel-theorem-long-texts-by-grind.log", "bad s t n h i j = grind (h, i, j)"), ("bazel-theorem-long-text-for-another.log", "bad s h = h")):
            with self.subTest(log):
                target = re.search(r"^ERROR: .* the theorem of (\S+) failed: \(Exit 1\)", fx(log), re.M)[1]
                self.assertRegex(fx(log), r'"(a+|b+)…`')
                self.assertEqual([x.split(": ", 1)[1] for x in ak_check.failed_proofs({"exit": 1, "output": fx(log)}, target, "")], [line])
        long, odd, no_proof = "a" * 299 + "…", 'Mark "` in a text"', "`grind` found no proof"
        for message, counts in ((f'`search`: no proof of `s ≡ "{long}` was found, and {no_proof}', True), (f'at `s` = `"b" ≡ "{long}`: {no_proof}', True),
                                (f"{no_proof} at `{odd}`", True), (f"at `{odd}`: {no_proof}", False), (f'at `"{long}` and `{odd}`: {no_proof}', False),
                                (f'{no_proof} at `"{long}` and `{odd}`', True), (f'at `Mark "x…`: {no_proof}', False), (f'{no_proof} at `Mark "x…`', True),
                                (f'at `s` = `"\\"{long}`: {no_proof}', True), (f'at `s` = `"{"→" * 99}…`: {no_proof}', True),
                                (f'at `"{long}`: {no_proof}, at `"{long}` and `{odd}`', False),
                                (f'`Mark "{long}` found no proof `"` is not in scope', False),
                                (f"{no_proof} at `{odd}`, so the goal may hold", False), (f"{no_proof} at `{odd}`", True),
                                (f"{no_proof} at `{odd}`, but it", None)):
            with self.subTest(message):
                below = ("stopped while computing",) if counts is None else ()
                self.assertEqual(self.refusals(self.step(self.error(message, *below))), [self.LINE] if counts else [])

    def test_what_rw_leaves(self):
        for left, counts in (("b + 1 ≡ b + 2", True), ("f (x ≡ y) ≡ 1", True), ("get_elem? xs i ≡ a", True), ("b ≤ 3", False), ("b ≡ ?0", False), ("a ≤ b → c ≡ d", False),
                             ("a ≤ b × c ≡ d", False), ("a ≤ b ⊎ c ≡ d", False), ("a ≤ b ↔ c ≡ d", False), ("a ≡ b ≡ c", False), ("Box (a ≡ b)", False), ("List ℕ", False)):
            message = f"`rw` has no last argument, so what it leaves must be a path whose two ends are equal, and `{left}` is none"
            with self.subTest(left):
                self.assertEqual(self.refusals(self.step(self.error("give a proof of that as the last argument, `rw L t`", message))), [self.LINE] if counts else [])
                self.assertEqual(self.refusals(self.step(self.error(*message.replace("must be ", "must be\n").split("\n")))), [self.LINE] if counts else [])

        message = "`rw` has no last argument, so what it leaves must be a path whose two ends are equal, and `a ≡ b` is none"
        self.assertEqual(self.refusals(self.step(self.error("at `n`", message))), [self.LINE])
        self.assertEqual(self.refusals(self.step(self.error('at `Mark "` in a text"`', message))), [])

    def test_open_and_unanswered_goals(self):
        for step in ("contracts", "theorem"):
            self.assertEqual(self.refusals(self.step(self.OPEN, step=step)), ["spend"])
        unanswered = self.error("`f` has goals that proofs/ doesn't answer", "goal f, line 3 : x", file="b/money/src/lib.rt", source="fn f()")
        self.assertEqual(self.refusals(self.step(unanswered)), ["money/src/lib.rt: fn f()"])
        self.assertEqual(self.refusals(self.step(self.OPEN.replace("    goal returns, line 3 : a = b\n", ""))), [])
        # The goals of a derived function have no line. A hypothesis, a source line and another error's words are no goals
        self.assertEqual(self.refusals(self.step(self.OPEN.replace("goal returns, line 3 :", "goal returns :"))), ["spend"])
        for other in ("    goal : a = b\n", "      the goal returns : a = b\n", "3 |   goal returns : a = b\n"):
            self.assertEqual(self.refusals(self.step(self.OPEN.replace("    goal returns, line 3 : a = b\n", other))), [], other)
        self.assertEqual(self.refusals(self.step(self.error("expected `u64`, found `bool`", "goal returns : a = b"))), [])

    def test_a_derived_function(self):
        log, target = fx("bazel-theorem-derived-function.log"), "//build/agent-planted/run-j8h0mj27/ratelimit:cascabel_ratelimit"
        names = lambda output, code=1: ak_check.failed_proofs({"exit": code, "output": output}, target, "build/agent-planted/run-j8h0mj27/")
        for end in range(log.index("ERROR: "), log.index("found 1 error") + len("found 1 error")):
            self.assertEqual(names(log[:end]), [], log[end - 40:end])
        for other in (log.replace("error: `Retry", "warning: `Retry"), log.replace("(Exit 1)", "(Killed)"), log.replace("the theorem of", "the codegen of"),
                      log.replace("has goals that its tactic doesn't prove", "is not in scope")):
            self.assertEqual(names(other), [])
        [d] = diag.parse_rattle(log)
        self.assertEqual([(g["name"], g["line"], g["counterexample"]) for g in d["goals"]], [("invariant_of-result", None, True)])
        built = "Target {target} up-to-date:\n"
        log = log.replace(target, "{target}").replace("build/agent-planted/run-j8h0mj27/ratelimit/", "{pkg}/")
        self.assertEqual(self.planted(built, log, refused_by="RetryAfter-impl-Default-default"), ("passed", "refused"))
        self.assertEqual(self.first, "RetryAfter-impl-Default-default: goal invariant_of-result")

    def test_a_goal_without_a_line_in_the_report(self):
        [d] = diag.parse_rattle(fx("bazel-theorem-derived-function.log"))
        sch = json.load(open(os.path.join(AGENT, "report.schema.json")))
        self.assertEqual([js.errors(g, dict(sch["$defs"]["goal"], **{"$defs": sch["$defs"]})) for g in d["goals"]], [[]])
        crate = {"target": "//r:r", "dir": "r", "verdict": "fails", "failed_step": "theorem", "open_goals": {d["function"]: d["goals"]}, "axioms": [], "unproved_modules": []}
        report = {"steps": [{"name": "verify", "status": "failed", "crates": [crate], "diagnostics": [d]}]}
        text = " ".join(a["text"] for a in ak_check.next_actions(report))
        self.assertIn("has 1 open goal(s): invariant_of-result", text)
        self.assertNotIn("None", text)

    def test_a_source_line_that_holds_the_words_of_an_error(self):
        for end in "\r\v\f\x1c\x1d\x1e\x85\u2028\u2029":
            for forged in ("error: `f` has goals that its tactic doesn't prove" + end + "  goal x, line 1 : a = b",
                           "error: `grind` found no proof"):
                with self.subTest(forged):
                    self.assertEqual(self.refusals(self.step(self.error("`x` is not in scope", source="-- " + end + forged))), [])

    def test_each_error_is_judged_and_named_alone(self):
        stopped = self.error(self.ADVICE, self.STOPPED, line=47, source="let r = grind (g) in")
        refused = self.error(self.ADVICE, "`grind` found no proof")
        two = {"end": "found 2 errors\n"}
        self.assertEqual(self.refusals(self.step(stopped, refused, **two)), [self.LINE])
        self.assertEqual(self.refusals(self.step(refused, stopped, **two)), [self.LINE])
        self.assertEqual(self.refusals(self.step(refused, self.OPEN, **two)), [self.LINE, "spend"])
        elsewhere = self.error("x", "`grind` found no proof", file="json/proofs/A.antt")
        self.assertEqual(self.refusals(self.step(stopped, elsewhere, **two)), [])
        broken = self.step(self.error("expected `u64`, found `bool`", file="b/money/src/lib.rt"), step="contracts")
        self.assertEqual(self.refusals(broken + self.step(self.OPEN)), ["spend"])

    def test_errors_that_refuse_nothing(self):
        no_proof, short = "`grind` found no proof", self.mismatch("a ≡ b", "a ≡ a")
        for name, error in {
                "a stopped tactic": self.error("prove a part of the goal as a lemma of its own", self.STOPPED),
                "a stopped tactic, on one line": self.error("prove a part of the goal as a lemma of its own — " + self.STOPPED),
                "may hold": self.error("write the step", "`grind_qf` finds no proof, but the goal", "may hold: it decides only"),
                "omega met a bound": self.error("`omega`: the goal does not follow from what it read. It left out 3 in which it met a bound "
                                                "of its own. The values may break those, so the goal may hold"),
                "omega stopped": self.error("`omega` stopped at a bound of its own"),
                "omega stopped with the products multiplied out": self.error("`omega`: the goal does not follow from what it read. `omega` also tried with the products "
                                                                             "multiplied out, and stopped at a bound of its own"),
                "omega left a product": self.error("`omega`: the goal does not follow from what it read. A product that comes to more than 64 monomials was not multiplied out"),
                "omega left hypotheses out": self.error("`omega`: the goal does not follow from what it read. It left out 2 in which it met a bound of its own."),
                "omega met a bound at its atoms": self.error("`omega`: the goal does not follow from what it read. It takes lemmas at atoms at most 9 times. It has met one of these bounds"),
                "omega gave up": self.error("`omega`: the goal does not follow from what it read", "`omega` then went on past its bounds, and gave up: for that it has 9 steps in a call"),
                "omega did not find out": self.error("`omega`: the goal does not follow from what it read. 2 of them have no atom in common with the goal; for 1 group(s) of those "
                                                     "it did not find out whether they are absurd by themselves"),
                "omega given up by search": self.error("`search`: a deeper search. A deeper search would find nothing. `omega` was tried too, since the list holds its set, "
                                                       "and was given up after 3000000 steps"),
                "omega too deep for search": self.error("`search`: A deeper search would find nothing. `omega` ran too long or too deep in one computation, so `search` went on"),
                "another tactic of the row stopped": self.error(self.ADVICE, no_proof, "also tried: `grind_qf` stopped at its own limit of terms"),
                "search stopped": self.error("`search`: it stands open. It stopped after 64 lemmas. `omega` was tried too, and it found no proof"),
                "search left ways out": self.error("`search`: `omega` found no proof. Not every way was tried"),
                "search left ways out of a part": self.error("`search`: `omega` found no proof of the first part that is left, where not every way was tried"),
                "omega stopped inside search": self.error("`search`: no proof of `a ≤ b` was found", "`omega` was tried too, since the list holds its set, and it found",
                                                          "no proof. In its own words: `omega` stopped"),
                "cc met a bound": self.error("`cc`: the equations do not join `a` to `b`, by congruence. Not all was computed: 1 time(s) a term"),
                "a missing unfolding line": self.error("write the line `unfolding f` under the signature, as its one such line: a trial run with it "
                                                       "got past this refusal", "as printed, the two types differ only where one has `1` (expected)", short),
                "`cc` at no equation": self.error("`cc` proves a path `a ≡ b` whose two ends have one type, and the goal `Never` is not one. `cc` looked for a path "
                                                  "from `Unit` to the goal: `cc`: the equations do not join `Unit {0}` to `Never`"),
                "types that print alike": self.error("as printed, the two types are identical"),
                "the checker's step limit": self.error("stopped at the step limit (50000000 steps a task, the default)"),
                "the checker's memory": self.error("the process could not allocate more memory"),
                "an internal error": self.error("internal error: the search found no proof tree. This is a bug in antt"),
                "refused with another proof": self.error("`a` stands by its signature alone, and does not compute: this refusal may go when "
                                                         "that is mended", no_proof),
                "a refusal that may go": self.error("mend `a` first: this refusal may go when that is mended", no_proof),
                "an unknown name": self.error("`base-lenth` is not in scope; did you mean `base-length`?"),
                "a missing field": self.error("record `k` has no field `if-x`", "the fields that can be named here are `y`"),
                "syntax": self.error("expected `=`, found `in`"),
                "words in a quoted term": self.error("nothing named `does not follow` is in scope"),
                "words in the source line": self.error("`x` is not in scope", source="-- does not follow"),
                "code that does not compile": self.error("expected `u64`, found `bool`", file="b/money/src/lib.rt"),
                "a compiler bug": self.error("compiler bug: the proof generated for `f` doesn't check", "antt says: " + no_proof,
                                             file="b/money/src/lib.rt"),
                "no place": "error: " + no_proof + "\n\n",
                "a warning": self.error(no_proof).replace("error:", "warning:"),
                "a warning after an error": self.error("`x` is not in scope") + self.OPEN.replace("error:", "warning:"),
                "a mismatch quoted from a trial run": self.error("`base-lenth` is not in scope", "A trial run was refused too. That run's refusal: " + short),
                "a mismatch inside another sentence": self.error("nothing fits the " + short),
                "a mismatch quoted, the words before it on another line": self.error("`x` is not in scope", "That run's refusal:", short),
                "a mismatch quoted on the first line": self.error("`x` is not in scope — That run's refusal: `f` does not unfold — " + short),
                "a tactic quoted from a trial run": self.error("`x` is not in scope", "A trial run was refused too. That run's refusal: " + no_proof),
                "long types quoted from a trial run": self.error("`x` is not in scope", "That run's", "refusal: as printed, the two types differ", short),
                "the two types alone": self.error("computed as far as they go, the two types are `T a` (expected) and `T b` (found)"),
                "a mismatch in a term or a path": self.error("nothing named `" + short.replace("`", "") + "` is in scope", file="b/money/proofs/" + short),
                "a mismatch in a string": self.error("`x` is not in scope", source=f'let s = "{short}" in'),
                "a mismatch on a source line of its own": self.error("`x` is not in scope", source=short),
                "a mismatch at the step limit": self.error(short, "it stopped while comparing two types"),
                "an unproved law": self.error("this impl has a law that proofs/ doesn't answer; add `x : goals.y`", file="b/money/src/lib.rt"),
                "the words of unanswered goals in another sentence": self.error("nothing named `f` has goals that proofs/ doesn't answer", file="b/money/src/lib.rt"),
                "a tactic that builds nothing": self.error("write each value, and call `grind` for each other field — `grind` builds no proof here"),
                "a tactic that does not read the goal": self.error("`omega` does not read the part `.0` of the goal: it is the data type `List`"),
                "nothing to rewrite": self.error("`rw`: no occurrence of the path's left endpoint in the goal"),
                "a comparison that waited": self.error("`a + 2` ≟ `4`: does not hold (this comparison, made at this position, had to wait for a metavariable)"),
                "a mismatch in src/": self.error(short, file="b/money/src/lib.rt"),
                "a mismatch in another package": self.error(short, file="json/proofs/A.antt"),
                "an aborted report and a warning": "error: aborting due to errors\n" + self.OPEN.replace("error:", "warning:"),
                "a full disk": "error: can't write x: No space left on device (os error 28)\n\n"}.items():
            with self.subTest(name):
                self.assertEqual(self.refusals(self.step(error)), [])

    def test_steps_that_refuse_nothing(self):
        other = self.step(self.OPEN, target="//json:j")
        for name, output in {
                "another target": other,
                "a longer name": self.step(self.OPEN, target=self.TARGET + "_decl"),
                "another step": self.step(self.OPEN, step="codegen"),
                "killed": self.step(self.OPEN, ended="(Killed)", end=""),
                "killed after the report": self.step(self.OPEN, ended="(Exit 137)"),
                "cut": self.step(self.OPEN, end=""),
                "cut, then another target": self.step(self.OPEN, end="") + other,
                "too long for Bazel": self.step("stderr (/o/stderr-1) 1300000 exceeds maximum size\n", end=""),
                "not Bazel's error": self.step(self.OPEN).replace("ERROR:", "WARNING:"),
                "not at the start of a line": self.step(self.OPEN).replace("ERROR:", "(12:00:01) ERROR:"),
                "no step": self.OPEN + "found 1 error\n",
                "empty": "",
                "no server": "Server terminated abruptly\n"}.items():
            with self.subTest(name):
                self.assertEqual(self.refusals(output), [])
        for code in (0, 2, 37, 137, "timeout", "error"):
            with self.subTest(code):
                self.assertEqual(self.refusals(self.step(self.OPEN), code=code), [])

    def test_a_refusal_told_below_the_source_line(self):
        built = "Target {target} up-to-date:\n"
        log = fx("bazel-theorem-continuation.log").replace("//build/sign/money:cascabel_money", "{target}").replace("build/sign/money/", "{pkg}/")
        line = "c/proofs/Answers.antt: let sign : part.neg ≡ (neg && ltb 0 part.minor) = grind only (made) in"
        self.assertEqual(self.planted(built, log), ("passed", "refused"))
        self.assertEqual(self.planted(built, log, refused_by=line), ("passed", "refused"))
        self.assertEqual(self.planted(built, log, refused_by="allocate"), ("failed", "invalid"))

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


class CheckRun(unittest.TestCase):
    """Runs `main` on a small checkout, as a caller does. Stand-ins for the build steps and for Bazel, which refuses a
    copy that has the word `bad` in src/, and a label with `..`: no theorem is checked here."""

    BUGS = [{"name": "one", "file": "./src/lib.rt", "old": "good", "new": "bad"}, {"name": "two", "file": "src/other.rt", "old": "fine", "new": "bad"}]
    FOREIGN = {"src/lib.rt": "foreign\n", "src/keep": "untouched\n", "BUILD.bazel": "# foreign\n"}

    def crate(self, bugs=BUGS, files=()):
        """A small checkout with the crate `c`, an old status.json and an old report that passed."""
        os.makedirs(SCRATCH_ROOT, exist_ok=True)
        mod = tempfile.mkdtemp(prefix="planted-", dir=SCRATCH_ROOT)
        self.addCleanup(shutil.rmtree, mod, True)
        self.write(mod, {"build.sh": "", "tools/x": "", "MODULE.bazel": "", "verify.sh": "", "dep/src/lib.rt": "dep\n",
                         "c/BUILD.bazel": 'rattle_library(\n    name = "c",\n)\n', "c/src/lib.rt": "good\n", "c/src/other.rt": "fine\n",
                         "c/tests/t.rs": "", "c/broken/notes": "", "c/status.json": "old status", "old.json": '{"gate": {"passed": true}}',
                         "build/agent-planted/mine": "keep\n", "foreign": None, **dict(files)})
        self.write(os.path.join(mod, "foreign"), self.FOREIGN)
        if bugs is not None:
            self.write(mod, {"c/planted.json": bugs if isinstance(bugs, bytes) else json.dumps(bugs)})
        return mod

    @staticmethod
    def write(top, files):
        for path, text in files.items():
            if text is not None:
                os.makedirs(os.path.dirname(os.path.join(top, path)), exist_ok=True)
                with open(os.path.join(top, path), "wb") as fh:
                    fh.write(text if isinstance(text, bytes) else text.encode())

    @staticmethod
    def read(*path):
        with open(os.path.join(*path), encoding="utf-8", errors="replace") as fh:
            return fh.read()

    def tree(self, folder):
        return {os.path.relpath(os.path.join(d, n), folder): self.read(d, n) for d, _, ns in os.walk(folder) for n in ns}

    def put_foreign(self, mod, place):
        """Somebody moves PLACE away and puts another folder there."""
        os.rename(place, os.path.join(mod, "build", "moved"))   # in build/: not a new source of the checkout
        shutil.copytree(os.path.join(mod, "foreign"), place)

    @contextlib.contextmanager
    def standins(self, mod, during=lambda n, copy: None, axioms=(), out="out", build_table=None, **steps):
        """DURING(n, copy) runs in the build number n of a copy; build=, verify= and contracts= in the step of that name.
        OUT is the output folder, from the checkout. BUILD_TABLE describes any crates the unproved build lists."""
        self.builds = []   # the names in the copy, for each build

        def bazel(argv, cwd, **_):
            target = argv[-1]
            pkg = target[2:].split(":")[0]
            if ".." in pkg.split("/"):
                return {"exit": 1, "output": f"ERROR: invalid package name '{pkg}'\n", "seconds": 0}
            copy = os.path.join(cwd, pkg)
            bad = any("bad" in text for path, text in self.tree(copy).items() if path.startswith("src/"))
            self.builds.append(sorted(os.listdir(copy)))
            during(len(self.builds), copy)
            text = PlantedBuild.GOAL if bad else "Target {target} up-to-date:\n"
            return {"exit": int(bad), "output": text.replace("{target}", target).replace("{pkg}", pkg), "seconds": 0}

        def unproved(s, *_, **__):
            steps.get("build", int)()
            s.update(status="passed", summary="ok")
            table = build_table if build_table is not None else bt.Table({}, {}, "")
            return {"status": "passed", "crates": list(table.crates), "own_crates": list(table.crates),
                    "binaries": [], "own_binaries": [], "commands": [], "diagnostics": [], "table": table}

        def verified(s, *args):
            steps.get("verify", int)()
            if args[-1] or not vf.module_root(args[1]) or not vf.targets_of(args[1], mod):   # the real function starts no build
                return run_verified(s, *args)
            target = f"//{os.path.relpath(args[1], mod)}:c"
            s.update(status="passed", summary="1 of 1 targets proved", command=["verify.sh", target], crates=[
                {"crate": "c", "target": target, "verdict": "proved", "failed_step": None, "blocked_by": [], "axioms": list(axioms),
                 "unproved_modules": [], "open_goals": {}, "log": ""}])

        def contracts(*args):
            steps.get("contracts", int)()
            run_contracts(*args)
        run_verified, run_contracts = ak_check.run_verified, ak_check.run_contracts
        with mock.patch.object(rb, "run", bazel), mock.patch.object(ak_check, "run_build", unproved), \
                mock.patch.object(ak_check, "run_verified", verified), mock.patch.object(ak_check, "run_contracts", contracts), \
                mock.patch.dict(os.environ, CASCABEL_AGENT_OUT=os.path.join(mod, out)):
            yield

    def check(self, mod, *args, crate="c", **standins):
        """The exit status, the report on stdout and its step `planted`."""
        out, err = io.StringIO(), io.StringIO()
        with self.standins(mod, **standins), contextlib.redirect_stdout(out), contextlib.redirect_stderr(err):
            code = ak_check.main([os.path.join(mod, crate), "--out", os.path.join(mod, "old.json"), *args])
        self.stderr = err.getvalue()
        report = json.loads(out.getvalue())
        self.assertEqual(js.errors(report, json.loads(self.read(AGENT, "report.schema.json"))), [])
        self.assertEqual(json.loads(self.read(mod, "old.json")), report)
        return code, report, next(s for s in report["steps"] if s["name"] == "planted")

    def cascabel(self, mod, *args, **standins):
        """`cascabel check --json`: the exit status and its one document."""
        with mock.patch.object(sys, "path", [os.path.join(ROOT, "tools", "cli"), *sys.path]):
            from cascabelcli import commands, main as cli
        resolved = types.SimpleNamespace(table=bt.Table({}, {}, ""), own_crates=[], own_binaries=["c_check"], order=[], notes=[])
        crate, out = os.path.join(mod, "c"), io.StringIO()
        with self.standins(mod, **standins), mock.patch.object(commands, "setup", lambda a, **_: (mod, crate, os.path.join(mod, "out"), resolved)), \
                mock.patch.object(commands, "wait_for_memory", lambda wait: None), contextlib.redirect_stdout(out), contextlib.redirect_stderr(io.StringIO()):
            code = cli.main(["check", crate, "--json", *args])
        return code, json.loads(out.getvalue())

    def assert_stopped(self, mod, result, why=""):
        code, report, planted = result
        self.assertEqual((code, planted["status"], planted["results"]), (2, "error", []), planted)
        self.assertIn(why, planted["summary"])
        self.assertFalse(report["gate"]["passed"])
        self.assertIn("planted", report["gate"]["failed_steps"])
        self.assertEqual(report["next_actions"][0]["action"], "tool-error")
        self.assertEqual(self.read(mod, "c", "status.json"), "old status")
        self.assertEqual(self.read(mod, "build", "agent-planted", "mine"), "keep\n")


class ProofStatus(CheckRun):
    def shared_name_crates(self, **files):
        return self.crate(files={"c/BUILD.bazel": 'rattle_library(name = "shared")\n',
                                 "c/src/lib.rt": "#[total]\npub fn top() -> bool { true }\n",
                                 "c/dep/BUILD.bazel": 'rattle_library(name = "shared")\n',
                                 "c/dep/src/lib.rt": "#[total]\npub fn child() -> bool { true }\n", **files})

    def proof_for(self, mod, target, folders=("c/dep", "c"), checked="c"):
        row = {"target": target, "crate": "shared", "verdict": "proved", "failed_step": None, "blocked_by": [],
               "axioms": [], "unproved_modules": [], "open_goals": {}}
        report = {"steps": [{"name": "verify", "crates": [row]}]}
        if checked is not None:
            report["target"] = checked
        dirs = [os.path.join(mod, d) for d in folders]
        return [(p["dir"], p.get("target"), p["verdict"], p["proved"]) for p in ak_check.proof_status(report, dirs, mod)]

    def test_targets_with_the_same_name_at_different_package_paths(self):
        mod = self.shared_name_crates()
        self.assertEqual(self.proof_for(mod, "//c:shared"),
                         [("c/dep", None, "not_run", []), ("c", "//c:shared", "proved", ["top"])])

    def test_targets_with_the_same_label_in_nested_modules(self):
        mod = self.shared_name_crates(**{"c/MODULE.bazel": "", "c/verify.sh": "", "c/dep/MODULE.bazel": "", "c/dep/verify.sh": ""})
        module = os.path.join(mod, "c")
        self.assertEqual(vf.targets_of(module, module), ["//:shared"])
        self.assertEqual(self.proof_for(mod, "//:shared"),
                         [("c/dep", None, "not_run", []), ("c", "//:shared", "proved", ["top"])])

    def test_verify_supplies_the_directory_without_a_check_report_target(self):
        mod = self.shared_name_crates(**{"c/MODULE.bazel": "", "c/verify.sh": ""})
        self.assertEqual(self.proof_for(mod, "//:shared", folders=("c",), checked=None),
                         [("c", "//:shared", "proved", ["top"])])


class StatusWrite(CheckRun):
    @staticmethod
    def proof(name, directory, verdict, **evidence):
        return {"crate": name, "dir": directory, "verdict": verdict, "failed_step": None, "blocked_by": [],
                "proved": [], "open": [], "axioms": [], "unproved_modules": [], "open_goals": {}, "contracted": [],
                **evidence}

    def write_status(self, mod, proofs, mode="full"):
        verify = {"name": "verify", "command": ["verify.sh", "//c:main"]} if mode == "full" else {"name": "verify"}
        report = {"proof": proofs, "mode": mode, "target": "c", "commit": "test", "started": "2026-01-01T00:00:00Z",
                  "steps": [{"name": "selfcheck", "results": [{"checks": 3, "failed": 0}]},
                            {"name": "broken", "results": [{"status": "refused"}, {"status": "unchecked"}]},
                            {"name": "planted", "results": [{"status": "refused"}]}, verify]}
        ak_check.write_status_json(report, os.path.join(mod, "c"), [os.path.join(mod, p["dir"]) for p in proofs], mod)
        return self.read(mod, "c", "status.json")

    def test_the_checked_folder_supplies_the_status_in_any_order(self):
        dep = self.proof("c", "c/dep", "not_run")
        main = self.proof("main", "c", "proved", proved=["handle"], axioms=["main_axiom"],
                          unproved_modules=["main_module"], target="//c:main")
        other = self.proof("main", "c/other", "blocked", open=["a dependency failed"])
        for proofs in ([dep, main, other], [main, dep, other], [dep, other, main]):
            with self.subTest(order=[p["dir"] for p in proofs]):
                doc = json.loads(self.write_status(self.crate(), proofs))
                self.assertEqual(doc, {
                    "crate": "main", "verdict": "proved", "proved": ["handle"], "open": [], "axioms": ["main_axiom"],
                    "unproved_modules": ["main_module"], "commit": "test", "generated": "2026-01-01T00:00:00Z",
                    "generated_by": "tools/agent/check --write-status",
                    "tested": {"selfcheck_binaries": 1, "selfcheck_checks": 3, "selfcheck_failed": 0,
                               "must_not_compile_refused": 1, "must_not_compile_total": 1, "must_not_compile_unchecked": 1,
                               "planted_refused": 1, "planted_total": 1},
                    "other_crates": [{"crate": p["crate"], "verdict": p["verdict"], "proved": [], "open": p["open"],
                                      "axioms": [], "unproved_modules": []} for p in (dep, other)],
                })

    def test_check_writes_the_requested_status_with_a_dependency_first(self):
        mod = self.crate(files={"c/dep/src/lib.rt": "", "c/dep/BUILD.bazel": 'rattle_library(name = "dep")\n'})
        table = bt.Table({"dep": bt.Crate("dep", os.path.join(mod, "c", "dep", "src", "lib.rt"), []),
                          "c": bt.Crate("c", os.path.join(mod, "c", "src", "lib.rt"), ["dep"])}, {}, "")
        os.symlink("c", os.path.join(mod, "alias"))
        for crate in ("c", "alias"):
            with self.subTest(crate=crate):
                self.write(mod, {"c/status.json": "old status"})
                code, report, _ = self.check(mod, "--write-status", crate=crate, build_table=table)
                self.assertEqual(code, 0)
                self.assertEqual(self.stderr, "")
                self.assertEqual([(p["crate"], p["verdict"]) for p in report["proof"]], [("dep", "not_run"), ("c", "proved")])
                doc = json.loads(self.read(mod, "c", "status.json"))
                self.assertEqual((doc["crate"], doc["verdict"]), ("c", "proved"))
                self.assertEqual([(p["crate"], p["verdict"]) for p in doc["other_crates"]], [("dep", "not_run")])

    def test_the_status_says_the_checked_crate_did_not_run(self):
        main = self.proof("main", "c", "not_run")
        cases = (("full", "verify.sh printed no row for this crate", self.proof("dep", "c/dep", "proved", proved=["dep_claim"])),
                 ("fast", "run tools/agent/check without --fast", self.proof("dep", "c/dep", "not_run")))
        for mode, why, dep in cases:
            with self.subTest(mode=mode):
                doc = json.loads(self.write_status(self.crate(), [dep, main], mode))
                self.assertEqual((doc["crate"], doc["verdict"], doc["proved"], doc["open"]),
                                 ("main", "not_run", [], [f"(verified build not run in this report: {why})"]))
                self.assertEqual(doc["other_crates"][0]["proved"], dep["proved"])

    def test_a_proved_dependency_does_not_hide_the_checked_crates_failure(self):
        dep = self.proof("dep", "c/dep", "proved", proved=["dep_claim"])
        main = self.proof("main", "c", "fails", proved=["ready"], open=["handle: expected result"], failed_step="theorem")
        doc = json.loads(self.write_status(self.crate(), [dep, main]))
        self.assertEqual((doc["crate"], doc["verdict"], doc["proved"], doc["open"]),
                         ("main", "fails", ["ready"], ["handle: expected result"]))

        blocked = self.proof("main", "c", "blocked", blocked_by=["//lib:core"], open=["(whole crate) blocked by //lib:core"])
        status = self.write_status(self.crate(), [dep, blocked])
        self.assertNotEqual(status, "old status")
        doc = json.loads(status)
        self.assertEqual((doc["crate"], doc["verdict"], doc["proved"], doc["open"]),
                         ("main", "blocked", [], ["(whole crate) blocked by //lib:core"]))

    def test_no_unique_proof_for_the_requested_folder_leaves_its_status_in_place(self):
        dep = self.proof("dep", "c/dep/c", "proved")
        other = self.proof("other", "c/other", "proved")
        first = self.proof("first", "c", "proved")
        second = self.proof("second", "c", "not_run")
        for proofs, count in (([], 0), ([dep], 0), ([dep, other], 0), ([first, second], 2), ([second, first], 2)):
            with self.subTest(proofs=[p["crate"] for p in proofs]):
                mod, err = self.crate(), io.StringIO()
                with contextlib.redirect_stderr(err):
                    self.assertEqual(self.write_status(mod, proofs), "old status")
                self.assertIn(f"--write-status skipped {os.path.join(mod, 'c', 'status.json')!r}", err.getvalue())
                self.assertIn(f"expected one proof entry for the checked folder, found {count}", err.getvalue())

    def test_only_a_child_crate_reports_why_the_requested_status_was_skipped(self):
        mod = self.crate(files={"c/dep/src/lib.rt": "", "c/dep/BUILD.bazel": 'rattle_library(name = "dep")\n'})
        table = bt.Table({"dep": bt.Crate("dep", os.path.join(mod, "c", "dep", "src", "lib.rt"), [])}, {}, "")
        code, report, _ = self.check(mod, "--write-status", "--only", "dep", build_table=table)
        self.assertEqual(code, 0)
        self.assertTrue(report["gate"]["passed"])
        self.assertEqual([p["dir"] for p in report["proof"]], ["c/dep"])
        self.assertEqual(self.read(mod, "c", "status.json"), "old status")
        self.assertIn("expected one proof entry for the checked folder, found 0", self.stderr)


class PlantedCopy(CheckRun):
    """The copy of `--planted`: what somebody else puts in its place stays as it is, a run that is stopped is no result, and a
    run that nobody disturbs counts each bug alone."""

    def test_an_undisturbed_run_counts_and_cleans_up(self):
        mod = self.crate()
        code, report, planted = self.check(mod, "--planted", "--write-status")
        self.assertEqual((code, report["gate"]["passed"], planted["status"]), (0, True, "passed"), report["gate"])
        self.assertEqual([(r["name"], r["status"], r["refused_by"]) for r in planted["results"]], [("one", "refused", ["spend"]), ("two", "refused", ["spend"])])
        self.assertEqual(self.builds, [["BUILD.bazel", "planted.json", "src"]] * 3)
        tested = json.loads(self.read(mod, "c", "status.json"))["tested"]
        self.assertEqual((tested["planted_refused"], tested["planted_total"]), (2, 2))
        self.assertEqual(os.listdir(os.path.join(mod, "build", "agent-planted")), ["mine"])
        os.unlink(os.path.join(mod, "build", "agent-planted", "mine"))
        os.unlink(os.path.join(mod, "old.json"))   # and an --out file that is not there yet is made
        self.assertEqual(self.check(mod, "--planted")[0], 0)
        self.assertFalse(os.path.exists(os.path.join(mod, "build")))

    def test_a_checkout_that_is_named_through_a_link(self):
        """Or that has a link at build/ or in it. Bazel takes no label with `..`, so the valid run would fail."""
        for link in (".", "build", "build/agent-planted"):
            with self.subTest(link):
                mod = self.crate()
                place, real = os.path.normpath(os.path.join(mod, link)), mod + "-real"
                os.rename(place, real)
                os.symlink(real, place)
                self.addCleanup(shutil.rmtree, real, True)
                self.addCleanup(os.unlink, place)
                code, _, planted = self.check(mod, "--planted", "--write-status")
                self.assertEqual((code, planted["status"], planted["summary"]), (0, "passed", "2 of 2 planted bugs refused by the verified build; "
                                                                                             "2 of 2 entries have no refused_by, so any failed proof of the crate counts for them"))
                self.assertEqual(os.listdir(os.path.join(mod, "build", "agent-planted")), ["mine"])

    def test_a_failure_of_another_target_is_no_refusal(self):
        with mock.patch.object(PlantedBuild, "GOAL", PlantedBuild.GOAL.replace("{target}", "//crypto:crypto")):
            code, report, planted = self.check(self.crate(), "--planted")
        self.assertEqual((code, planted["status"], [r["status"] for r in planted["results"]]), (1, "failed", ["invalid", "invalid"]))
        self.assertEqual(report["next_actions"][0]["action"], "planted-invalid")

    def test_the_report_says_how_many_entries_name_no_proof(self):
        """All, some or none: each list passes, and the summary, the report and its Markdown say which it is."""
        one, two = self.BUGS
        for bugs, without, says in (([dict(b, refused_by="spend") for b in (one, two)], 0, "; every entry names its proof"),
                                    ([one, dict(two, refused_by="spend")], 1, "; 1 of 2 entries have no refused_by, "),
                                    ([one, two], 2, "; 2 of 2 entries have no refused_by, ")):
            with self.subTest(without):
                code, report, planted = self.check(self.crate(bugs), "--planted")
                self.assertEqual((code, planted["status"], planted["without_refused_by"]), (0, "passed", without))
                self.assertIn("2 of 2 planted bugs refused by the verified build" + says, planted["summary"])
                self.assertIn(planted["summary"], ak_check.render_md(report))
                self.assertEqual([r["named"] for r in planted["results"]], [b.get("refused_by") for b in bugs])

    def test_the_count_is_of_the_list_and_not_of_the_results(self):
        """An entry that does not apply, or whose code does not compile, has a name or has none like any other."""
        one, two = self.BUGS
        bugs = [dict(one, old="gone", refused_by="spend"), dict(one, old="gone"), dict(one, refused_by="spend"), two]
        with mock.patch.object(PlantedBuild, "GOAL", "error: expected `u64`, found `bool`\n\nfound 1 error\n"):
            code, report, planted = self.check(self.crate(bugs), "--planted")
        self.assertEqual((code, [r["status"] for r in planted["results"]]), (1, ["did-not-apply"] * 2 + ["invalid"] * 2))
        self.assertEqual(planted["without_refused_by"], 2)
        self.assertIn("0 of 4 planted bugs refused by the verified build; 2 of 4 entries have no refused_by, ", planted["summary"])
        for action in report["next_actions"][2:4]:   # no proof failed, so none is named
            self.assertIn("for a reason other than a proof goal: expected `u64`, found `bool`", action["text"])

    def test_every_bug_refused_by_an_unrelated_function(self):
        """A list with names fails, and says which proof failed instead. A list without names passes."""
        named = [dict(b, refused_by="spend") for b in self.BUGS]
        with mock.patch.object(PlantedBuild, "GOAL", PlantedBuild.GOAL.replace("`spend`", "`unrelated_fn`")):
            code, report, planted = self.check(self.crate(named), "--planted")
            self.assertEqual((code, planted["status"], [r["status"] for r in planted["results"]]), (1, "failed", ["invalid"] * 2))
            self.assertIn("0 of 2 planted bugs refused", planted["summary"])
            for action, bug in zip(report["next_actions"], named):
                self.assertEqual(action["action"], "planted-invalid")
                self.assertIn(f"'{bug['name']}' was refused by unrelated_fn, not by spend", action["text"])
            code, _, planted = self.check(self.crate([named[0], self.BUGS[1]]), "--planted")
            self.assertEqual((code, [r["status"] for r in planted["results"]]), (1, ["invalid", "refused"]))
            code, _, planted = self.check(self.crate(), "--planted")
            self.assertEqual((code, planted["without_refused_by"], [r["refused_by"] for r in planted["results"]]), (0, 2, [["unrelated_fn"]] * 2))

    def test_an_empty_list_is_no_pass(self):
        code, report, planted = self.check(self.crate([]), "--planted")
        self.assertEqual((code, planted["status"], report["gate"]["failed_steps"]), (1, "failed", ["planted"]))
        self.assertEqual((planted["summary"], planted["without_refused_by"]), ("0 of 0 planted bugs refused by the verified build", 0))

    def test_each_bug_is_alone_in_the_copy(self):
        harmless = dict(self.BUGS[1], new="fine too")
        for bugs, want in (([self.BUGS[0], harmless], ["refused", "accepted"]), ([harmless, self.BUGS[0]], ["accepted", "refused"])):
            code, _, planted = self.check(self.crate(bugs), "--planted")
            self.assertEqual((code, planted["status"], [r["status"] for r in planted["results"]]), (1, "failed", want))

    def test_an_entry_that_does_not_apply(self):
        """Nothing outside the copy is read or written, and the other bugs still count."""
        for change in ({"file": "src/gone.rt"}, {"file": "../dep/src/lib.rt", "old": "dep"}, {"file": "src"}, {"old": "o"}, {"old": "absent"},
                       {"file": os.path.join(SCRATCH_ROOT, "x")}):
            with self.subTest(change):
                mod = self.crate([dict(self.BUGS[0], **change), self.BUGS[1]])
                code, report, planted = self.check(mod, "--planted")
                self.assertEqual((code, [r["status"] for r in planted["results"]]), (1, ["did-not-apply", "refused"]))
                self.assertEqual(report["next_actions"][0]["action"], "planted-stale")
                self.assertEqual(self.read(mod, "dep/src/lib.rt"), "dep\n")

    def test_a_foreign_folder_that_takes_the_place_during_a_build_stays(self):
        for n in (1, 2, 3):   # the unchanged copy, the first bug, the second bug: then one was counted already
            for part in ("", "src", ".."):
                with self.subTest(build=n, part=part):
                    mod, place = self.crate(), []

                    def during(now, copy):
                        if now == n:
                            place.append(os.path.normpath(os.path.join(copy, part)))
                            self.put_foreign(mod, place[0])
                    self.assert_stopped(mod, self.check(mod, "--planted", "--write-status", during=during), "is no longer the")
                    self.assertEqual(self.tree(place[0]), self.FOREIGN)
                    self.assertEqual(len(self.builds), n)

    def test_a_change_during_a_build_stops_the_run(self):
        for n in (1, 2, 3):
            for path, why in (("BUILD.bazel", "edited"), ("src/new.rt", "added"), ("../BUILD.bazel", "added"), ("CRATE/src/lib.rt", "a source changed"),
                              ("CRATE/../dep/src/lib.rt", "a source changed")):
                with self.subTest(build=n, path=path):
                    mod = self.crate()

                    def during(now, copy):
                        if now == n:
                            with open(os.path.join(copy, path.replace("CRATE", os.path.join(mod, "c"))), "a", encoding="utf-8") as fh:
                                fh.write("// somebody else\n")
                    self.assert_stopped(mod, self.check(mod, "--planted", "--write-status", during=during), why)

    def test_a_change_while_an_accepted_bug_is_built_stops_the_run(self):
        """The report then names the change, and does not blame the contract."""
        for path in ("BUILD.bazel", "CRATE/src/lib.rt"):
            with self.subTest(path):
                mod = self.crate([dict(self.BUGS[0], new="harmless")])

                def during(now, copy):
                    if now == 2:
                        with open(os.path.join(copy, path.replace("CRATE", os.path.join(mod, "c"))), "a", encoding="utf-8") as fh:
                            fh.write("// somebody else\n")
                self.assert_stopped(mod, self.check(mod, "--planted", "--write-status", during=during))

    def test_a_foreign_folder_between_the_builds_stays(self):
        """While the copy is filled, before and while the bug is written, and a link in place of the file that is read."""
        real = ak_check.evidence_planted
        for moment in ("run", "fill", "write", "in write", "link"):
            with self.subTest(moment):
                mod, place = self.crate(), []

                def swap(copy):
                    if not place:
                        place.append(copy.path)
                        self.put_foreign(mod, copy.path)

                def loaded():
                    planted = real()

                    class Swapped(planted.OwnCopy):
                        def _make(self, key, data, mode):
                            if moment == "fill" and key[0] == "src" or moment == "in write" and data == b"bad\n":
                                swap(self)
                            super()._make(key, data, mode)

                        def write(self, name, text):
                            if moment == "write":
                                swap(self)
                            super().write(name, text)

                        def fill(self, *args, **kwargs):
                            super().fill(*args, **kwargs)
                            if moment == "link" and self_test.builds:
                                os.unlink(os.path.join(self.path, "src", "lib.rt"))
                                os.symlink(os.path.join(mod, "dep", "src", "lib.rt"), os.path.join(self.path, "src", "lib.rt"))
                    self_test = self
                    planted.OwnCopy = Swapped
                    return planted

                def mktemp(prefix, dir):
                    path = os.path.join(dir, prefix + "x")
                    if moment == "run":
                        place.append(path)
                        shutil.copytree(os.path.join(mod, "foreign"), path)
                    return path
                with mock.patch.object(ak_check, "evidence_planted", loaded), mock.patch.object(tempfile, "mktemp", mktemp):
                    self.assert_stopped(mod, self.check(mod, "--planted", "--write-status"))
                self.assertLessEqual(len(self.builds), 1)
                self.assertEqual(self.read(mod, "dep/src/lib.rt"), "dep\n")
                if place:
                    self.assertEqual(self.tree(place[0]), self.FOREIGN)

    def test_a_module_with_a_folder_of_another_checkout(self):
        """Its dependency differs at the start, or is changed while a copy is built: a refusal could be of that."""
        for n in (0, 1, 2, 3):
            with self.subTest(build=n):
                mod = self.crate()
                other = mod + "-module"   # beside the checkout: a change there is no change of a source of the checkout
                self.addCleanup(shutil.rmtree, other, True)
                self.write(other, {"MODULE.bazel": "", "verify.sh": "", "dep/src/lib.rt": "dep\n" if n else "other\n"})
                shutil.copytree(os.path.join(mod, "c"), os.path.join(other, "c"))
                s = ak_check.step("planted")
                with self.standins(mod, during=lambda now, copy: now == n and self.write(other, {"dep/src/lib.rt": "other\n"})):
                    ak_check.run_planted(s, mod, os.path.join(other, "c"), mod, "/rattle")
                self.assertEqual((s["status"], s["results"], len(self.builds)), ("error", [], n), s)
                self.assertIn("is not that of the checkout", s["summary"])

    def test_what_cannot_be_read_is_an_error_in_the_report(self):
        one = self.BUGS[0]
        for bugs, files, why in ((b"{", {}, "planted.json: "), (b"\xff[]", {}, "planted.json: "), (b"[" * 200000, {}, "planted.json: "),
                                 (b"{}", {}, "not a list"), ([{"name": "x"}], {}, "not a list"),
                                 ([{k: one[k] for k in ("file", "old", "new")}], {}, "not a list"), ([1], {}, "not a list"), ([dict(one, old=1)], {}, "not a list"),
                                 *(([self.BUGS[1], dict(one, refused_by=x)], {}, "the refused_by of 'one' names no proof") for x in (None, "", " ", 1, ["spend"])),
                                 ([dict(one, new="\ud800")], {}, "./src/lib.rt: "), ([one], {"c/src/lib.rt": b"good\xff"}, "./src/lib.rt: ")):
            with self.subTest(why=why, bugs=str(bugs)[:40]):
                mod = self.crate(bugs, files)
                self.assert_stopped(mod, self.check(mod, "--planted", "--write-status"), why)
                self.assertEqual(os.listdir(os.path.join(mod, "build", "agent-planted")), ["mine"])
        with mock.patch.object(ak_check, "evidence_planted", side_effect=FileNotFoundError("no planted.py")):
            mod = self.crate()
            self.assert_stopped(mod, self.check(mod, "--planted", "--write-status"), "no planted.py")

    def test_an_interrupted_run_leaves_no_copy_and_no_old_report(self):
        self.addCleanup(signal.signal, signal.SIGINT, signal.signal(signal.SIGINT, signal.default_int_handler))   # a background job ignores it
        for when in (1, 2):
            mod = self.crate()
            os.rename(os.path.join(mod, "old.json"), os.path.join(mod, "real.json"))
            os.symlink("real.json", os.path.join(mod, "old.json"))
            stopped = []
            try:
                self.check(mod, "--planted", "--write-status", during=lambda n, copy: signal.raise_signal(signal.SIGINT) if n == when else None)
            except KeyboardInterrupt:   # caught here: it would end the test run
                stopped.append(len(self.builds))
            self.assertEqual(stopped, [when])
            self.assertEqual(os.listdir(os.path.join(mod, "build", "agent-planted")), ["mine"])
            self.assertEqual((self.read(mod, "real.json"), os.path.islink(os.path.join(mod, "old.json"))), ("", True))
            self.assertEqual(self.read(mod, "c", "status.json"), "old status")

    def test_a_reader_finds_the_old_text_or_the_new_one(self):
        """At the moment before status.json is replaced, the new text is whole, beside the old one, which is still there. A run that is
        stopped then leaves it, and no third file."""
        self.addCleanup(signal.signal, signal.SIGINT, signal.signal(signal.SIGINT, signal.default_int_handler))
        replace, news = os.replace, []
        for stop in (False, True):
            with self.subTest(stop):
                mod, seen = self.crate(), []

                def look(new, path):
                    seen.append((os.path.relpath(path, os.path.realpath(mod)), self.read(path)))
                    self.assertEqual(os.path.dirname(new), os.path.dirname(path))
                    self.assertNotIn(os.path.basename(new), news)   # two runs at once do not share one
                    news.append(os.path.basename(new))
                    self.assertIn("verdict", json.loads(self.read(new)))
                    if stop:
                        signal.raise_signal(signal.SIGINT)
                    replace(new, path)
                stopped = False
                with mock.patch.object(os, "replace", look):
                    try:
                        self.assertEqual(self.check(mod, "--write-status")[0], 0)
                    except KeyboardInterrupt:
                        stopped = True
                self.assertEqual((stopped, seen), (stop, [("c/status.json", "old status")]))
                self.assertEqual(self.read(mod, "c", "status.json") == "old status", stop)
                self.assertEqual([n for n in self.tree(mod) if ".agent-check" in n], [])

    def test_a_caller_that_holds_the_report_open_reads_it(self):
        mod = self.crate()
        with open(os.path.join(mod, "old.json"), encoding="utf-8") as held:
            self.assertEqual(self.check(mod, "--write-status")[0], 0)
            self.assertIn("gate", json.loads(held.read()))

    def test_what_write_whole_leaves_as_it_is(self):
        mod = self.crate()
        for n in ("a", "b", "alone/c"):
            self.write(mod, {n: "old text, longer"})
        a, b, c, link = (os.path.join(mod, n) for n in ("a", "b", "alone/c", "link"))
        os.chmod(a, 0o640)
        os.symlink("b", link)
        ak_check.write_whole(a, "\u00e9\n")
        ak_check.write_whole(link, "new\n")
        self.assertEqual((self.read(a), os.stat(a).st_mode & 0o777), ("\u00e9\n", 0o640))
        self.assertEqual((self.read(b), os.readlink(link)), ("new\n", "b"))
        if os.path.exists("/dev/fd"):   # a name that leads to no path
            ends = os.pipe()
            for fd in ends:
                self.addCleanup(os.close, fd)
            with mock.patch.object(os, "replace", side_effect=AssertionError):
                ak_check.write_whole(f"/dev/fd/{ends[1]}", "sent\n")
            self.assertEqual(os.read(ends[0], 99), b"sent\n")
        umask = os.umask(0o027)   # a file that is not there yet gets the usual rights
        self.addCleanup(os.umask, umask)
        ak_check.write_whole(os.path.join(mod, "first"), "1")
        self.assertEqual((self.read(mod, "first"), os.stat(os.path.join(mod, "first")).st_mode & 0o777), ("1", 0o640))
        with mock.patch.object(os, "replace", side_effect=OSError(errno.EBUSY, "a mount point")):
            ak_check.write_whole(a, "busy")
        with mock.patch.object(os, "geteuid", lambda: os.getuid() + 1), mock.patch.object(os, "replace", side_effect=AssertionError):
            ak_check.write_whole(b, "of another user")
        self.assertEqual((self.read(a), self.read(b)), ("busy", "of another user"))
        real = os.stat

        def of_another_group(path, *args, **kw):
            st = real(path, *args, **kw)
            return types.SimpleNamespace(st_uid=st.st_uid, st_gid=st.st_gid + 1, st_mode=st.st_mode) if path == os.path.realpath(b) else st
        with mock.patch.object(os, "stat", of_another_group), mock.patch.object(os, "replace", side_effect=AssertionError):
            ak_check.write_whole(b, "of another group")
        self.assertEqual(self.read(b), "of another group")
        if os.getuid():   # root may write everywhere
            os.chmod(os.path.dirname(c), 0o555)
            self.addCleanup(os.chmod, os.path.dirname(c), 0o755)
            ak_check.write_whole(c, "in place")
            self.assertEqual(self.read(c), "in place")
            os.chmod(a, 0o440)
            self.assertRaises(PermissionError, ak_check.write_whole, a, "no")
            self.assertEqual(self.read(a), "busy")
        with mock.patch.object(ak_check.shutil, "copymode", side_effect=OSError(errno.ENOSPC, "full")):   # a write that fails is no reason to write in place
            self.assertRaises(OSError, ak_check.write_whole, b, "lost")
        self.assertEqual(self.read(b), "of another group")
        self.assertEqual([n for n in os.listdir(mod) if ".agent-check" in n], [])

    def test_a_run_that_cannot_start_leaves_no_old_report(self):
        for crate in ("gone", "c"):   # no folder; not in a checkout
            mod = self.crate()
            with mock.patch.object(ak_check, "repo_root", lambda _: None), contextlib.redirect_stderr(io.StringIO()), contextlib.suppress(SystemExit):
                self.assertEqual(ak_check.main([os.path.join(mod, crate), "--out", os.path.join(mod, "old.json")]), 2)
            self.assertEqual(self.read(mod, "old.json"), "")

    def test_the_reason_comes_before_what_does_not_fail_the_gate(self):
        """An axiom to review is no reason for a run that was stopped; `cascabel check` names the first action."""
        def during(n, copy):
            self.put_foreign(mod, copy)
        mod = self.crate()
        code, report, _ = self.check(mod, "--planted", during=during, axioms=["a"])
        self.assertEqual((code, [a["action"] for a in report["next_actions"]][:2]), (2, ["tool-error", "review-trust"]))
        mod = self.crate()
        code, doc = self.cascabel(mod, "--planted", "--write-status", during=during, axioms=["a"])
        self.assertEqual((code, doc["ok"], doc["code"], doc["data"]["report"]["gate"]["passed"]), (1, False, "tool-error", False))
        self.assertEqual(self.read(mod, "c", "status.json"), "old status")
        code, doc = self.cascabel(self.crate(), "--planted")
        self.assertEqual((code, doc["ok"]), (0, True))
        for advice in ("ignored-line", "review-trust", "lint-warning", "adopt-lock"):
            acts = [{"action": "fix-selfcheck"}, {"action": advice}]   # a step that failed earlier is still named first
            ak_check.add_blocking(acts, "tool-error", "")
            self.assertEqual([a["action"] for a in acts], ["fix-selfcheck", "tool-error", advice])


class NothingChecked(CheckRun):
    """What was asked for and did not happen is no pass."""

    def test_a_total_of_0_checks_fails(self):
        out = os.path.join(self.crate(), "out")
        for text, passed, failures in (("0 checks, 0 failed", False, ["it says that it made 0 checks, exit 0"]), ("x: 0 passed, 0 failed", False, ["it says that it made 0 checks, exit 0"]),
                                       ("3 checks, 0 failed", True, []), ("0 checks, 0 failed; 3 checks, 0 failed", True, []), ("all passed", True, []), ("", True, [])):
            with self.subTest(text):
                self.write(out, {"agent-logs/x": "", "t_check": f"#!/bin/sh\necho '{text}'\n"})
                os.chmod(os.path.join(out, "t_check"), 0o755)
                s = ak_check.step("selfcheck")
                ak_check.run_selfchecks(s, out, out, bt.Table({}, {"t_check": bt.Binary("t_check", os.path.join(out, "t.rs"), [])}, ""), ["t_check"])
                self.assertEqual((s["status"], s["results"][0]["passed"], s["results"][0]["failures"]), ("passed" if passed else "failed", passed, failures))

    def test_planted_bugs_that_were_asked_for_and_not_built_fail(self):
        for bugs, args, why in ((self.BUGS, ["--fast"], "skipped by --fast"), (None, [], "no planted.json"),
                                (self.BUGS, ["--only", "c_check"], "--only chooses no Bazel target of this folder")):
            with self.subTest(why):
                code, report, planted = self.check(self.crate(bugs), "--planted", *args, axioms=["a"])
                self.assertEqual((code, planted["status"], report["gate"]["passed"], report["gate"]["failed_steps"]), (1, "skipped", False, ["planted"]))
                self.assertEqual(report["next_actions"][0]["action"], "step-fails")   # before review-trust
                self.assertIn(why, report["next_actions"][0]["text"])
                code, report, _ = self.check(self.crate(bugs), *args)
                self.assertEqual((code, report["gate"]["passed"], report["gate"]["failed_steps"]), (0, True, []))
        code, report, _ = self.check(self.crate(files={"c/BUILD.bazel": ""}), "--planted")   # nothing to prove, but not for --only
        self.assertEqual((code, report["next_actions"][0]["text"]), (1, "--planted was asked for, but no planted bug was built: "
                                                                        "skipped: the unmutated crate must pass its verified build first"))
        for bugs, args in ((self.BUGS, ["--fast", "--only", "c"]), (None, ["--only", "c"])):   # --only is given, but is not the reason
            code, report, _ = self.check(self.crate(bugs), "--planted", *args)
            self.assertEqual(code, 1)
            self.assertIn("no planted bug was built", str(report["next_actions"]))
            self.assertNotIn("--only chooses", str(report["next_actions"]))
        code, doc = self.cascabel(self.crate(None), "--planted", axioms=["a"])
        self.assertEqual((code, doc["ok"], doc["code"]), (1, False, "step-fails"))

    def test_targets_and_no_module_to_verify_them_in(self):
        for absent in ("verify.sh", "MODULE.bazel"):
            with self.subTest(absent):
                mod = self.crate(files={absent: None})
                self.assertIsNone(vf.module_root(mod))
                code, report, _ = self.check(mod, "--write-status")
                verify = next(s for s in report["steps"] if s["name"] == "verify")
                self.assertEqual((code, verify["status"], report["gate"]["passed"], report["gate"]["failed_steps"]), (1, "error", False, ["verify"]))
                self.assertIn("its targets were not verified: c", verify["summary"])
                self.assertEqual(report["next_actions"][0]["action"], "verify-not-run")
                self.assertIn(verify["summary"], report["next_actions"][0]["text"])
                status = json.loads(self.read(mod, "c", "status.json"))
                self.assertEqual((status["verdict"], status["proved"], status["open"]),
                                 ("not_run", [], [f"(verified build not run in this report: {verify['summary']})"]))
                self.assertEqual(self.check(mod, "--only", "c")[0], 1)
                two = self.crate(files={absent: None, "c/BUILD.bazel": 'rattle_library(name = "c")\nrattle_library(name = "d")\n'})
                for args, names in (([], "c, d"), (["--only", "d"], "d")):
                    code, report, _ = self.check(two, *args)
                    self.assertEqual((code, report["steps"][3]["summary"].split("verified: ")[-1]), (1, names))
                for args, want in (([], "verify-not-run"), (["--only", "c"], "verify-not-run"), (["--only", "c_check"], "verify-not-covered")):
                    code, doc = self.cascabel(mod, *args)
                    self.assertEqual((code, doc["ok"], doc["code"]), (1, False, want), args)
                self.assertEqual(self.check(mod, "--fast")[0], 0)   # it promises no proof
                for build in ("", "# rattle_library(name = \"c\")\n", 'rattle_test(name = "t")\n', None):   # nothing to prove, as in an application
                    mod = self.crate(files={absent: None, "c/BUILD.bazel": build})
                    code, report, _ = self.check(mod)
                    self.assertEqual((code, report["steps"][3]["status"], report["gate"]["failed_steps"]), (0, "skipped", []), build)
                    self.assertEqual(self.cascabel(mod)[0], 0, build)

    def test_the_status_says_why_there_is_no_verdict(self):
        """`--fast` is the reason only in a run with --fast."""
        for args, why in ((["--fast"], "run tools/agent/check without --fast"),
                          (["--only", "c_check"], "--only chooses no Bazel target of this folder: nothing is proved")):
            mod = self.crate()
            self.assertEqual(self.check(mod, "--write-status", *args)[0], 0)
            self.assertEqual(json.loads(self.read(mod, "c", "status.json"))["open"], [f"(verified build not run in this report: {why})"])
        mod = self.crate(files={"c/BUILD.bazel": 'rattle_library(name = "other")\n'})   # the stand-in's table has a row for `c` alone
        self.check(mod, "--write-status")
        self.assertEqual(json.loads(self.read(mod, "c", "status.json"))["open"],
                         ["(verified build not run in this report: verify.sh printed no row for this crate)"])

    def test_a_source_that_changes_during_the_run(self):
        """Edited, new or gone, in a step before the planted one, which reads the sources later, or in the last step: what was
        proved is not what is there now. There is no report, and `cascabel` says why."""
        path = "dep/src/lib.rt"
        changes = {path: lambda mod: self.write(mod, {path: "other\n"}), "dep/src/new.antt": lambda mod: self.write(mod, {"dep/src/new.antt": ""}),
                   "dep/BUILD.bazel": lambda mod: os.unlink(os.path.join(mod, "dep/BUILD.bazel")),
                   "outer/x.c": lambda mod: self.write(mod, {"outer/x.c": "other\n"})}   # beside the output folder out/, not in it
        for step, args in (("build", ["--planted"]), ("build", ["--write-status"]), ("build", ["--fast", "--write-status"]), ("verify", ["--planted"]),
                           ("verify", ["--write-status"]), ("contracts", ["--planted"]), ("contracts", ["--write-status"])):
            for name, change in changes.items():
                with self.subTest(step=step, args=args, name=name):
                    mod, out, err = self.crate(files={"dep/BUILD.bazel": "", "outer/x.c": ""}), io.StringIO(), io.StringIO()
                    with self.standins(mod, **{step: lambda: change(mod)}), contextlib.redirect_stdout(out), contextlib.redirect_stderr(err):
                        code = ak_check.main([os.path.join(mod, "c"), "--out", os.path.join(mod, "old.json"), *args])
                    self.assertEqual((code, out.getvalue(), self.read(mod, "old.json"), self.read(mod, "c/status.json")), (2, "", "", "old status"))
                    self.assertIn(f"a source changed during this run, so its results count for nothing: '{name}'", err.getvalue())
        mod = self.crate()
        code, doc = self.cascabel(mod, "--write-status", build=lambda: self.write(mod, {"dep/src/lib.rt": "other\n"}))
        self.assertEqual((code, doc["ok"], doc["code"], self.read(mod, "c/status.json")), (2, False, "check-error", "old status"))
        self.assertIn("'dep/src/lib.rt'", doc["message"])

    def test_an_output_folder_that_holds_the_checkout(self):
        """The parent of the checkout, or the checkout itself: a source that changes is still seen, and a run that nobody
        disturbs still passes, also if it writes the source of a demo into its logs."""
        for out in ("..", "."):
            with self.subTest(out):
                mod = self.crate()
                top = os.path.join(mod, "top")   # the checkout, so that its parent is ours
                shutil.copytree(mod, top, ignore=shutil.ignore_patterns("top"))
                log = os.path.normpath(os.path.join(out, "agent-logs/broken-x.rt"))
                self.assertEqual(self.check(top, "--planted", "--write-status", out=out, build=lambda: self.write(top, {log: "demo\n"}))[0], 0)
                self.write(top, {"c/status.json": "old status"})
                with self.assertRaises(json.JSONDecodeError):   # no report
                    self.check(top, "--write-status", out=out, verify=lambda: self.write(top, {"dep/src/lib.rt": "other\n"}))
                self.assertIn("a source changed during this run, so its results count for nothing: 'dep/src/lib.rt'", self.stderr)
                self.assertEqual(self.read(top, "c/status.json"), "old status")

    def test_the_action_names_every_failed_proof(self):
        goal = PlantedBuild.GOAL
        two = goal.replace("\nfound 1 error\n", "\n" + goal.split("\n", 1)[1].replace("`spend`", "`refund`").replace("1 error", "2 errors"))
        with mock.patch.object(PlantedBuild, "GOAL", two):
            _, report, _ = self.check(self.crate([dict(self.BUGS[0], refused_by="other")]), "--planted")
        self.assertIn("was refused by spend, refund, not by other", report["next_actions"][0]["text"])

    def test_a_bad_name_anywhere_stops(self):
        one, two = self.BUGS
        for bugs in ([dict(one, refused_by=None), two], [one, dict(two, refused_by=None)]):
            with self.subTest(bugs=bugs):
                code, _, planted = self.check(self.crate(bugs), "--planted")
                self.assertEqual((code, planted["status"]), (2, "error"))

    def test_what_is_no_change_of_a_source(self):
        """A run that writes nothing down goes on as before, and what a run makes in its output folder is its own."""
        mod = self.crate()
        self.assertEqual(self.check(mod, build=lambda: self.write(mod, {"dep/src/lib.rt": "other\n"}))[0], 0)
        mod = self.crate()
        self.assertEqual(self.check(mod, "--planted", "--write-status", build=lambda: self.write(mod, {"out/made.rs": "", "c/README.md": ""}))[0], 0)
        mod = self.crate()   # also if the checkout is named through a link
        os.rename(mod, mod + "-real")
        os.symlink(mod + "-real", mod)
        self.addCleanup(shutil.rmtree, mod + "-real", True)
        self.addCleanup(os.unlink, mod)
        self.assertEqual(self.check(mod, "--planted", "--write-status", build=lambda: self.write(mod, {"out/made.rs": ""}))[0], 0)


@unittest.skipUnless(os.environ.get("AGENTKIT_E2E") == "1", "set AGENTKIT_E2E=1 for the end-to-end verified-build test")
class EndToEnd(unittest.TestCase):
    def test_new_crate_proves_in_a_scratch_module(self):
        mod = os.path.join(SCRATCH_ROOT, "e2e-module")
        shutil.rmtree(mod, ignore_errors=True)
        os.makedirs(mod)
        for f in os.listdir(ROOT):
            if f in (".git", "build") or f.startswith("bazel-") or f == "MODULE.bazel.lock":
                continue
            if f == "tools":
                # The verifier resolves tools/evidence/check.py to find the module root.
                # A symlink there would run Bazel in ROOT, which has no scratch e2e crate.
                for tool in os.listdir(os.path.join(ROOT, f)):
                    source = os.path.join(ROOT, f, tool)
                    dest = os.path.join(mod, f, tool)
                    if tool == "evidence":
                        shutil.copytree(source, dest, ignore=shutil.ignore_patterns("__pycache__"))
                    else:
                        os.makedirs(os.path.dirname(dest), exist_ok=True)
                        os.symlink(source, dest)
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
        with open(os.path.join(mod, "e2e", "status.json")) as status_file:
            st = json.load(status_file)
        self.assertEqual(st["verdict"], "proved")
        self.assertEqual(len(st["proved"]), 5)
        subprocess.run([hp.bazel(), "shutdown"], cwd=mod, capture_output=True)
        shutil.rmtree(mod, ignore_errors=True)


if __name__ == "__main__":
    unittest.main()
