# `shed` (M0/M1 Offline Local Pilot CLI)

[Package review guide](AGENTS.md) · What Listed, Tested and Proved mean and how to reproduce the checks.

Standalone Rust CLI crate for loading Shed manifests, producing deterministic dependency graph plans, validating exact toolchain pins, packing deterministic offline archives, managing immutable source locks (`Shed.lock`), running locked offline replay/checks, and checking release inputs and building the seven pilot libraries with Bazel.

See [docs/shed-design.md](../../docs/shed-design.md) for the full design, trust policy model, hosting boundaries, and M0/M1/M2 roadmap.

## Install the CLI

From a Cascabel checkout with Rust and Cargo installed, run
`cargo install --locked --path tools/shed`. Then run `shed --help` from
your library checkout. Set `TMPDIR` to a scratch directory outside the
project for previews.

## Suggest a library

[Suggest a public repository](https://github.com/jsl/cascabel/issues/new?template=shed-package.yml)
for the [Rattle Shed directory](https://rattleshed.dev/libraries/). A link is enough.
No manifest, archive or CLI installation is required. Maintainers distribute their
own releases. Rattle Shed does not host packages or accept uploads.

## Prepare a local package

The following commands are for working with your own files. They do not
add a directory listing or send anything to Rattle Shed.

For a simple library, add just one file at the repository root, `Shed.toml`.

```toml
[package]
id = "author/answer"
version = "0.1.0"
license = "MIT"
bazel_target = "//:answer"
```

Or let `shed init` write it. Run **one** of these commands from your
library root. Supply the publisher or full ID and the license.

```sh
shed init --publisher author --license MIT      # id = author/<module name>
shed init --id author/answer --license MIT      # explicit id
```

`init` reads the literal `module(name = ..., version = ...)` call in
`MODULE.bazel` and finds the one `BUILD.bazel` that declares a
`rattle_library`. If several do, pass `--package-dir encoding`. If the
module has no literal version, pass `--version 0.1.0`. A conflicting
`--version` fails. The five-line manifest is validated like `shed plan`
before it is created. `init` never overwrites an existing `Shed.toml`,
rejects symlinked package directories and runs no build files or scripts.
Use a stable local checkout. Check the license against the upstream files
yourself. The CLI accepts a label without validating the license terms.

Run `shed plan --format json` to preview the inferred package and exact
toolchain offline. Leave out `schema` only for this four-field form.
For `//encoding:answer`, Shed reads `encoding/BUILD.bazel` and
`encoding/src/lib.rt`. The target name supplies the crate name.
Shed recognizes one literal Rattle library with no dependencies or just
`@rattle//library/std`, optional public visibility and an optional simple
test rule. The `tests/` subtree is excluded. Use the full schema for
workspaces, other dependencies, macros, foreign code or reviewed locks.

Shed reads the root `.bazelversion` and looks for a Rattle Git override
in `MODULE.bazel` or a literal `RATTLE_REV` in `toolchain/pin.env`.
Conflicting pins fail. If neither specifies a revision, this CLI uses
[Rattle v0.1.0-preview.4](https://github.com/rattle-foundation/rattle/tree/v0.1.0-preview.4)
at `9e57822798fe1ee3dd8db771fc9cd88ac631c053` as the review toolchain.
That default makes no claim about the compiler used upstream. No build
scripts run during inference. The archive contains an expanded manifest
so replay does not need to infer these settings again.

From the library root with the CLI on your PATH, run

```sh
run=$(mktemp -d "${TMPDIR:?}/shed.XXXXXXXX")
shed plan
shed pack --out-dir "$run/pack" --lockfile "$run/pack/Shed.lock"
shed lock --check --pack-dir "$run/pack" --lockfile "$run/pack/Shed.lock"
shed sync --locked --pack-dir "$run/pack" --lockfile "$run/pack/Shed.lock" --stage-dir "$run/stage"
```

To preview a local archive, run `shed publish --dry-run`. Add `--format json` for automation. It packs
into a private directory under `TMPDIR`, checks the archives replay against
the lock and removes the directory afterwards. It reports the included files,
package identity, toolchain, archive and lock digests, contract approval and
the `shed verify` preflight result. A zero exit code means the preview
completed, even if preflight failed. Use `shed verify` for a blocking check. Nothing is written to the project or
uploaded, and `TMPDIR` must be outside the project. The preview always reports
`would_publish = false`. Plain `shed publish` is refused because publishing is
not implemented.

Replay installs the package as a workspace member and preserves the toolchain
and policy in the lock. The short form always sets `candidate-unreviewed`. A successful replay checks the
archive. It grants no approval, and `shed verify` will refuse this candidate.

## License and notice files

Keep the `license` field in `Shed.toml` and include the actual license
text in the package directory or its declaring workspace root. For example,
a dual-licensed library can ship `LICENSE-MIT` and `LICENSE-APACHE`.
Keep any upstream `NOTICE` alongside them.

New packs and local archive previews require at least one nonempty license
file per package. Shed recognizes `LICENSE`, `LICENCE` and `COPYING` and
preserves `NOTICE`, `COPYRIGHT` and `THIRD-PARTY-NOTICES`. Common names
are case insensitive. Plain files, `.txt`, `.md`, `.rst` and names such
as `LICENSE-Apache-2.0` work. Path and registry dependencies must supply
their own texts. They cannot inherit a consuming application's license.

Shed includes matching files from both roots at the archive top level.
Identical files with the same name appear once. Conflicting names, symlinks,
excluded legal files and empty texts stop packaging. Inspect the file list
with `shed publish --dry-run`. Other layouts such as nested `LICENSES/`
directories require manual handling before distribution. Check that every
applicable license, copyright and attribution notice is present and that
the declared expression matches the terms. Shed does not interpret them.

Adding these files changes the archive and source tree digests. Repack
into a fresh directory with a new lock. Keep old archives paired with their
original locks for offline replay. Review the new digests before distribution.

## Catalog license review

Run `shed check-licenses` before sharing an archive. It uses the same
offline packing and locked replay as the local archive preview. For one package
and all its dependencies, run `shed check-licenses --root author/name --format json`.
Omit the root to check the workspace.

| Declared license | Rollout decision |
| --- | --- |
| MIT, Apache-2.0, BSD-2-Clause, BSD-3-Clause, ISC, Zlib | Standard review |
| MPL-2.0 | Additional review |
| Custom or unknown terms | Manual review |
| LGPL, GPL, AGPL family identifiers | Deferred |
| Missing declaration or license text, NONE, NOASSERTION, UNLICENSED | Rejected |

Only a graph entirely eligible for standard review exits zero. Packaging errors
stop the check. Reviewers still need to compare the declarations with the
actual texts. This command never approves a package, changes a lock or
restricts local use.

Use exact SPDX identifiers. Flat `AND` lists take the strictest result.
Flat `OR` lists with the same review category keep it, including
`MIT OR Apache-2.0`. Different alternatives require manual review to document
the choice. Parentheses, mixed operators and exceptions also require manual
review. This is a limited rollout screen. It does not validate full SPDX syntax.

## Package names and migration

Use `shed/xlsx` in package declarations and `--root` arguments. The same
publisher change applies to Civil, CSV, JSON, Money, PDF and WebSocket.
Rattle imports and Bazel labels stay unchanged. For example, the crate
is still `cascabel_xlsx`. The framework-specific lists adapter stays separate.

Repack into a fresh directory and generate a new `Shed.lock` using the
commands below. The publisher is part of package identity and archive paths.
Keep old archives with their original locks. No aliases redirect old IDs.

## Shipping internal helper crates (multi-crate packages)

Keep single-crate libraries on the short four-field form (or `schema = 1`).
When a package needs internal helper crates without registering or releasing
them separately, opt into `schema = 2` and `[[crates]]`. A **package**
(`publisher/name` + exact version + one `.shed.tar` archive) stays the unit of
installation, versioning, licensing, and distribution; each **crate** is a unit
of compilation, imports, visibility, and proof.

### Short single-crate vs. multi-crate `schema = 2`

Single-crate (unchanged — no migration needed):

```toml
[package]
id = "author/answer"
version = "0.1.0"
license = "MIT"
bazel_target = "//:answer"
```

Multi-crate (`schema = 2`, one default public export, an optional second public
export, a private helper, and an explicit external crate dependency):

```toml
schema = 2

[package]
id = "author/report"
version = "0.1.0"
license = "MIT OR Apache-2.0"
default_export = "report"
exclude = ["tests", "examples"]

[dependencies]
"other/format" = { version = "0.1.0", source = "workspace", exports = ["table"] }

[[crates]]
name = "fmt"
crate_name = "author_report_fmt"
export = "private" # default when omitted
kind = "pure-rattle"
source_root = "crates/fmt/src/lib.rt"
bazel_target = "//report:author_report_fmt"

[[crates]]
name = "report"
crate_name = "author_report"
export = "public"
kind = "pure-rattle"
source_root = "crates/report/src/lib.rt"
bazel_target = "//report:author_report"
deps = ["fmt"]
external_deps = ["other/format#table"]

[[crates]]
name = "summary"
crate_name = "author_report_summary"
export = "public"
kind = "pure-rattle"
source_root = "crates/summary/src/lib.rt"
bazel_target = "//report:author_report_summary"
deps = ["fmt"]
```

Key defaults and rules:

- `export` defaults to `"private"`; `rattle_std` defaults to `true`;
  `const_eval` defaults to `false`.
- Crate `source_root` directories must not overlap.
- Physical `crate_name` values must be globally unique across all crates in
  the resolved graph (public and private) with no silent rewriting, until
  upstream Rattle separates crate IDs from short crate names
  (`TODO(crate-ids)`). Private helpers never consume public registry names.
- External consumers select `"author/report"` (resolving to `default_export`
  when multiple public exports exist) or `"author/report#summary"`. Private
  helpers cannot be listed in `external_deps` or `[dependencies].exports`.
- Multi-crate packages emit `Shed.lock` `schema = 2`, binding every crate's
  source tree, visibility, edges, contract lock, legal files, and toolchain
  pins. Single-crate `schema = 1` graphs without `[dependencies].exports`
  keep `Shed.lock` `schema = 1` unchanged.

### Enforcement caveats

Shed enforces explicit Bazel visibility (`visibility = ["//<pkg>:__pkg__"]`
for private helpers), direct-dependency import scoping in Rattle builds, and
an anti-hiding check in `--libraries-only` (every shipped crate, including
unused helpers, must be pure, lock-approved, and license-eligible). It does
**not** provide secrecy against anyone holding the distributed `.shed.tar`
archive, and Rattle's pinned `_export_files` rule currently exposes
`<name>_files` filegroups as `//visibility:public`. See
[docs/shed-design.md](../../docs/shed-design.md#enforcement-and-trust-boundaries)
for the full five-layer boundary.

### Grouped `shed plan` output

When any package in the graph is multi-crate, `shed plan` groups each package's
`public_exports` and `private_helpers` and appends `crate_build_order`:

```text
Shed local graph plan (M0)
toolchain: rattle=9e57822798fe1ee3dd8db771fc9cd88ac631c053 bazel=9.3.1
roots: author/report
status: authorizes_publish=false claims_verified=false signed=false
build_order:
  1. other/format (multi-crate, version=0.1.0, source=workspace, public_exports=[table], private_helpers=[none], deps=[none])
  2. author/report (multi-crate, version=0.1.0, source=workspace, public_exports=[report, summary], private_helpers=[fmt], default_export=report, deps=[other/format])
crate_build_order:
  1. author/report#fmt (crate=author_report_fmt, export=private, kind=pure-rattle, contracts=none, deps=[none])
  2. author/report#summary (crate=author_report_summary, export=public, kind=pure-rattle, contracts=none, deps=[author/report#fmt])
  3. other/format#table (crate=other_format_table, export=public, kind=pure-rattle, contracts=none, deps=[none])
  4. author/report#report (crate=author_report, export=public, kind=pure-rattle, contracts=none, deps=[author/report#fmt, other/format#table])
```

With `--format json`, Shed emits `"schema": 2`, package-level `multi_crate`,
`default_export`, `public_exports`, and `private_helpers`, plus a top-level
`"crates"` array. Plans with only single-crate `schema = 1` packages remain
byte-for-byte unchanged (`"schema": 1`).

### Migration notes

**Adding internal helpers to an existing single-crate package:**

1. Change `schema = 1` to `schema = 2` and move `crate_name`, `kind`,
   `source_root`, `bazel_target`, `rattle_std`, and `[contracts]` into a
   `[[crates]]` entry with `export = "public"`.
2. Keep the package `id`, `version`, and the public crate's `crate_name`
   unchanged so consumers' package IDs, imports, and `[dependencies]` syntax
   keep working without changes.
3. Add private helper `[[crates]]` entries under non-overlapping directories
   (for example `crates/<helper>/src/lib.rt`), leaving `export = "private"`.
   If you add a second public export, set `default_export` to the original
   public crate's `name` so unqualified consumers resolve identically.
4. Repack into a fresh directory to generate a `schema = 2` `Shed.lock`, and
   re-run verification and review. Any helper-only, visibility-only, or notice
   change invalidates prior approvals even if the public contract digest stays
   identical.

**Splitting out a genuinely reusable helper later:**

1. Move the helper directory (for example `crates/fmt/`) into its own package
   repository or workspace member with a new `Shed.toml` (`id = "author/fmt"`,
   keeping the same `crate_name` and public API, plus its license/notice files
   and any `CONTRACTS.lock`).
2. In the parent package, remove the helper's `[[crates]]` entry, add
   `"author/fmt" = { version = "0.1.0", source = "..." }` to `[dependencies]`,
   and replace `deps = ["fmt"]` with `external_deps = ["author/fmt"]` on the
   crates that used it.
3. Keep the parent package's `id` and public `crate_name` unchanged. Unrelated
   packages require no changes unless they explicitly choose to depend on
   `"author/fmt"`.
4. Repack and re-verify both packages with fresh `Shed.lock` files.

## Try the seven local packages

Run from the repository root with a disk-backed `TMPDIR` and a populated Cargo cache.
Each run creates a fresh staging directory. Keep the lockfile with the archives.

```sh
run=$(mktemp -d "${TMPDIR:?}/shed.XXXXXXXX")
CARGO_TARGET_DIR="$run/target" cargo build --offline --locked --manifest-path tools/shed/Cargo.toml
shed="$run/target/debug/shed"
"$shed" pack --out-dir "$run/pack" --lockfile "$run/pack/Shed.lock"
"$shed" lock --check --pack-dir "$run/pack" --lockfile "$run/pack/Shed.lock"
(
  cd "$run"
  "$shed" sync --locked --pack-dir pack --lockfile pack/Shed.lock --stage-dir stage
  "$shed" sync --locked --check --pack-dir pack --lockfile pack/Shed.lock --stage-dir stage
  "$shed" plan --manifest-path stage/Shed.toml --root shed/pdf --root shed/xlsx
  "$shed" verify --manifest-path stage/Shed.toml --root shed/money
)
```

The source lock records declarations from the local workspace. It has no independent signature.
The `verify` command checks manifest and contract-lock structure. Use the repository's
contract tools to compare locks against source. To run the report example against
the repository packages, follow [Building](../../docs/building.md) and run
`bazel test //examples/shed_reports:smoke`.

## Verify selected libraries

From a trusted Cascabel checkout with its pinned toolchain and warm Bazel cache,
select one or more workspace roots. This example checks the CSV writer.

```sh
"$shed" pack --root shed/csv --out-dir "$run/writer" --lockfile "$run/writer.lock"
"$shed" verify --bazel --locked --libraries-only --pack-dir "$run/writer" \
  --lockfile "$run/writer.lock" --trusted-root "$PWD"
```

Shed compares the selected dependency graph and archive digests with a fresh
pack from the trusted workspace. Every member must be a reviewed pure Rattle
library with a standard `src/lib.rt` root and pass the license screen. Shed
generates the Bazel rules and rechecks each contract lock. This mode refuses
`--allow-candidates`. It runs no consumer program, so `tested.passed` is null.
Run each package's behavioral tests separately. CSV covers export only.
Callers decide how to handle formula warnings.

For external libraries, keep a curator-controlled workspace separate from
upstream. Pin the source revision and toolchain. Compare every shipped file
with its upstream blob and record any changes, license terms and notices.
Review the actual payload and all dependencies for unexpected behavior,
including build hooks, native code and undeclared I/O. Repeat on changed
inputs. Automated review informs the human decision. A local build grants
neither ownership nor permission to list a package.

## Build and test the locked pilot

Follow [Building](../../docs/building.md) to set up the pinned compiler and Bazel.
Populate Bazel's repository cache first. From the trusted Cascabel checkout, use
the variables from the previous example and keep the pack outside the repository.

```sh
"$shed" verify --bazel --locked --pack-dir "$run/pack" \
  --lockfile "$run/pack/Shed.lock" --allow-candidates > "$run/report.json"
```

The verifier defaults to the current directory. Use `--trusted-root DIR`
to run from a different directory with trusted pilot build inputs. The
older `--cascabel-root` spelling is accepted for CLI compatibility. The
trusted root needs the pinned Bazel settings, report example, contract
checker and reviewed locks. Never use files from an unreviewed package
as the trusted root.

Without `--allow-candidates`, verification requires all seven reviewed locks.
The flag permits only the Civil candidate for local testing. For the
other packages the verifier compares each archived lock with the trusted
checkout and reruns `tools/contracts/lock.py --check` against the staged files.

The verifier creates a temporary Bazel workspace under `TMPDIR`. It uses
the checkout's build settings, generated library rules and the trusted report
consumer. Bazel repository downloads are disabled. This assumes a trusted
compiler, build tools, local cache and checkout. Use only local pilot inputs.
The CLI builds all seven libraries and tests the report binary, which exercises
Civil, Money, PDF and XLSX. Run JSON, WebSocket and CSV runtime tests separately.

The JSON report records the source lock, compiler and tested binary digests.
Publication requires a separate review. The report is unsigned and does not
enumerate upstream proof exclusions. Plain `shed verify` remains a preflight.

## Local catalog demo (`shed catalog`)

`shed catalog` queries a built-in, offline catalog snapshot to demonstrate search,
inspection, evidence lookup, comparisons, planning, and explanations without
network access:

```sh
shed catalog search --query csv --format text
shed catalog inspect --package shed/csv --format json
shed catalog example --package shed/csv --format text
shed catalog evidence --package shed/csv --format json
shed catalog compare --package shed/csv --from 0.1.0 --to 0.1.0 --format text
shed catalog plan --package shed/csv --format json
shed catalog explain --package shed/csv --format text
shed catalog corpus --format text
```

Fixture-demo mode vs. public deployed catalogs:

- The built-in snapshot runs strictly in local `fixture-demo` mode
  (`admitted: false`, `illustrative_review_level`, `consent_recorded: false`)
  grounded in local repository evidence. It is **not** a live public registry,
  package admission decision, or record of maintainer consent.
- Ordinary queries omit synthetic records by default
  (`include_synthetic: false`). Pass `--include-synthetic` explicitly when
  trying synthetic multi-implementation or multi-crate fixtures (for example,
  `shed catalog search --include-synthetic --format json`).
- For the local stateless Streamable HTTP MCP prototype (`shed-mcp --demo` vs.
  fail-closed `shed-mcp --mode public --snapshot ...`), see
  [tools/shed-mcp/README.md](../shed-mcp/README.md).

## Commands

```sh
# Write a new four-field Shed.toml for one simple Bazel Rattle library (never overwrites)
shed init --license <spdx> (--id <publisher/name> | --publisher <publisher>) [--dir <repo>] [--package-dir <dir>] [--version <x.y.z>]

# Offline local archive preview in private TMPDIR staging; actual publishing is refused
shed publish --dry-run [--manifest-path <path>] [--root <publisher/name>]... [--format text|json]

# Plan the workspace graph (default: ./Shed.toml)
shed plan [--manifest-path <path>] [--root <publisher/name>]... [--format text|toml|json|json-v2]

# Run local verification preflight (policy, source roots, required contract locks)
shed verify [--manifest-path <path>] [--root <publisher/name>]... [--format text|toml|json|json-v2]

# Validate the pinned toolchain against MODULE.bazel, .bazelversion, and optional expected pins
shed validate-toolchain [--manifest-path <path>] [--expected-rattle <sha>] [--expected-bazel <ver>] [--format text|toml|json]

# Deterministically pack real package source sets (canonical POSIX ustar .shed.tar) + optional lockfile
shed pack [--manifest-path <path>] [--root <publisher/name>]... --out-dir <dir> [--lockfile <path>] [--format text|toml|json]

# Write or verify (--check) Shed.lock against workspace sources and packed archives with zero drift
shed lock [--manifest-path <path>] [--root <publisher/name>]... --pack-dir <dir> --lockfile <path> [--check] [--format text|toml|json]

# Offline locked replay into a local staging directory and/or integrity check (--check) without the source repo
shed sync --locked --lockfile <path> --pack-dir <dir> [--stage-dir <dir>] [--check] \
  [--expected-rattle <sha>] [--expected-bazel <ver>] [--require-approved-contracts] [--format text|toml|json]
```

## Testing Offline (Artifacts Outside Repository)

Keep Cargo build artifacts outside the repository using `CARGO_TARGET_DIR`:

```sh
CARGO_TARGET_DIR="$TMPDIR/target" \
  cargo test --offline --manifest-path tools/shed/Cargo.toml
```

## Versioned JSON outcome (`--format json-v2`)

`shed plan` and `shed verify` accept opt-in `--format json-v2` for automation.
Existing `text`, `toml`, and `json` (v1) outputs and exit codes are unchanged,
including empty stdout on legacy failures. Passing `--format json-v2` to other
subcommands (or to `verify --bazel`) exits `2` with a usage error.

Contract:

- Stdout always contains exactly one deterministic JSON object (`schema = 2`,
  `kind = "shed-outcome"`) with alphabetically sorted keys and deterministic
  blocker/path ordering, including on expected failure paths.
- Process exit code matches `exit_code` (`0` for `outcome = "ok"`, `1` for
  `"blocked"` or `"failed"`).
- On failure, stderr emits one bounded, sanitized summary line (`<= 512` bytes)
  without dumping unbounded untrusted package text.
- `reason` distinguishes `ok`, `missing_package`, `unsupported_capability`,
  `missing_evidence`, `stale_inputs`, `human_review_required`,
  `tool_unavailable`, `proof_failure`, `invalid_manifest`, `dependency_cycle`,
  `dependency_conflict`, and `io_error`.
- `verify --format json-v2` collects all independent policy, source-root, and
  contract-lock blockers across the resolved graph in `blockers[]`, computing
  each `shortest_path` via BFS from the requested roots with lexicographical
  tie-breaking.
- `next_action` uses enumerated action `kind` values, `target`, `requires_human`,
  and a short `summary` — never shell commands to auto-execute.
- `proof_scope` always reports `approved_for_use = false`,
  `claims_verified = false`, `authorizes_publish = false`, and
  `signed = false`: successful planning or preflight never implies approval.

## Scope Limits (M0 + First M1 Vertical Slice)

- After Cargo dependency preparation the pilot runs offline. It uses RustCrypto’s `sha2` for archive and tree digests. Signing and publishing remain out of scope.
- Local staging (`pack`, `lock`, `sync --locked`) is strictly separate from `verify`:
  - `pack`, `lock`, and `sync --locked` permit staging `shed/civil` alongside `money`, `pdf`, and `xlsx` while explicitly preserving `contract_status = "candidate-unreviewed"` and `contract_approved = false`.
  - `shed verify` (including on a replayed staged workspace) refuses `shed/civil` until its lock is approved. PDF and XLSX also fail strict preflight because both depend on Civil. Money and the CSV writer pass independently.
  - Pass `--require-approved-contracts` to `shed sync --locked` to also refuse unapproved candidates at sync time.
- `shed publish --dry-run` only previews. It reuses `pack` and a check-only locked sync and reports the unchanged `verify` result. It relaxes no gate.
- Plans, packs, locks, and syncs never authorize publishing and never claim verification (`authorizes_publish = false`, `claims_verified = false`, `signed = false`, `proof_verdict = "not-run"`).
- The report consumer uses the fixed seven-package graph. Library-only checks use a trusted local workspace.
