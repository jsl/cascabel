import io
import json
import subprocess
import unittest
from unittest.mock import patch

import check


def library_graph():
    targets = [
        {"id": 1, "label": "//app:app", "ruleClassId": 1},
        {"id": 2, "label": "//dep:dep", "ruleClassId": 1},
        {"id": 3, "label": "//dep:dep.tests", "ruleClassId": 1},
    ]
    actions = []
    for item in targets:
        for step in check.STEPS:
            if item["id"] == 3 and step == "RattleTyping":
                continue
            crate = item["label"].split(":")[1].split(".")[0]
            args = ["rattle", step[6:].lower(), "--crate-name", crate]
            if item["label"].endswith(".tests"):
                args.append("--tests")
            actions.append({"targetId": item["id"], "mnemonic": step, "arguments": args})
    return {"ruleClasses": [{"id": 1, "name": "_library"}],
            "targets": targets, "actions": actions}


class EvidenceTests(unittest.TestCase):
    def test_release_compiler_matches_the_money_proof_workflow(self):
        workflow = check.ROOT / ".github/workflows/money-proof-and-checks.yml"
        lines = [line.strip() for line in workflow.read_text().splitlines()]
        for name, value in (("RATTLE_VERSION", check.RATTLE_VERSION), ("RATTLE_SHA256", check.RATTLE_SHA256)):
            self.assertEqual([line for line in lines if line.startswith(name + ":")], [f"{name}: {value}"])

    def test_dependency_exclusions_and_test_axioms_are_visible_at_root(self):
        graph = library_graph()
        for action in graph["actions"]:
            if action["mnemonic"] == "RattleTheorem" and action["targetId"] == 2:
                action["arguments"] += ["--unproved-module", "store"]
        graph["actions"].append({"targetId": 3, "mnemonic": "RattleTheorem",
                                 "arguments": ["rattle", "theorem", "--crate-name", "dep",
                                               "--tests", "--axiom=example.assumption"]})
        result = check.inventory(graph, "//app:app")
        self.assertEqual(result["exceptions"], {
            "//dep:dep": {"--unproved-module": ["store"]},
            "//dep:dep.tests": {"--axiom": ["example.assumption"]},
        })

    def test_linked_test_theorem_does_not_replace_the_plain_one(self):
        graph = library_graph()
        linked = next(a for a in graph["actions"] if a["targetId"] == 3
                      and a["mnemonic"] == "RattleTheorem")
        linked["arguments"] += ["--then-typing", "--axiom=linked"]
        with self.assertRaisesRegex(ValueError, "dep.tests missing .*RattleTheorem"):
            check.inventory(graph, "//app:app")
        graph["actions"].append(dict(linked, arguments=["rattle", "theorem", "--crate-name", "dep", "--tests"]))
        result = check.inventory(graph, "//app:app")
        self.assertEqual(result["exceptions"], {"//dep:dep.tests": {"--axiom": ["linked"]}})

    def test_test_mode_belongs_to_the_test_target_only(self):
        for index, action in enumerate(library_graph()["actions"]):
            graph = library_graph()
            args = graph["actions"][index]["arguments"]
            if "--tests" in args:
                args.remove("--tests")
            else:
                args.append("--tests")
            with self.subTest(action=action), self.assertRaisesRegex(ValueError, "--tests"):
                check.inventory(graph, "//app:app")

    def test_other_steps_cannot_add_exceptions(self):
        for step in ("RattleContracts", "RattleTyping"):
            for flag in (["--axiom", "Prim.Axiom.lem"], ["--unproved-module", "store"]):
                graph = library_graph()
                action = next(a for a in graph["actions"] if a["targetId"] == 2 and a["mnemonic"] == step)
                action["arguments"] += flag
                with self.subTest(step=step, flag=flag), self.assertRaisesRegex(ValueError, flag[0]):
                    check.inventory(graph, "//app:app")

        graph = library_graph()
        for action in graph["actions"]:
            if action["targetId"] == 2:
                action["arguments"] += ["--axiom", "Prim.Axiom.lem"]
        result = check.inventory(graph, "//app:app")
        self.assertEqual(result["exceptions"], {"//dep:dep": {"--axiom": ["Prim.Axiom.lem"]}})

    def test_verdict_cannot_exclude_modules(self):
        verdict = {"targetId": 1, "mnemonic": "RattleVerdict",
                   "arguments": ["rattle", "verdict", "--crate-name", "app", "--unproved-module", "store"]}
        with self.assertRaisesRegex(ValueError, "unexpected --unproved-module .*RattleVerdict"):
            check.proof_steps([verdict], {1: "//app:app"})

    def test_verdict_axiom_does_not_cover_contracts(self):
        labels = {1: "//app:app"}
        contracts = {"targetId": 1, "mnemonic": "RattleContracts",
                     "arguments": ["rattle", "contracts", "--crate-name", "app"]}
        theorem = {"targetId": 1, "mnemonic": "RattleTheorem",
                   "arguments": ["rattle", "theorem", "--crate-name", "app"]}
        verdict = {"targetId": 1, "mnemonic": "RattleVerdict",
                   "arguments": ["rattle", "verdict", "--crate-name", "app", "--axiom", "Prim.Axiom.lem"]}
        check.proof_steps([contracts, theorem, verdict], labels)
        contracts["arguments"] += ["--axiom", "Prim.Axiom.lem"]
        with self.assertRaisesRegex(ValueError, "unexpected --axiom .*outside the theorem"):
            check.proof_steps([contracts, theorem, verdict], labels)

    def test_typing_must_match_the_theorems_configuration(self):
        graph = library_graph()
        for action in graph["actions"]:
            action["configurationId"] = 1
            if action["mnemonic"] == "RattleTheorem" and action["targetId"] == 2:
                action["arguments"].append("--then-typing")
            if action["mnemonic"] == "RattleTyping" and action["targetId"] == 2:
                typing = action
        check.inventory(graph, "//app:app")
        typing["configurationId"] = 2
        with self.assertRaisesRegex(ValueError, "mixed proof configurations"):
            check.inventory(graph, "//app:app")

    def test_missing_dependency_theorem_is_unknown(self):
        graph = library_graph()
        graph["actions"] = [a for a in graph["actions"]
                            if a["targetId"] != 2 or a["mnemonic"] != "RattleTheorem"]
        with self.assertRaisesRegex(ValueError, "dep:dep missing"):
            check.inventory(graph, "//app:app")

    def test_missing_root_rejected(self):
        with self.assertRaisesRegex(ValueError, "missing requested"):
            check.inventory(library_graph(), "//other:other")

    def test_empty_command_or_truncated_flag_rejected(self):
        for args in [[], ["rattle", "theorem", "--crate-name", "dep", "--axiom"]]:
            with self.assertRaises(ValueError):
                check.theorem_flags(args)

    def run_check(self, observed):
        with patch.object(check.sys, "argv", ["check.py"]), \
                patch.object(check, "collect", side_effect=[observed]), \
                patch.object(check.sys, "stderr", new_callable=io.StringIO) as stderr:
            return check.main(), stderr.getvalue()

    def test_changed_dependency_or_lock_requires_review(self):
        for field in ["contract_locks", "libraries", "exceptions"]:
            data = json.loads((check.HERE / "db-runtime.json").read_text())
            data[field].clear()
            status, message = self.run_check(data)
            self.assertEqual(status, 1)
            self.assertIn("+++ observed", message)

    def test_failed_query_cannot_pass_as_an_empty_inventory(self):
        status, message = self.run_check(subprocess.CalledProcessError(1, ["bazel", "aquery"]))
        self.assertEqual(status, 2)
        self.assertIn("Evidence unavailable", message)


if __name__ == "__main__":
    unittest.main()
