#!/usr/bin/env python3
"""coverage: deterministic, versioned contract coverage inventory and drift detector.

Produces `shed-contract-coverage-v1` JSON inventories by reconciling full source-level
module/export/re-export discovery (`api_discovery.py`) with optional compiler interface
metadata (`.rti` or JSON) and optional legacy `CONTRACTS.lock` files.

Key guarantees:
- Private module re-exports, nested re-exports, grouped imports, aliases, globs, and
  cyclic `use` graphs are resolved cleanly.
- Duplicate export paths for the same canonical definition are counted ONCE with all
  `export_paths` recorded.
- `defined_public` is strictly separated from `reachable_api`.
- Unknown exports, unexpanded macros, unresolved globs, missing modules, and unknown
  `#[cfg(...)]` branches mark `scan_completeness: "incomplete"` rather than reporting
  an empty or perfect result.
- Functional clauses (`requires_clauses`, `ensures_clauses` verbatim), `totality`,
  `type_invariants`, `explicit_trust`, and `proof_status` are reported independently.
- ZERO quality scores and ZERO badges.

Usage:
    python3 tools/contracts/coverage.py scan CRATE [--out FILE] [--target x86_64-linux]
        [--package NAME] [--release VER] [--evidence-id ID] [--legacy-lock PATH]
        [--interface PATH] [--proof-evidence JSON] [--features a,b] [--cfg k=v]
        [--format json|text|md]

    python3 tools/contracts/coverage.py diff --base BASE.json --candidate CAND.json
        [--legacy-lock PATH] [--migration-preview] [--format json|text|md] [--exit-code]

Standard library only. Never modifies existing CONTRACTS.lock files.
"""

from __future__ import annotations

import argparse
import hashlib
import json
import os
import re
import sys

sys.path.insert(0, os.path.dirname(os.path.abspath(__file__)))

import api_discovery as ad  # noqa: E402
import lock as legacy_lock  # noqa: E402
import rattle_text as rt  # noqa: E402

SCHEMA_VERSION = "shed-contract-coverage-v1"
DIFF_SCHEMA_VERSION = "shed-contract-coverage-diff-v1"

_PROOF_RANK = {
    "proved": 4,
    "checked_lock_only": 3,
    "unproved": 2,
    "unknown": 1,
    "unavailable": 0,
}


def _sha256_file(path: str) -> str:
    h = hashlib.sha256()
    with open(path, "rb") as fh:
        for chunk in iter(lambda: fh.read(65536), b""):
            h.update(chunk)
    return h.hexdigest()


def compute_source_tree_sha256(crate_dir: str) -> str:
    """Deterministic SHA-256 over src/, specs/, and BUILD.bazel inside `crate_dir`."""
    crate_dir = os.path.abspath(crate_dir)
    h = hashlib.sha256()
    entries: list[str] = []
    build_p = os.path.join(crate_dir, "BUILD.bazel")
    if os.path.isfile(build_p):
        entries.append("BUILD.bazel")
    for sub in ("src", "specs"):
        sub_dir = os.path.join(crate_dir, sub)
        if not os.path.isdir(sub_dir):
            continue
        for root, dirs, files in os.walk(sub_dir):
            dirs.sort()
            for f in sorted(files):
                if f.endswith((".rt", ".rs", ".antt")):
                    rel = os.path.relpath(os.path.join(root, f), crate_dir).replace(os.sep, "/")
                    entries.append(rel)
    entries.sort()
    for rel in entries:
        h.update(rel.encode("utf-8"))
        h.update(b"\0")
        p = os.path.join(crate_dir, rel)
        try:
            with open(p, "rb") as fh:
                for chunk in iter(lambda: fh.read(65536), b""):
                    h.update(chunk)
        except OSError:
            h.update(b"<unreadable>")
        h.update(b"\0")
    return h.hexdigest()


def _detect_implementation(disc: ad.DiscoveryResult) -> str:
    dialects = {it.dialect for it in disc.all_items if it.kind in ("fn", "struct", "enum", "union", "const", "static", "trait", "type")}
    if not dialects:
        return "unknown"
    if dialects == {"rt"}:
        return "plain-rattle"
    if dialects == {"rs"}:
        return "rust-dialect"
    return "mixed"


def _load_legacy_lock(crate_dir: str, lock_path: str | None) -> tuple[str | None, str | None, str, dict | None]:
    """Read legacy CONTRACTS.lock read-only. Returns (rel_or_base_path, sha256, status, parsed_entries)."""
    path = lock_path or os.path.join(crate_dir, "CONTRACTS.lock")
    if not os.path.isfile(path):
        return None, None, "not_present", None
    display_path = os.path.relpath(path, crate_dir) if os.path.abspath(path).startswith(os.path.abspath(crate_dir) + os.sep) else os.path.basename(path)
    try:
        with open(path, encoding="utf-8") as fh:
            text = fh.read()
        sha = hashlib.sha256(text.encode("utf-8")).hexdigest()
        parsed = legacy_lock.parse(text)
    except Exception:
        return display_path, None, "error", None
    try:
        rt._BUILD_CACHE.pop(os.path.abspath(crate_dir), None)
        computed = legacy_lock.compute(crate_dir)
        diffs = legacy_lock.compare(parsed, computed)
        status = "matched" if not diffs else "drifted"
    except Exception:
        status = "error"
    return display_path, sha, status, parsed


def _load_proof_evidence(path: str | None) -> dict | None:
    if not path:
        return None
    with open(path, encoding="utf-8") as fh:
        return json.load(fh)


def _linked_type_invariants(it: ad.DiscoveredItem, invariant_types: dict[str, ad.DiscoveredItem]) -> list[str]:
    haystack = " ".join([it.signature] + [c.text for c in it.clauses])
    if it.owner_type:
        haystack = it.owner_type + " " + haystack
    found: set[str] = set()
    for tname, titem in invariant_types.items():
        bare = titem.name
        if re.search(r"\b" + re.escape(bare) + r"\b", haystack):
            found.add(titem.canonical_id)
    return sorted(found)


def _item_kind(it: ad.DiscoveredItem) -> str:
    if it.owner is None:
        return "fn"
    if it.impl_trait is not None:
        return "trait_impl_method"
    return "inherent_method"


def _module_is_unproved(it: ad.DiscoveredItem, build: rt.BuildInfo) -> str | None:
    if not build.path:
        return None
    top_mod = it.module[0] if it.module else None
    if top_mod and top_mod in build.unproved:
        return top_mod
    if not top_mod and it.file.endswith(("lib.rt", "main.rt")) and "lib" in build.unproved:
        return "lib"
    return None


def _contract_fingerprint(it: ad.DiscoveredItem, reqs: list[str], ens: list[str], others: list[dict], invariants: list[str]) -> str:
    payload = {
        "signature": rt.norm(it.signature),
        "totality": it.totality,
        "requires": reqs,
        "ensures": ens,
        "other": others,
        "invariants": invariants,
        "trust": it.trust_markers,
    }
    return hashlib.sha256(json.dumps(payload, sort_keys=True, ensure_ascii=False).encode("utf-8")).hexdigest()[:16]


def _resolve_proof_status(
    it: ad.DiscoveredItem,
    build: rt.BuildInfo,
    unproved_mod: str | None,
    lock_entries: dict | None,
    lock_status: str,
    proof_evidence: dict | None,
) -> tuple[str, bool | None]:
    lock_key = f"item {it.canonical_id}"
    in_lock: bool | None = None
    if lock_entries is not None:
        in_lock = lock_key in lock_entries

    if it.dialect == "rs":
        return "unavailable", in_lock
    if proof_evidence is not None:
        per_item = proof_evidence.get("items", {})
        if it.canonical_id in per_item:
            st = str(per_item[it.canonical_id])
            if st in _PROOF_RANK:
                return st, in_lock
        default_st = str(proof_evidence.get("status", "unknown"))
        if default_st in _PROOF_RANK:
            return default_st, in_lock
    if not build.path:
        return "unavailable", in_lock
    if build.proved == "False" or unproved_mod is not None:
        return "unproved", in_lock
    if in_lock is True and lock_status in ("matched", "drifted"):
        return "checked_lock_only", in_lock
    return "unknown", in_lock


def scan_crate(
    crate_dir: str,
    *,
    package: str | None = None,
    release: str = "unreleased",
    implementation: str | None = None,
    target: str = "x86_64-linux",
    evidence_identity: str | None = None,
    legacy_lock_path: str | None = None,
    interface_path: str | None = None,
    proof_evidence_path: str | None = None,
    features: set[str] | None = None,
    features_known: bool = False,
    cfg_flags: dict[str, str | bool] | None = None,
) -> dict:
    """Scan a crate directory and return a `shed-contract-coverage-v1` inventory dict."""
    crate_dir = os.path.abspath(crate_dir)
    rt._BUILD_CACHE.pop(crate_dir, None)
    build = rt.read_build(crate_dir)
    cfg_ctx = ad.CfgContext(
        target=target,
        features=set(features or ()),
        features_known=features_known,
        flags=dict(cfg_flags or {}),
    )
    disc = ad.discover_crate(crate_dir, cfg_context=cfg_ctx, interface_path=interface_path)
    src_sha = compute_source_tree_sha256(crate_dir)
    lock_rel, lock_sha, lock_status, lock_entries = _load_legacy_lock(crate_dir, legacy_lock_path)
    proof_ev = _load_proof_evidence(proof_evidence_path)

    allows_path = os.path.join(crate_dir, "specs", "Allows.antt")
    has_allows = os.path.isfile(allows_path)

    crate_trust_markers: list[str] = []
    if not build.path:
        crate_trust_markers.append("no-build-file")
    else:
        for ax in sorted(build.axioms):
            crate_trust_markers.append(f"axiom:{ax}")
        if build.proved == "False":
            crate_trust_markers.append("proved=False")
        if build.proves_on_build == "False":
            crate_trust_markers.append("proves_on_build=False")
    if has_allows:
        crate_trust_markers.append("allow-file:specs/Allows.antt")

    # Collect types that carry ghost invariants
    invariant_types: dict[str, ad.DiscoveredItem] = {}
    for it in disc.all_items:
        if it.kind in ("struct", "enum", "union") and any(c.kind == "ghost" for c in it.clauses):
            invariant_types[it.canonical_id] = it

    # Partition discovered items cleanly
    reachable_fns: list[dict] = []
    defined_pub_unreachable: list[dict] = []
    reachable_types: list[dict] = []
    reachable_traits: list[dict] = []
    defined_public_total = 0
    reachable_trait_methods_total = 0
    reachable_consts_total = 0
    bucket_counts = {"ensures_present": 0, "requires_only": 0, "neither": 0, "unresolved": 0}
    total_marked_total = 0
    rust_dialect_total = 0
    duplicate_export_aliases = 0

    for it in sorted(disc.all_items, key=lambda x: x.canonical_id):
        if it.kind in ("impl", "ghost_block", "ghost"):
            continue
        if it.kind == "fn":
            if it.defined_public:
                defined_public_total += 1
            if not it.reachable_api:
                if it.defined_public:
                    defined_pub_unreachable.append({
                        "canonical_id": it.canonical_id,
                        "file": disc.rel(it.file),
                        "line": it.line,
                        "dialect": it.dialect,
                        "item_kind": _item_kind(it),
                        "signature": it.signature,
                        "defined_public": True,
                        "reachable_api": False,
                    })
                continue

            reqs = [rt.norm(c.text) for c in it.clauses if c.kind == "requires"]
            ens = [rt.norm(c.text) for c in it.clauses if c.kind == "ensures"]
            others = [
                {"kind": c.kind, "name": c.name, "text": rt.norm(c.text)}
                for c in it.clauses
                if c.kind not in ("requires", "ensures", "ghost", "ghost_use", "model")
            ]
            invs = _linked_type_invariants(it, invariant_types)
            unproved_mod = _module_is_unproved(it, build)

            trust = set(it.trust_markers)
            trust.update(crate_trust_markers)
            if unproved_mod is not None:
                trust.add(f"unproved-module:{unproved_mod}")

            exclusions: list[str] = []
            if it.dialect == "rs":
                exclusions.append("rust-dialect")
            if unproved_mod is not None:
                exclusions.append(f"unproved-module:{unproved_mod}")
            if build.proved == "False":
                exclusions.append("proved=False")

            proof_status, in_lock = _resolve_proof_status(it, build, unproved_mod, lock_entries, lock_status, proof_ev)

            if it.dialect == "rs":
                bucket = "unresolved"
                functional_evidence = "unavailable"
                rust_dialect_total += 1
            elif ens:
                bucket = "ensures_present"
                functional_evidence = "present"
            elif reqs:
                bucket = "requires_only"
                functional_evidence = "absent"
            else:
                bucket = "neither"
                functional_evidence = "absent"

            bucket_counts[bucket] += 1
            if it.totality == "total":
                total_marked_total += 1
            epaths = sorted(it.export_paths)
            duplicate_export_aliases += max(0, len(epaths) - 1)

            reachable_fns.append({
                "canonical_id": it.canonical_id,
                "export_paths": epaths,
                "defined_public": it.defined_public,
                "reachable_api": True,
                "file": disc.rel(it.file),
                "line": it.line,
                "dialect": it.dialect,
                "item_kind": _item_kind(it),
                "signature": it.signature,
                "bucket": bucket,
                "requires_clauses": reqs,
                "ensures_clauses": ens,
                "other_clauses": others,
                "totality": it.totality,
                "type_invariants": invs,
                "explicit_trust": sorted(trust),
                "proof_status": proof_status,
                "functional_evidence": functional_evidence,
                "exclusions": sorted(set(exclusions)),
                "legacy_lock_present": in_lock,
                "contract_sha256": _contract_fingerprint(it, reqs, ens, others, invs),
            })

        elif it.kind in ("struct", "enum", "union", "type", "const", "static") and it.reachable_api:
            if it.kind in ("const", "static"):
                reachable_consts_total += 1
            ghosts = [{"name": c.name, "text": rt.norm(c.text)} for c in it.clauses if c.kind == "ghost"]
            reachable_types.append({
                "canonical_id": it.canonical_id,
                "kind": it.kind,
                "export_paths": sorted(it.export_paths),
                "file": disc.rel(it.file),
                "line": it.line,
                "dialect": it.dialect,
                "has_ghost_invariant": bool(ghosts),
                "ghost_invariants": ghosts,
            })

        elif it.kind == "trait" and it.reachable_api:
            methods = []
            for kid in sorted(it.children, key=lambda k: k.name):
                methods.append({
                    "canonical_id": kid.canonical_id,
                    "name": kid.name,
                    "export_paths": sorted(kid.export_paths),
                    "signature": kid.signature,
                    "requires_clauses": [rt.norm(c.text) for c in kid.clauses if c.kind == "requires"],
                    "ensures_clauses": [rt.norm(c.text) for c in kid.clauses if c.kind == "ensures"],
                    "totality": kid.totality,
                })
            reachable_trait_methods_total += len(methods)
            reachable_traits.append({
                "canonical_id": it.canonical_id,
                "export_paths": sorted(it.export_paths),
                "file": disc.rel(it.file),
                "line": it.line,
                "dialect": it.dialect,
                "methods": methods,
            })

    reachable_canonical_total = len(reachable_fns)
    assert (
        bucket_counts["ensures_present"]
        + bucket_counts["requires_only"]
        + bucket_counts["neither"]
        + bucket_counts["unresolved"]
        == reachable_canonical_total
    )

    unknown_exports_dicts = sorted(
        (u.to_dict() for u in disc.unknown_exports),
        key=lambda d: (d["kind"], d["path"], d["file"], d["line"]),
    )
    incomplete_reasons = sorted(set(disc.incomplete_reasons))
    unresolved_count = bucket_counts["unresolved"]
    if unresolved_count > 0:
        reason = f"unresolved_functions:{unresolved_count}"
        if reason not in incomplete_reasons:
            incomplete_reasons.append(reason)
    if rust_dialect_total > 0:
        reason = f"rust_dialect_functions_unproved:{rust_dialect_total}"
        if reason not in incomplete_reasons:
            incomplete_reasons.append(reason)
    incomplete_reasons = sorted(set(incomplete_reasons))

    reconciliation_status = (disc.reconciliation or {}).get("status")
    interface_mismatch = reconciliation_status == "mismatch"

    disc_enum = disc.enumeration_completeness or disc.scan_completeness
    if disc_enum == "unavailable":
        enumeration_completeness = "unavailable"
    elif (
        disc_enum != "complete"
        or disc.unknown_exports
        or disc.incomplete_reasons
        or interface_mismatch
    ):
        enumeration_completeness = "incomplete"
    else:
        enumeration_completeness = "complete"

    if enumeration_completeness == "unavailable":
        classification_completeness = "unavailable"
    elif reachable_canonical_total > 0 and unresolved_count == reachable_canonical_total:
        classification_completeness = "unavailable"
    elif unresolved_count > 0:
        classification_completeness = "incomplete"
    elif enumeration_completeness != "complete":
        classification_completeness = "incomplete"
    else:
        classification_completeness = "complete"

    if enumeration_completeness == "unavailable" or classification_completeness == "unavailable":
        completeness = "unavailable"
    elif (
        enumeration_completeness != "complete"
        or classification_completeness != "complete"
        or unresolved_count > 0
        or unknown_exports_dicts
        or incomplete_reasons
        or interface_mismatch
    ):
        completeness = "incomplete"
    else:
        completeness = "complete"

    known_denominators = completeness == "complete"
    known_empty_api = known_denominators and reachable_canonical_total == 0

    crate_name = build.name or disc.crate_name
    pkg_name = package or crate_name
    impl_kind = implementation or _detect_implementation(disc)

    ev_id = evidence_identity
    if not ev_id:
        ev_payload = f"{pkg_name}|{crate_name}|{release}|{target}|{src_sha}|{lock_sha or 'none'}"
        ev_id = "sha256:" + hashlib.sha256(ev_payload.encode("utf-8")).hexdigest()[:16]

    return {
        "schema": SCHEMA_VERSION,
        "package": pkg_name,
        "crate": crate_name,
        "release": release,
        "implementation": impl_kind,
        "target": target,
        "cfg": cfg_ctx.summary(),
        "evidence_identity": ev_id,
        "source_tree_sha256": src_sha,
        "lock_sha256": lock_sha,
        "legacy_lock_path": lock_rel,
        "legacy_lock_status": lock_status,
        "enumeration_completeness": enumeration_completeness,
        "classification_completeness": classification_completeness,
        "scan_completeness": completeness,
        "known_denominators": known_denominators,
        "known_empty_api": known_empty_api,
        "incomplete_reasons": incomplete_reasons,
        "unknown_exports": unknown_exports_dicts,
        "compiler_reconciliation": disc.reconciliation,
        "build_trust": {
            "has_build_file": build.path is not None,
            "rule": build.rule,
            "name": build.name,
            "axioms": sorted(build.axioms),
            "unproved_modules": sorted(build.unproved),
            "proved": build.proved,
            "proves_on_build": build.proves_on_build,
            "inner_attrs": sorted(disc.inner_attrs),
            "has_allows_antt": has_allows,
        },
        "counts": {
            "reachable_canonical_total": reachable_canonical_total,
            "ensures_present": bucket_counts["ensures_present"],
            "requires_only": bucket_counts["requires_only"],
            "neither": bucket_counts["neither"],
            "unresolved": bucket_counts["unresolved"],
            "defined_public_total": defined_public_total,
            "defined_public_not_reachable": len(defined_pub_unreachable),
            "duplicate_export_aliases": duplicate_export_aliases,
            "reachable_types_total": sum(1 for t in reachable_types if t["kind"] not in ("const", "static")),
            "reachable_traits_total": len(reachable_traits),
            "reachable_trait_methods_total": reachable_trait_methods_total,
            "reachable_consts_total": reachable_consts_total,
            "total_marked_total": total_marked_total,
            "rust_dialect_total": rust_dialect_total,
        },
        "functions": reachable_fns,
        "defined_public_unreachable": defined_pub_unreachable,
        "types": reachable_types,
        "traits": reachable_traits,
        "diagnostics": {
            "missing_modules": disc.missing_modules,
            "macro_definitions": sorted(disc.macro_definitions, key=lambda d: (d["file"], d["line"], d["name"])),
            "macro_invocations": sorted(disc.macro_invocations, key=lambda d: (d["file"], d["line"], d["name"])),
            "unresolved_uses": sorted(disc.unresolved_uses, key=lambda d: (d["file"], d["line"], d["path"])),
            "cfg_unknowns": sorted(disc.cfg_unknowns, key=lambda d: (d["file"], d["line"], d["expr"])),
            "cycle_notes": sorted(set(disc.cycle_notes)),
        },
    }


# ---------------------------------------------------------------------------
# Diff & legacy lock reconciliation
# ---------------------------------------------------------------------------

def diff_inventories(
    base: dict,
    candidate: dict,
    *,
    legacy_lock_path: str | None = None,
    migration_preview: bool = False,
) -> dict:
    """Compare two `shed-contract-coverage-v1` inventories and detect drift.

    Never labels textual contract changes as "formal weakening": uses accurate labels
    such as `contract_text_changed_needs_review` and `postcondition_removed`.
    """
    base_fns = {f["canonical_id"]: f for f in base.get("functions", [])}
    cand_fns = {f["canonical_id"]: f for f in candidate.get("functions", [])}

    lock_entries = None
    lock_status = "not_present"
    if legacy_lock_path:
        if os.path.isfile(legacy_lock_path):
            try:
                with open(legacy_lock_path, encoding="utf-8") as fh:
                    lock_entries = legacy_lock.parse(fh.read())
                lock_status = "loaded"
            except Exception:
                lock_status = "error"
        else:
            lock_status = "missing"

    def in_legacy(cid: str) -> bool | None:
        if lock_entries is None:
            return None
        return f"item {cid}" in lock_entries

    changes: list[dict] = []

    def add_change(cid: str, kind: str, needs_review: bool, details: str, b_bucket: str | None = None, c_bucket: str | None = None, extra: dict | None = None):
        rec = {
            "canonical_id": cid,
            "change_kind": kind,
            "needs_review": needs_review,
            "details": details,
            "base_bucket": b_bucket,
            "candidate_bucket": c_bucket,
            "legacy_lock_covered": in_legacy(cid),
        }
        if extra:
            rec.update(extra)
        changes.append(rec)

    if base.get("scan_completeness") != candidate.get("scan_completeness"):
        add_change(
            "(crate)",
            "scan_completeness_changed",
            candidate.get("scan_completeness") != "complete",
            f"scan_completeness changed from {base.get('scan_completeness')} to {candidate.get('scan_completeness')}",
        )
    if base.get("unknown_exports", []) != candidate.get("unknown_exports", []):
        b_unk = {u["path"] for u in base.get("unknown_exports", [])}
        c_unk = {u["path"] for u in candidate.get("unknown_exports", [])}
        added_unk = sorted(c_unk - b_unk)
        removed_unk = sorted(b_unk - c_unk)
        add_change(
            "(crate)",
            "unknown_exports_changed",
            bool(added_unk),
            f"unknown_exports +{len(added_unk)} -{len(removed_unk)}",
            extra={"added": added_unk, "removed": removed_unk},
        )

    missed_canonical: list[str] = []
    missed_changed: list[str] = []

    all_ids = sorted(set(base_fns) | set(cand_fns))
    for cid in all_ids:
        bf = base_fns.get(cid)
        cf = cand_fns.get(cid)
        if lock_entries is not None and cf is not None and f"item {cid}" not in lock_entries:
            missed_canonical.append(cid)

        if bf is None and cf is not None:
            add_change(
                cid,
                "public_function_added",
                False,
                f"added reachable public function (export_paths={cf['export_paths']}, bucket={cf['bucket']})",
                None,
                cf["bucket"],
            )
            if cf["bucket"] in ("requires_only", "neither", "unresolved"):
                add_change(
                    cid,
                    "newly_uncovered_function",
                    True,
                    f"newly added public function has bucket `{cf['bucket']}` (no ensures clause)",
                    None,
                    cf["bucket"],
                )
            if lock_entries is not None and f"item {cid}" not in lock_entries:
                missed_changed.append(cid)
                add_change(
                    cid,
                    "legacy_lock_blind_spot",
                    True,
                    f"added reachable public function `{cid}` is absent from legacy CONTRACTS.lock",
                    None,
                    cf["bucket"],
                )
            continue

        if bf is not None and cf is None:
            add_change(
                cid,
                "public_function_removed",
                True,
                f"removed reachable public function (was export_paths={bf['export_paths']}, bucket={bf['bucket']})",
                bf["bucket"],
                None,
            )
            continue

        assert bf is not None and cf is not None
        fn_changed = False

        if bf["signature"] != cf["signature"]:
            fn_changed = True
            add_change(
                cid,
                "signature_changed",
                True,
                f"signature changed: `{bf['signature']}` -> `{cf['signature']}`",
                bf["bucket"],
                cf["bucket"],
            )

        if bf["export_paths"] != cf["export_paths"]:
            fn_changed = True
            add_change(
                cid,
                "export_paths_changed",
                True,
                f"export paths changed: {bf['export_paths']} -> {cf['export_paths']}",
                bf["bucket"],
                cf["bucket"],
                extra={"base_export_paths": bf["export_paths"], "candidate_export_paths": cf["export_paths"]},
            )

        b_ens = bf.get("ensures_clauses", [])
        c_ens = cf.get("ensures_clauses", [])
        b_req = bf.get("requires_clauses", [])
        c_req = cf.get("requires_clauses", [])
        b_oth = bf.get("other_clauses", [])
        c_oth = cf.get("other_clauses", [])
        b_inv = bf.get("type_invariants", [])
        c_inv = cf.get("type_invariants", [])

        if bf["bucket"] == "ensures_present" and cf["bucket"] != "ensures_present":
            fn_changed = True
            add_change(
                cid,
                "postcondition_removed",
                True,
                f"postcondition removed: bucket `{bf['bucket']}` -> `{cf['bucket']}` (removed {len(b_ens)} ensures clause(s))",
                bf["bucket"],
                cf["bucket"],
                extra={"removed_ensures": b_ens},
            )
        elif bf["bucket"] != "ensures_present" and cf["bucket"] == "ensures_present":
            fn_changed = True
            add_change(
                cid,
                "postcondition_added",
                False,
                f"postcondition added: bucket `{bf['bucket']}` -> `{cf['bucket']}` ({len(c_ens)} ensures clause(s))",
                bf["bucket"],
                cf["bucket"],
                extra={"added_ensures": c_ens},
            )
        elif b_ens != c_ens:
            fn_changed = True
            if len(c_ens) < len(b_ens):
                add_change(
                    cid,
                    "postcondition_removed",
                    True,
                    f"fewer ensures clauses: {len(b_ens)} -> {len(c_ens)}",
                    bf["bucket"],
                    cf["bucket"],
                    extra={"base_ensures": b_ens, "candidate_ensures": c_ens},
                )
            add_change(
                cid,
                "contract_text_changed_needs_review",
                True,
                "ensures clause text changed (textual difference only; manual/proof review required)",
                bf["bucket"],
                cf["bucket"],
                extra={"base_ensures": b_ens, "candidate_ensures": c_ens},
            )

        if b_req != c_req:
            fn_changed = True
            add_change(
                cid,
                "contract_text_changed_needs_review",
                True,
                "requires clause text changed (textual difference only; manual/proof review required)",
                bf["bucket"],
                cf["bucket"],
                extra={"base_requires": b_req, "candidate_requires": c_req},
            )

        if b_oth != c_oth or b_inv != c_inv:
            fn_changed = True
            add_change(
                cid,
                "contract_text_changed_needs_review",
                True,
                "other contract clauses or linked type invariants changed",
                bf["bucket"],
                cf["bucket"],
            )

        if bf.get("totality") != cf.get("totality"):
            fn_changed = True
            add_change(
                cid,
                "totality_changed",
                cf.get("totality") != "total",
                f"totality changed: `{bf.get('totality')}` -> `{cf.get('totality')}`",
                bf["bucket"],
                cf["bucket"],
            )

        b_trust = set(bf.get("explicit_trust", []))
        c_trust = set(cf.get("explicit_trust", []))
        added_trust = sorted(c_trust - b_trust)
        removed_trust = sorted(b_trust - c_trust)
        if added_trust:
            fn_changed = True
            add_change(
                cid,
                "trust_assumption_added",
                True,
                f"new trust assumption(s): {', '.join(added_trust)}",
                bf["bucket"],
                cf["bucket"],
                extra={"added_trust": added_trust},
            )
        if removed_trust:
            add_change(
                cid,
                "trust_assumption_removed",
                False,
                f"removed trust assumption(s): {', '.join(removed_trust)}",
                bf["bucket"],
                cf["bucket"],
                extra={"removed_trust": removed_trust},
            )

        bp = bf.get("proof_status", "unknown")
        cp = cf.get("proof_status", "unknown")
        if bp != cp:
            regressed = _PROOF_RANK.get(cp, 0) < _PROOF_RANK.get(bp, 0)
            add_change(
                cid,
                "proof_status_regressed" if regressed else "proof_status_changed",
                regressed,
                f"proof_status changed: `{bp}` -> `{cp}`",
                bf["bucket"],
                cf["bucket"],
            )

        # Explicitly flag legacy lock blind spots even when the legacy lock hash didn't change!
        if fn_changed and lock_entries is not None and f"item {cid}" not in lock_entries:
            missed_changed.append(cid)
            add_change(
                cid,
                "legacy_lock_blind_spot",
                True,
                f"changed reachable public function `{cid}` (exported as {cf['export_paths']}) is absent from legacy CONTRACTS.lock",
                bf["bucket"],
                cf["bucket"],
            )

    # Diff reachable types and their ghost invariants
    base_types = {t["canonical_id"]: t for t in base.get("types", [])}
    cand_types = {t["canonical_id"]: t for t in candidate.get("types", [])}
    for tid in sorted(set(base_types) | set(cand_types)):
        bt = base_types.get(tid)
        ct = cand_types.get(tid)
        if bt is None and ct is not None:
            add_change(
                tid,
                "public_type_added",
                False,
                f"added reachable public {ct.get('kind', 'type')} (export_paths={ct.get('export_paths', [])})",
            )
            continue
        if bt is not None and ct is None:
            add_change(
                tid,
                "public_type_removed",
                True,
                f"removed reachable public {bt.get('kind', 'type')} (was export_paths={bt.get('export_paths', [])})",
            )
            continue
        assert bt is not None and ct is not None
        if bt.get("export_paths", []) != ct.get("export_paths", []):
            add_change(
                tid,
                "type_export_paths_changed",
                True,
                f"type export paths changed: {bt.get('export_paths', [])} -> {ct.get('export_paths', [])}",
                extra={"base_export_paths": bt.get("export_paths", []), "candidate_export_paths": ct.get("export_paths", [])},
            )
        b_inv_map = {g["name"]: g["text"] for g in bt.get("ghost_invariants", [])}
        c_inv_map = {g["name"]: g["text"] for g in ct.get("ghost_invariants", [])}
        for gname in sorted(set(b_inv_map) | set(c_inv_map)):
            if gname not in c_inv_map:
                add_change(
                    tid,
                    "type_invariant_removed",
                    True,
                    f"ghost invariant `{gname}` removed from `{tid}`",
                    extra={"invariant": gname, "removed_text": b_inv_map[gname]},
                )
            elif gname not in b_inv_map:
                add_change(
                    tid,
                    "type_invariant_added",
                    False,
                    f"ghost invariant `{gname}` added to `{tid}`",
                    extra={"invariant": gname, "added_text": c_inv_map[gname]},
                )
            elif b_inv_map[gname] != c_inv_map[gname]:
                add_change(
                    tid,
                    "type_invariant_text_changed_needs_review",
                    True,
                    f"ghost invariant `{gname}` text changed on `{tid}` (textual difference only; manual/proof review required)",
                    extra={"invariant": gname, "base_text": b_inv_map[gname], "candidate_text": c_inv_map[gname]},
                )

    # Diff reachable traits and their method signatures/contracts
    base_traits = {t["canonical_id"]: t for t in base.get("traits", [])}
    cand_traits = {t["canonical_id"]: t for t in candidate.get("traits", [])}
    for tr_id in sorted(set(base_traits) | set(cand_traits)):
        btr = base_traits.get(tr_id)
        ctr = cand_traits.get(tr_id)
        if btr is None and ctr is not None:
            add_change(
                tr_id,
                "public_trait_added",
                False,
                f"added reachable public trait (export_paths={ctr.get('export_paths', [])})",
            )
            continue
        if btr is not None and ctr is None:
            add_change(
                tr_id,
                "public_trait_removed",
                True,
                f"removed reachable public trait (was export_paths={btr.get('export_paths', [])})",
            )
            continue
        assert btr is not None and ctr is not None
        if btr.get("export_paths", []) != ctr.get("export_paths", []):
            add_change(
                tr_id,
                "trait_export_paths_changed",
                True,
                f"trait export paths changed: {btr.get('export_paths', [])} -> {ctr.get('export_paths', [])}",
                extra={"base_export_paths": btr.get("export_paths", []), "candidate_export_paths": ctr.get("export_paths", [])},
            )
        b_methods = {m["name"]: m for m in btr.get("methods", [])}
        c_methods = {m["name"]: m for m in ctr.get("methods", [])}
        for mname in sorted(set(b_methods) | set(c_methods)):
            mid = f"{tr_id}::{mname}"
            bm = b_methods.get(mname)
            cm = c_methods.get(mname)
            if bm is None and cm is not None:
                add_change(mid, "trait_method_added", False, f"added trait method `{mid}`")
                continue
            if bm is not None and cm is None:
                add_change(mid, "trait_method_removed", True, f"removed trait method `{mid}`")
                continue
            assert bm is not None and cm is not None
            if bm.get("signature") != cm.get("signature"):
                add_change(
                    mid,
                    "trait_method_signature_changed",
                    True,
                    f"trait method signature changed: `{bm.get('signature')}` -> `{cm.get('signature')}`",
                )
            b_ens = bm.get("ensures_clauses", [])
            c_ens = cm.get("ensures_clauses", [])
            b_req = bm.get("requires_clauses", [])
            c_req = cm.get("requires_clauses", [])
            if b_ens and not c_ens:
                add_change(
                    mid,
                    "trait_method_postcondition_removed",
                    True,
                    f"trait method `{mid}` removed {len(b_ens)} ensures clause(s)",
                    extra={"removed_ensures": b_ens},
                )
            elif not b_ens and c_ens:
                add_change(
                    mid,
                    "trait_method_postcondition_added",
                    False,
                    f"trait method `{mid}` added {len(c_ens)} ensures clause(s)",
                    extra={"added_ensures": c_ens},
                )
            elif b_ens != c_ens:
                add_change(
                    mid,
                    "trait_method_contract_text_changed_needs_review",
                    True,
                    f"trait method `{mid}` ensures clause text changed (textual difference only; manual/proof review required)",
                    extra={"base_ensures": b_ens, "candidate_ensures": c_ens},
                )
            if b_req != c_req:
                add_change(
                    mid,
                    "trait_method_contract_text_changed_needs_review",
                    True,
                    f"trait method `{mid}` requires clause text changed (textual difference only; manual/proof review required)",
                    extra={"base_requires": b_req, "candidate_requires": c_req},
                )
            if bm.get("totality") != cm.get("totality"):
                add_change(
                    mid,
                    "trait_method_totality_changed",
                    cm.get("totality") != "total",
                    f"trait method `{mid}` totality changed: `{bm.get('totality')}` -> `{cm.get('totality')}`",
                )

    summary = {
        "total_changes": len(changes),
        "needs_review_count": sum(1 for c in changes if c["needs_review"]),
        "postcondition_removed_count": sum(1 for c in changes if c["change_kind"] in ("postcondition_removed", "trait_method_postcondition_removed")),
        "contract_text_changed_count": sum(1 for c in changes if c["change_kind"] in ("contract_text_changed_needs_review", "trait_method_contract_text_changed_needs_review", "type_invariant_text_changed_needs_review")),
        "newly_uncovered_count": sum(1 for c in changes if c["change_kind"] == "newly_uncovered_function"),
        "alias_changes_count": sum(1 for c in changes if c["change_kind"] in ("export_paths_changed", "type_export_paths_changed", "trait_export_paths_changed")),
        "trust_added_count": sum(1 for c in changes if c["change_kind"] == "trust_assumption_added"),
        "totality_changes_count": sum(1 for c in changes if c["change_kind"] in ("totality_changed", "trait_method_totality_changed")),
        "proof_regressions_count": sum(1 for c in changes if c["change_kind"] == "proof_status_regressed"),
        "legacy_lock_blind_spots_count": sum(1 for c in changes if c["change_kind"] == "legacy_lock_blind_spot"),
        "type_changes_count": sum(1 for c in changes if c["change_kind"].startswith(("public_type_", "type_"))),
        "trait_changes_count": sum(1 for c in changes if c["change_kind"].startswith(("public_trait_", "trait_"))),
    }

    result = {
        "schema": DIFF_SCHEMA_VERSION,
        "base": {
            "package": base.get("package"),
            "crate": base.get("crate"),
            "release": base.get("release"),
            "target": base.get("target"),
            "evidence_identity": base.get("evidence_identity"),
            "enumeration_completeness": base.get("enumeration_completeness", base.get("scan_completeness")),
            "classification_completeness": base.get("classification_completeness", base.get("scan_completeness")),
            "scan_completeness": base.get("scan_completeness"),
            "counts": base.get("counts"),
        },
        "candidate": {
            "package": candidate.get("package"),
            "crate": candidate.get("crate"),
            "release": candidate.get("release"),
            "target": candidate.get("target"),
            "evidence_identity": candidate.get("evidence_identity"),
            "enumeration_completeness": candidate.get("enumeration_completeness", candidate.get("scan_completeness")),
            "classification_completeness": candidate.get("classification_completeness", candidate.get("scan_completeness")),
            "scan_completeness": candidate.get("scan_completeness"),
            "counts": candidate.get("counts"),
        },
        "summary": summary,
        "needs_review": summary["needs_review_count"] > 0,
        "legacy_lock_reconciliation": {
            "provided": legacy_lock_path is not None,
            "path": os.path.basename(legacy_lock_path) if legacy_lock_path else None,
            "status": lock_status,
            "missed_canonical_ids": sorted(set(missed_canonical)),
            "missed_changed_ids": sorted(set(missed_changed)),
            "blind_spot_detected": bool(missed_canonical or missed_changed),
        },
        "changes": changes,
    }

    if migration_preview:
        legacy_item_keys = sorted(e.key for e in lock_entries.values() if e.kind == "item") if lock_entries else []
        cand_ids = sorted(cand_fns.keys())
        result["migration_preview"] = {
            "read_only": True,
            "note": "Preview only; no CONTRACTS.lock file was modified on disk.",
            "legacy_item_count": len(legacy_item_keys),
            "candidate_reachable_function_count": len(cand_ids),
            "would_add_reachable_functions": sorted(set(cand_ids) - set(legacy_item_keys)),
            "legacy_items_not_in_reachable_functions": sorted(set(legacy_item_keys) - set(cand_ids)),
            "alias_map": {cid: cand_fns[cid]["export_paths"] for cid in cand_ids if len(cand_fns[cid]["export_paths"]) > 1 or cand_fns[cid]["export_paths"] != [cid]},
        }

    return result


# ---------------------------------------------------------------------------
# Rendering helpers
# ---------------------------------------------------------------------------

def render_inventory_text(inv: dict) -> str:
    c = inv["counts"]
    enum_c = inv.get("enumeration_completeness", inv["scan_completeness"])
    class_c = inv.get("classification_completeness", inv["scan_completeness"])
    lines = [
        f"crate={inv['crate']} package={inv['package']} release={inv['release']} target={inv['target']}",
        f"implementation={inv['implementation']} scan_completeness={inv['scan_completeness']} "
        f"enumeration_completeness={enum_c} classification_completeness={class_c} "
        f"known_denominators={inv['known_denominators']} known_empty_api={inv['known_empty_api']}",
        f"reachable_canonical_total={c['reachable_canonical_total']} "
        f"(ensures_present={c['ensures_present']}, requires_only={c['requires_only']}, "
        f"neither={c['neither']}, unresolved={c['unresolved']})",
        f"defined_public_total={c['defined_public_total']} defined_public_not_reachable={c['defined_public_not_reachable']} "
        f"duplicate_export_aliases={c['duplicate_export_aliases']} total_marked={c['total_marked_total']}",
    ]
    if inv["incomplete_reasons"]:
        lines.append("incomplete_reasons: " + "; ".join(inv["incomplete_reasons"]))
    return "\n".join(lines) + "\n"


def render_inventory_md(inv: dict) -> str:
    c = inv["counts"]
    enum_c = inv.get("enumeration_completeness", inv["scan_completeness"])
    class_c = inv.get("classification_completeness", inv["scan_completeness"])
    lines = [
        f"# Contract coverage inventory: `{inv['crate']}`",
        "",
        "| Field | Value |",
        "|---|---|",
        f"| Schema | `{inv['schema']}` |",
        f"| Package / Crate / Release | `{inv['package']}` / `{inv['crate']}` / `{inv['release']}` |",
        f"| Implementation / Target | `{inv['implementation']}` / `{inv['target']}` |",
        f"| Scan completeness | `{inv['scan_completeness']}` (enumeration: `{enum_c}`, classification: `{class_c}`, known denominators: `{inv['known_denominators']}`) |",
        f"| Reachable canonical functions | {c['reachable_canonical_total']} |",
        f"| `ensures_present` / `requires_only` / `neither` / `unresolved` | {c['ensures_present']} / {c['requires_only']} / {c['neither']} / {c['unresolved']} |",
        f"| Defined public total / unreachable | {c['defined_public_total']} / {c['defined_public_not_reachable']} |",
        f"| Duplicate export aliases | {c['duplicate_export_aliases']} |",
        f"| `#[total]` marked (independent) | {c['total_marked_total']} |",
        "",
    ]
    if inv["unknown_exports"]:
        lines += ["## Unknown exports", ""]
        for u in inv["unknown_exports"]:
            lines.append(f"- `{u['kind']}` `{u['path']}` ({u['file']}:{u['line']}): {u['reason']}")
        lines.append("")
    return "\n".join(lines)


def render_diff_text(d: dict) -> str:
    s = d["summary"]
    lines = [
        f"diff: {d['base']['crate']} ({d['base']['release']}) -> {d['candidate']['crate']} ({d['candidate']['release']})",
        f"needs_review={d['needs_review']} total_changes={s['total_changes']} "
        f"postcondition_removed={s['postcondition_removed_count']} "
        f"contract_text_changed={s['contract_text_changed_count']} "
        f"newly_uncovered={s['newly_uncovered_count']} "
        f"legacy_blind_spots={s['legacy_lock_blind_spots_count']}",
    ]
    for ch in d["changes"]:
        flag = "REVIEW" if ch["needs_review"] else "INFO  "
        lines.append(f"  [{flag}] {ch['change_kind']} {ch['canonical_id']}: {ch['details']}")
    return "\n".join(lines) + "\n"


# ---------------------------------------------------------------------------
# CLI
# ---------------------------------------------------------------------------

def _parse_cfg_args(items: list[str]) -> dict[str, str | bool]:
    out: dict[str, str | bool] = {}
    for item in items:
        if "=" in item:
            k, v = item.split("=", 1)
            out[k.strip()] = v.strip().strip('"')
        else:
            out[item.strip()] = True
    return out


def _cmd_scan(argv: list[str]) -> int:
    ap = argparse.ArgumentParser(prog="coverage.py scan", description="Generate shed-contract-coverage-v1 JSON inventory.")
    ap.add_argument("crate", help="crate directory")
    ap.add_argument("--out", help="write output to file instead of stdout")
    ap.add_argument("--package", help="package name (default: crate name)")
    ap.add_argument("--release", default="unreleased", help="release version or pin")
    ap.add_argument("--implementation", help="implementation label (default: auto-detected)")
    ap.add_argument("--target", default="x86_64-linux", help="target scope for #[cfg(...)] evaluation")
    ap.add_argument("--evidence-id", help="explicit evidence identity")
    ap.add_argument("--legacy-lock", help="path to legacy CONTRACTS.lock (read-only)")
    ap.add_argument("--interface", help="optional compiler interface file (.rti or JSON)")
    ap.add_argument("--proof-evidence", help="optional proof evidence JSON")
    ap.add_argument("--features", help="comma-separated enabled features (marks feature set known)")
    ap.add_argument("--cfg", action="append", default=[], help="explicit cfg flag or key=value (repeatable)")
    ap.add_argument("--format", choices=("json", "text", "md"), default="json")
    a = ap.parse_args(argv)

    features_known = a.features is not None
    features = {f.strip() for f in (a.features or "").split(",") if f.strip()}
    inv = scan_crate(
        a.crate,
        package=a.package,
        release=a.release,
        implementation=a.implementation,
        target=a.target,
        evidence_identity=a.evidence_id,
        legacy_lock_path=a.legacy_lock,
        interface_path=a.interface,
        proof_evidence_path=a.proof_evidence,
        features=features,
        features_known=features_known,
        cfg_flags=_parse_cfg_args(a.cfg),
    )

    if a.format == "json":
        rendered = json.dumps(inv, indent=2, sort_keys=True, ensure_ascii=False) + "\n"
    elif a.format == "md":
        rendered = render_inventory_md(inv)
    else:
        rendered = render_inventory_text(inv)

    if a.out:
        os.makedirs(os.path.dirname(os.path.abspath(a.out)), exist_ok=True)
        with open(a.out, "w", encoding="utf-8") as fh:
            fh.write(rendered)
    else:
        sys.stdout.write(rendered)
    return 0


def _cmd_diff(argv: list[str]) -> int:
    ap = argparse.ArgumentParser(prog="coverage.py diff", description="Diff two coverage inventories.")
    ap.add_argument("--base", required=True, help="base inventory JSON")
    ap.add_argument("--candidate", required=True, help="candidate inventory JSON")
    ap.add_argument("--legacy-lock", help="optional legacy CONTRACTS.lock to reconcile against (read-only)")
    ap.add_argument("--migration-preview", action="store_true", help="include read-only lock migration preview")
    ap.add_argument("--format", choices=("json", "text"), default="json")
    ap.add_argument("--out", help="write output to file instead of stdout")
    ap.add_argument("--exit-code", action="store_true", help="exit 1 if needs_review is true")
    a = ap.parse_args(argv)

    with open(a.base, encoding="utf-8") as fh:
        base = json.load(fh)
    with open(a.candidate, encoding="utf-8") as fh:
        cand = json.load(fh)

    result = diff_inventories(
        base,
        cand,
        legacy_lock_path=a.legacy_lock,
        migration_preview=a.migration_preview,
    )
    rendered = (
        json.dumps(result, indent=2, sort_keys=True, ensure_ascii=False) + "\n"
        if a.format == "json"
        else render_diff_text(result)
    )
    if a.out:
        os.makedirs(os.path.dirname(os.path.abspath(a.out)), exist_ok=True)
        with open(a.out, "w", encoding="utf-8") as fh:
            fh.write(rendered)
    else:
        sys.stdout.write(rendered)
    return 1 if (a.exit_code and result["needs_review"]) else 0


def main(argv: list[str] | None = None) -> int:
    args = list(sys.argv[1:] if argv is None else argv)
    if args and args[0] == "diff":
        return _cmd_diff(args[1:])
    if args and args[0] == "scan":
        return _cmd_scan(args[1:])
    return _cmd_scan(args)


if __name__ == "__main__":
    sys.exit(main())
