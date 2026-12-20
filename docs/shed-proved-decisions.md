# Shed Dependency Decision Pipeline and Proved Kernels

This document maps the real dependency decision path in `tools/shed/` from manifest and lock inputs through resolution, verification, transitive evidence, archive packing, and catalog queries, and distinguishes what is checked by proved plain-Rattle kernels from what remains inside the Rust orchestration boundary or external trusted code.

## Scope and Current Status

The plain-Rattle library in `tools/shed/proved/` is a private Bazel subpackage (`//tools/shed/proved:shed_proved`) containing three checked decision kernels over bounded, normalized integer-indexed representations:

1. **Graph order certificate checker** (`tools/shed/proved/src/graph.rt`).
2. **Export resolution and physical crate name uniqueness checker** (`tools/shed/proved/src/export.rt`).
3. **Transitive closure certificate checker** (`tools/shed/proved/src/closure.rt`).

All proof-bearing logic is plain `.rt` with `#![targets("x86_64-linux")]`, explicit `#[total]` annotations, functional contracts, and checked AnTT `specs/` and `proofs/` without `dialect(Rust)`, foreign assumptions, `admit`, or added axioms.

The Rust CLI (`tools/shed`) continues to build and run offline via `cargo test --locked --offline` with zero Rattle bootstrap and only its existing `sha2` and `toml` dependencies. Binding the proved plain-Rattle checker into an explicit offline checked CLI path is tracked separately; until that binding is enabled, the legacy Rust CLI executes the Rust implementation directly and does not claim runtime enforcement by the plain-Rattle kernels.

## End-to-End Decision Path

```text
Shed.toml / Shed.lock
    │
    ├─► manifest.rs        load_workspace, validate_toolchain
    │
    ├─► graph.rs           resolve_plan, select_roots, resolve_crate_graph,
    │                      detect_cycle, topological_order, crate_topological_order
    │       │
    │       ├─► verify.rs      verify_workspace, parse_and_check_contracts_lock_content
    │       ├─► lockfile.rs    parse/render Shed.lock v1/v2, local crate evidence key
    │       ├─► evidence.rs    compute_transitive_evidence, verify_proof_reuse_key
    │       ├─► pack.rs        pack_workspace, lock_workspace, sync_locked
    │       └─► bazel_verify.rs  locked offline Bazel verification harness
    │
    ├─► catalog.rs         offline read-only snapshot validation & query layer
    │
    └─► main.rs            shed CLI dispatch (plan, verify, pack, lock, sync, catalog)
```

## Decision Table

| Decision | Source location | Representation | Policy / schema version | Error precedence (first failure wins) | Trust boundary |
|---|---|---|---|---|---|
| Workspace and member manifest load | `tools/shed/src/manifest.rs:349` (`load_workspace`) | Parsed TOML into `LoadedWorkspace`, `PackageManifest`, `CrateSpec` | Manifest schema (v1/v2) | I/O → TOML parse → schema/unknown key/missing field → ID/crate/version/path containment → duplicate member/ID/crate | Rust parsing & OS filesystem (unproved boundary) |
| Toolchain pin validation | `tools/shed/src/manifest.rs:1959` (`validate_toolchain`) | `ToolchainReport` (`rattle_commit`, `bazel_version`) | Workspace toolchain block | Missing/invalid field → mismatch vs expected pin | Rust string comparison; compiler binary identity not inspected here |
| Root selection and empty-graph policy | `tools/shed/src/graph.rs:514` (`select_roots`) | `requested_roots: &[String]` → sorted `Vec<String>` | Empty workspace/graph refused | Unknown requested root → `NoRoots` if workspace has zero packages | Rust implementation; matched by plain-Rattle `EmptyGraph` verdict |
| Package graph resolution & conflict checks | `tools/shed/src/graph.rs:84` (`resolve_plan`) | `BTreeMap<String, PackageManifest>`, `first_req`, `crate_owners` | Single active version per package ID in workspace | Version conflict → source/registry conflict → missing dep → identity mismatch → version mismatch → `DuplicateCrateName` | Rust implementation; physical crate name uniqueness mirrored in `export.rt` |
| Package cycle & topological ordering | `tools/shed/src/graph.rs:640` (`detect_cycle`), `:682` (`topological_order`) | `BTreeMap<String, PackageManifest>` | Strict dependency-before-dependent | DFS 3-color cycle (`CycleDetected`) → Kahn fallback (`CycleDetected`) | Rust implementation; crate-level order certificate checked by `graph.rt` |
| Explicit export selection | `tools/shed/src/graph.rs:277` (`resolve_explicit_export`) | `PackageManifest` + `export_name: &str` | `CrateExportPolicy::{Public, Private}` | Missing export (`MissingCrateTarget`) → private export (`PrivateCrateDependency`) | Rust implementation; exact policy proved in `export.rt` (with added `version_id` distinction) |
| Unqualified export selection | `tools/shed/src/graph.rs:297` (`resolve_unqualified_export`) | Sorted `public_exports()` + `default_export` | Shed multi-crate export policy | 0 public (`NoPublicExports`) → 1 public (accepted) → >1 public without valid `default_export` (`AmbiguousPackageExport`) | Rust implementation; exact policy proved in `export.rt` (also separates `NoDefaultExport` vs `AmbiguousExport`) |
| Intra-package & cross-package crate graph | `tools/shed/src/graph.rs:329` (`resolve_crate_graph`) | `CrateKey = (pkg_id, crate_name)` | Local deps may be private; external deps must be public and in `[dependencies."pkg"].exports` if specified | Explicit export check → missing local dep → undeclared external pkg → export resolution → `CrateExportNotSelected` → `CrateCycleDetected` | Rust implementation; order, export, and closure certificates proved in `tools/shed/proved/` |
| Preflight policy & contract-lock check | `tools/shed/src/verify.rs:28` (`verify_workspace`), `:149` (`parse_and_check_contracts_lock_content`) | `VerificationReport` (`proof_verdict = "not-run-in-m0"`, `signed = false`, `authorizes_publish = false`) | Policy `allowed_kinds`, `require_contract_locks`, `# contracts-lock 1` | Allowed kind → source root exists → lock required/present → header/crate name/item count | Rust preflight only; never fabricates a Bazel proof verdict |
| Local crate evidence key | `tools/shed/src/lockfile.rs:312` (`compute_crate_evidence_key_sha256`) | SHA-256 hex digest over crate tree, metadata, direct edge names, lock digest, legal files, toolchain pins | `LOCK_SCHEMA_VERSION = 1`, `LOCK_SCHEMA_VERSION_V2 = 2` | Local only; does not cover transitive implementation changes | Rust SHA-256 computation (digests treated as opaque inputs) |
| Transitive evidence & proof reuse key | `tools/shed/src/evidence.rs:395` (`compute_transitive_evidence`), `:622` (`verify_proof_reuse_key`) | `TransitiveEvidenceReport`, `CrateTransitiveEvidence`, `PackageAdmissionBinding` | `TRANSITIVE_EVIDENCE_SCHEMA = 1` (`shed-transitive-evidence-v1`) | Toolchain field validity → commit/bazel match → recipe hex → missing dep → cycle → local key refused as action key → digest match | Rust hashing and comparison; digests are opaque inputs and do not prove semantic equivalence |
| Packing, locking, and locked sync | `tools/shed/src/pack.rs:93` (`pack_workspace`), `:178` (`lock_workspace`), `:255` (`sync_locked`) | Deterministic archives, `Shed.lock`, staged workspace dir | `Shed.lock` v1/v2 | Symlink/boundary containment → undeclared files → archive/stage drift → lock drift | Rust filesystem & archive handling |
| Catalog snapshot validation & queries | `tools/shed/src/catalog.rs:1220` (`validate`), `:2038`–`:3539` (`query_*`) | `CatalogSnapshot`, `QueryResponse` (64 KiB cap) | `CATALOG_SNAPSHOT_SCHEMA = 1`, `CATALOG_QUERY_SCHEMA = 2`, `CORPUS_SCHEMA = 1` | Input validation → snapshot lookup → conservative verdict (`Listed`, `Tested`, `Proved`) | Rust read-only query layer (shared with MCP) |
| CLI dispatch | `tools/shed/src/main.rs:41` (`main`) | Subcommands `plan`, `verify`, `pack`, `lock`, `sync`, `catalog`, etc. | CLI flag parsing | Subcommand validation → delegates to library modules above | Rust CLI wrapper; no automatic execution of `tools/shed/proved/` yet |

## Trust Boundaries

### 1. Proved Plain-Rattle Decision Kernels (`tools/shed/proved/`)

These kernels operate on normalized, bounded integer-indexed data (`MAX_CRATES = 256`, `MAX_EDGES = 1024`, `MAX_ROOTS = 64`, `MAX_PACKAGES = 128`). Inputs outside those bounds return an explicit `Unsupported` verdict without truncation.

- **Graph order checker (`graph.rt`)**: Checks a proposed dependency-first topological order `order[0..n]` against declared edges and roots. Proved equivalent (`Accept <-> ValidGraphOrder`) to an independently written AnTT predicate covering exact-once occurrence of every crate `0..n` (including isolated private helpers), valid package/root/edge bounds, strict dependency-before-dependent ordering, and empty-graph refusal (`EmptyGraph`). Acyclicity (no self-edge and no directed cycle of any length) follows as a proved corollary.
- **Export resolution checker (`export.rt`)**: Checks a proposed crate selection for a dependency request over `(package_id, version_id, export_name_id, is_public, is_default_export, physical_crate_name_id)`. Proved equivalent (`Accept <-> ValidExportSelection`) covering local same-package/same-version private helper access, cross-package private export refusal (`PrivateExportRefused`), missing export (`MissingExport`), duplicate export (`DuplicateExport`), single-public vs unique-default vs `NoDefaultExport` vs `AmbiguousExport`, version distinction, and graph-wide physical crate name collision refusal (`DuplicatePhysicalCrateName`).
- **Transitive closure checker (`closure.rt`)**: Checks a proposed reachability certificate `(in_closure, reach_rank)` against `(n_crates, edges, roots)`. Proved to enforce both inclusion (`in_closure[c] == true -> Reachable edges roots c`, via strong induction on `reach_rank`) and completeness (`Reachable edges roots c -> in_closure[c] == true`), as well as exact equivalence with `ValidClosureCert`. Unselected roots and unused private helpers remain excluded, while reachable private helpers are included.

### 2. Rust Orchestration, Parsing, Hashing, and I/O Boundary

The following remain in Rust (`tools/shed/src/`) and are **not** proved by Rattle/AnTT:

- Reading TOML manifests, lockfiles, archives, and contract lock files from disk and enforcing symlink/path containment.
- Mapping string identifiers (`package_id`, `version`, `export_name`, `physical_crate_name`) to bounded integer indices (`u32`). The uniqueness and bijectivity of that normalization step is a separate extraction obligation; the proved kernels assume only the normalized tables supplied to them.
- Constructing node lists, edge lists, root sets, and candidate certificates/orders.
- Computing SHA-256 digests (`tools/shed/src/sha256.rs`). Digests are treated strictly as opaque equality-comparable values; no cryptographic collision-resistance or semantic-equivalence claims are made.
- Formatting text, TOML, and JSON outputs and serving read-only catalog queries.

### 3. External / Unproved / Trusted Code

- The Rattle compiler and AnTT proof checker used to verify and compile `tools/shed/proved/`.
- Bazel (`MODULE.bazel` / `rattle` module override) for building and executing verification actions.
- The host OS, kernel, and filesystem.
- Any external signing or attestation trust root (not implemented here; all reports emit `signed = false` and `authorizes_publish = false`).

## Intentional Model Differences from Legacy `graph.rs`

1. **Package versions in export resolution**: Legacy `resolve_plan` stores one active `PackageManifest` per package ID in `resolved_pkgs`. The proved `export.rt` kernel carries `version_id` on every crate and request so two versions of the same `package_id` are treated as cross-package boundaries and can never silently grant private helper access across versions.
2. **Distinguishing `NoDefaultExport` from `AmbiguousExport`**: When a target package/version has multiple public exports, legacy `resolve_unqualified_export` returns `AmbiguousPackageExport` whenever no matching `default_export` is found. The proved `export.rt` kernel distinguishes zero defaults (`NoDefaultExport`) from multiple defaults (`AmbiguousExport`).
3. **Empty graph policy**: Matching `select_roots` in `tools/shed/src/graph.rs:514-540`, both `graph.rt` and `closure.rt` explicitly refuse empty crate sets or empty root sets (`EmptyGraph`).
4. **Duplicate export names**: `export.rt` explicitly checks for duplicate `export_name_id` within the same `(package_id, version_id)` (`DuplicateExport`), in addition to graph-wide physical crate name collisions (`DuplicatePhysicalCrateName`).
