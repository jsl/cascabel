# Deployment Note: `shed-mcp` (`https://mcp.shedpkg.dev/mcp`)

Status: Local prototype for evaluation. The loader validates structural, referential, review-level, and closed-graph integrity of the supplied snapshot offline (`evidence_graph_verified: true`). It does **not** authenticate snapshot origin (`origin_authenticated: false`); cryptographic origin authentication (such as a signed snapshot, TUF metadata, or a transparency log) remains an external trust root enforced at publication and deployment.

## Service Profile

`shed-mcp` is a stateless, read-only Streamable HTTP MCP server (`rmcp = "=3.16.0"`) backed by an immutable, precomputed catalog snapshot (`schema = 1`, `kind = "shed-catalog-snapshot"`).

- **Server identity:** `initialize` reports `serverInfo.name = "shed-mcp"`.
- **Fail-closed startup:** Default `--mode public` requires `--snapshot <path>` pointing to a validated `catalog_mode = "public-deployed"` snapshot. External snapshot parsing rejects unknown fields at every object level. Use `--demo` (alias for `--mode demo`) only for local offline evaluation against the `fixture-demo` snapshot.
- **Demo vs public separation:** `fixture-demo` responses set `admission_authoritative: false`, `admitted: false`, `listed: false`, and `review_level: null`, using `illustrative_review_level` strictly for preview labels. `public-deployed` responses set `admission_authoritative: true` and require `admitted: true`, `listed: true`, `fixture: false`, `synthetic: false`, `consent_recorded: true`, a non-null `review_level`, `illustrative_review_level: null`, explicit `admission_evidence_ref`, and non-empty `evidence_refs`.
- **Synthetic filtering:** All 7 tools default to `include_synthetic: false` and omit synthetic packages, implementations, verdicts, and examples unless explicitly requested.
- **Session state:** None (`NeverSessionManager`, `legacy_session_mode = false`).
- **Response mode:** `application/json` primary (`with_json_response(true)`), `with_sse_keep_alive(None)`. `GET /mcp` and `DELETE /mcp` return `405 Method Not Allowed`.
- **Bounds:** `16 KiB` streaming request body limit (`413`), `64 KiB` serialized JSON response cap, `5s` handler timeout, strict `Host` and `Origin` allowlists.
- **Health & readiness endpoints:**
  - `GET /healthz` returns `200 OK` (liveness) with `catalog_mode`, `admission_authoritative`, `snapshot_sha256`, `evidence_graph_verified`, `origin_authenticated` (`false`), `origin_trust_root`, `trust_root_note`, `package_count`, `active_package_count`, and `empty_catalog`.
  - `GET /readyz` returns `200 OK` only after successful validation and, in `public-deployed` mode, when at least one `active` admitted release exists. Empty public snapshots return `503 Service Unavailable` with `reason: "empty_public_catalog"`; all-yanked/unavailable catalogs return `503` with `reason: "no_active_public_packages"`.

## Architecture Comparison: API Gateway + AWS Lambda vs Small Persistent Service

| Dimension | Option A: API Gateway (HTTP API) + AWS Lambda | Option B: Small Persistent Service (ECS Fargate / VM behind Caddy or CloudFront) |
| --- | --- | --- |
| **Streamable HTTP compatibility** | Compatible with stateless `POST /mcp` returning `application/json`. API Gateway HTTP API enforces a 30s hard timeout and does not support native SSE streaming; if server-initiated SSE is ever added, REST API response streaming or a persistent host would be required. | Full HTTP/1.1 & HTTP/2 support, native SSE compatibility if ever needed, exact `405` on `GET`/`DELETE`, configurable idle/read timeouts. |
| **Cold start vs warm latency** | Rust `provided.al2023` binary with embedded snapshot (~few MiB): low cold start (typically ~30–120 ms including snapshot parse); warm invocations ~1–3 ms. | Zero cold start after startup; snapshot stays hot in `Arc` RAM; handler latency typically sub-millisecond to low single-digit ms. |
| **Binary size & memory footprint** | Small static Rust binary; comfortable in 128–256 MiB Lambda memory (verify target CPU architecture and snapshot size). | Single small container (e.g., 0.25 vCPU / 256–512 MiB RAM) runs the exact binary tested locally. |
| **Rate limiting & DDoS** | Built-in API Gateway stage throttling (per-route RPS/burst) plus AWS WAF IP rate rules (e.g., 60 req/min/IP per edge). | Reverse proxy / CloudFront WAF IP token-bucket rate limiting (e.g., 60 req/min burst 20) plus optional outer concurrency limit. |
| **Logging minimization** | Disable API Gateway request/response body logging. Emit structured Lambda logs with `tool`, `outcome`, `reason`, `bytes`, `elapsed_us`, and `snapshot_sha256` only — never raw query strings, client headers, or IPs in application logs. | Same structured app logs (`tool`, `outcome`, `reason`, `bytes`, `elapsed_us`, `snapshot_sha256`); reverse proxy drops request bodies and authorization/cookie headers from access logs. |
| **Timeouts** | 5s Lambda timeout (well under API Gateway 30s cap). | 5s application timeout (`TimeoutLayer`) + 10s upstream proxy read/write timeout. |
| **Cache policy** | Keep `POST /mcp` set to `Cache-Control: no-store` at the CDN to prevent cross-request JSON-RPC `id` collisions. Expose immutable snapshot blobs or `ETag` keyed by `snapshot_sha256` only on dedicated `GET` endpoints (if added later) with `Cache-Control: public, max-age=31536000, immutable`. | Identical policy: `POST /mcp` stays `Cache-Control: no-store` and `X-Content-Type-Options: nosniff`; optional future `GET /snapshots/{sha256}.json` is safely CDN-cacheable forever. |
| **Host/Origin configuration** | Custom domain (`mcp.shedpkg.dev`) must be passed via `--allowed-host mcp.shedpkg.dev` (and restrict API Gateway default `execute-api` endpoint or include only expected hosts). Keep `--allowed-origin` empty initially to reject browser-originated CSRF requests (`403`). | Straightforward TLS termination passing `Host: mcp.shedpkg.dev`; pass `--allowed-host mcp.shedpkg.dev`, `--allow-non-loopback`, and empty `--allowed-origin` by default. |
| **Cost & operational profile** | Scale-to-zero (near $0 at low pilot volume); minimal OS maintenance; requires thin `lambda_http` adapter binary/feature. | Predictable small fixed cost; zero transport adapter layer (same Axum binary locally and in production). |

## Recommendation

For an initial `mcp.shedpkg.dev` pilot, prefer **Option B (small persistent container behind CloudFront or Caddy)** because it deploys the exact Axum binary tested locally, guarantees zero cold starts with the snapshot hot in memory, avoids API Gateway custom-domain `Host` and streaming edge cases, and simplifies rollback.

If traffic is highly bursty or zero-idle-cost is prioritized, **Option A (API Gateway HTTP API + Rust Lambda)** is fully viable without changing tool logic, because `shed-mcp` is already stateless and uses `application/json` responses. Keep any `lambda_http` entrypoint behind an optional Cargo feature/binary so core `shed-mcp` remains lightweight.

## Local Container & Readiness Profile

When running `shed-mcp` in a container, run with a read-only root filesystem, dropped capabilities, non-root user, read-only snapshot mount, and bounded resources:

- **Filesystem & identity:** `--read-only --cap-drop=ALL --security-opt=no-new-privileges --user 65532:65532 -v /path/to/snapshots:/snapshot:ro`
- **Resource envelope:** e.g. `--memory=128m --memory-swap=128m --cpus=1.0 --pids-limit=64 --ulimit nofile=256:256`
- **Startup fail-closed behavior:** absent or invalid snapshots (tampered evidence refs, digest mismatches, unknown/duplicate fields, or `fixture-demo` input under `--mode public`) exit immediately with status `2` before binding a listening socket.
- **Readiness gate (`/readyz`):** returns `200 OK` (`ready: true`) only after snapshot validation succeeds and, in `public-deployed` mode, when at least one `active` admitted release is present. Empty public catalogs return `503 Service Unavailable` (`reason: "empty_public_catalog"`), and all-yanked/unavailable public catalogs return `503` (`reason: "no_active_public_packages"`).
- **Atomic rollout & rollback:** start the new container revision against the new immutable snapshot, wait for `/readyz` to return `200 OK` with the expected `snapshot_sha256`, switch traffic atomically (blue/green), and send `SIGTERM` to drain the old revision (clean graceful shutdown with exit code `0`). Roll back by switching traffic back to the prior approved container/snapshot pair and re-checking `/readyz`.

## Rollback Plan

1. **Immutable snapshot versioning:** Every release builds with a content-addressed `snapshot_sha256` exposed at `GET /healthz` and in every tool response envelope.
2. **Code + snapshot rollback:**
   - **Option B (Persistent service):** Keep the previous container image digest and immutable snapshot JSON staged. Flip the load balancer / reverse-proxy target group (blue/green) back to the previous task/container revision.
   - **Option A (Lambda):** Publish immutable Lambda versions and move the `prod` alias pointer back to the previous version.
3. **Post-rollback smoke verification:**
   - `GET /healthz` returns `200 OK` with `catalog_mode: "public-deployed"`, `admission_authoritative: true`, and the expected previous `snapshot_sha256`.
   - `POST /mcp` `initialize` (`2025-11-25`) -> `200 OK` with `serverInfo.name: "shed-mcp"`, `tools/list` -> 7 tools, `inspect("shed/civil")` -> `not_found`.
   - `GET /mcp` -> `405 Method Not Allowed`, evil `Origin` -> `403 Forbidden`, >16 KiB body -> `413 Payload Too Large`.
