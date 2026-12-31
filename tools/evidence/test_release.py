import copy
import hashlib
import io
import json
from pathlib import Path
import tempfile
import unittest
from unittest.mock import Mock, patch

import release
import test_verify
import verdict


class VerdictTests(unittest.TestCase):
    # Fixed vector for axioms.rt's two FNV-1a accumulators, including zero bytes
    # and a leading zero in the second 64-bit result.
    executable = b"\x7fELF\xff\n\r\0\0\0\t"
    header = b"executable: 11 bytes, hash 9e77aed218f7e03a02aabf458c61fb4d\n"
    heading = b"this verdict is conditional: the program's MIR keeps `main`'s contract if these axioms hold\n"
    assumptions = (heading + b"\naxiom ffi::write, of the symbol `write`\n"
                   b"    contract with trailing spaces  \r\n\n"
                   b"axiom ffi::read, of the symbol `read`\n\n")

    def test_only_the_executable_line_is_removed(self):
        data = self.header + self.assumptions
        self.assertEqual(verdict.body(data), self.assumptions)
        self.assertEqual(verdict.validate(data, self.executable), self.assumptions)

    def test_invalid_inventory_shape(self):
        h, a = self.header, self.assumptions
        for data in (a, h, h + h + a, h + a + h, h + b"\n" + a, h + a.replace(b"MIR", b"IR"),
                     h.replace(b"11", b"011") + a, h.replace(b"\n", b"\r\n") + a,
                     h.replace(b"9e77", b"9E77") + a, h.replace(b"9e77", b"e77") + a):
            with self.subTest(data=data), self.assertRaises(ValueError):
                verdict.body(data)

    def test_length_and_each_half_of_the_hash_must_match(self):
        for field, changed in ((b"11", b"10"), (b"9e77", b"9e78"), (b"fb4d", b"fb4e")):
            with self.subTest(field=field), self.assertRaisesRegex(ValueError, "mismatch"):
                verdict.validate(self.header.replace(field, changed) + self.assumptions, self.executable)

    def test_release_checks_both_outputs_and_hashes_the_complete_inventory(self):
        path = "bazel-out/k8-fastbuild-ST-abcd1234/bin/sub-dir/pkg/app"
        inventory = path + ".verdict.axioms"
        with tempfile.TemporaryDirectory() as directory:
            executable = Path(directory) / path
            executable.parent.mkdir(parents=True)
            executable.write_bytes(self.executable)
            data = self.header + self.assumptions
            (Path(directory) / inventory).write_bytes(data)

            outputs = [executable.resolve(), (Path(directory) / inventory).resolve()]

            def collect(target="//sub-dir/pkg:app", reported=outputs):
                query = Mock(side_effect=[inventory + "\n" + path, directory])
                return release.foreign_verdict(query, target, reported)

            self.assertEqual(collect(), {"sha256": hashlib.sha256(data).hexdigest(),
                                         "symbols": ["ffi::read", "ffi::write"]})
            different = [Path(str(file).replace("k8-fastbuild", "k8-opt")) for file in outputs]
            for reported in ([], [executable], different, [executable, different[1]]):
                with self.subTest(reported=reported), self.assertRaisesRegex(ValueError, "build and cquery"):
                    collect(reported=reported)
            with self.assertRaisesRegex(ValueError, "matching verdict executable"):
                collect("//pkg:app")
            executable.write_bytes(self.executable[:-1] + b" ")
            with self.assertRaisesRegex(ValueError, "mismatch"):
                collect()
            executable.write_bytes(self.executable)
            (Path(directory) / inventory).write_bytes(self.header + self.heading)
            with self.assertRaisesRegex(ValueError, "no readable foreign assumptions"):
                collect()

    def test_release_requires_one_pair_for_the_requested_target(self):
        app = "bazel-out/k8-fastbuild/bin/pkg/app"
        other = "bazel-out/k8-fastbuild/bin/other/app"
        parent = "bazel-out/../bin/pkg/app"
        inventory = app + ".verdict.axioms"
        for files in ([inventory], [inventory, app, other], [inventory, app, inventory],
                      [inventory, other], [other, other + ".verdict.axioms"],
                      [parent, parent + ".verdict.axioms"]):
            query = Mock(return_value="\n".join(files))
            with self.subTest(files=files), self.assertRaisesRegex(ValueError, "missing (unique|matching) verdict"):
                release.foreign_verdict(query, "//pkg:app", [])

    def test_collect_checks_the_entire_conditional_executable(self):
        target = "//pkg:app"
        xml = (f'<query><rule name="{target}" class="_conditional_binary">'
               '<boolean name="proved" value="true"/></rule></query>')
        graph = {"ruleClasses": [{"id": 1, "name": "_conditional_binary"}],
                 "targets": [{"id": 1, "label": target, "ruleClassId": 1}],
                 "actions": [{"targetId": 1, "mnemonic": "RattleVerdict",
                              "arguments": ["rattle", "verdict", "--crate-name", "app"]}]}
        root = Path(self.enterContext(tempfile.TemporaryDirectory())).resolve()
        app = root / "bazel-out/k8-fastbuild/bin/pkg/app"
        inventory = app.with_suffix(".verdict.axioms")
        app.parent.mkdir(parents=True)
        # Put the exit status beyond the first 4 KiB and change only that byte.
        code = b"#!/bin/sh\n#" + b" " * 4096 + b"\nexit 0"
        data = b"executable: 4114 bytes, hash 812d2180e851caae369bb9991b222cab\n" + self.assumptions
        app.write_bytes(code)
        app.chmod(0o700)
        inventory.write_bytes(data)
        files = f"{app.relative_to(root)}\n{inventory.relative_to(root)}"

        def collect():
            query = Mock(side_effect=[xml, json.dumps(graph), files, str(root)])
            with patch.object(release.check, "build", return_value=(query, "rev", [app, inventory])):
                return release.collect(target)

        self.assertEqual(collect()["foreign_verdict"],
                         {"sha256": hashlib.sha256(data).hexdigest(), "symbols": ["ffi::read", "ffi::write"]})
        app.write_bytes(code[:-1] + b"1")
        with self.assertRaisesRegex(ValueError, "mismatch"):
            collect()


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
        with self.assertRaisesRegex(ValueError, "assumptions"):
            release.foreign_verdict(Mock(return_value="bazel-out/bin/example"), "//a:a", [])

    def test_tls_baseline_requires_the_complete_reviewed_inventory(self):
        target = "//tls/verdict:tls_verdict"
        data = VerdictTests.header + VerdictTests.assumptions
        observed = {"target": target, "exceptions": {}, "native_rules": {},
                    "foreign_verdict": {"sha256": hashlib.sha256(data).hexdigest()}}
        root = Path(self.enterContext(tempfile.TemporaryDirectory()))
        reviewed = root / "tls/verdict/tls_verdict.verdict.axioms"
        reviewed.parent.mkdir(parents=True)
        baseline = root / "reviewed.json"
        baseline.write_text(json.dumps(observed))
        argv = ["release.py", target, "--candidate"]
        with patch.object(release.check, "ROOT", root), patch.object(release.sys, "argv", argv), \
                patch.object(release, "collect", return_value=observed), \
                patch.object(release.sys, "stdout", new_callable=io.StringIO) as out, \
                patch.object(release.sys, "stderr", new_callable=io.StringIO) as err:
            self.assertEqual(release.main(), 0)
            self.assertEqual(json.loads(out.getvalue()), observed)
            self.assertFalse(reviewed.exists())

            argv[2:] = ["--baseline", str(baseline)]
            self.assertEqual(release.main(), 2)
            self.assertIn(reviewed.name, err.getvalue())
            for stale in (data.replace(b"9e77", b"9e78"), data.replace(b"  \r\n", b"  \n")):
                reviewed.write_bytes(stale)
                self.assertEqual(release.main(), 1)
                self.assertEqual(reviewed.read_bytes(), stale)
            reviewed.write_bytes(data)
            self.assertEqual(release.main(), 0)
            built = reviewed.rename(root / "built")
            reviewed.symlink_to(built)
            self.assertEqual(release.main(), 2)

    def test_missing_rule_attribute_makes_evidence_unavailable(self):
        error = AttributeError("missing rule attribute")
        with patch.object(release.sys, "argv", ["release.py", "//a:a", "--candidate"]), \
                patch.object(release, "collect", side_effect=error), \
                patch.object(release.sys, "stdout", new_callable=io.StringIO) as out, \
                patch.object(release.sys, "stderr", new_callable=io.StringIO) as err:
            self.assertEqual(release.main(), 2)
            self.assertEqual(out.getvalue(), "")
            self.assertEqual(err.getvalue(), f"Evidence unavailable: {error}\n")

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
