import copy
import json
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
