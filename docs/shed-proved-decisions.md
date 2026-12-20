# Shed Dependency Decision Pipeline and Proved Kernels

This document maps the real dependency decision path in `tools/shed/` from manifest and lock inputs through resolution, verification, transitive evidence, archive packing, and catalog queries, and distinguishes what is checked by proved plain-Rattle kernels from what remains inside the Rust orchestration boundary or external trusted code.

## Scope and Current Status

The plain-Rattle subpackage `tools/shed/proved/` contains:

1. **Proved decision library (`//tools/shed/proved:shed_proved`):** six `#[total]` plain-`.rt` kernels with checked AnTT specifications and proofs (`contracts`, `theorem`, `typing`):
   - Graph order certificate checker (`tools/shed/proved/src/graph.rt`)
   - Export resolution and physical crate name uniqueness checker (`tools/shed/proved/src/export.rt`)
   - Transitive closure certificate checker (`tools/shed/proved/src/closure.rt`)
   - Evidence reuse identity checker across 11 opaque dimensions (`tools/shed/proved/src/reuse.rt`)
   - Policy aggregation kernel preserving `Listed` / `Tested` / `Proved` / `Unknown` / `Unsupported` / `Refused` (`tools/shed/proved/src/policy.rt`)
   - Coverage totals and partition-disjointness checker (`tools/shed/proved/src/coverage_check.rt`)
2. **Proved binary gate (`//tools/shed/proved/gate:shed_proved_gate`):** a linked plain-Rattle executable with a full compiler verdict (`shed_proved_gate.verdict`) that parses the bounded ASCII `SG1 ... Z` protocol from stdin (`G`, `E`, `C`, `R`, `P`, `V`), invokes all six proved kernels, and emits structured `ACCEPT` / `REJECT` / `PARSE_ERROR` lines with exit codes `0` / `1` / `2`.
3. **Explicit offline opt-in Rust bridge (`tools/shed/src/proved_gate.rs`):** invoked only when `--proved-gate <path>` is passed to `shed verify`. Legacy `shed verify` and `shed plan` stay unchanged when `--proved-gate` is omitted. Hosted MCP remains strictly read-only with no process execution or on-request proof building.

All proof-bearing logic is plain `.rt` with `#![targets("x86_64-linux")]`, explicit `#[total]` annotations, functional contracts, and checked AnTT `specs/` and `proofs/` without `dialect(Rust)`, foreign assumptions, `admit`, or added axioms. The Rust CLI (`tools/shed`) continues to build and run offline via `cargo test --locked --offline` with zero Rattle bootstrap and only its existing `sha2` and `toml` dependencies.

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
    │       ├─► proved_gate.rs (opt-in --proved-gate <bin> only) SG1 normalization + fail-closed exec
    │       │       └─► tools/shed/proved/gate/src/main.rt (proved binary verdict)
    │       │               └─► tools/shed/proved/src/{graph,export,closure,reuse,policy,coverage_check}.rt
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
| Transitive evidence & proof reuse key | `tools/shed/src/evidence.rs:395` (`compute_transitive_evidence`), `:622` (`verify_proof_reuse_key`) | `TransitiveEvidenceReport`, `CrateTransitiveEvidence`, `PackageAdmissionBinding` | `TRANSITIVE_EVIDENCE_SCHEMA = 1` (`shed-transitive-evidence-v1`) | Toolchain field validity → commit/bazel match → recipe hex → missing dep → cycle → local key refused as action key → digest match | Rust hashing and comparison; 11-dimension exact equality proved in `reuse.rt` (digests opaque, no semantic-equivalence claims) |
| Policy aggregation | `tools/shed/proved/src/policy.rt` (`aggregate_policy`) | `PolicyEntry` with 64-bit `assumptions`, `unproved`, `foreign_rules`, `reason` masks + `EvidenceTier` | Diagnostic only (`auto_approved = false`) | Over-bound → empty closure → monotonic join (`Refused` > `Unsupported` > `Unknown` > `Listed` > `Tested` > `Proved`) | Proved plain-Rattle kernel; never grants or mutates human review tiers |
| Opt-in proved gate bridge | `tools/shed/src/proved_gate.rs` (`verify_workspace_with_proved_gate`) | `SG1` ASCII token stream → `ProvedGateReport` bound to `gate_bin_sha256`, `payload_sha256`, `binding_context`, and `reusable_input_digest` | `SG1`, `PROVED_POLICY_VERSION = 1` | Unavailable/non-file binary → spawn/I/O error → stdout (`256 KiB`)/stderr (`64 KiB`) overflow or timeout (`10s`) with `kill()`/`wait()` teardown → non-zero exit → truncated/malformed/NUL/CR/blank output → line-count mismatch → exact ordered typed reply or policy field mismatch (`auto_approved` must be `0`) | Rust extraction & subprocess execution; fails closed, never silently falls back |
| Packing, locking, and locked sync | `tools/shed/src/pack.rs:93` (`pack_workspace`), `:178` (`lock_workspace`), `:255` (`sync_locked`) | Deterministic archives, `Shed.lock`, staged workspace dir | `Shed.lock` v1/v2 | Symlink/boundary containment → undeclared files → archive/stage drift → lock drift | Rust filesystem & archive handling |
| Catalog snapshot validation & queries | `tools/shed/src/catalog.rs:1220` (`validate`), `:2038`–`:3539` (`query_*`) | `CatalogSnapshot`, `QueryResponse` (64 KiB cap) | `CATALOG_SNAPSHOT_SCHEMA = 1`, `CATALOG_QUERY_SCHEMA = 2`, `CORPUS_SCHEMA = 1` | Input validation → snapshot lookup → conservative verdict (`Listed`, `Tested`, `Proved`) | Rust read-only query layer (shared with MCP) |
| CLI dispatch | `tools/shed/src/main.rs:41` (`main`) | Subcommands `plan`, `verify`, `pack`, `lock`, `sync`, `catalog`, etc. | CLI flag parsing | Subcommand validation → delegates to library modules above | Rust CLI wrapper; proved gate runs only when `--proved-gate <bin>` is explicitly passed |

## Boundary Audit

| Step | Component / owner | Proved? | What is established vs assumed |
|---|---|---|---|
| Read original `Shed.toml` / `Shed.lock` | `tools/shed/src/manifest.rs`, `lockfile.rs` (Rust) | No (tested) | OS filesystem reads, TOML parsing, and symlink containment |
| Map string names/IDs/versions to `u32` | `tools/shed/src/proved_gate.rs` (`Interner`, Rust) | No (tested) | Deterministic sorted interning; uniqueness/bijectivity is trusted at the extraction boundary |
| Enumerate nodes, edges, roots, closure witness | `tools/shed/src/graph.rs` + `proved_gate.rs` (Rust) | No (tested) | A checker given the same faulty projection twice cannot detect a dropped edge; independent extraction controls verify agreement directly against `Shed.toml` |
| Check order, export, closure, reuse, policy | `tools/shed/proved/src/*.rt` (plain Rattle + AnTT) | **Yes (library proof)** | Full soundness, completeness, acyclicity, private-helper non-leak, exact reachability, 11-dimension non-inheritance, and union/refusal monotonicity |
| Parse `SG1` tokens and dispatch kernels | `tools/shed/proved/gate/src/main.rt` (plain Rattle) | **Yes (binary verdict)** | `#[total]` parser, bounds safety, overflow safety, and termination; only stdin/stdout syscalls in `main` are `#[unconfined]` |
| Execute gate binary and verify output | `tools/shed/src/proved_gate.rs` (Rust) | No (tested) | Exact ordered typed reply verification for every emitted check and final `VERDICT ACCEPT checks=<N>`, bounded stdout (`256 KiB`) / stderr (`64 KiB`), execution timeout (`10s`) with `kill()`/`wait()` teardown, and separate binding of `payload_sha256` (topology) vs `reusable_input_digest` (manifest, lock `null`, per-crate sources, closure, static data, toolchain, assumptions, policy version, `gate_bin_sha256`) |
| External toolchain & signing | Rattle compiler, AnTT checker, Bazel, host OS | Trusted external | No cryptographic signing or publication authorization (`signed = false`, `authorizes_publish = false`) |

### `G / E / C / P / R / V` Execution Ledger

| Check | Kernel | Executed in `shed verify --proved-gate`? | Scope / requirement |
|---|---|---|---|
| `G` | `graph::check_order` | **Yes (`checks_executed`)** | Always executed for the normalized crate graph order certificate |
| `E` | `export::check_export` | **Yes (`checks_executed`)** | Executed once for every cross-package dependency edge, preserving raw implicit (`has_requested_export = 0`) vs explicit (`has_requested_export = 1`) intent before target selection (`0` checks on single-crate/zero-cross-edge packages) |
| `C` | `closure::check_closure` | **Yes (`checks_executed`)** | Always executed for transitive closure reachability from selected roots (unused private helpers stay outside the closure) |
| `P` | `policy::aggregate_policy` | **Yes (`checks_executed`)** | Always executed over real per-crate facts (`kind`, `rattle_std`, `const_eval`, contract lock status, workspace policy flags); `PureRattle` preflight maps to `Listed` (never `Proved`), `RustDialect` / `RattleBinary` map to `Unknown`, `ForeignFfi` maps to `Unsupported`, `auto_approved` is always `false` |
| `R` | `reuse::check_reuse` | **No (`checks_standalone`)** | Standalone in `shed_proved_gate` only; requires cached vs requested 11-dimension locked evidence records not supplied during workspace preflight |
| `V` | `coverage_check::check_coverage` | **No (`checks_standalone`)** | Standalone in `shed_proved_gate` only; requires a `shed-contract-coverage-v1` inventory not supplied during workspace preflight |

### Separate Binding Context vs Topology Digest

Single-crate packages with no dependencies share the same graph topology digest (`payload_sha256`). Any reusable result is therefore bound separately via `binding_context` and `reusable_input_digest` over:

- `manifest_sha256` (root `Shed.toml` SHA-256)
- `lock_sha256` (`null` during workspace preflight — never fabricated)
- `per_crate_source_digests` (sorted `(crate_id, source_tree_sha256)` including each package's `Shed.toml`, crate source tree, contract lock, and effective declared data files)
- `transitive_closure_sha256` (ordered over crates, their source digests, and resolved dependencies)
- `static_data_sha256` (sorted declared static data file digests; domain-separated empty digest when none)
- `toolchain` (`impl_id`, `compiler_revision`, `target_triple`, `bazel_version`)
- `assumptions_mask`, `policy_version`, `gate_bin_sha256`
- `preflight_only: true`, `locked_artifact_verified: false`

### Policy Bitmasks and Unobservable Preflight Facts

- `assumptions_mask`: bit 0 `rattle_std`, bit 1 `const_eval`, bit 2 `allow_package_axioms`, bit 3 `allow_package_unproved_modules`
- `unproved_mask`: bit 0 `no_bazel_proof_run`, bit 1 `rust_dialect`, bit 2 `binary_kind`, bit 3 `no_contract_lock`, bit 4 `candidate_contract_lock`
- `foreign_rules_mask`: bit 0 `foreign_ffi`
- `reason_mask`: bit 0 `no_contract_lock`, bit 1 `candidate_unreviewed`, bit 2 `locked_preflight_only`, bit 3 `rust_dialect`, bit 4 `foreign_ffi`, bit 5 `binary_kind`

Facts not observable during workspace preflight are explicitly emitted in `unknown_facts` (`bazel_proof_verdict_not_run`, `locked_artifact_digest_unavailable_in_preflight`, `contract_coverage_inventory_not_supplied`, `evidence_reuse_records_not_supplied`, `compiler_binary_identity_not_inspected`, plus kind/lock indicators when present).

### Artifact Layers (Reported Separately)

1. **Library proof:** `shed_proved.contracts`, `shed_proved.theorem`, `shed_proved.typing` covering the six decision kernels and all AnTT theorems.
2. **Binary verdict:** `shed_proved_gate.verdict` emitted by Rattle when verifying and linking `//tools/shed/proved/gate:shed_proved_gate`.
3. **Executed artifact:** Standalone native Linux executable invoked via stdin/stdout, identified by its SHA-256 digest (`gate_bin_sha256`).
4. **Rust bridge:** `tools/shed/src/proved_gate.rs` normalizing real Shed plans and failing closed on any disagreement or error.

## Trust Boundary Notes and Intentional Differences

1. **Package versions in export resolution:** Legacy `resolve_plan` stores one active `PackageManifest` per package ID in `resolved_pkgs`. The proved `export.rt` kernel carries `version_id` on every crate and request so two versions of the same `package_id` are treated as cross-package boundaries and can never silently grant private helper access across versions.
2. **Distinguishing `NoDefaultExport` from `AmbiguousExport`:** Legacy `resolve_unqualified_export` returns `AmbiguousPackageExport` whenever multiple public exports lack a valid `default_export`. The proved `export.rt` kernel distinguishes zero defaults (`NoDefaultExport`) from multiple defaults (`AmbiguousExport`).
3. **Empty graph policy:** Matching `select_roots` in `tools/shed/src/graph.rs:514-540`, both `graph.rt` and `closure.rt` explicitly refuse empty crate sets or empty root sets (`EmptyGraph`).
4. **Duplicate export names:** `export.rt` explicitly checks for duplicate `export_name_id` within the same `(package_id, version_id)` (`DuplicateExport`), in addition to graph-wide physical crate name collisions (`DuplicatePhysicalCrateName`).
5. **Opaque digests and reuse:** `reuse.rt` compares 11 opaque `u32` identity tokens (`source_id`, `closure_id`, `impl_id`, `impl_rev`, `checker_id`, `target_id`, `flags_id`, `rules_id`, `assumptions_id`, `policy_id`, `data_id`). Matching tokens never establish semantic equivalence or behavior preservation, and proof reuse is strictly independent of admission and legal notice status.
6. **Over-bound inputs:** Explicit bounds (`MAX_CRATES = 256`, `MAX_EDGES = 1024`, `MAX_ROOTS = 64`, `MAX_PACKAGES = 128`) are checked without truncation; over-bound inputs return `Unsupported` / `UnsupportedBound`.
7. **Coverage checker boundary (cannot establish parser completeness):** `coverage_check.rt` proves exact arithmetic conservation (`ensures_present + requires_only + neither + unresolved == reachable_canonical_total`), canonical ID uniqueness and partition disjointness across the four buckets, exclusion of `duplicate_export_aliases`, unknown propagation (`unresolved > 0 || unknown_exports_count > 0 || incomplete_reasons_count > 0` refuses `Complete` with `IncompleteRequired` and refuses `known_empty_api == true` with `EmptyApiWithUnknowns`), and strict `known_empty_api` checks. Checking these invariants over a serialized inventory **cannot establish parser completeness**: public exports or items silently dropped by a source scanner before serialization are invisible to the arithmetic checker. Establishing parser completeness requires independent reconciliation against compiler interface metadata (such as `.rti`).
8. **Decision precedence and order-invariance theorems:** `Graph.antt` proves strict deterministic failure precedence (`Unsupported` > `EmptyGraph` > `InvalidNodeCount` > `BadPackageId` > `BadRootIndex` > `BadOrderLength` > `OrderOutOfBounds` > permutation failures > edge errors, and `EdgeOutOfBounds` > `SelfEdge` > `OrderViolation`). `Policy.antt` proves `join_tier_spec` is commutative, associative, and idempotent with strict precedence `Refused > Unsupported > Unknown > Listed > Tested > Proved`, plus full `fold_step` swap invariance (`fold_step (fold_step acc a) b ≡ fold_step (fold_step acc b) a`) using `native.Bits.digit_laws` and bit-extensionality.
