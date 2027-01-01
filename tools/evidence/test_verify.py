import hashlib
import json
import os
from pathlib import Path
import shutil
import subprocess
import tempfile
import unittest
from unittest.mock import patch

import check
import metadata
import release


def rules():
    return "<query>" + "".join(
        f'<rule name="//a:a{suffix}" class="_library">'
        '<boolean name="proved" value="true"/><boolean name="proves_on_build" value="true"/>'
        '<label name="with_tests" value="//a:a.tests"/></rule>'
        for suffix in ("", ".tests")) + "</query>"


def graph():
    targets = [{"id": 1, "label": "//a:a"}, {"id": 2, "label": "//a:a.tests"}]
    return {"targets": targets, "actions": [
        {"targetId": t["id"], "mnemonic": step,
         "arguments": ["rattle", step[6:].lower(), "--crate-name", "a"]
                      + (["--tests"] if t["label"].endswith(".tests") else [])}
        for t in targets for step in sorted(check.STEPS)]}


class BuildTests(unittest.TestCase):
    def setUp(self):
        root = Path(self.enterContext(tempfile.TemporaryDirectory()))
        self.enterContext(patch.object(check, "ROOT", root))
        self.pin = "a" * 40
        (root / "MODULE.bazel").write_text(f'    commit = "{self.pin}",\n')
        checkout = root / "rattle"
        (checkout / "build").mkdir(parents=True)
        self.compiler = checkout / "build/rattle"
        self.compiler.touch(mode=0o700)
        self.version = f"rattle {check.RATTLE_VERSION} (commit {self.pin}, target x86_64-linux)\n".encode()
        self.enterContext(patch.object(check, "RATTLE_SHA256", hashlib.sha256(b"").hexdigest()))
        self.enterContext(patch.dict(os.environ, RATTLE_CHECKOUT=str(checkout)))
        self.checkout = checkout.resolve()
        self.git = {("rev-parse", "HEAD"): self.pin,
                    ("rev-parse", "--show-prefix"): "rattle/",
                    ("status", "--porcelain"): ""}

        self.module = root / "external/rattle+"
        self.module.parent.mkdir()
        self.module.symlink_to(self.checkout)
        self.base = str(root.resolve())
        self.switch = None
        self.during_query = lambda: None
        self.files = ["bazel-out/k8/bin/a/a"]
        self.enterContext(patch.dict(os.environ, BAZEL="bazel"))

        def output(command, operation, option, *args, cwd=None):
            if command == "bazel":
                self.assertEqual(option, f"--override_module=rattle={self.checkout}")
                if operation == "info" and args == ("output_base",):
                    return self.base
                self.during_query()
                if operation == self.switch:
                    self.module.unlink()
                    self.module.symlink_to(root)
                if operation == "info":
                    self.assertEqual(args, ("execution_root",))
                    return str(root.resolve() / "exec")
                return {"query": rules(), "aquery": json.dumps(graph()), "cquery": "\n".join(self.files)}[operation]
            self.assertEqual((command, cwd), ("git", self.checkout))
            if operation == "status":
                self.assertEqual(args, ("--untracked-files=normal",))
            return self.git[operation, option]

        self.enterContext(patch.object(check, "output", side_effect=output))

    def test_wrong_compiler_bytes_stop_before_version_or_bazel(self):
        self.compiler.write_bytes(b"unexpected compiler")
        with patch.object(check.subprocess, "run") as run:
            with self.assertRaisesRegex(ValueError, "SHA-256"):
                check.build("//a:a")
            run.assert_not_called()

    def test_release_compiler_must_be_executable(self):
        self.compiler.chmod(0o600)
        with self.assertRaisesRegex(ValueError, "non-executable"):
            check.check_release_compiler(self.compiler, self.pin)

    def test_matching_bytes_still_require_the_exact_version(self):
        for version in (self.version.replace(check.RATTLE_VERSION.encode(), b"0.0.0"),
                        self.version.replace(self.pin.encode(), b"b" * 40),
                        self.version.replace(b"linux", b"other"), self.version + b"extra\n"):
            with self.subTest(version=version), \
                    patch.object(check.subprocess, "check_output", return_value=version) as report:
                with self.assertRaisesRegex(ValueError, "--version"):
                    check.check_release_compiler(self.compiler, self.pin)
                report.assert_called_once_with([self.compiler, "--version"])

    def test_check_needs_bazel_to_name_the_target(self):
        directory = check.ROOT / "bazel-out/k8-fastbuild/bin"
        directory.mkdir(parents=True)
        (check.ROOT / "bazel-bin").symlink_to(directory)
        built = "Target //a:a up-to-date:\n  bazel-bin/a/a\nTarget //b:b up-to-date:\n  bazel-bin/b/b\n"
        for said, accepted in [(built, True),
                               ("INFO: Build completed successfully\n", False),
                               ("Target //a:a up-to-date (nothing to build)\n", False),
                               ("INFO: Target //a:a up-to-date:\n", False),
                               ("Target //a:ab up-to-date:\n", False)]:
            done = subprocess.CompletedProcess([], 0, "", said)
            with self.subTest(said=said), \
                    patch.object(check.subprocess, "check_output", return_value=self.version), \
                    patch.object(check.subprocess, "run", return_value=done) as run:
                if accepted:
                    override = f"--override_module=rattle={self.checkout}"
                    self.assertEqual(check.build("//a:a")[1:], (self.pin, [(directory / "a/a").resolve()]))
                    args = run.call_args.args[0]
                    self.assertIn("--build", args)
                    self.assertEqual([a for a in args if a.startswith("--override_module=rattle=")], [override])
                else:
                    with self.assertRaisesRegex(ValueError, "without building"):
                        check.build("//a:a")

    def test_build_requires_the_module_under_an_absolute_output_base(self):
        done = subprocess.CompletedProcess([], 0, "", "Target //a:a up-to-date:\n")
        with patch.object(check.subprocess, "check_output", return_value=self.version), \
                patch.object(check.subprocess, "run", return_value=done):
            self.module.unlink()
            with self.assertRaises(FileNotFoundError):
                check.build("//a:a")
            self.module.mkdir()
            with self.assertRaisesRegex(ValueError, "different Rattle module"):
                check.build("//a:a")
            self.base = "."
            with self.assertRaisesRegex(ValueError, "absolute Bazel output base"):
                check.build("//a:a")

    def test_checkout_must_stay_clean_and_pinned_through_build_and_queries(self):
        done = subprocess.CompletedProcess([], 0, "", "Target //a:a up-to-date:\n")
        queries = [("query", "//a:a"), ("aquery", "//a:a"), ("cquery", "//a:a"), ("info", "execution_root")]
        with patch.object(check.subprocess, "check_output", return_value=self.version), \
                patch.object(check.subprocess, "run", return_value=done) as build:
            for command, argument in queries:
                with self.subTest("module switched", command=command):
                    self.switch = None
                    self.module.unlink()
                    self.module.symlink_to(self.checkout)
                    query, _, _ = check.build("//a:a")
                    self.switch = command
                    with self.assertRaisesRegex(ValueError, "different Rattle module"):
                        query(command, argument)
            self.switch = None
            self.module.unlink()
            self.module.symlink_to(self.checkout)
            for change in [{("status", "--porcelain"): "?? extra.rt"},
                           {("rev-parse", "HEAD"): "b" * 40}]:
                with self.subTest(change=change, phase="build"), patch.dict(self.git):
                    def changed_during_build(*args, **kwargs):
                        self.git.update(change)
                        return done
                    build.side_effect = changed_during_build
                    with self.assertRaisesRegex(ValueError, "clean checkout"):
                        check.build("//a:a")
                with self.subTest(change=change, phase="query"), patch.dict(self.git):
                    build.side_effect = None
                    for command, argument in queries:
                        self.during_query = lambda: None
                        with patch.dict(self.git):
                            query, _, _ = check.build("//a:a")
                            for earlier in queries:
                                query(*earlier)
                            self.during_query = lambda: self.git.update(change)
                            with self.assertRaisesRegex(ValueError, "clean checkout"):
                                query(command, argument)
            with self.subTest("pin and checkout moved together"), patch.dict(self.git):
                def moved(*args, **kwargs):
                    self.git["rev-parse", "HEAD"] = "b" * 40
                    (check.ROOT / "MODULE.bazel").write_text(f'    commit = "{"b" * 40}",\n')
                    return done
                build.side_effect = moved
                with self.assertRaisesRegex(ValueError, "checkout changed"):
                    check.build("//a:a")

    def test_execution_root_uses_the_build_module_for_both_executable_kinds(self):
        binary = Path(self.base) / "exec" / self.files[0]
        binary.parent.mkdir(parents=True)
        binary.write_bytes(b"\x7fELF\xff\n\r\0\0\0\t")
        for kind, collect in [("_binary", release.collect_executable), ("_conditional_binary", release.collect)]:
            if kind == "_conditional_binary":
                self.files.append(self.files[0] + ".verdict.axioms")
                (Path(self.base) / "exec" / self.files[1]).write_bytes(
                    b"executable: 11 bytes, hash 9e77aed218f7e03a02aabf458c61fb4d\n"
                    + release.verdict.HEADING + b"\naxiom ffi::read, of the symbol `read`\n\n")
            lines = "".join(f"  {self.base}/exec/{file}\n" for file in self.files)
            done = subprocess.CompletedProcess([], 0, "", f"Target //a:a up-to-date:\n{lines}")
            inventory = {"proof_targets": {"//a:a": {"kind": kind}}}
            with self.subTest(kind=kind), \
                    patch.object(check.subprocess, "check_output", return_value=self.version), \
                    patch.object(check.subprocess, "run", return_value=done), \
                    patch.object(release, "inventory", return_value=inventory):
                self.switch = None
                self.module.unlink()
                self.module.symlink_to(self.checkout)
                result = collect("//a:a")
                if kind == "_binary":
                    self.assertEqual(result[1], binary)
                else:
                    self.assertEqual(result["foreign_verdict"]["symbols"], ["ffi::read"])
                self.switch = "info"
                with self.assertRaisesRegex(ValueError, "different Rattle module"):
                    collect("//a:a")

    def test_a_wrapper_cannot_switch_modules_after_a_successful_build(self):
        done = subprocess.CompletedProcess([], 0, "", "Target //a:a up-to-date:\n")
        for collect, command in [(check.collect, "aquery"), (release.collect, "query"),
                                 (release.collect, "aquery"), (release.collect_executable, "cquery")]:
            self.switch = command
            self.module.unlink()
            self.module.symlink_to(self.checkout)
            with self.subTest(collect=collect, command=command), \
                    patch.object(check.subprocess, "check_output", return_value=self.version), \
                    patch.object(check.subprocess, "run", return_value=done), \
                    patch.object(release, "inventory", return_value={"proof_targets": {"//a:a": {"kind": "_binary"}}}):
                with self.assertRaisesRegex(ValueError, "different Rattle module"):
                    collect("//a:a")

    def test_check_rejects_target_output_from_a_failed_build(self):
        done = subprocess.CompletedProcess([], 1, "", "Target //a:a up-to-date:\n  bazel-bin/a/a\n")
        with patch.object(check.subprocess, "check_output", return_value=self.version), \
                patch.object(check.subprocess, "run", return_value=done):
            with self.assertRaises(subprocess.CalledProcessError):
                check.build("//a:a")

    def test_check_rejects_wrong_revision_dirty_or_nested_checkout_before_build(self):
        done = subprocess.CompletedProcess([], 0, "", "Target //a:a up-to-date:\n")
        for command, value in [(("rev-parse", "HEAD"), "b" * 40),
                               (("status", "--porcelain"), " M rattle/library/file"),
                               (("rev-parse", "--show-prefix"), "rattle/build/rattle/")]:
            with self.subTest(command=command), patch.dict(self.git, {command: value}), \
                    patch.object(check.subprocess, "check_output", return_value=self.version) as version, \
                    patch.object(check.subprocess, "run", return_value=done) as run:
                with self.assertRaisesRegex(ValueError, r"MODULE\.bazel pin"):
                    check.build("//a:a")
                version.assert_not_called()
                run.assert_not_called()


class VerifyTests(unittest.TestCase):
    def setUp(self):
        scratch = Path(os.environ.get("CASCABEL_SCRATCH") or Path.home() / ".cache/cascabel")
        scratch.mkdir(parents=True, exist_ok=True)
        self.root = Path(self.enterContext(tempfile.TemporaryDirectory(dir=scratch))).resolve()
        for name in ("verify.sh", "tools/evidence/check.py", "tools/evidence/metadata.py"):
            (self.root / name).parent.mkdir(parents=True, exist_ok=True)
            shutil.copy2(check.ROOT / name, self.root / name)
        self.repo = self.root / "upstream"
        self.checkout = self.repo / "rattle"
        (self.checkout / "build").mkdir(parents=True)
        (self.checkout / "build/rattle").touch(mode=0o700)
        self.git("init", "-q")
        (self.repo / ".gitignore").write_text("rattle/build/\n")
        self.git("add", ".gitignore")
        self.git("-c", "user.name=Test", "-c", "user.email=test@example.org",
                 "commit", "--no-gpg-sign", "-qm", "fixture")
        self.revision = self.git("rev-parse", "HEAD")
        self.wrong = self.revision[:-1] + ("0" if self.revision[-1] != "0" else "1")
        self.module = self.root / "MODULE.bazel"
        self.module.write_text(f'    commit = "{self.revision}",\n')

    def git(self, *args):
        return subprocess.check_output(["git", "-C", self.repo, *args], text=True).strip()

    def run_report(self, fault="", xml=None, actions=None, checkout="", selected=None, expect_bazel=True):
        with tempfile.TemporaryDirectory(dir=self.root) as directory:
            logs = Path(directory)
            (logs / "external").mkdir()
            (logs / "external/rattle+").symlink_to(selected or self.checkout)
            stub = logs / "bazel"
            stub.write_text("""#!/bin/sh
echo "$1" >> "$LOGS/calls"
printf '%s\\n' "$@" > "$LOGS/$1.args"
case "$FAULT:$1" in
switch-build:build|switch-aquery:aquery|build-only:build) ln -sfn "$LOGS" "$LOGS/external/rattle+";;
build-only:aquery) ln -sfn "$RATTLE_CHECKOUT" "$LOGS/external/rattle+";;
dirty:aquery) touch "$LOGS/external/rattle+/extra";;
esac
case "$1" in
info) [ "$2" = output_base ] || exit 6; echo "$LOGS";;
query) echo "$RULES";;
aquery) echo "$ACTIONS";;
build) for last; do :; done
    [ "$FAULT" = nothing-built ] || echo "Target $last up-to-date:"
    exit 0;;
*) exit 3;;
esac
if [ "$1" = "$FAULT" ]; then exit 7; fi
""")
            stub.chmod(0o700)
            env = dict(os.environ, BAZEL=str(stub), RULES=xml or rules(), LOGS=directory,
                       VERIFY_STRICT="1", FAULT=fault, RATTLE_CHECKOUT=str(checkout),
                       ACTIONS=json.dumps(graph() if actions is None else actions))
            result = subprocess.run(["./verify.sh"], cwd=self.root, env=env, text=True, capture_output=True)
            self.assertEqual((logs / "calls").exists(), expect_bazel, result.stderr)
            if result.returncode == 0:
                for command in ("query", "build", "aquery"):
                    args = (logs / f"{command}.args").read_text().splitlines()
                    overrides = [s for s in args if s.startswith("--override_module=")]
                    self.assertEqual(overrides, [f"--override_module=rattle={checkout}"] if checkout else [])
            return result.returncode, result.stdout

    def test_override_requires_clean_checkout_at_full_pin_before_query(self):
        def reject():
            self.assertEqual(self.run_report(checkout=self.checkout, expect_bazel=False), (2, ""))

        text = self.module.read_text()
        self.module.write_text(text.replace(self.revision, self.wrong))
        reject()
        self.module.write_text(text)
        self.assertEqual(self.run_report(checkout=self.checkout)[0], 0)
        self.git("config", "status.showUntrackedFiles", "no")
        (self.repo / "extra").touch()
        reject()
        self.git("add", "extra")
        reject()
        (self.repo / ".git/index").write_bytes(b"broken index")
        reject()

    def test_implicit_module_must_be_the_clean_pinned_directory(self):
        text = self.module.read_text()
        for invalid in ("", text + text, text.replace(self.revision, self.wrong)):
            self.module.write_text(invalid)
            self.assertEqual(self.run_report(), (2, ""))
        self.module.write_text(text)
        nested = self.checkout / "build/another"
        (nested / "build").mkdir(parents=True)
        (nested / "build/rattle").touch(mode=0o700)
        self.assertEqual(self.run_report(selected=nested), (2, ""))
        (self.repo / "extra").touch()
        self.assertEqual(self.run_report(), (2, ""))

    def test_different_build_or_aquery_checkout_never_labels_a_table(self):
        for phase in ("info", "switch-build", "switch-aquery", "build-only"):
            with self.subTest(phase=phase):
                self.assertEqual(self.run_report(phase, checkout=self.checkout), (2, ""))

    def test_checkout_must_stay_clean_until_the_table_is_printed(self):
        for checkout in ("", self.checkout):
            with self.subTest(checkout=checkout):
                result = self.run_report("dirty", checkout=checkout)
                (self.checkout / "extra").unlink()
                self.assertEqual(result, (2, ""))

    def test_partial_output_before_nonzero_exit_never_counts(self):
        for phase in ["query", "aquery"]:
            with self.subTest(phase=phase):
                self.assertEqual(self.run_report(phase), (2, ""))

    def test_a_build_that_builds_nothing_never_counts(self):
        # As Bazel does with --nobuild or a tag filter in a bazelrc: exit 0, no target.
        self.assertEqual(self.run_report("nothing-built"), (2, ""))

    def test_empty_or_malformed_discovery_and_missing_opt_out_metadata(self):
        for xml in ["<query/>", "<query>", rules().replace('name="proved"', 'name="other"')]:
            self.assertEqual(self.run_report(xml=xml), (2, ""))

    def test_incomplete_or_malformed_actions_are_unavailable(self):
        data = graph()
        data["actions"] = [a for a in data["actions"] if a["mnemonic"] != "RattleTheorem"]
        for actions in [{}, data]:
            self.assertEqual(self.run_report(actions=actions), (2, ""))

    def test_opt_out_and_disabled_default_proofs_cannot_pass(self):
        for flag in ["proved", "proves_on_build"]:
            xml = rules().replace(f'name="{flag}" value="true"', f'name="{flag}" value="false"')
            self.assertEqual(self.run_report(xml=xml)[0], 1)

    def test_silently_truncated_theorem_arguments_are_unavailable(self):
        xml = rules().replace("</rule>", '<list name="unproved"><string value="store"/></list></rule>')
        self.assertEqual(self.run_report(xml=xml), (2, ""))

    def test_no_exceptions_is_a_real_success(self):
        for checkout in ("", self.checkout):
            with self.subTest(checkout=checkout):
                status, report = self.run_report(checkout=checkout)
                self.assertEqual(status, 0)
                self.assertIn(f"Rattle pinned at {self.revision[:12]} (local: {self.checkout})", report)
                self.assertIn("Only the release evidence checks verify the compiler bytes.", report)
                self.assertIn("| proved | none | none |", report)

    def test_binary_and_tests_need_a_plain_theorem(self):
        for key in [1, 2]:
            data = graph()
            data["actions"].append({"targetId": 1, "mnemonic": "RattleVerdict",
                                    "arguments": ["rattle", "verdict", "--crate-name", "a"]})
            for action in data["actions"]:
                if action["targetId"] == key and action["mnemonic"] == "RattleTheorem":
                    action["arguments"].append("--then-typing")
            with self.subTest(key=key), patch.object(metadata, "bazel", return_value=json.dumps(data)), \
                    self.assertRaisesRegex(ValueError, "RattleTheorem"):
                metadata.direct("//a:a", "_binary", "//a:a", "//a:a.tests", {"//a:a": {}, "//a:a.tests": {}})

    def test_binary_requires_verdict_and_includes_foreign_assumptions(self):
        data = graph()
        with patch.object(metadata, "bazel", return_value=json.dumps(data)):
            with self.assertRaisesRegex(ValueError, "RattleVerdict"):
                metadata.direct("//a:a", "_binary", "//a:a", "//a:a.tests", {"//a:a": {}, "//a:a.tests": {}})
        data["actions"].append({"targetId": 1, "mnemonic": "RattleVerdict",
                                "arguments": ["rattle", "verdict", "--crate-name", "a", "--axiom", "ffi"]})
        self.assertEqual(metadata.proof_actions(data)[2], {"//a:a": {"--axiom": {"ffi"}}})
