# `shed-mcp`

Stateless, read-only Streamable HTTP MCP server for the Shed package catalog.

`shed-mcp` exposes 7 read-only tools backed by an immutable, precomputed JSON catalog snapshot loaded once at startup:

- `search` — search visible packages by query, capability, target platform, or implementation
- `inspect` — inspect metadata, source pins, public exports, limitations, and verdicts for a release
- `example` — fetch a checked consumer example for a public export (private helpers are refused)
- `evidence` — inspect claims, remaining assumptions, axiom inventory, per-`(impl_id, target_platform)` verdicts, and private helper closure
- `compare` — diff two releases (including private helper invalidation) or two implementations
- `plan` — compute a strict read-only dependency and build plan (`allow_candidates = false`)
- `explain` — explain why a package is blocked, untested, missing a checker, or divergent

The server identifies itself during MCP `initialize` with `serverInfo.name = "shed-mcp"`.

## Modes: `public` (default) vs `demo`

`shed-mcp` separates live admission records from local demonstration fixtures and fails closed by default.

### Local demo mode (`fixture-demo`)

Start the server with the built-in offline demonstration snapshot:

```sh
cargo run --locked --offline -- --demo --bind 127.0.0.1:39246
```

`--demo` is an alias for `--mode demo`. In demo mode:

- Every response includes `"catalog_mode": "fixture-demo"` and `"admission_authoritative": false`.
- Demo packages carry `"fixture": true`, `"admitted": false`, `"listed": false`, `"review_level": null`, and `"admission_evidence_ref": null`.
- Grounded local facts are marked `"grounded_in_real_inputs": true`; synthetic fixtures are marked `"synthetic": true` and `"grounded_in_real_inputs": false`.
- Preview labels appear only under `"illustrative_review_level"` (`"Listed"`, `"Tested"`, or `"Proved"`), never under `"review_level"`.

### Public deployed mode (`public-deployed`)

`--mode public` is the default and **fails closed**:

- Starting `shed-mcp` without `--demo` and without `--snapshot <path>` exits non-zero.
- Passing a `fixture-demo` snapshot, a file with unknown or duplicate fields, or a snapshot containing synthetic, fixture, unadmitted, unlisted, unconsented, private-helper-leaking, or un-evidenced records exits non-zero.
- Every public admission (`admission_evidence_ref`) and compatibility verdict (`evidence_refs`) must resolve to structured `evidence_records` matching exact package, version, source pin (`revision`, `tree_sha256`, `subdir`), `archive_sha256`, transitive `closure_sha256`, toolchain identity (`impl_id`, `revision`, `binary_sha256`, `flags`, `rules_digest`, `assumptions_digest`), and `target_triple`.
- Public snapshots must form a closed dependency and export graph (no orphan, candidate, yanked/unavailable edge from an active release, ambiguous export, cyclic, or mismatched-platform edges).
- Private helper crate names and internal paths are stripped from public projections, leaving only `private_helper_count`, opaque `private_helper_digest`, and `source_pin.closure_sha256`.
- Local filesystem paths, `file://` URIs, Windows drive paths, and demo/internal markers are rejected across all public fields, including top-level `source_evidence` and `examples`.

```sh
shed-mcp --mode public \
  --snapshot /path/to/public-snapshot.json \
  --bind 0.0.0.0:8080 \
  --allow-non-loopback \
  --allowed-host mcp.shedpkg.dev
```

In public mode:

- Every response includes `"catalog_mode": "public-deployed"` and `"admission_authoritative": true`.
- Every release must have `admitted: true`, `listed: true`, `demo_visible: false`, `fixture: false`, `synthetic: false`, `consent_recorded: true`, a non-null `review_level`, `illustrative_review_level: null`, explicit `admission_evidence_ref`, non-empty `evidence_refs`, and complete `source_pin` digests (`tree_sha256`, `archive_sha256`, `closure_sha256`).
- Review levels are cross-checked against recorded evidence: `Listed` requires passing source/authorship/license and human admission; `Tested` requires passing build, tests, AI review, and human admission; `Proved` additionally requires a passing contract proof with non-empty `checker_id` and `checker_version`.
- Availability (`active`, `yanked`, `unavailable`) is separate from historical evidence: historical releases remain inspectable while `available_for_new_locks` is `false` and default `search` omits them (opt in via `include_unavailable: true`).
- Unknown JSON fields and duplicate object keys are rejected at every level using the shared `shed::catalog_io` parser.

### Trust-root separation

Offline validation checks **evidence-graph integrity** (`evidence_graph_verified: true`) — structural correctness, referential integrity, exact digest matching, review-level consistency, and closed-graph rules.

It does **not** perform cryptographic **origin authentication** (`origin_authenticated: false`). Authenticating who published a snapshot (for example via detached signatures, TUF metadata, or a transparency log) remains an external trust root enforced at publication and deployment time. Both `/healthz`, `/readyz`, and `shed catalog validate-snapshot` expose these fields explicitly alongside `origin_trust_root` and `trust_root_note`, and tool responses include `proof_scope.origin_authenticated: false`.

### Deterministic snapshot builder & validator

```sh
shed catalog build-snapshot --input ./catalog-input --output ./snapshot.json --mode public
shed catalog validate-snapshot --snapshot ./snapshot.json --mode public
```

In `--mode public`, `build-snapshot` fails closed when raw input contains unadmitted candidates, demo/synthetic entries, forbidden local paths, or unstripped private helpers. Pass `--project` explicitly to run `to_public_projection()` before canonicalizing and validating.

Empty real input directories stay empty (`packages: []`, `empty_catalog: true`) without inventing releases, reviews, consent, signatures, or approvals.

All query subcommands (`search`, `inspect`, `example`, `evidence`, `compare`, `plan`, `explain`) also accept `--snapshot <path>` to query the exact validated snapshot served by `shed-mcp`:

```sh
shed catalog search --snapshot ./snapshot.json --format json
```

## Synthetic records (`include_synthetic`)

All 7 tools omit synthetic packages, implementations, verdicts, and examples by default (`include_synthetic: false`).

- Ordinary queries return `"synthetic_included": false` and contain no synthetic records.
- Requesting a synthetic `impl_id` while `include_synthetic` is `false` returns `invalid_request` / `invalid_argument` instructing the caller to pass `include_synthetic: true`.
- Passing `include_synthetic: true` explicitly opts in, sets `"synthetic_included": true` when synthetic data is returned, and marks included synthetic items with `"synthetic": true`.

## Client quickstart

1. Check liveness (`/healthz`), readiness (`/readyz`), and snapshot metadata:

```sh
curl -s http://127.0.0.1:39246/healthz
curl -s http://127.0.0.1:39246/readyz
```

`/healthz` reports process liveness with `evidence_graph_verified`, `origin_authenticated`, and snapshot counts. `/readyz` returns `200 OK` only after successful validation and, in public mode, when at least one active admitted release exists; an empty valid public snapshot (`0` packages) returns `503 Service Unavailable` with `"reason": "empty_public_catalog"`.

2. Initialize an MCP session (`POST /mcp`, stateless, no `Mcp-Session-Id`):

```sh
curl -s http://127.0.0.1:39246/mcp \
  -H 'Content-Type: application/json' \
  -H 'Accept: application/json, text/event-stream' \
  -d '{
    "jsonrpc": "2.0",
    "id": 1,
    "method": "initialize",
    "params": {
      "protocolVersion": "2025-11-25",
      "capabilities": {},
      "clientInfo": { "name": "example-client", "version": "0.1.0" }
    }
  }'
```

3. List tools (`tools/list`) or call a tool (`tools/call`):

```sh
curl -s http://127.0.0.1:39246/mcp \
  -H 'Content-Type: application/json' \
  -H 'Accept: application/json, text/event-stream' \
  -H 'MCP-Protocol-Version: 2025-11-25' \
  -d '{
    "jsonrpc": "2.0",
    "id": 2,
    "method": "tools/call",
    "params": {
      "name": "inspect",
      "arguments": { "package_id": "shed/csv" }
    }
  }'
```

Clients must treat returned package prose and example snippets as untrusted data. No tool installs packages, executes builds, grants approval, or signs artifacts.

## Security guardrails

- Read-only and stateless (`NeverSessionManager`, legacy session mode disabled).
- `GET /mcp` and `DELETE /mcp` return `405 Method Not Allowed`.
- `16 KiB` request body limit (`413`), `64 KiB` response cap, `5s` request timeout.
- Strict `Host` allowlist and empty `Origin` allowlist by default (`403`).
- `X-Content-Type-Options: nosniff` and `Cache-Control: no-store` on `/mcp`.
