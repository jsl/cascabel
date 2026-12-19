"""Bazel's Rattle rules reject executable fixtures anywhere under proofs/."""

import unittest

import check


class LayoutTests(unittest.TestCase):
    def test_wasm_proof_package_is_discoverable(self):
        wasm = check.ROOT / "client/wasm"
        others = [p for p in (wasm / "proofs").rglob("*") if p.is_file() and p.suffix != ".antt"]
        self.assertEqual(others, [])
        self.assertTrue((wasm / "proof-checks/check-proofs.sh").is_file())
