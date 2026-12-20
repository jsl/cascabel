# Shed Design

Shed is a local-first, verification-aware package manifest and planning layer for Rattle crates, piloted in the Cascabel monorepo.

This document specifies the package identity model, manifest schema, trust and toolchain boundary, hosting decision, and the ordered milestones (M0, M1, M2).

## Goals and Non-Goals

Shed exists so that pure Rattle libraries such as `shed/civil`, `shed/money`, `shed/pdf`, and `shed/xlsx` can be declared, resolved, packed, replayed offline, and verified by external consumers without pulling in the Cascabel web framework or server targets.

What Shed does **not** do in M0/M1:

- No network fetches during planning or verification, no cloud deployment, no DNS changes, and no package upload or publishing services.
- No second dependency solver or version-range solver; dependencies use exact versions.
- No execution of package-supplied repository rules or build scripts.
- No implicit crate renaming, aliasing, or fallback between registries.
- No fabricated verification verdicts or signatures: a graph plan never authorizes publishing and never claims a proof verdict.

## Package Identity and Crate Names

Every Shed package carries two distinct, explicit identifiers:

1. **Publisher-scoped package ID** (`publisher/name`), such as `shed/civil`. The publisher establishes who maintains the release; there are no new generic registry-wide unscoped names.
2. **Globally unique Rattle crate name** (`crate_name`), such as `cascabel_civil`.

The pinned Rattle compiler identifies each crate by its target name alone (`@rattle//bazel:rules.bzl`). Consequently:

- Two distinct package IDs that resolve to the same `crate_name` **must be rejected**.
- A single resolved graph may contain at most one version, one source, and one registry per package ID and per `crate_name`. Conflicting versions, sources, or registries are refused.
- The `cascabel_` prefix on existing crate names is preserved solely for import compatibility. It does **not** imply a dependency on the Cascabel web framework; dependencies alone determine whether a package needs framework targets. Consumers generating a PDF or spreadsheet do not need a web server.

The `shed/` publisher maintains the framework-independent pilot libraries. Reserve
`cascabel/` for integrations that actually depend on the framework, such as a
future `cascabel/xlsx-lists` adapter. The existing adapter remains outside the
pilot. A third-party publisher can use its own namespace for a standalone package.

## Pilot Scope and Package Inventory

The document pilot uses civil, money, PDF and XLSX. JSON and WebSocket framing are independent packages that can be verified without the document graph.

| Package ID | Rattle crate | Bazel label | Direct package dependencies | Contract lock status |
| --- | --- | --- | --- | --- |
| `shed/civil` | `cascabel_civil` | `//civil:cascabel_civil` | none | candidate needs human review (no approved `civil/CONTRACTS.lock`) |
| `shed/money` | `cascabel_money` | `//money:cascabel_money` | none | `money/CONTRACTS.lock` (122 items) |
| `shed/pdf` | `cascabel_pdf` | `//pdf:cascabel_pdf` | `shed/civil` | `pdf/CONTRACTS.lock` (142 items) |
| `shed/xlsx` | `cascabel_xlsx` | `//xlsx:cascabel_xlsx` | `shed/civil`, `shed/money` | `xlsx/CONTRACTS.lock` (74 items) |
| `shed/json` | `cascabel_json` | `//json:cascabel_json` | none | `json/CONTRACTS.lock` (47 items) |
| `shed/ws` | `cascabel_ws` | `//ws:cascabel_ws` | none | `ws/CONTRACTS.lock` (46 items) |
| `shed/csv` | `cascabel_csv` | `//csv:cascabel_csv` | none | `csv/CONTRACTS.lock` (14 items, export only) |

All seven packages depend on Rattle `std` (`@rattle//library/std`), are dual-licensed `MIT OR Apache-2.0`, and have crate root `src/lib.rt`.

### Packaging Cascabel libraries

The goal is for every reusable Cascabel library to be consumable through Shed.
Give each library an explicit manifest and dependency graph. Keep optional
database, network and platform adapters separate so applications can choose
which native dependencies and assumptions to accept. Keep framework-specific
types in framework packages. Examples and binaries exercise packages as consumers.

For each release, compare the packed sources and dependency closure with the
reviewed revision, including licenses and notices. Require the same human
contract review and behavior checks for first-party and external code.
Record any foreign calls, unproved modules and toolchain assumptions.
Keep unsupported packages out of the pure library path until Shed can
represent and check their requirements.

Use `shed verify --bazel --locked --libraries-only` for selected reviewed
pure workspace libraries. It compares the pack to the trusted source graph
and generates the library targets without requiring the report example.
Run a consumer test separately. See the [CLI guide](../tools/shed/README.md#verify-selected-libraries).

### Explicit Exclusions

Only the named pure targets above are in scope. The following are explicitly excluded from the pilot packages:

- Subpackages and IO/framework shells: `civil/tz`, `civil/shell`, `money/decl`, `xlsx/lists`.
- Test suites, negative compile fixtures, examples, and helper scripts: `tests/`, `examples/`, `broken/`, `scripts/`.
- Server integrations, which remain in separate adapter targets.

If a server-specific type or theorem appears in a package's dependency closure, it is treated as a real dependency and disqualifies the package from being pure. An external binary importing both `shed/pdf` and `shed/xlsx` must resolve `shed/civil` once and build without any server target.

## Manifest Schema

Shed uses strict TOML manifests (`Shed.toml`). Unknown keys in any table are rejected. All paths are repository-relative or manifest-relative POSIX paths (no leading `/`, no backslashes, no NUL bytes). Lexical normalization and canonical symlink checks reject any path that escapes its allowed boundary:

- Workspace-level paths (`[workspace].members`, `[toolchain].module_bazel`, `[toolchain].bazelversion_file`, `[registries.*].path`) must stay inside the workspace root.
- Package-local paths (`[package].source_root`, `[package].exclude`, `[contracts].lock`) must stay inside the package directory.
- Manifest-relative dependency paths (`[dependencies.*].path`) must stay inside the consuming workspace root.

### Workspace / Consumer Root Manifest (`Shed.toml`)

A root `Shed.toml` supports both a multi-package workspace (such as the Cascabel repository) and an external consumer project (which may declare a root `[package]` alongside or instead of `[workspace]`):

```toml
schema = 1

[workspace]
name = "shed"
members = ["civil", "money", "pdf", "xlsx", "json", "ws", "csv"]

[toolchain]
rattle_commit = "3237c1496bb7566637d2bacf51c67d8c984d4e56"
bazel_version = "9.3.1"
module_bazel = "MODULE.bazel"
bazelversion_file = ".bazelversion"

[policy]
require_contract_locks = true
allow_package_axioms = false
allow_package_unproved_modules = false
allowed_kinds = ["pure-rattle"]
```

An external consumer workspace outside Cascabel uses the same schema and CLI:

- It declares its own `[toolchain]` pin and `[policy]`.
- It may declare a root `[package]` (for example `kind = "rattle-binary"`) with `[dependencies]` pointing to local workspace members, workspace-contained `path` dependencies, or a local offline curated `[registries]` directory.
- Member packages and dependencies **cannot** declare `[policy]` or `[toolchain]` sections; unknown-section rejection enforces structurally that a dependency cannot relax the consuming workspace's trust policy or toolchain pin.

### Package Manifest (`<dir>/Shed.toml`)

```toml
schema = 1

[package]
id = "shed/pdf"
crate_name = "cascabel_pdf"
version = "0.1.0"
license = "MIT OR Apache-2.0"
kind = "pure-rattle"
source_root = "src/lib.rt"
bazel_target = "//pdf:cascabel_pdf"
rattle_std = true
exclude = ["tests", "examples", "broken", "scripts"]

[contracts]
lock = "CONTRACTS.lock"
status = "locked"
items = 142

[dependencies]
"shed/civil" = { version = "0.1.0", source = "workspace" }
```

Key validation rules:

- `schema`: must equal `1`.
- `package.id`: exact `publisher/name` where each segment matches `[a-z0-9][a-z0-9_-]*` (no unscoped names).
- `package.crate_name`: exact Rattle crate identifier `[a-z][a-z0-9_]*`.
- `package.version`: exact `MAJOR.MINOR.PATCH` SemVer (no ranges, wildcards, or comparators).
- `package.kind`: one of `pure-rattle`, `rattle-binary`, `rust-dialect`, `foreign-ffi`; validated against the consuming workspace's `[policy].allowed_kinds`.
- `contracts.status`: one of `locked`, `candidate-unreviewed`, `none`.
- `[dependencies.<id>]`: must specify exact `version` and explicit `source` (`workspace`, `path`, or `registry`), plus `path` for `source = "path"` or `registry` for `source = "registry"`.

## Trust Policy, Toolchain Pinning, and Verification Boundaries

### Consuming Workspace Owns Policy

Trust policy belongs solely to the consuming workspace's root `Shed.toml`. A dependency cannot relax `require_contract_locks`, `allow_package_axioms`, `allow_package_unproved_modules`, or `allowed_kinds`.

### Separating Toolchain Assumptions from Package Exceptions

Existing release evidence (`tools/evidence/db-runtime.json`) records upstream `--unproved-module` exclusions inside `@rattle//library/{core,alloc,std}` at the pinned Rattle commit `3237c1496bb7566637d2bacf51c67d8c984d4e56`.

Shed keeps compiler and standard-library assumptions strictly separate from package exception budgets:

- A package policy with `allow_package_axioms = false` and `allow_package_unproved_modules = false` governs **packages**, not the upstream toolchain.
- An empty package exception budget must neither silently exempt upstream toolchain drift nor spuriously reject the pinned standard library.
- Toolchain assumptions are tracked against a separately reviewed toolchain inventory pinned to the exact Rattle revision (`MODULE.bazel`) and Bazel version (`.bazelversion`), rejecting any drift.

### Explicit Missing-Lock Refusal and Non-Fabricated Results

- When `policy.require_contract_locks = true`, verification **must fail explicitly** if any pure Rattle package in the resolved graph lacks an approved contract lock file on disk or is marked `candidate-unreviewed` / `none`.
- In the current repository state, `shed/civil` has no approved `civil/CONTRACTS.lock` (`status = "candidate-unreviewed"`). Verification of `shed/civil`, `shed/pdf`, `shed/xlsx`, or the full Shed workspace must therefore fail explicitly naming `shed/civil` until human review approves and commits `civil/CONTRACTS.lock`.
- A graph plan (`shed plan`) is purely a deterministic structural resolution. Every plan records `authorizes_publish = false`, `claims_verified = false`, and `signed = false`.
- Local M0 verification (`shed verify`) checks manifest validity, toolchain pin agreement, policy conformance, source-root presence, and `CONTRACTS.lock` structure/item counts. It explicitly records `proof_verdict = "not-run-in-m0"` and `signed = false`; it never fabricates a Bazel proof verdict or signature.

## Hosting and Origin-Isolation Decision

The pilot works offline after dependency preparation. The public site at
`shedpkg.dev` hosts the package catalog and CLI guide. The planned read-only index is
`index.shedpkg.dev`. Publisher sessions will stay on `publish.shedpkg.dev`
with host-only cookies. Keep signing credentials off public origins.

- **Isolated download origin for package bytes**: serve immutable package archive bytes from an isolated download origin with download-only content types (for example `application/octet-stream` with `Content-Disposition: attachment` and `X-Content-Type-Options: nosniff`) and no authenticated cookies.
- **Transport-independent registry identity**: every registry has an explicit logical registry identity recorded in manifests and lockfiles, independent of the current transport hostname or mirror URL.

## Roadmap

### M0 — Local Manifests, Planning, and Bazel Inventory

**Implemented in this first slice:**

- Workspace manifest (`Shed.toml`) and seven package manifests (one per member).
- Standalone Rust CLI crate in `tools/shed/` (Rust edition 2021, self-contained for later extraction, using `toml` and `sha2`).
- Strict local manifest loader rejecting unknown keys and workspace/package path escapes (including symlink escapes).
- Deterministic graph planner with duplicate/missing/conflicting dependency refusals (version, source, registry, duplicate `crate_name`), cycle rejection, exact toolchain validation against `MODULE.bazel` and `.bazelversion`, and explicit missing-lock refusal at verification (including `shed/civil`).
- External-consumer support and focused positive/negative tests.

**Remaining M0 follow-up:**

- Derive a Bazel graph inventory of `//civil:cascabel_civil`, `//money:cascabel_money`, `//pdf:cascabel_pdf`, and `//xlsx:cascabel_xlsx` using `bazel query` / `bazel aquery` and cross-check declared Shed package dependencies and kinds against the observed Bazel build graph.
- Pin a separately reviewed toolchain inventory capturing the exact `@rattle//library/*` exclusions at commit `3237c1496bb7566637d2bacf51c67d8c984d4e56` and reject drift.
- Review the Civil contract candidate before freezing its lock.

### M1 — Local Curated Index, Packing, Offline Replay, and External Demo

The [local CLI](../tools/shed/README.md) packs the seven workspace members and supports
`shed lock --check` and `shed sync --locked`. The report consumer in
`examples/shed_reports/` exercises the four document packages. Run
`shed verify --bazel --locked` with the trusted checkout and the local pack to build
all seven targets and smoke-test that consumer. The pilot generates fixed library
rules in a disposable workspace. The remaining work includes
- Exact-version resolution from explicitly named workspace members and a local, curated offline index, resolving to one source and version per `crate_name`.
- Review of the generated rules and a comparison with the effective Bazel action graph.
- Clear separation between an **immutable source lock** (content hashes and exact graph), **verification evidence** (proof/test outputs bound to inputs), and **time-dependent review status**.
- An external consumer demo binary importing both `shed/pdf` and `shed/xlsx` that builds and runs using only the packed archives and the pinned Rattle toolchain after a clean checkout with the original Cascabel repository unavailable.
- M1 verification checks:
  - Deterministic pack output (reproducible archive bytes).
  - Offline replay without the source monorepo.
  - Single copy of `cascabel_civil` in the resolved graph and zero framework/server targets.
  - Refusal of crate-name conflicts, version conflicts, altered archives, tampered locks, missing evidence, and expanded assumptions.
  - Stale-evidence invalidation whenever any input changes: an implementation change with an unchanged contract digest must still rebuild and re-verify both the package and the external demo.
  - Exact binary verdict recording.

### M2 — Curated Static Index, Signing, Provenance, and Independent Libraries

Deferred from M0 and M1: external Git dependencies, version ranges, open publishing, custom toolchain installers, and Nix integration.

Once M1 local offline replay is proven:

- Pilot an independent third-party library with explicit author permission.
- Pilot a curated, read-only static index at `index.shedpkg.dev` (subject to the hosting and origin-isolation boundaries above) serving immutable versioned archives.
- Require AI review for every dependency and version, including transitive dependencies, and a maintainer decision before listing.
- Publish review status separately from archives so a review can be withdrawn or updated without mutating any archive.
- Adopt an established signing and update framework (such as TUF-style role separation) requiring explicit package ownership, reproducible build provenance, human review, current policy checks, and a tested procedure for withdrawal and key rotation.
- Record **proof outcome**, **test outcome**, **foreign dependencies**, and **review status** as independent evidence fields, bound to the exact source tree, resolved dependency graph, toolchain, build settings, target, policy version, and verifier.
- Treat identical contract locks as a tool to shorten human review diffs only — never as automatic compatibility certification or automatic approval.
