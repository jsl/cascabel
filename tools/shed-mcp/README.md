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
- Passing a `fixture-demo` snapshot, a file with unknown fields, or a snapshot containing synthetic, fixture, unadmitted, unlisted, unconsented, or un-evidenced records exits non-zero.

```sh
shed-mcp --mode public \
  --snapshot /path/to/public-snapshot.json \
  --bind 0.0.0.0:8080 \
  --allow-non-loopback \
  --allowed-host mcp.shedpkg.dev
```

In public mode:

- Every response includes `"catalog_mode": "public-deployed"` and `"admission_authoritative": true`.
- Every release must have `admitted: true`, `listed: true`, `fixture: false`, `synthetic: false`, `consent_recorded: true`, a non-null `review_level`, `illustrative_review_level: null`, and explicit `admission_evidence_ref` plus non-empty `evidence_refs`.
- Unknown JSON fields are rejected at every object level when parsing external snapshots.

## Synthetic records (`include_synthetic`)

All 7 tools omit synthetic packages, implementations, verdicts, and examples by default (`include_synthetic: false`).

- Ordinary queries return `"synthetic_included": false` and contain no synthetic records.
- Requesting a synthetic `impl_id` while `include_synthetic` is `false` returns `invalid_request` / `invalid_argument` instructing the caller to pass `include_synthetic: true`.
- Passing `include_synthetic: true` explicitly opts in, sets `"synthetic_included": true` when synthetic data is returned, and marks included synthetic items with `"synthetic": true`.

## Client quickstart

1. Check health and snapshot metadata:

```sh
curl -s http://127.0.0.1:39246/healthz
```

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
