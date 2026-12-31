import copy
import io
import json
import os
from pathlib import Path
import tempfile
import unittest
from unittest.mock import patch

import application
import check
import production
import release


class ApplicationTests(unittest.TestCase):
    def test_missing_behavior_or_changed_declaration_blocks_release(self):
        baseline = json.loads(application.REVIEW.read_text())
        application.compare(baseline, baseline)
        for change in ["removed route", "new policy", "different listener", "missing probe", "new axiom"]:
            with self.subTest(change=change):
                candidate = copy.deepcopy(baseline)
                if change == "removed route":
                    candidate["manifest"].pop()
                elif change == "new policy":
                    candidate["manifest"][1] = candidate["manifest"][1].replace("public", "item.view")
                elif change == "different listener":
                    candidate["manifest"][0] = "listener inline"
                elif change == "missing probe":
                    candidate["checks"].remove("restart")
                else:
                    candidate["build"]["exceptions"][application.TARGET] = {"--axiom": ["new"]}
                with self.assertRaises(ValueError):
                    application.compare(baseline, candidate)

    def test_omitting_the_same_check_from_both_cannot_pass(self):
        baseline = json.loads(application.REVIEW.read_text())
        baseline["checks"].pop()
        with self.assertRaises(ValueError):
            application.compare(baseline, baseline)

    def test_dirty_checkout_cannot_issue_a_report(self):
        with patch.object(application.check, "output", return_value=" M changed"):
            with self.assertRaises(ValueError):
                application.revision()


class ProgramTests(unittest.TestCase):
    """Both callers must use the collected path even when bazel-bin has an older program."""

    def configured(self, tool, target, graph, manifest):
        scratch = Path(os.environ.get("CASCABEL_SCRATCH") or Path.home() / ".cache/cascabel")
        scratch.mkdir(parents=True, exist_ok=True)
        base = Path(self.enterContext(tempfile.TemporaryDirectory(dir=scratch))).resolve()
        self.enterContext(patch.dict(os.environ, CASCABEL_SCRATCH=str(base), TMPDIR=str(base)))
        self.enterContext(patch.object(tool, "ROOT", base / "checkout"))
        suffix = target[2:].replace(":", "/")
        binary = tool.ROOT / "bazel-out/fastbuild/bin" / suffix
        stale = tool.ROOT / "bazel-bin" / suffix
        for path, contents in ((binary, "built"), (stale, "stale")):
            path.parent.mkdir(parents=True)
            path.write_text(contents)
            path.chmod(0o700)
        self.enterContext(patch.object(application, "revision", return_value="clean"))
        self.collect = self.enterContext(patch.object(release, "collect_executable", return_value=(graph, binary)))
        self.manifest = self.enterContext(patch.object(tool.subprocess, "check_output", return_value=manifest))
        self.stdout = self.enterContext(patch("sys.stdout", new_callable=io.StringIO))
        return binary

    def check_program(self, target, binary, digest_field):
        self.collect.assert_called_once_with(target)
        self.manifest.assert_called_once()
        self.assertEqual(self.manifest.call_args.args[0], [binary, "--manifest"])
        self.assertEqual(json.loads(self.stdout.getvalue())[digest_field], application.digest(binary))

    def test_application_runs_the_reported_executable(self):
        reviewed = json.loads(application.REVIEW.read_text())
        manifest = "\n".join(reviewed["manifest"])
        binary = self.configured(application, application.TARGET, reviewed["build"], manifest)
        with patch.object(application, "exercise", return_value=application.CHECKS) as exercise:
            self.assertEqual(application.main(), 0)
        self.check_program(application.TARGET, binary, "executable_sha256")
        exercise.assert_called_once_with(binary)

    def test_production_runs_the_reported_executable(self):
        reviewed = json.loads((production.APP / "expected.json").read_text())
        manifest = "\n".join(reviewed["manifest"]).replace("<evidence-port>", str(production.DEFAULT_PORT))
        binary = self.configured(production, production.WEB, reviewed["web"], manifest)
        sqlite = production.ROOT / "vendor/sqlite3.c"
        sqlite.parent.mkdir()
        sqlite.touch()

        def build_fixture(command, **kwargs):
            (command[-1] / "sqlite_fixture").touch()

        with patch("sys.argv", ["production.py"]), patch.object(production, "SQLITE", production.ROOT), \
                patch.dict(os.environ, LIBSQLITE3=str(sqlite)), patch.object(release, "collect"), \
                patch.object(production, "inventory", return_value=reviewed), \
                patch.object(production.subprocess, "run", side_effect=build_fixture), \
                patch.object(production, "exercise", return_value=list(production.CHECKS[:-1])) as exercise:
            self.assertEqual(production.main(), 0)
        self.check_program(production.WEB, binary, "web_sha256")
        exercise.assert_called_once()
        self.assertEqual(exercise.call_args.args[1], binary)


class ExecutableTests(unittest.TestCase):
    def setUp(self):
        self.root = Path(self.enterContext(tempfile.TemporaryDirectory())).resolve()
        self.build = self.enterContext(patch.object(check, "build"))
        self.query = self.enterContext(patch.object(check, "output"))
        self.inventory = self.enterContext(patch.object(release, "inventory"))
        self.enterContext(patch.object(check, "locks_for", return_value={}))

    def collect(self, target, outputs, files, kind="_binary"):
        self.build.return_value = "bazel", "override", "pin", outputs
        self.query.side_effect = ["xml", "{}", "\n".join(files), str(self.root)]
        self.inventory.return_value = {"target": target, "proof_targets": {target: {"kind": kind}}}
        return release.collect_executable(target)

    def test_only_the_reported_configuration_can_run(self):
        for target in (application.TARGET, production.WEB):
            suffix = target[2:].replace(":", "/")
            path = "bazel-out/k8-fastbuild-ST-1234/bin/" + suffix
            stale = path.replace("fastbuild", "opt")
            for file in (path, stale):
                (self.root / file).parent.mkdir(parents=True)
                (self.root / file).touch()
            # No bazel-bin symlink, as in the repository's .bazelrc.
            binary = self.root / path
            graph, selected = self.collect(target, [binary], [path])
            self.assertEqual((graph["target"], graph["rattle"], selected), (target, "pin", binary))
            for outputs, files in (([binary], [stale]), ([], [path]), ([binary, binary], [path]),
                                   ([binary], []), ([binary], [path, path])):
                with self.subTest(target=target, outputs=outputs, files=files), self.assertRaises(ValueError):
                    self.collect(target, outputs, files)
            with self.assertRaisesRegex(ValueError, "single application executable"):
                self.collect(target, [binary], [path], kind="_library")
            binary.unlink()
            with self.assertRaisesRegex(ValueError, "missing application executable"):
                self.collect(target, [binary], [path])

    def test_file_must_belong_to_the_requested_application(self):
        for path in ("bazel-out/fastbuild/bin/examples/other/evidence",
                     "bazel-out/../bin/examples/evidence/evidence"):
            other = self.root / path
            other.parent.mkdir(parents=True)
            other.touch()
            with self.subTest(path=path), self.assertRaisesRegex(ValueError, "single application executable"):
                self.collect(application.TARGET, [other.resolve()], [path])

    def test_use_resolved_file_even_if_an_alias_moves(self):
        path = "bazel-out/fastbuild/bin/examples/evidence/evidence"
        (self.root / "bazel-out").symlink_to(self.root / "outputs")
        (self.root / "outputs").mkdir()
        binary = self.root / path
        binary.parent.mkdir(parents=True)
        binary.touch()
        actual = binary.resolve()
        _, selected = self.collect(application.TARGET, [actual], [path])
        (self.root / "bazel-out").unlink()
        self.assertEqual(selected, actual)
        self.assertTrue(selected.is_file())
