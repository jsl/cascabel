import copy
import json
import unittest
from unittest.mock import patch

import application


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
