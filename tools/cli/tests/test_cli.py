"""Tests of tools/cli (`cascabel`).

    python3 -m unittest discover -s tools/cli/tests -v                     # unit + end-to-end (~1 min warm)
    CASCABEL_CLI_VERIFY=1 python3 -m unittest discover -s tools/cli/tests  # + verified builds (Bazel)

The end-to-end tests scaffold into a scratch Bazel module of symlinks to this checkout under
CASCABEL_CLI_SCRATCH (default CASCABEL_SCRATCH/cli/tests, CASCABEL_SCRATCH defaulting to
~/.cache/cascabel), never in the repository tree and never under /tmp; builds go to
CASCABEL_CLI_TEST_OUT (default CASCABEL_SCRATCH/cli/out-tests). The compiler is RATTLE, else
RATTLE_CHECKOUT/build/rattle (default ~/src/rattle/rattle); Bazel is BAZEL, else from PATH.
Ports: CASCABEL_CLI_PORTS (default 4810-4812). They need the Rattle compiler and skip without it.
"""

from __future__ import annotations

import json
import os
import shutil
import signal
import socket
import subprocess
import sys
import time
import unittest
import urllib.request

HERE = os.path.dirname(os.path.abspath(__file__))
CLI = os.path.dirname(HERE)
ROOT = os.path.dirname(os.path.dirname(CLI))
EXE = os.path.join(CLI, "cascabel")
sys.path.insert(0, CLI)
sys.path.insert(0, os.path.join(ROOT, "tools", "agent"))

from agentkit import buildtable as bt  # noqa: E402
from agentkit import check as ak_check  # noqa: E402
from agentkit import hostpaths as hp  # noqa: E402
from agentkit import rattlebuild as rb  # noqa: E402
from agentkit import schema as js  # noqa: E402
from cascabelcli import commands as cli_cmds  # noqa: E402
from cascabelcli import context as cx  # noqa: E402
from cascabelcli import dev as dv  # noqa: E402
from cascabelcli import manifest as mf  # noqa: E402

SCRATCH = os.path.abspath(os.environ.get("CASCABEL_CLI_SCRATCH") or hp.scratch("cli", "tests"))
OUT = os.path.abspath(os.environ.get("CASCABEL_CLI_TEST_OUT") or hp.scratch("cli", "out-tests"))
CHECKOUT = hp.checkout()
LIBRARY = hp.library(CHECKOUT)
HAVE_COMPILER = os.access(rb.compiler(CHECKOUT), os.X_OK)
PORTS = [int(p) for p in (os.environ.get("CASCABEL_CLI_PORTS") or "4810-4812").split("-")]
PORT_DEV, PORT_KILL = PORTS[0], PORTS[0] + 1
SCHEMA = json.load(open(os.path.join(CLI, "cli.schema.json"), encoding="utf-8"))
FAKE = os.path.join(HERE, "fixtures", "fake_migrate_app.py")

for p in (SCRATCH, OUT):
    assert not hp.under_tmp(p), f"scratch {p} must not be under /tmp"


def run(*args, cwd=None, env=None, timeout=900):
    e = dict(os.environ, CASCABEL_AGENT_OUT=OUT)
    e.pop("PORT", None)
    e.update(env or {})
    r = subprocess.run([sys.executable, EXE, *args], cwd=cwd or ROOT, env=e, capture_output=True, text=True, timeout=timeout)
    return r


def run_json(test, *args, **kw):
    r = run(*args, "--json", **kw)
    try:
        # dev prints JSON Lines (events) and ends with the envelope; every other command one object.
        doc = json.loads(r.stdout.strip().splitlines()[-1] if args[0] == "dev" and r.stdout.strip() else r.stdout)
    except ValueError:
        test.fail(f"not one JSON object on stdout (exit {r.returncode}):\n{r.stdout[-2000:]}\n{r.stderr[-2000:]}")
    test.assertEqual(js.errors(doc, SCHEMA), [], doc)
    test.assertEqual(doc["exit"], r.returncode)
    test.assertEqual(doc["ok"], r.returncode == 0)
    if doc["ok"]:
        test.assertIsNone(doc["code"])
        d = SCHEMA["$defs"].get("data_" + doc["command"])
        if d:
            test.assertEqual(js.errors(doc["data"], d, SCHEMA), [], doc["data"])
    else:
        test.assertTrue(doc["code"] and doc["next"] and "\n" not in doc["next"], doc)
    return doc


def make_module(name: str) -> str:
    """A scratch Bazel module: a folder of symlinks to this checkout's top-level entries."""
    mod = os.path.join(SCRATCH, name)
    shutil.rmtree(mod, ignore_errors=True)
    os.makedirs(mod)
    for f in os.listdir(ROOT):
        if f in (".git", "build") or f.startswith("bazel-") or f == "MODULE.bazel.lock":
            continue
        os.symlink(os.path.join(ROOT, f), os.path.join(mod, f))
    return mod


def write(path, text):
    os.makedirs(os.path.dirname(path), exist_ok=True)
    with open(path, "w", encoding="utf-8") as fh:
        fh.write(text)


def alive(pid: int) -> bool:
    try:
        os.kill(pid, 0)
    except ProcessLookupError:
        return False
    try:   # a zombie is dead for our purposes
        return open(f"/proc/{pid}/stat").read().split(")")[-1].split()[0] != "Z"
    except OSError:
        return False


def get(port, path="/login"):
    with urllib.request.urlopen(f"http://127.0.0.1:{port}{path}", timeout=5) as r:
        return r.status, r.read().decode()


# ============================================================================ manifest

class ManifestFormat(unittest.TestCase):
    def test_every_crates_txt_reads_as_tools_agent_reads_it(self):
        """The manifest is a strict superset: every existing crates.txt (and the scaffolds'
        once rendered) gives the same crates, binaries, self-check args and expectations."""
        files = mf.library_manifests(ROOT)
        self.assertGreaterEqual(len(files), 12)
        for d in files:
            m = mf.read(d, ROOT, LIBRARY)
            cs, bs = bt.read_crates_txt(d, ROOT, LIBRARY)
            self.assertEqual([(c.name, c.root, c.deps) for c in cs], [(e.name, e.root, e.deps) for e in m.crates], d)
            self.assertEqual([(b.name, os.path.normpath(b.root), b.deps, b.args, b.expect) for b in bs],
                             [(e.name, e.root, e.deps, m.selfcheck.get(e.name), m.expect.get(e.name, [])) for e in m.binaries], d)

    def test_extensions(self):
        d = os.path.join(SCRATCH, "manifest-ext")
        shutil.rmtree(d, ignore_errors=True)
        write(os.path.join(d, "src", "main.rs"), "fn main() {}\n")
        write(os.path.join(d, "crates.txt"), "bin app $app/src/main.rs core std\n#! run app --flag\n#! port 4810\n"
              "#! dev-env A=1\n#! dev-env K=random-hex:4\n#! dev-env P=hex:ab c\n#! watch ../shared extra.txt\n#! migrate app\n#! future thing\n")
        m = mf.read(d, ROOT, LIBRARY)
        self.assertEqual(m.binaries[0].root, os.path.join(d, "src", "main.rs"))
        self.assertTrue(m.uses_app_paths)
        self.assertEqual((m.run, m.port, m.migrate), (["app", "--flag"], 4810, "app"))
        self.assertEqual(m.dev_env, [("A", "1"), ("K", "random-hex:4"), ("P", "hex:ab c")])
        self.assertEqual(m.watch, [os.path.normpath(os.path.join(d, "..", "shared")), os.path.join(d, "extra.txt")])
        self.assertEqual(len(m.warnings), 1)
        self.assertIn("unknown directive `#! future`", m.warnings[0])
        old = dict(os.environ)
        try:
            os.environ["A"] = "from-env"
            env, used = dv.dev_env(m)
        finally:
            os.environ.clear()
            os.environ.update(old)
        self.assertEqual(env["A"], "from-env")              # the caller's environment wins
        self.assertEqual(len(env["K"]), 8)
        self.assertEqual(env["P"], b"ab c".hex())
        self.assertEqual(used, ["K", "P"])

    def test_errors_carry_codes(self):
        d = os.path.join(SCRATCH, "manifest-bad")
        cases = [("bin app\n", "manifest-syntax"), ("#! port 99999\nbin app a/src/main.rs core\n", "manifest-syntax"),
                 ("bin app x/main.rs core\nbin app y/main.rs core\n", "duplicate-name"),
                 ("bin app x/main.rs core\n#! run other\n", "manifest-syntax"),
                 ("#! dev-env 1BAD=x\n", "manifest-syntax")]
        for text, code in cases:
            shutil.rmtree(d, ignore_errors=True)
            write(os.path.join(d, "crates.txt"), text)
            with self.assertRaises(mf.ManifestError, msg=text) as e:
                mf.read(d, ROOT, LIBRARY)
            self.assertEqual(e.exception.code, code, text)


class Resolution(unittest.TestCase):
    def setUp(self):
        self.d = os.path.join(ROOT, "build", "cli-test-resolve")   # inside the checkout (git-ignored build/)
        shutil.rmtree(self.d, ignore_errors=True)
        write(os.path.join(self.d, "src", "main.rs"), "fn main() {}\n")
        write(os.path.join(self.d, "lib", "src", "lib.rt"), "\n")
        self.rel = os.path.relpath(self.d, ROOT)

    def tearDown(self):
        shutil.rmtree(self.d, ignore_errors=True)

    def manifest(self, text):
        write(os.path.join(self.d, "crates.txt"), text.replace("DIR", self.rel))

    def test_order_is_resolved_from_build_sh_and_library_crates_txt(self):
        # cascabel_mail_queue is declared only in mail/crates.txt (not yet in build.sh), and the
        # folder's own crate is listed after the binary that uses it.
        self.manifest("bin app DIR/src/main.rs core std mine cascabel_mail_queue\ncrate mine DIR/lib/src/lib.rt core std cascabel_json\n")
        r = mf.resolve(self.d, ROOT, LIBRARY)
        order = r.order
        for a, b in [("std", "cascabel_json"), ("cascabel_json", "mine"), ("cascabel_jobs", "cascabel_jobs_worker"),
                     ("cascabel_observe", "cascabel_mailer"), ("cascabel_mailer", "cascabel_mail_queue")]:
            self.assertLess(order.index(a), order.index(b), (a, b, order))
        self.assertEqual(r.origins["cascabel_mail_queue"], "mail/crates.txt")
        self.assertEqual(r.origins["cascabel_core"], "build.sh")
        self.assertEqual((r.own_crates, r.own_binaries), (["mine"], ["app"]))
        names = list(r.table.crates)
        self.assertLess(names.index("mine"), names.index("cascabel_mail_queue") + 999)
        for n in order:     # the table agentkit builds from is topological too
            for dep in r.table.crates[n].deps:
                self.assertLess(names.index(dep), names.index(n))

    def test_unknown_crate_names_the_line_and_suggests(self):
        self.manifest("# comment\nbin app DIR/src/main.rs core std cascabel_jsn\n")
        with self.assertRaises(mf.ManifestError) as e:
            mf.resolve(self.d, ROOT, LIBRARY)
        x = e.exception
        self.assertEqual(x.code, "unknown-crate")
        self.assertEqual((x.details["crate"], x.details["needed_by"], x.details["line"]), ("cascabel_jsn", "app", 2))
        self.assertIn("cascabel_json", x.details["suggestions"])
        self.assertIn("crates.txt:2", x.message)
        self.assertIn("did you mean `cascabel_json`", x.next)

    def test_unknown_transitive_crate_names_the_crate_that_needs_it(self):
        self.manifest("bin app DIR/src/main.rs core std mine\ncrate mine DIR/lib/src/lib.rt core std no_such_lib\n")
        with self.assertRaises(mf.ManifestError) as e:
            mf.resolve(self.d, ROOT, LIBRARY)
        self.assertEqual((e.exception.code, e.exception.details["needed_by"], e.exception.details["line"]), ("unknown-crate", "mine", 2))

    def test_cycle_and_missing_source(self):
        write(os.path.join(self.d, "other", "src", "lib.rt"), "\n")
        self.manifest("crate mine DIR/lib/src/lib.rt core std other\ncrate other DIR/other/src/lib.rt core std mine\n")
        with self.assertRaises(mf.ManifestError) as e:
            mf.resolve(self.d, ROOT, LIBRARY)
        self.assertEqual(e.exception.code, "crate-cycle")
        self.manifest("bin app DIR/src/nope.rs core std\n")
        with self.assertRaises(mf.ManifestError) as e:
            mf.resolve(self.d, ROOT, LIBRARY)
        self.assertEqual(e.exception.code, "missing-source")

    def test_runnable(self):
        self.manifest("bin app DIR/src/main.rs core std\nbin app_check DIR/src/main.rs core std\n")
        self.assertEqual(mf.runnable(mf.resolve(self.d, ROOT, LIBRARY)), ("app", []))
        self.manifest("bin one DIR/src/main.rs core std\nbin two DIR/src/main.rs core std\n")
        with self.assertRaises(mf.ManifestError) as e:
            mf.runnable(mf.resolve(self.d, ROOT, LIBRARY))
        self.assertEqual(e.exception.code, "ambiguous-binary")


# ============================================================================ the command line

class CommandLine(unittest.TestCase):
    def test_help_and_doctor_json(self):
        doc = run_json(self, "help")
        self.assertEqual([c["command"] for c in doc["data"]["commands"]],
                         ["new", "build", "dev", "test", "verify", "check", "migrate", "status", "doctor", "help"])
        doc = run_json(self, "help", "dev")
        self.assertIn("--max-cycles", doc["data"]["usage"])
        doc = run_json(self, "doctor")
        names = {c["name"] for c in doc["data"]["checks"]}
        self.assertTrue({"compiler", "bazel", "bazelrc-user", "node", "chromium", "memory", "out-dir"} <= names)
        for c in doc["data"]["checks"]:
            if c["status"] != "ok":
                self.assertTrue(c["fix"], c)

    def test_doctor_names_a_missing_compiler(self):
        """On a made-up host that lacks nothing doctor requires, then lacks only the compiler.
        The checkout, compiler and Bazel are stand-ins, so what this machine has plays no part."""
        host = os.path.join(SCRATCH, "doctor-host")
        shutil.rmtree(host, ignore_errors=True)
        self.addCleanup(shutil.rmtree, host, ignore_errors=True)
        root, rattle = os.path.join(host, "cascabel"), os.path.join(host, "rattle-src", "rattle")
        compiler, bazel = os.path.join(rattle, "build", "rattle"), os.path.join(host, "bazel")
        write(os.path.join(root, "build.sh"), "")
        os.makedirs(os.path.join(rattle, "library"))
        write(compiler, "#!/bin/sh\nexit 0\n")
        write(bazel, "#!/bin/sh\necho 'bazel 9.3.1'\n")
        os.chmod(compiler, 0o755)
        os.chmod(bazel, 0o755)
        # An empty RATTLE or RATTLE_LIBRARY counts as unset.
        env = {"RATTLE_CHECKOUT": rattle, "RATTLE": "", "RATTLE_LIBRARY": "", "BAZEL": bazel}

        def doctor(**more):
            doc = run_json(self, "doctor", "--root", root, env={**env, **more})
            return doc, next(c for c in doc["data"]["checks"] if c["name"] == "compiler")

        doc, check = doctor()
        self.assertEqual((doc["exit"], check["status"], check["detail"]), (0, "ok", compiler))
        self.assertEqual([c for c, can in doc["data"]["can_run"].items() if not can], [])

        def assert_named(doc, check):
            self.assertEqual((doc["code"], doc["exit"], doc["message"]), ("doctor-missing", 1, "missing: compiler"))
            self.assertEqual(check["status"], "missing")
            self.assertIn("set RATTLE to the compiler", check["fix"])
            self.assertEqual(doc["next"], check["fix"])
            for command in ("build", "dev", "test", "check", "migrate"):
                self.assertFalse(doc["data"]["can_run"][command], command)

        # RATTLE names no file. verify runs the checkout's own compiler, which is there.
        absent = os.path.join(host, "no-such-rattle")
        doc, check = doctor(RATTLE=absent)
        assert_named(doc, check)
        self.assertIn(absent, check["detail"])
        self.assertTrue(doc["data"]["can_run"]["verify"])

        # RATTLE is unset and the checkout was never given a compiler.
        os.remove(compiler)
        doc, check = doctor()
        assert_named(doc, check)
        self.assertIn(os.path.join(rattle, "build"), check["detail"])

    def test_usage_errors_are_json(self):
        doc = run_json(self, "build", "--no-such-flag")
        self.assertEqual((doc["code"], doc["exit"]), ("usage", 2))
        doc = run_json(self, "migrate", "plan", "extra", "args")
        self.assertEqual(doc["code"], "usage")
        doc = run_json(self, "frobnicate")
        self.assertEqual(doc["code"], "usage")

    def test_tmp_output_is_refused(self):
        doc = run_json(self, "build", "examples/hello", "--out", "/tmp/cascabel-out")
        self.assertEqual((doc["code"], doc["exit"]), ("out-in-tmp", 2))
        doc = run_json(self, "build", "examples/hello", env={"CASCABEL_AGENT_OUT": "/tmp/x"})
        self.assertEqual(doc["code"], "out-in-tmp")
        doc = run_json(self, "build", "examples/hello", "--out", os.path.join(CHECKOUT, "build", "x"))
        self.assertEqual(doc["code"], "out-in-rattle-checkout")
        self.assertFalse(os.path.exists("/tmp/cascabel-out"))

    def test_no_manifest_from_a_plain_folder(self):
        doc = run_json(self, "build", cwd=os.path.join(ROOT, "docs"))
        self.assertEqual((doc["code"], doc["exit"]), ("no-manifest", 2))

    def test_new_refuses_bad_names_and_existing_folders(self):
        doc = run_json(self, "new", "app", "Bad-Name")
        self.assertEqual(doc["code"], "bad-name")
        doc = run_json(self, "new", "crate", "docs_x", "--dir", "docs")
        self.assertEqual(doc["code"], "exists")

    def test_status_reads_every_crate(self):
        doc = run_json(self, "status")
        dirs = {r["dir"] for r in doc["data"]["crates"]}
        self.assertTrue({"mail", "jobs", "core"} <= dirs, dirs)
        doc = run_json(self, "status", os.path.join(ROOT, "mail"))
        self.assertEqual(doc["data"]["manifests"][0]["own_crates"], ["cascabel_mail", "cascabel_mailer", "cascabel_mail_queue"])


class HostPaths(unittest.TestCase):
    """No machine path in the code: defaults are under the home folder or on PATH, every
    variable overrides its default, and scratch is never under /tmp."""

    KEYS = ("RATTLE_CHECKOUT", "RATTLE_LIBRARY", "CASCABEL_SCRATCH", "BAZEL", "NODE", "PATH")

    def setUp(self):
        self.saved = {k: os.environ.get(k) for k in self.KEYS}

    def tearDown(self):
        for k, v in self.saved.items():
            if v is None:
                os.environ.pop(k, None)
            else:
                os.environ[k] = v

    def test_defaults_and_overrides(self):
        for k in ("RATTLE_CHECKOUT", "RATTLE_LIBRARY", "CASCABEL_SCRATCH", "BAZEL", "NODE"):
            os.environ.pop(k, None)
        home = os.path.expanduser("~")
        self.assertEqual(hp.checkout(), os.path.join(home, "src", "rattle", "rattle"))
        self.assertEqual(cx.checkout(), hp.checkout())
        self.assertEqual(hp.library(), os.path.join(home, "src", "rattle", "rattle", "library"))
        self.assertEqual(hp.scratch("cli"), os.path.join(home, ".cache", "cascabel", "cli"))
        os.environ["RATTLE_CHECKOUT"] = os.path.join(SCRATCH, "rc")
        self.assertEqual((hp.checkout(), cx.checkout(), cx.library()),
                         (os.path.join(SCRATCH, "rc"), os.path.join(SCRATCH, "rc"), os.path.join(SCRATCH, "rc", "library")))
        os.environ["RATTLE_LIBRARY"] = os.path.join(SCRATCH, "lib")
        self.assertEqual(cx.library(), os.path.join(SCRATCH, "lib"))
        os.environ["CASCABEL_SCRATCH"] = os.path.join(SCRATCH, "s")
        self.assertEqual(hp.scratch("x"), os.path.join(SCRATCH, "s", "x"))
        os.environ["BAZEL"] = "/opt/elsewhere/bazel"
        self.assertEqual(hp.bazel(), "/opt/elsewhere/bazel")
        os.environ.pop("BAZEL")
        os.environ["PATH"] = os.path.join(SCRATCH, "empty-path")
        self.assertIsNone(hp.tool("NODE", "node"))
        self.assertEqual(hp.bazel(), "bazel")

    def test_tmp_is_refused(self):
        for p in ("/tmp", "/tmp/x", "/tmp/../tmp/y"):
            self.assertTrue(hp.under_tmp(p), p)
        self.assertFalse(hp.under_tmp(os.path.join(SCRATCH, "tmp")))
        os.environ["CASCABEL_SCRATCH"] = "/tmp/cascabel-scratch"
        with self.assertRaises(SystemExit):
            hp.scratch("cli")

    def test_no_machine_path_in_the_tools(self):
        """The Python of tools/agent and tools/cli names no machine-specific folder."""
        bad = ["/" + "data/", "/" + "home/", "/" + "Users/"]
        found = []
        for top in (os.path.join(ROOT, "tools", "agent"), CLI):
            for cur, subdirs, files in os.walk(top):
                subdirs[:] = [s for s in subdirs if s not in ("__pycache__", "fixtures", "samples")]
                for f in files:
                    if f.endswith(".py") or f in ("cascabel", "check", "status", "new", "build"):
                        p = os.path.join(cur, f)
                        with open(p, encoding="utf-8", errors="replace") as source:
                            text = source.read()
                        found += [f"{os.path.relpath(p, ROOT)}: {b}" for b in bad if b in text]
        self.assertEqual(found, [])


class NoMonkeyPatch(unittest.TestCase):
    """`cascabelcli` passes `table=` and `root=` directly to `agentkit` instead of mutating module globals."""

    def test_context_has_no_table_for_monkey_patch(self):
        self.assertFalse(hasattr(cx, "table_for"))

    def test_run_build_and_run_check_pass_explicit_args_without_mutating_globals(self):
        d = os.path.join(SCRATCH, "no-monkey-app")
        write(os.path.join(d, "src", "main.rs"), "fn main() {}\n")
        write(os.path.join(d, "crates.txt"), "bin nm $app/src/main.rs core std\n")
        res = mf.resolve(d, ROOT, LIBRARY)
        saved_merged = bt.merged
        saved_repo_root = ak_check.repo_root
        saved_rb_build = rb.build
        saved_ak_check = ak_check.check
        calls = []
        try:
            def fake_rb_build(root, directory, out, checkout, only=None, table=None):
                self.assertIs(bt.merged, saved_merged)
                self.assertIs(ak_check.repo_root, saved_repo_root)
                calls.append(("build", root, directory, table))
                return {"status": "passed", "commands": [], "diagnostics": [], "binaries": ["nm"],
                        "crates": [], "own_crates": [], "own_binaries": ["nm"], "table": table}

            def fake_ak_check(directory, fast=False, only=None, planted=False, strict_lint=False,
                              write_status=False, root=None, table=None):
                self.assertIs(bt.merged, saved_merged)
                self.assertIs(ak_check.repo_root, saved_repo_root)
                calls.append(("check", root, directory, table, fast))
                return {"schema": "cascabel-agent-check/1", "target": directory, "root": root,
                        "commit": None, "started": "2026-01-01T00:00:00Z", "mode": "fast", "only": [],
                        "out": OUT, "steps": [], "proof": [], "diagnostics": [], "changed_contracts": [],
                        "lint": {"warn": 0, "info": 0}, "next_actions": [], "seconds": 0.0,
                        "gate": {"passed": True, "failed_steps": [], "proved_only_if_verify_ran": True, "meaning": "ok"}}

            rb.build = fake_rb_build
            ak_check.check = fake_ak_check
            data, err, _ = cli_cmds.run_build(ROOT, d, OUT, res)
            self.assertIsNone(err)
            self.assertEqual(data["binaries"][0]["name"], "nm")

            ns = type("Args", (), {"dir": d, "root": ROOT, "out": OUT, "only": [], "wait": 0,
                                   "planted": False, "strict_lint": False, "write_status": False,
                                   "bazel_shutdown": False})()
            old_setup = cli_cmds.setup
            old_require = cx.require_compiler
            cli_cmds.setup = lambda a, need_compiler=True: (ROOT, d, OUT, res)
            cx.require_compiler = lambda: "/bin/true"
            try:
                env, _ = cli_cmds.run_check(ns, fast=True)
            finally:
                cli_cmds.setup = old_setup
                cx.require_compiler = old_require
            self.assertTrue(env["ok"])
            self.assertEqual(calls[0], ("build", ROOT, d, res.table))
            self.assertEqual(calls[1], ("check", ROOT, d, res.table, True))
        finally:
            rb.build = saved_rb_build
            ak_check.check = saved_ak_check
            shutil.rmtree(d, ignore_errors=True)


# ============================================================================ migrate (convention, fake app)

class Migrate(unittest.TestCase):
    def setUp(self):
        self.d = os.path.join(SCRATCH, "migrate-app")
        shutil.rmtree(self.d, ignore_errors=True)
        write(os.path.join(self.d, "src", "main.rs"), "fn main() {}\n")
        write(os.path.join(self.d, "crates.txt"), "bin fakeapp $app/src/main.rs core std\n#! migrate fakeapp\n#! dev-env FAKE_FROM_MANIFEST=1\n")
        self.db = os.path.join(self.d, "app.db.json")
        write(self.db, json.dumps({"version": 1}))

    def m(self, *args, env=None):
        return run_json(self, "migrate", *args, "--bin", FAKE, "--db", self.db, cwd=self.d, env=env)

    def test_status_plan_apply(self):
        doc = self.m("status")
        self.assertTrue(doc["ok"], doc)
        self.assertEqual(doc["data"]["wired_to"], "convention")
        self.assertEqual(doc["message"], "2 pending step(s)")
        self.assertEqual(doc["next"], "cascabel migrate plan")
        self.assertEqual(doc["data"]["env_keys"], ["FAKE_FROM_MANIFEST"])
        doc = self.m("plan")
        self.assertEqual(doc["message"], "2 step(s), 1 destructive")
        self.assertIn("--allow-destructive", doc["next"])
        # apply refuses the destructive step and changes nothing
        doc = self.m("apply")
        self.assertEqual((doc["ok"], doc["code"], doc["exit"]), (False, "migrate-refused", 1))
        self.assertEqual(json.load(open(self.db))["version"], 1)
        doc = self.m("apply", "--allow-destructive")
        self.assertTrue(doc["ok"], doc)
        self.assertEqual(doc["data"]["result"]["applied"], ["2-add-note-color", "3-drop-note-legacy"])
        self.assertEqual(json.load(open(self.db))["version"], 3)
        self.assertEqual(json.load(open(self.db + ".bak"))["version"], 1)
        doc = self.m("status")
        self.assertEqual((doc["message"], doc["next"]), ("up to date", None))

    def test_dir_argument_and_cwd_elsewhere(self):
        doc = run_json(self, "migrate", self.d, "status", "--bin", FAKE, "--db", self.db, cwd=ROOT)
        self.assertTrue(doc["ok"], doc)

    def test_broken_apps(self):
        for mode, code in (("garbage", "migrate-bad-output"), ("unsupported", "migrate-unsupported"), ("fail", "migrate-failed")):
            doc = self.m("plan", env={"FAKE_MODE": mode})
            self.assertEqual(doc["code"], code, (mode, doc))
        doc = run_json(self, "migrate", "plan", "--bin", FAKE, "--timeout", "2", cwd=self.d, env={"FAKE_MODE": "hang"})
        self.assertEqual(doc["code"], "migrate-timeout")

    def test_an_app_must_declare_the_contract(self):
        write(os.path.join(self.d, "crates.txt"), "bin fakeapp $app/src/main.rs core std\n")
        doc = run_json(self, "migrate", "status", cwd=self.d)
        self.assertEqual((doc["code"], doc["exit"]), ("migrate-not-declared", 2))
        doc = run_json(self, "migrate", "rollback", cwd=self.d)
        self.assertEqual(doc["code"], "usage")


# ============================================================================ end to end (real compiler)

@unittest.skipUnless(HAVE_COMPILER, "no Rattle compiler")
class EndToEndApp(unittest.TestCase):
    """`new app` in a scratch module, then build, test, dev (edit -> rebuild -> restart; a
    build error keeps the old process; Ctrl-C leaves nothing behind; SIGKILL of dev takes the
    app with it), and migrate built from the manifest."""

    @classmethod
    def setUpClass(cls):
        cls.mod = make_module("e2e-app")
        doc = run_json(unittest.TestCase(), "new", "app", "shop", "--root", cls.mod, "--dir", "shop", "--port", str(PORT_DEV))
        assert doc["ok"], doc
        cls.app = os.path.join(cls.mod, "shop")

    @classmethod
    def tearDownClass(cls):
        shutil.rmtree(cls.mod, ignore_errors=True)

    def test_1_new_writes_a_manifest_for_dev(self):
        m = mf.read(self.app, self.mod, LIBRARY)
        self.assertEqual((m.run, m.port), (["shop"], PORT_DEV))
        self.assertEqual([k for k, _ in m.dev_env], ["DANGEROUSLY_INSECURE_COOKIES", "SESSION_KEY", "DEMO_PASSWORD"])
        cs, bs = bt.read_crates_txt(self.app, self.mod, LIBRARY)      # tools/agent still reads it
        self.assertEqual([b.name for b in bs], ["shop"])

    def test_2_build_and_test(self):
        doc = run_json(self, "build", cwd=os.path.join(self.app, "src"))         # from inside the app
        self.assertTrue(doc["ok"], doc)
        self.assertEqual([b["name"] for b in doc["data"]["binaries"]], ["shop"])
        self.assertTrue(os.access(os.path.join(OUT, "shop"), os.X_OK))
        self.assertIn("cascabel_scope", doc["data"]["order"])
        doc = run_json(self, "test", self.app, cwd=ROOT)                         # from elsewhere
        self.assertTrue(doc["ok"], doc)
        rep = doc["data"]["report"]
        self.assertEqual(js.errors(rep, json.load(open(os.path.join(ROOT, "tools", "agent", "report.schema.json")))), [])
        sc = next(s for s in rep["steps"] if s["name"] == "selfcheck")
        self.assertEqual(sc["status"], "passed")
        self.assertGreater(sc["results"][0]["checks"], 5)
        self.assertEqual(rep["mode"], "fast")
        doc = run_json(self, "test", self.app, "--only", "sho")                  # a prefix is not a name
        self.assertEqual(doc["code"], "unknown-target")

    def test_3_a_compile_error_is_located(self):
        src = os.path.join(self.app, "src", "main.rs")
        with open(src) as fh:
            text = fh.read()
        try:
            write(src, text + "\nfn broken() -> u64 { \"text\" }\n")
            doc = run_json(self, "build", self.app)
            self.assertEqual((doc["code"], doc["exit"]), ("build-failed", 1))
            self.assertIn("shop/src/main.rs:", doc["message"])
            self.assertTrue(doc["next"].startswith("fix shop/src/main.rs:"), doc["next"])
            doc = run_json(self, "test", self.app)
            self.assertEqual((doc["code"], doc["exit"]), ("fix-compile-error", 1))
        finally:
            write(src, text)

    def dev(self, port, *extra):
        e = dict(os.environ, CASCABEL_AGENT_OUT=OUT)
        e.pop("PORT", None)
        p = subprocess.Popen([sys.executable, EXE, "dev", self.app, "--json", "--port", str(port), "--interval", "0.1",
                              "--debounce", "0.2", *extra], env=e, stdout=subprocess.PIPE, stderr=subprocess.PIPE, text=True)
        return p

    def next_event(self, p, want, timeout=120):
        deadline = time.time() + timeout
        while time.time() < deadline:
            line = p.stdout.readline()
            if not line:
                self.fail(f"dev ended while waiting for {want}: {p.stderr.read()[-2000:]}")
            ev = json.loads(line)
            if ev.get("schema") == "cascabel-cli-dev/1":
                self.assertEqual(js.errors(ev, SCHEMA["$defs"]["dev_event"], SCHEMA), [], ev)
                if ev["event"] in want:
                    return ev
            else:
                self.fail(f"envelope before {want}: {ev}")
        self.fail(f"no {want} event in {timeout} s")

    def test_4_dev_rebuilds_restarts_and_cleans_up(self):
        src = os.path.join(self.app, "src", "main.rs")
        with open(src) as fh:
            text = fh.read()
        p = self.dev(PORT_DEV)
        pids = []
        try:
            ev = self.next_event(p, {"started"})
            self.assertTrue(ev["ready"], ev)
            pids.append(ev["pid"])
            status, body = get(PORT_DEV)
            self.assertEqual(status, 200)
            self.assertIn("Sign in", body)
            self.assertNotIn("Welcome back", body)
            state = json.load(open(os.path.join(OUT, "dev", "shop.state.json")))
            self.assertEqual((state["child_pid"], state["status"]), (ev["pid"], "running"))
            # An edit: rebuilt, the old process stopped, the new one serves the new text.
            write(src, text.replace('el(Tag::H1, Attrs::new(), vec![text("Sign in")])', 'el(Tag::H1, Attrs::new(), vec![text("Welcome back")])'))
            ev = self.next_event(p, {"restarted", "build-failed"})
            self.assertEqual(ev["event"], "restarted", ev)
            self.assertEqual(ev["changed"], ["shop/src/main.rs"])
            self.assertEqual(ev["previous_pid"], pids[0])
            self.assertFalse(alive(pids[0]), "the old app process is still alive")
            pids.append(ev["pid"])
            self.assertIn("Welcome back", get(PORT_DEV)[1])
            # A build error: the running process is kept and still serves.
            write(src, text.replace("fn main() {", "fn main() { let x: u64 = \"no\";", 1))
            ev = self.next_event(p, {"restarted", "build-failed"})
            self.assertEqual(ev["event"], "build-failed", ev)
            self.assertTrue(ev["running"])
            self.assertEqual(ev["pid"], pids[1])
            self.assertIn("shop/src/main.rs", ev["message"])
            self.assertTrue(alive(pids[1]))
            self.assertIn("Welcome back", get(PORT_DEV)[1])
            # Fixed again: restarts.
            write(src, text)
            ev = self.next_event(p, {"restarted", "build-failed"})
            self.assertEqual(ev["event"], "restarted", ev)
            pids.append(ev["pid"])
            self.assertIn("Sign in", get(PORT_DEV)[1])
            # Ctrl-C: the envelope says nothing is left, and nothing is.
            p.send_signal(signal.SIGINT)
            out, err = p.communicate(timeout=30)
            final = json.loads(out.strip().splitlines()[-1])
            self.assertEqual(js.errors(final, SCHEMA), [])
            self.assertEqual(js.errors(final["data"], SCHEMA["$defs"]["data_dev"], SCHEMA), [])
            self.assertTrue(final["ok"], final)
            self.assertEqual(p.returncode, 0)
            self.assertEqual(final["data"]["pids"], pids)
            self.assertEqual(final["data"]["leftover"], [])
            self.assertEqual(final["data"]["stats"]["restarts"], 2)
            self.assertEqual(final["data"]["stats"]["build_failures"], 1)
            for pid in pids:
                self.assertFalse(alive(pid), pid)
            with self.assertRaises(OSError):
                socket.create_connection(("127.0.0.1", PORT_DEV), timeout=1)
            self.assertEqual([f for f in os.listdir(os.path.join(OUT, "dev")) if f.startswith(f"shop.{p.pid}.")], [],
                             "the binary copies are removed")
        finally:
            write(src, text)
            if p.poll() is None:
                p.kill()
                p.wait()
            for pid in pids:
                if alive(pid):
                    os.kill(pid, signal.SIGKILL)

    def test_5_dev_refuses_a_taken_port_and_sigterm_stops_it(self):
        s = socket.socket()
        s.setsockopt(socket.SOL_SOCKET, socket.SO_REUSEADDR, 1)
        s.bind(("127.0.0.1", PORT_KILL))
        s.listen(1)
        try:
            doc = run_json(self, "dev", self.app, "--port", str(PORT_KILL), timeout=120)
            self.assertEqual((doc["code"], doc["exit"]), ("port-in-use", 2))
        finally:
            s.close()
        p = self.dev(PORT_KILL)
        ev = self.next_event(p, {"started"})
        p.send_signal(signal.SIGTERM)
        out, _ = p.communicate(timeout=30)
        final = json.loads(out.strip().splitlines()[-1])
        self.assertEqual((final["ok"], final["data"]["leftover"], final["data"]["stats"]["reason"]), (True, [], "SIGTERM"))
        self.assertFalse(alive(ev["pid"]))

    def test_6_sigkill_of_dev_takes_the_app_with_it(self):
        p = self.dev(PORT_KILL)
        ev = self.next_event(p, {"started"})
        p.kill()
        p.wait()
        deadline = time.time() + 10
        while alive(ev["pid"]) and time.time() < deadline:
            time.sleep(0.1)
        try:
            self.assertFalse(alive(ev["pid"]), "the app outlived a SIGKILLed dev (PDEATHSIG)")
        finally:
            if alive(ev["pid"]):
                os.kill(ev["pid"], signal.SIGKILL)

    def test_7_dev_max_cycles(self):
        doc = run_json(self, "dev", self.app, "--port", str(PORT_KILL), "--max-cycles", "1", timeout=120)
        self.assertTrue(doc["ok"], doc)
        self.assertEqual((doc["data"]["stats"]["starts"], doc["data"]["stats"]["reason"], doc["data"]["leftover"]), (1, "max-cycles", []))

    def test_8_migrate_builds_the_declared_binary(self):
        """A real Rattle binary implementing the convention (status only), built from the manifest."""
        d = os.path.join(self.mod, "migr")
        write(os.path.join(d, "src", "main.rs"), MIGRATE_APP)
        write(os.path.join(d, "crates.txt"), "bin migr migr/src/main.rs core std\n#! migrate migr\n")
        try:
            doc = run_json(self, "migrate", d, "status")
            self.assertTrue(doc["ok"], doc)
            self.assertEqual(doc["data"]["result"]["action"], "status")
            self.assertEqual(doc["message"], "up to date")
            self.assertEqual(doc["data"]["build"]["binaries"][0]["name"], "migr")
        finally:
            shutil.rmtree(d, ignore_errors=True)


MIGRATE_APP = r'''fn main() {
    let args: Vec<String> = std::env::args().collect();
    let mut action = "";
    for a in args.iter() {
        if a == "--migrate-status" { action = "status"; }
        if a == "--migrate-plan" { action = "plan"; }
        if a == "--migrate-apply" { action = "apply"; }
    }
    if action == "" {
        eprintln!("migr: no --migrate-* flag");
        std::process::exit(64);
    }
    println!("{{\"schema\":\"cascabel-migrate/1\",\"action\":\"{}\",\"database\":null,\"pending\":false,\"steps\":[],\"destructive\":false}}", action);
}
'''


@unittest.skipUnless(HAVE_COMPILER, "no Rattle compiler")
class EndToEndOutside(unittest.TestCase):
    def test_an_app_outside_the_checkout_uses_app_paths(self):
        d = os.path.join(SCRATCH, "outside-app")
        shutil.rmtree(d, ignore_errors=True)
        write(os.path.join(d, "src", "main.rs"), 'fn main() { println!("outside self-check: 1 checks, 0 failed"); }\n')
        write(os.path.join(d, "crates.txt"), "bin outside $app/src/main.rs core std cascabel_mail_queue cascabel_mail\n#! selfcheck outside\n")
        try:
            doc = run_json(self, "build", cwd=d)
            self.assertTrue(doc["ok"], doc)
            self.assertIn("cascabel_jobs_worker", doc["data"]["stepped"])
            doc = run_json(self, "test", cwd=d)
            self.assertTrue(doc["ok"], doc)
        finally:
            shutil.rmtree(d, ignore_errors=True)


@unittest.skipUnless(HAVE_COMPILER, "no Rattle compiler")
class EndToEndCrate(unittest.TestCase):
    """`new crate`, `test` (its demo is refused), and with CASCABEL_CLI_VERIFY=1 `verify`:
    proved as generated, a planted bug fails it, and `check` is the full gate."""

    @classmethod
    def setUpClass(cls):
        cls.mod = make_module("e2e-crate")
        doc = run_json(unittest.TestCase(), "new", "crate", "gauge", "--root", cls.mod)
        assert doc["ok"], doc
        cls.dir = os.path.join(cls.mod, "gauge")

    @classmethod
    def tearDownClass(cls):
        if os.environ.get("CASCABEL_CLI_VERIFY") == "1":
            try:
                subprocess.run([hp.bazel(), "shutdown"], cwd=cls.mod, capture_output=True)
            except OSError:
                pass
        shutil.rmtree(cls.mod, ignore_errors=True)

    def test_1_test(self):
        doc = run_json(self, "test", self.dir)
        self.assertTrue(doc["ok"], doc)
        broken = next(s for s in doc["data"]["report"]["steps"] if s["name"] == "broken")
        self.assertEqual(broken["counts"]["refused"], 1)

    def test_2_verify_guards_names(self):
        doc = run_json(self, "verify", self.dir, "--only", "cascabel_gau")
        self.assertEqual((doc["code"], doc["exit"]), ("unknown-target", 2))
        doc = run_json(self, "verify", self.dir, "--only", "gauge_check")       # a binary, not a Bazel target
        self.assertEqual(doc["code"], "unknown-target")
        doc = run_json(self, "verify", os.path.join(ROOT, "docs"))
        self.assertIn(doc["code"], ("no-manifest", "nothing-to-verify"))

    @unittest.skipUnless(os.environ.get("CASCABEL_CLI_VERIFY") == "1", "set CASCABEL_CLI_VERIFY=1 for verified builds")
    def test_3_verify_proved_then_refused(self):
        doc = run_json(self, "verify", self.dir, "--wait", "600", timeout=3600)
        self.assertTrue(doc["ok"], doc)
        self.assertEqual([(t["target"], t["verdict"]) for t in doc["data"]["targets"]], [("//gauge:cascabel_gauge", "proved")])
        self.assertEqual(sorted(doc["data"]["proof"][0]["proved"]), sorted(["Error::code", "Level", "Level::new", "Level::get", "clamp"]))
        src = os.path.join(self.dir, "src", "lib.rt")
        with open(src) as fh:
            text = fh.read()
        try:
            write(src, text.replace("if value > MAX_LEVEL {", "if value > MAX_LEVEL + 1 {"))
            doc = run_json(self, "verify", self.dir, "--wait", "600", timeout=3600)
            self.assertEqual((doc["ok"], doc["code"], doc["exit"]), (False, "verify-failed", 1))
            self.assertEqual(doc["data"]["targets"][0]["verdict"], "failed")
            self.assertIn("impl-Level-new", doc["next"])
            # check --only with a binary name keeps no Bazel target: not a pass.
            write(src, text)
            doc = run_json(self, "check", self.dir, "--only", "gauge_check", "--wait", "600", timeout=3600)
            self.assertEqual(doc["code"], "verify-not-covered")
            doc = run_json(self, "check", self.dir, "--wait", "600", timeout=3600)
            self.assertTrue(doc["ok"], doc)
            self.assertEqual(doc["data"]["report"]["proof"][0]["verdict"], "proved")
        finally:
            write(src, text)


def tearDownModule():
    for name in ("manifest-ext", "manifest-bad", "migrate-app", "outside-app"):
        shutil.rmtree(os.path.join(SCRATCH, name), ignore_errors=True)


if __name__ == "__main__":
    unittest.main()
