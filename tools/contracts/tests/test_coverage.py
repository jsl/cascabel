"""Tests for contract coverage discovery, inventory schema, diffing, and legacy lock compatibility.

Run from the repository root:

    python3 -m unittest discover -s tools/contracts/tests -p "test_coverage.py" -v

Temporary files go under tools/contracts/.tmp (or $CONTRACT_TOOLS_TMP), never /tmp.
No test runs Bazel.
"""

from __future__ import annotations

import hashlib
import io
import json
import os
import shutil
import sys
import tempfile
import unittest
from contextlib import redirect_stdout

HERE = os.path.dirname(os.path.abspath(__file__))
TOOLS = os.path.dirname(HERE)
REPO = os.path.dirname(os.path.dirname(TOOLS))
sys.path.insert(0, TOOLS)

import api_discovery as ad  # noqa: E402
import coverage  # noqa: E402
import diff  # noqa: E402
import lock  # noqa: E402
import rattle_text as rt  # noqa: E402


def _scratch() -> str:
    return tempfile.mkdtemp(prefix="cov-test-", dir=diff.scratch_root())


def _write(root: str, rel: str, text: str) -> str:
    path = os.path.join(root, rel)
    os.makedirs(os.path.dirname(path), exist_ok=True)
    with open(path, "w", encoding="utf-8") as fh:
        fh.write(text)
    return path


def _fn_map(inv: dict) -> dict[str, dict]:
    return {f["canonical_id"]: f for f in inv["functions"]}


class LegacyLockRegressionTest(unittest.TestCase):
    """Reproduce legacy lock.py blind spots alongside the new coverage scanner."""

    def setUp(self):
        self.tmp = _scratch()
        rt._BUILD_CACHE.clear()

    def tearDown(self):
        shutil.rmtree(self.tmp, ignore_errors=True)
        rt._BUILD_CACHE.clear()

    def test_private_module_reexport_drift_is_missed_by_legacy_lock(self):
        crate_dir = os.path.join(self.tmp, "reexport_fixture")
        _write(
            crate_dir,
            "src/lib.rt",
            "mod hidden;\npub use hidden::exported;\npub fn visible(x: u8) -> u8 { x }\n",
        )
        _write(
            crate_dir,
            "src/hidden.rt",
            "pub fn exported(x: u8) -> u8 { x }\n",
        )
        lockfile = os.path.join(self.tmp, "original.lock")
        with redirect_stdout(io.StringIO()):
            self.assertEqual(lock.main([crate_dir, "--lock", lockfile]), 0)

        # Legacy lock hashes `visible` even though it has no requires/ensures clauses,
        # and drops `hidden::exported` completely.
        with open(lockfile, encoding="utf-8") as fh:
            lock_text = fh.read()
        entries = lock.parse(lock_text)
        self.assertIn("item visible", entries)
        self.assertNotIn("item hidden::exported", entries)
        self.assertNotIn("item exported", entries)
        self.assertEqual(sum(1 for e in entries.values() if e.kind == "item"), 1)
        self.assertNotIn("ensures", lock_text)
        self.assertNotIn("requires", lock_text)

        # Adding an ensures clause in hidden.rt leaves legacy lock --check passing (exit 0).
        _write(
            crate_dir,
            "src/hidden.rt",
            "pub fn exported(x: u8) -> u8\n    ensures { result ≡ x }\n{ x }\n",
        )
        buf = io.StringIO()
        with redirect_stdout(buf):
            rc = lock.main([crate_dir, "--lock", lockfile, "--check"])
        self.assertEqual(rc, 0, f"expected legacy blind spot exit 0, got {rc}: {buf.getvalue()}")

    def test_total_only_function_has_lock_entry_without_ensures(self):
        crate_dir = os.path.join(self.tmp, "total_only_fixture")
        _write(
            crate_dir,
            "src/lib.rt",
            "#[total]\npub fn only_total(x: u8) -> u8 { x }\n",
        )
        lockfile = os.path.join(self.tmp, "total.lock")
        with redirect_stdout(io.StringIO()):
            self.assertEqual(lock.main([crate_dir, "--lock", lockfile]), 0)

        with open(lockfile, encoding="utf-8") as fh:
            entries = lock.parse(fh.read())
        self.assertIn("item only_total", entries)
        self.assertEqual(sum(1 for e in entries.values() if e.kind == "item"), 1)

        # New coverage scanner keeps totality independent from functional ensures clauses.
        inv = coverage.scan_crate(crate_dir, legacy_lock_path=lockfile)
        fn = _fn_map(inv)["only_total"]
        self.assertEqual(fn["bucket"], "neither")
        self.assertEqual(fn["totality"], "total")
        self.assertEqual(fn["ensures_clauses"], [])
        self.assertEqual(fn["requires_clauses"], [])
        self.assertEqual(inv["counts"]["total_marked_total"], 1)
        self.assertEqual(inv["counts"]["neither"], 1)
        self.assertEqual(inv["counts"]["ensures_present"], 0)


class ApiDiscoveryTest(unittest.TestCase):
    """Re-exports, groups, aliases, globs, cycles, types, methods, cfg, macros, incomplete."""

    def setUp(self):
        self.tmp = _scratch()
        rt._BUILD_CACHE.clear()

    def tearDown(self):
        shutil.rmtree(self.tmp, ignore_errors=True)
        rt._BUILD_CACHE.clear()

    def test_private_module_reexport_and_unreachable_defined_public(self):
        c = os.path.join(self.tmp, "priv_mod")
        _write(
            c,
            "src/lib.rt",
            "mod hidden;\npub use hidden::exported;\npub fn visible(x: u8) -> u8 { x }\n",
        )
        _write(
            c,
            "src/hidden.rt",
            (
                "pub fn exported(x: u8) -> u8\n"
                "    ensures { result ≡ x }\n"
                "{ x }\n"
                "pub fn internal_only(x: u8) -> u8 { x }\n"
            ),
        )
        inv = coverage.scan_crate(c)
        self.assertEqual(inv["scan_completeness"], "complete")
        self.assertTrue(inv["known_denominators"])
        self.assertFalse(inv["known_empty_api"])

        fns = _fn_map(inv)
        self.assertEqual(set(fns), {"hidden::exported", "visible"})
        self.assertEqual(fns["hidden::exported"]["export_paths"], ["exported"])
        self.assertEqual(fns["hidden::exported"]["bucket"], "ensures_present")
        self.assertEqual(fns["hidden::exported"]["ensures_clauses"], ["result ≡ x"])
        self.assertEqual(fns["visible"]["export_paths"], ["visible"])
        self.assertEqual(fns["visible"]["bucket"], "neither")

        # defined_public strictly separated from reachable_api
        self.assertEqual(inv["counts"]["defined_public_total"], 3)
        self.assertEqual(inv["counts"]["reachable_canonical_total"], 2)
        self.assertEqual(inv["counts"]["defined_public_not_reachable"], 1)
        self.assertEqual(
            [u["canonical_id"] for u in inv["defined_public_unreachable"]],
            ["hidden::internal_only"],
        )

    def test_nested_reexports_grouped_imports_and_aliases(self):
        """Synthetic nested re-export layout exercising multi-level private modules and grouping."""
        c = os.path.join(self.tmp, "nested_pkg")
        _write(
            c,
            "src/lib.rt",
            (
                "mod engine;\n"
                "pub use engine::{alpha, sub::{beta as beta_v2, gamma::{self, delta}}};\n"
                "pub use engine::alpha as alpha_alt;\n"
            ),
        )
        _write(
            c,
            "src/engine/mod.rt",
            (
                "pub mod sub;\n"
                "#[total]\n"
                "pub fn alpha(n: u32) -> u32\n"
                "    requires { n < 100 }\n"
                "    ensures { result ≡ n + 1 }\n"
                "{ n + 1 }\n"
            ),
        )
        _write(
            c,
            "src/engine/sub.rt",
            (
                "pub mod gamma;\n"
                "pub fn beta(n: u32) -> u32\n"
                "    requires { 0 < n }\n"
                "{ n - 1 }\n"
            ),
        )
        _write(
            c,
            "src/engine/sub/gamma.rt",
            (
                "pub fn delta(x: u8) -> u8 { x }\n"
                "pub fn unexported_pub(x: u8) -> u8 { x }\n"
            ),
        )
        inv = coverage.scan_crate(c)
        self.assertEqual(inv["scan_completeness"], "complete")
        fns = _fn_map(inv)
        self.assertEqual(
            set(fns),
            {"engine::alpha", "engine::sub::beta", "engine::sub::gamma::delta", "engine::sub::gamma::unexported_pub"},
        )
        # Duplicate alias counted ONCE canonically with both export paths recorded
        self.assertEqual(fns["engine::alpha"]["export_paths"], ["alpha", "alpha_alt"])
        self.assertEqual(fns["engine::alpha"]["bucket"], "ensures_present")
        self.assertEqual(fns["engine::alpha"]["totality"], "total")
        self.assertEqual(fns["engine::sub::beta"]["export_paths"], ["beta_v2"])
        self.assertEqual(fns["engine::sub::beta"]["bucket"], "requires_only")
        # `gamma::{self, delta}` exposes both `delta` directly and module `gamma`
        self.assertEqual(fns["engine::sub::gamma::delta"]["export_paths"], ["delta", "gamma::delta"])
        self.assertEqual(fns["engine::sub::gamma::unexported_pub"]["export_paths"], ["gamma::unexported_pub"])
        self.assertEqual(inv["counts"]["reachable_canonical_total"], 4)
        self.assertEqual(inv["counts"]["duplicate_export_aliases"], 2)

    def test_globs_and_cyclic_use_graphs_terminate_cleanly(self):
        c = os.path.join(self.tmp, "cycles")
        _write(
            c,
            "src/lib.rt",
            (
                "mod a {\n"
                "    pub use super::b::*;\n"
                "    pub fn fa(x: u8) -> u8 { x }\n"
                "}\n"
                "mod b {\n"
                "    pub use super::a::*;\n"
                "    pub fn fb(x: u8) -> u8 { x }\n"
                "}\n"
                "pub use a::*;\n"
                "pub use a as a_alias;\n"
                "pub use b as b_alias;\n"
            ),
        )
        inv = coverage.scan_crate(c)
        self.assertEqual(inv["scan_completeness"], "complete")
        fns = _fn_map(inv)
        self.assertEqual(set(fns), {"a::fa", "b::fb"})
        # Both functions appear under root and aliased module paths, counted once each.
        self.assertIn("fa", fns["a::fa"]["export_paths"])
        self.assertIn("a_alias::fa", fns["a::fa"]["export_paths"])
        self.assertIn("fb", fns["b::fb"]["export_paths"])
        self.assertIn("b_alias::fb", fns["b::fb"]["export_paths"])
        self.assertEqual(inv["counts"]["reachable_canonical_total"], 2)

    def test_module_reexport_cycle_terminates(self):
        c = os.path.join(self.tmp, "mod_cycle")
        _write(
            c,
            "src/lib.rt",
            (
                "pub mod x {\n"
                "    pub use crate::y as back;\n"
                "    pub fn fx() -> u8 { 1 }\n"
                "}\n"
                "pub mod y {\n"
                "    pub use crate::x as forward;\n"
                "    pub fn fy() -> u8 { 2 }\n"
                "}\n"
            ),
        )
        inv = coverage.scan_crate(c)
        self.assertEqual(inv["scan_completeness"], "complete")
        self.assertEqual(set(_fn_map(inv)), {"x::fx", "y::fy"})
        self.assertTrue(inv["diagnostics"]["cycle_notes"])

    def test_public_types_inherent_methods_and_traits(self):
        c = os.path.join(self.tmp, "types_traits")
        _write(
            c,
            "src/lib.rt",
            (
                "mod inner {\n"
                "    pub trait Measurable {\n"
                "        fn size(&self) -> usize;\n"
                "    }\n"
                "    pub struct Packet {\n"
                "        len: usize,\n"
                "        ghost ok: { len ≤ 64 },\n"
                "    }\n"
                "    impl Packet {\n"
                "        #[total]\n"
                "        pub fn new(len: usize) -> Packet\n"
                "            requires { len ≤ 64 }\n"
                "            ensures { result.len ≡ len }\n"
                "        { Packet { len } }\n"
                "        fn helper(&self) -> usize { self.len }\n"
                "    }\n"
                "    impl Measurable for Packet {\n"
                "        #[total]\n"
                "        fn size(&self) -> usize { self.len }\n"
                "    }\n"
                "    struct PrivateThing { x: u8 }\n"
                "    impl Measurable for PrivateThing {\n"
                "        fn size(&self) -> usize { 0 }\n"
                "    }\n"
                "}\n"
                "pub use inner::{Packet, Packet as Frame, Measurable};\n"
            ),
        )
        inv = coverage.scan_crate(c)
        self.assertEqual(inv["scan_completeness"], "complete")
        fns = _fn_map(inv)
        self.assertEqual(set(fns), {"inner::Packet::new", "inner::Measurable for Packet::size"})
        self.assertEqual(fns["inner::Packet::new"]["export_paths"], ["Frame::new", "Packet::new"])
        self.assertEqual(fns["inner::Packet::new"]["item_kind"], "inherent_method")
        self.assertIn("inner::Packet", fns["inner::Packet::new"]["type_invariants"])
        self.assertEqual(fns["inner::Measurable for Packet::size"]["item_kind"], "trait_impl_method")
        self.assertEqual(fns["inner::Measurable for Packet::size"]["export_paths"], ["Frame::size", "Packet::size"])
        # Trait declaration tracked separately from concrete fn counts
        self.assertEqual(inv["counts"]["reachable_traits_total"], 1)
        self.assertEqual(inv["counts"]["reachable_trait_methods_total"], 1)
        self.assertEqual(inv["traits"][0]["canonical_id"], "inner::Measurable")
        self.assertEqual(inv["counts"]["reachable_canonical_total"], 2)

    def test_cfg_filtering_and_unknown_cfg_marks_incomplete(self):
        c = os.path.join(self.tmp, "cfg_crate")
        _write(
            c,
            "src/lib.rt",
            (
                '#[cfg(target_os = "linux")]\n'
                "pub fn linux_only() -> u8 { 1 }\n"
                '#[cfg(target_os = "windows")]\n'
                "pub fn win_only() -> u8 { 2 }\n"
                '#[cfg(feature = "extra")]\n'
                "pub fn feat_fn() -> u8 { 3 }\n"
            ),
        )
        # Without known features, feature = "extra" is unknown -> incomplete
        inv_unk = coverage.scan_crate(c, target="x86_64-linux")
        self.assertEqual(inv_unk["scan_completeness"], "incomplete")
        self.assertFalse(inv_unk["known_denominators"])
        self.assertIn("linux_only", _fn_map(inv_unk))
        self.assertNotIn("win_only", _fn_map(inv_unk))
        self.assertTrue(any(u["kind"] == "unknown_cfg" for u in inv_unk["unknown_exports"]))

        # With explicit empty feature set -> feature = "extra" is inactive -> complete
        inv_no_feat = coverage.scan_crate(c, target="x86_64-linux", features=set(), features_known=True)
        self.assertEqual(inv_no_feat["scan_completeness"], "complete")
        self.assertEqual(set(_fn_map(inv_no_feat)), {"linux_only"})

        # With feature enabled -> included -> complete
        inv_feat = coverage.scan_crate(c, target="x86_64-linux", features={"extra"}, features_known=True)
        self.assertEqual(inv_feat["scan_completeness"], "complete")
        self.assertEqual(set(_fn_map(inv_feat)), {"linux_only", "feat_fn"})

        # Different target scope
        inv_win = coverage.scan_crate(c, target="x86_64-pc-windows-msvc", features=set(), features_known=True)
        self.assertEqual(inv_win["scan_completeness"], "complete")
        self.assertEqual(set(_fn_map(inv_win)), {"win_only"})

    def test_macros_unresolved_globs_and_missing_modules_mark_incomplete(self):
        c = os.path.join(self.tmp, "incomplete_crate")
        _write(
            c,
            "src/lib.rt",
            (
                "mod missing_sub;\n"
                "pub use external_dep::*;\n"
                "gen_api!(foo, bar);\n"
            ),
        )
        inv = coverage.scan_crate(c)
        self.assertEqual(inv["scan_completeness"], "incomplete")
        self.assertFalse(inv["known_denominators"])
        # Must NEVER report known_empty_api when scan is incomplete!
        self.assertFalse(inv["known_empty_api"])
        kinds = {u["kind"] for u in inv["unknown_exports"]}
        self.assertIn("missing_module", kinds)
        self.assertIn("unresolved_glob", kinds)
        self.assertIn("unexpanded_macro", kinds)

    def test_known_empty_api_vs_incomplete(self):
        c = os.path.join(self.tmp, "empty_crate")
        _write(c, "src/lib.rt", "// intentionally empty public API\nfn internal() -> u8 { 0 }\n")
        inv = coverage.scan_crate(c)
        self.assertEqual(inv["scan_completeness"], "complete")
        self.assertTrue(inv["known_denominators"])
        self.assertTrue(inv["known_empty_api"])
        self.assertEqual(inv["counts"]["reachable_canonical_total"], 0)

    def test_explicit_rust_dialect_in_rt_is_local_to_module(self):
        c = os.path.join(self.tmp, "mixed_rt")
        _write(c, "src/lib.rt", "// #![dialect(Rust)]\npub mod adapter;\npub fn plain() {}")
        _write(c, "src/adapter.rt", "#![dialect(Rust)]\npub fn run() {}")
        inv = coverage.scan_crate(c)
        self.assertEqual(inv["implementation"], "mixed")
        self.assertEqual(inv["counts"]["rust_dialect_total"], 1)
        self.assertEqual(_fn_map(inv)["adapter::run"]["bucket"], "unresolved")
        self.assertEqual(_fn_map(inv)["plain"]["bucket"], "neither")

    def test_rust_dialect_item_has_unavailable_functional_evidence(self):
        c = os.path.join(self.tmp, "rs_crate")
        _write(c, "src/lib.rs", "pub fn rs_fn(x: u8) -> u8 { x }\n")
        inv = coverage.scan_crate(c)
        self.assertEqual(inv["implementation"], "rust-dialect")
        self.assertEqual(inv["enumeration_completeness"], "complete")
        self.assertEqual(inv["classification_completeness"], "unavailable")
        self.assertEqual(inv["scan_completeness"], "unavailable")
        self.assertFalse(inv["known_denominators"])
        self.assertFalse(inv["known_empty_api"])
        self.assertIn("unresolved_functions:1", inv["incomplete_reasons"])
        self.assertIn("rust_dialect_functions_unproved:1", inv["incomplete_reasons"])
        fn = _fn_map(inv)["rs_fn"]
        self.assertEqual(fn["bucket"], "unresolved")
        self.assertEqual(fn["functional_evidence"], "unavailable")
        self.assertEqual(fn["proof_status"], "unavailable")
        self.assertIn("rust-dialect", fn["explicit_trust"])
        self.assertIn("rust-dialect", fn["exclusions"])

    def test_mixed_crate_with_unresolved_separates_enumeration_from_classification(self):
        c = os.path.join(self.tmp, "mixed_crate")
        _write(
            c,
            "src/lib.rt",
            (
                "mod rust_part;\n"
                "pub use rust_part::rs_helper;\n"
                "pub fn rt_with_ens(x: u8) -> u8 ensures { result ≡ x } { x }\n"
                "pub fn rt_plain(x: u8) -> u8 { x }\n"
            ),
        )
        _write(c, "src/rust_part.rs", "pub fn rs_helper(x: u8) -> u8 { x }\n")
        inv = coverage.scan_crate(c)
        self.assertEqual(inv["implementation"], "mixed")
        self.assertEqual(inv["enumeration_completeness"], "complete")
        self.assertEqual(inv["classification_completeness"], "incomplete")
        self.assertEqual(inv["scan_completeness"], "incomplete")
        self.assertFalse(inv["known_denominators"])
        self.assertFalse(inv["known_empty_api"])
        self.assertEqual(inv["counts"]["reachable_canonical_total"], 3)
        self.assertEqual(inv["counts"]["ensures_present"], 1)
        self.assertEqual(inv["counts"]["neither"], 1)
        self.assertEqual(inv["counts"]["unresolved"], 1)
        self.assertIn("unresolved_functions:1", inv["incomplete_reasons"])
        self.assertIn("rust_dialect_functions_unproved:1", inv["incomplete_reasons"])
        # Ensures presence never implies proof
        fns = _fn_map(inv)
        self.assertNotEqual(fns["rt_with_ens"]["proof_status"], "proved")
        self.assertEqual(fns["rt_with_ens"]["proof_status"], "unavailable")
        rendered = coverage.render_inventory_text(inv)
        self.assertIn("enumeration_completeness=complete", rendered)
        self.assertIn("classification_completeness=incomplete", rendered)
        self.assertIn("scan_completeness=incomplete", rendered)

    def test_compiler_interface_reconciliation_detects_missing_from_source(self):
        c = os.path.join(self.tmp, "reconcile")
        _write(c, "src/lib.rt", "pub fn seen() -> u8 { 1 }\n")
        meta = os.path.join(self.tmp, "iface.json")
        with open(meta, "w", encoding="utf-8") as fh:
            json.dump({"schema": "test-iface-1", "crate": "reconcile", "exports": ["seen", "macro_generated"]}, fh)
        inv = coverage.scan_crate(c, interface_path=meta)
        self.assertEqual(inv["compiler_reconciliation"]["status"], "mismatch")
        self.assertEqual(inv["compiler_reconciliation"]["missing_from_source"], ["macro_generated"])
        self.assertEqual(inv["compiler_reconciliation"]["missing_from_compiler"], [])
        self.assertEqual(inv["enumeration_completeness"], "incomplete")
        self.assertEqual(inv["classification_completeness"], "incomplete")
        self.assertEqual(inv["scan_completeness"], "incomplete")
        self.assertFalse(inv["known_denominators"])
        self.assertFalse(inv["known_empty_api"])
        self.assertIn("missing_from_source:macro_generated", inv["incomplete_reasons"])
        self.assertTrue(any(u["kind"] == "interface_mismatch" and u["path"] == "macro_generated" for u in inv["unknown_exports"]))

    def test_compiler_interface_reconciliation_detects_missing_from_compiler(self):
        """Synthetic analog of re-exported `exported` omitted by compiler interface."""
        c = os.path.join(self.tmp, "reconcile_opp")
        _write(
            c,
            "src/lib.rt",
            "mod hidden;\npub use hidden::exported;\npub fn visible(x: u8) -> u8 { x }\n",
        )
        _write(
            c,
            "src/hidden.rt",
            "pub fn exported(x: u8) -> u8\n    ensures { result ≡ x }\n{ x }\n",
        )
        meta = os.path.join(self.tmp, "opposite.json")
        with open(meta, "w", encoding="utf-8") as fh:
            json.dump({"exports": ["visible"]}, fh)
        inv = coverage.scan_crate(c, interface_path=meta)
        self.assertEqual(inv["compiler_reconciliation"]["status"], "mismatch")
        self.assertEqual(inv["compiler_reconciliation"]["missing_from_source"], [])
        self.assertEqual(inv["compiler_reconciliation"]["missing_from_compiler"], ["exported"])
        self.assertEqual(inv["enumeration_completeness"], "incomplete")
        self.assertEqual(inv["classification_completeness"], "incomplete")
        self.assertEqual(inv["scan_completeness"], "incomplete")
        self.assertFalse(inv["known_denominators"])
        self.assertFalse(inv["known_empty_api"])
        self.assertIn("compiler_interface_disagreement:missing_from_compiler:exported", inv["incomplete_reasons"])
        self.assertTrue(any(u["kind"] == "interface_mismatch" and u["path"] == "exported" for u in inv["unknown_exports"]))
        # Functions lacking any clauses remain discoverable; ensures does not imply proof.
        fns = _fn_map(inv)
        self.assertIn("visible", fns)
        self.assertEqual(fns["visible"]["bucket"], "neither")
        self.assertIn("hidden::exported", fns)
        self.assertEqual(fns["hidden::exported"]["bucket"], "ensures_present")
        self.assertEqual(fns["hidden::exported"]["proof_status"], "unavailable")

    def test_compiler_interface_reconciliation_bidirectional_mismatch(self):
        c = os.path.join(self.tmp, "reconcile_both")
        _write(c, "src/lib.rt", "pub fn shared() -> u8 { 1 }\npub fn src_only() -> u8 { 2 }\n")
        meta = os.path.join(self.tmp, "both.json")
        with open(meta, "w", encoding="utf-8") as fh:
            json.dump({"exports": ["shared", "compiler_only"]}, fh)
        inv = coverage.scan_crate(c, interface_path=meta)
        self.assertEqual(inv["compiler_reconciliation"]["status"], "mismatch")
        self.assertEqual(inv["compiler_reconciliation"]["missing_from_source"], ["compiler_only"])
        self.assertEqual(inv["compiler_reconciliation"]["missing_from_compiler"], ["src_only"])
        self.assertEqual(inv["enumeration_completeness"], "incomplete")
        self.assertEqual(inv["scan_completeness"], "incomplete")
        self.assertFalse(inv["known_denominators"])
        self.assertIn("missing_from_source:compiler_only", inv["incomplete_reasons"])
        self.assertIn("compiler_interface_disagreement:missing_from_compiler:src_only", inv["incomplete_reasons"])

    def test_deterministic_inventory_and_no_scores_or_badges(self):
        c = os.path.join(self.tmp, "det")
        _write(
            c,
            "src/lib.rt",
            "#[total]\npub fn id(x: u8) -> u8 ensures { result ≡ x } { x }\n",
        )
        a = json.dumps(coverage.scan_crate(c, release="1.0.0"), sort_keys=True, indent=2)
        b = json.dumps(coverage.scan_crate(c, release="1.0.0"), sort_keys=True, indent=2)
        self.assertEqual(a, b)
        doc = json.loads(a)
        self.assertEqual(doc["schema"], "shed-contract-coverage-v1")
        for forbidden in ("score", "badge", "grade", "quality_score"):
            self.assertNotIn(forbidden, a.lower())


class CoverageDiffTest(unittest.TestCase):
    """Drift detection, re-export changes under unchanged legacy lock, migration preview."""

    def setUp(self):
        self.tmp = _scratch()
        rt._BUILD_CACHE.clear()

    def tearDown(self):
        shutil.rmtree(self.tmp, ignore_errors=True)
        rt._BUILD_CACHE.clear()

    def test_reexport_contract_change_flagged_even_when_legacy_lock_unchanged(self):
        c = os.path.join(self.tmp, "drift_crate")
        _write(
            c,
            "src/lib.rt",
            "mod hidden;\npub use hidden::exported;\npub fn visible(x: u8) -> u8 { x }\n",
        )
        _write(
            c,
            "src/hidden.rt",
            "#[total]\npub fn exported(x: u8) -> u8\n    ensures { result ≡ x }\n{ x }\n",
        )
        lockfile = os.path.join(self.tmp, "CONTRACTS.lock")
        with redirect_stdout(io.StringIO()):
            lock.main([c, "--lock", lockfile])
        with open(lockfile, "rb") as fh:
            lock_sha_before = hashlib.sha256(fh.read()).hexdigest()

        base = coverage.scan_crate(c, release="1.0.0", legacy_lock_path=lockfile)

        # Remove ensures and #[total] in hidden.rt
        _write(
            c,
            "src/hidden.rt",
            "pub fn exported(x: u8) -> u8 { x }\n",
        )
        cand = coverage.scan_crate(c, release="1.1.0", legacy_lock_path=lockfile)

        # Legacy lock STILL reports unchanged!
        with redirect_stdout(io.StringIO()):
            self.assertEqual(lock.main([c, "--lock", lockfile, "--check"]), 0)

        d = coverage.diff_inventories(base, cand, legacy_lock_path=lockfile, migration_preview=True)
        self.assertEqual(d["schema"], "shed-contract-coverage-diff-v1")
        self.assertTrue(d["needs_review"])
        self.assertTrue(d["legacy_lock_reconciliation"]["blind_spot_detected"])
        self.assertIn("hidden::exported", d["legacy_lock_reconciliation"]["missed_changed_ids"])

        kinds = {ch["change_kind"] for ch in d["changes"]}
        self.assertIn("postcondition_removed", kinds)
        self.assertIn("totality_changed", kinds)
        self.assertIn("legacy_lock_blind_spot", kinds)
        # Never call textual diffs "formal weakening"
        self.assertNotIn("formal weakening", json.dumps(d).lower())

        # Migration preview must NOT modify the lock file on disk
        self.assertTrue(d["migration_preview"]["read_only"])
        self.assertIn("hidden::exported", d["migration_preview"]["would_add_reachable_functions"])
        with open(lockfile, "rb") as fh:
            lock_sha_after = hashlib.sha256(fh.read()).hexdigest()
        self.assertEqual(lock_sha_before, lock_sha_after)

    def test_diff_detects_text_change_alias_trust_newly_uncovered_and_proof_regression(self):
        base = {
            "schema": "shed-contract-coverage-v1",
            "package": "p",
            "crate": "p",
            "release": "0.1.0",
            "target": "x86_64-linux",
            "evidence_identity": "id-a",
            "scan_completeness": "complete",
            "unknown_exports": [],
            "counts": {},
            "functions": [
                {
                    "canonical_id": "m::f",
                    "export_paths": ["f"],
                    "bucket": "ensures_present",
                    "signature": "pub fn f(x: u8) -> u8",
                    "requires_clauses": ["x < 10"],
                    "ensures_clauses": ["result ≡ x"],
                    "other_clauses": [],
                    "type_invariants": [],
                    "totality": "total",
                    "explicit_trust": [],
                    "proof_status": "proved",
                }
            ],
        }
        cand = {
            "schema": "shed-contract-coverage-v1",
            "package": "p",
            "crate": "p",
            "release": "0.2.0",
            "target": "x86_64-linux",
            "evidence_identity": "id-b",
            "scan_completeness": "complete",
            "unknown_exports": [],
            "counts": {},
            "functions": [
                {
                    "canonical_id": "m::f",
                    "export_paths": ["f", "f_alias"],
                    "bucket": "ensures_present",
                    "signature": "pub fn f(x: u8) -> u8",
                    "requires_clauses": ["x < 10"],
                    "ensures_clauses": ["result ≤ 255"],
                    "other_clauses": [],
                    "type_invariants": [],
                    "totality": "partial",
                    "explicit_trust": ["unsafe"],
                    "proof_status": "unproved",
                },
                {
                    "canonical_id": "m::g",
                    "export_paths": ["g"],
                    "bucket": "neither",
                    "signature": "pub fn g() -> u8",
                    "requires_clauses": [],
                    "ensures_clauses": [],
                    "other_clauses": [],
                    "type_invariants": [],
                    "totality": "unknown",
                    "explicit_trust": [],
                    "proof_status": "unknown",
                },
            ],
        }
        d = coverage.diff_inventories(base, cand)
        self.assertTrue(d["needs_review"])
        kinds = {ch["change_kind"] for ch in d["changes"]}
        self.assertIn("contract_text_changed_needs_review", kinds)
        self.assertIn("export_paths_changed", kinds)
        self.assertIn("trust_assumption_added", kinds)
        self.assertIn("totality_changed", kinds)
        self.assertIn("proof_status_regressed", kinds)
        self.assertIn("newly_uncovered_function", kinds)
        self.assertNotIn("formal weakening", json.dumps(d).lower())

    def test_cli_scan_and_diff_exit_codes(self):
        c = os.path.join(self.tmp, "cli_crate")
        _write(c, "src/lib.rt", "pub fn a(x: u8) -> u8 ensures { result ≡ x } { x }\n")
        inv_a = os.path.join(self.tmp, "a.json")
        inv_b = os.path.join(self.tmp, "b.json")
        self.assertEqual(coverage.main(["scan", c, "--out", inv_a, "--release", "1.0.0"]), 0)
        _write(c, "src/lib.rt", "pub fn a(x: u8) -> u8 { x }\n")
        self.assertEqual(coverage.main(["scan", c, "--out", inv_b, "--release", "1.1.0"]), 0)
        with redirect_stdout(io.StringIO()):
            self.assertEqual(coverage.main(["diff", "--base", inv_a, "--candidate", inv_a, "--exit-code"]), 0)
            self.assertEqual(coverage.main(["diff", "--base", inv_a, "--candidate", inv_b, "--exit-code"]), 1)

    def test_diff_detects_type_invariant_and_trait_method_changes(self):
        base = {
            "schema": "shed-contract-coverage-v1",
            "package": "p",
            "crate": "p",
            "release": "0.1.0",
            "target": "x86_64-linux",
            "evidence_identity": "id-a",
            "scan_completeness": "complete",
            "unknown_exports": [],
            "counts": {},
            "functions": [],
            "types": [
                {
                    "canonical_id": "Buf",
                    "kind": "struct",
                    "export_paths": ["Buf"],
                    "has_ghost_invariant": True,
                    "ghost_invariants": [{"name": "ok", "text": "len ≤ 64"}],
                }
            ],
            "traits": [
                {
                    "canonical_id": "Codec",
                    "export_paths": ["Codec"],
                    "methods": [
                        {
                            "canonical_id": "Codec::decode",
                            "name": "decode",
                            "signature": "fn decode(&self, b: &[u8]) -> u8",
                            "requires_clauses": ["length b.now ≤ 16"],
                            "ensures_clauses": ["result ≤ 16"],
                            "totality": "total",
                        }
                    ],
                }
            ],
        }
        cand = {
            "schema": "shed-contract-coverage-v1",
            "package": "p",
            "crate": "p",
            "release": "0.2.0",
            "target": "x86_64-linux",
            "evidence_identity": "id-b",
            "scan_completeness": "complete",
            "unknown_exports": [],
            "counts": {},
            "functions": [],
            "types": [
                {
                    "canonical_id": "Buf",
                    "kind": "struct",
                    "export_paths": ["Buf", "Buffer"],
                    "has_ghost_invariant": True,
                    "ghost_invariants": [{"name": "ok", "text": "len ≤ 128"}],
                }
            ],
            "traits": [
                {
                    "canonical_id": "Codec",
                    "export_paths": ["Codec"],
                    "methods": [
                        {
                            "canonical_id": "Codec::decode",
                            "name": "decode",
                            "signature": "fn decode(&self, b: &[u8]) -> u16",
                            "requires_clauses": ["length b.now ≤ 8"],
                            "ensures_clauses": [],
                            "totality": "partial",
                        }
                    ],
                }
            ],
        }
        d = coverage.diff_inventories(base, cand)
        self.assertTrue(d["needs_review"])
        kinds = {ch["change_kind"] for ch in d["changes"]}
        self.assertIn("type_export_paths_changed", kinds)
        self.assertIn("type_invariant_text_changed_needs_review", kinds)
        self.assertIn("trait_method_signature_changed", kinds)
        self.assertIn("trait_method_postcondition_removed", kinds)
        self.assertIn("trait_method_contract_text_changed_needs_review", kinds)
        self.assertIn("trait_method_totality_changed", kinds)
        self.assertGreater(d["summary"]["type_changes_count"], 0)
        self.assertGreater(d["summary"]["trait_changes_count"], 0)
        self.assertNotIn("formal weakening", json.dumps(d).lower())


class ReviewRegressionTest(unittest.TestCase):
    """Targeted regression tests for edge cases in macro_rules!, .rti parsing, generics, quals, limits, and super::super."""

    def setUp(self):
        self.tmp = _scratch()
        rt._BUILD_CACHE.clear()

    def tearDown(self):
        shutil.rmtree(self.tmp, ignore_errors=True)
        rt._BUILD_CACHE.clear()

    def test_private_and_macro_export_macro_rules(self):
        c_priv = os.path.join(self.tmp, "priv_macro")
        _write(c_priv, "src/lib.rt", "macro_rules! helper { () => {}; }\n")
        inv_priv = coverage.scan_crate(c_priv)
        self.assertEqual(inv_priv["scan_completeness"], "complete")
        self.assertTrue(inv_priv["known_empty_api"])
        self.assertEqual([m["name"] for m in inv_priv["diagnostics"]["macro_definitions"]], ["helper"])
        self.assertFalse(inv_priv["diagnostics"]["macro_definitions"][0]["macro_export"])

        c_exp = os.path.join(self.tmp, "exp_macro")
        _write(c_exp, "src/lib.rt", "#[macro_export]\nmacro_rules! exported_mac { () => {}; }\n")
        inv_exp = coverage.scan_crate(c_exp)
        self.assertEqual(inv_exp["scan_completeness"], "incomplete")
        self.assertFalse(inv_exp["known_empty_api"])
        self.assertTrue(any(u["kind"] == "macro_export" and u["path"] == "exported_mac" for u in inv_exp["unknown_exports"]))

    def test_header_only_rti_and_empty_exports_never_reconciled(self):
        c = os.path.join(self.tmp, "rti_check")
        _write(c, "src/lib.rt", "pub fn real_fn() -> u8 { 1 }\n")

        # Valid .rti header + crate name, NO export table
        rti_hdr = os.path.join(self.tmp, "hdr_only.rti")
        with open(rti_hdr, "wb") as fh:
            fh.write(b"rattle 178810e5606b0129 interface\n")
            fh.write(b"\x01\x00\x00\x00\x00\x00\x00\x00\x01")
            fh.write(b"\x09rti_check")
            fh.write(b"\x00" * 16)
        inv_rti = coverage.scan_crate(c, interface_path=rti_hdr)
        self.assertEqual(inv_rti["compiler_reconciliation"]["status"], "unavailable")
        self.assertNotEqual(inv_rti["compiler_reconciliation"]["status"], "reconciled")

        # Valid JSON export metadata with empty `exports` against a crate with `real_fn`
        json_empty = os.path.join(self.tmp, "empty_iface.json")
        with open(json_empty, "w", encoding="utf-8") as fh:
            json.dump({"schema": "test-iface-1", "crate": "rti_check", "exports": []}, fh)
        inv_empty = coverage.scan_crate(c, interface_path=json_empty)
        self.assertEqual(inv_empty["compiler_reconciliation"]["status"], "mismatch")
        self.assertEqual(inv_empty["compiler_reconciliation"]["missing_from_compiler"], ["real_fn"])
        self.assertEqual(inv_empty["enumeration_completeness"], "incomplete")
        self.assertEqual(inv_empty["scan_completeness"], "incomplete")
        self.assertFalse(inv_empty["known_denominators"])
        self.assertIn("compiler_interface_disagreement:missing_from_compiler:real_fn", inv_empty["incomplete_reasons"])

    def test_nested_generics_in_inherent_and_trait_impls(self):
        c = os.path.join(self.tmp, "nested_gen")
        _write(
            c,
            "src/lib.rt",
            (
                "pub trait MyTrait { fn run(&self) -> u8; }\n"
                "pub struct Boxed<T> { val: T }\n"
                "impl<T: Into<Vec<u8>>> Boxed<T> {\n"
                "    pub fn get(&self) -> u8 { 1 }\n"
                "}\n"
                "impl<T: Into<Vec<u8>>> MyTrait for Boxed<T> {\n"
                "    fn run(&self) -> u8 { 2 }\n"
                "}\n"
            ),
        )
        inv = coverage.scan_crate(c)
        self.assertEqual(inv["scan_completeness"], "complete")
        fns = _fn_map(inv)
        self.assertIn("Boxed<T>::get", fns)
        self.assertIn("MyTrait for Boxed<T>::run", fns)
        self.assertEqual(fns["Boxed<T>::get"]["export_paths"], ["Boxed::get"])
        self.assertEqual(fns["MyTrait for Boxed<T>::run"]["export_paths"], ["Boxed::run"])

    def test_extern_c_qualifier_preserved_in_explicit_trust(self):
        c = os.path.join(self.tmp, "extern_c")
        _write(c, "src/lib.rt", 'pub unsafe extern "C" fn ffi_call(x: u32) -> u32 { x }\n')
        inv = coverage.scan_crate(c)
        fn = _fn_map(inv)["ffi_call"]
        self.assertIn("extern:C", fn["explicit_trust"])
        self.assertIn("unsafe", fn["explicit_trust"])

    def test_multi_level_super_reexport(self):
        c = os.path.join(self.tmp, "multi_super")
        _write(
            c,
            "src/lib.rt",
            (
                "mod top {\n"
                "    pub fn from_top() -> u8 { 42 }\n"
                "    pub mod a {\n"
                "        pub mod b {\n"
                "            pub use super::super::from_top;\n"
                "        }\n"
                "    }\n"
                "}\n"
                "pub use top::a::b::from_top as exposed;\n"
            ),
        )
        inv = coverage.scan_crate(c)
        self.assertEqual(inv["scan_completeness"], "complete")
        fns = _fn_map(inv)
        self.assertEqual(set(fns), {"top::from_top"})
        self.assertEqual(fns["top::from_top"]["export_paths"], ["exposed"])

    def test_expansion_cap_marks_incomplete(self):
        c = os.path.join(self.tmp, "exp_cap")
        _write(
            c,
            "src/lib.rt",
            (
                "mod inner { pub fn f() -> u8 { 1 } }\n"
                "pub use inner as a1;\n"
                "pub use inner as a2;\n"
                "pub use inner as a3;\n"
            ),
        )
        orig = ad.MAX_REEXPORT_EXPANSIONS_PER_MOD
        ad.MAX_REEXPORT_EXPANSIONS_PER_MOD = 2
        try:
            inv = coverage.scan_crate(c)
        finally:
            ad.MAX_REEXPORT_EXPANSIONS_PER_MOD = orig
        self.assertEqual(inv["scan_completeness"], "incomplete")
        self.assertTrue(any(u["kind"] == "expansion_limit" for u in inv["unknown_exports"]))

    def test_fixed_point_limit_marks_incomplete(self):
        c = os.path.join(self.tmp, "fp_cap")
        _write(
            c,
            "src/lib.rt",
            (
                "mod m1 { pub fn f() -> u8 { 1 } }\n"
                "mod m2 { pub use super::m1::f; }\n"
                "mod m3 { pub use super::m2::f; }\n"
                "pub use m3::f;\n"
            ),
        )
        orig = ad.MAX_FIXED_POINT_ITERS
        ad.MAX_FIXED_POINT_ITERS = 1
        try:
            inv = coverage.scan_crate(c)
        finally:
            ad.MAX_FIXED_POINT_ITERS = orig
        self.assertEqual(inv["scan_completeness"], "incomplete")
        self.assertTrue(any(u["kind"] == "fixed_point_limit" for u in inv["unknown_exports"]))


if __name__ == "__main__":
    unittest.main()
