import copy
import io
import json
from pathlib import Path
import unittest
from unittest.mock import patch

import release
import test_verify


class ReleaseTests(unittest.TestCase):
    def test_complete_graph_and_declaration_must_agree(self):
        xml = test_verify.rules()
        data = test_verify.graph()
        data["ruleClasses"] = [{"id": 1, "name": "_library"}]
        for target in data["targets"]:
            target["ruleClassId"] = 1
        result = release.inventory("//a:a", xml, data)
        self.assertEqual(len(result["proof_targets"]), 2)
        self.assertEqual(result["exceptions"], {})
        for action in data["actions"]:
            if action["mnemonic"] == "RattleTheorem":
                action["arguments"] += ["--axiom", "changed"]
        with self.assertRaisesRegex(ValueError, "disagree"):
            release.inventory("//a:a", xml, data)
        data["targets"] = []
        data["actions"] = []
        with self.assertRaisesRegex(ValueError, "incomplete"):
            release.inventory("//a:a", xml, data)

    def test_missing_binary_artifact_is_unavailable(self):
        with patch.object(release.check, "output", return_value="bazel-out/bin/example"):
            with self.assertRaisesRegex(ValueError, "assumptions"):
                release.foreign_verdict("bazel", "", "//a:a")

    def test_baseline_is_bound_to_requested_target_and_detects_drift(self):
        path = Path(__file__).with_name("baselines") / "tls_verdict.json"
        original = json.loads(path.read_text())
        argv = ["release.py", original["target"], "--baseline", str(path)]
        with patch.object(release.sys, "argv", argv), \
                patch.object(release, "collect") as collect, \
                patch.object(release.sys, "stderr", new_callable=io.StringIO), \
                patch.object(release.sys, "stdout", new_callable=io.StringIO):
            collect.return_value = original
            self.assertEqual(release.main(), 0)
            for field in ["exceptions", "foreign_verdict", "proof_targets", "native_rules"]:
                changed = copy.deepcopy(original)
                changed[field].clear()
                collect.return_value = changed
                self.assertEqual(release.main(), 1)
            argv[1] = "//other:other"
            collect.reset_mock()
            self.assertEqual(release.main(), 2)
            collect.assert_not_called()
