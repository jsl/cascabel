# `cascabel_production`: Production Runtime Composition & Operational Contract

`//runtime/production:cascabel_production` composes Cascabel's operational primitives into a single validated startup declaration and serving boundary:

- **`ProductionPlan` (`src/plan.rs`)**: Validates all transport, connection, per-peer, handshake, request/response/pending memory, execution/IO, deadline/drain, worker restart, trusted proxy, and readiness probe budgets at startup (`PlanError` with stable error codes). Produces deterministic `manifest_lines()` and `manifest_json()` (encoded with `cascabel_json` and parseable by `cascabel_json::decode`).
- **`RequestOrigin` (`src/origin.rs`)**: Immutable per-request origin decision (`transport_peer`, `resolved_client`, `effective_scheme`, `effective_host`, `via_trusted_proxy`) derived from `cascabel_deploy::resolve_forwarded` via `cascabel_deploy_shell::extract_client_ip`. Untrusted peers can never spoof `X-Forwarded-*`, and `transport_peer` remains available for pre-TLS connection admission.
- **`serve_production` / `serve_production_tcp` / `serve_supervised_production` (`src/serve.rs`)**: Composes `ProductionPlan` + `DrainCoordinator` (`/livez` and `/readyz` out-of-band probes) + `cascabel_dispatch::listener::serve_bounded_with_gate` (bounded worker pool, per-peer cap, aggregate request-byte budget, deadlines) + `cascabel_worker::run` readiness/drain handshake.

## 7 Observable Shutdown Guarantees

1. **Monotone admission closure**: `begin_drain()` closes `Lifecycle` and `Dispatch` admission monotonically (`mark_ready()` cannot revive it).
2. **Immediate `/readyz` flip**: `/readyz` responds `503` (`Cache-Control: no-store`) immediately upon drain while `/livez` remains `200` until `Stopped`.
3. **Queued work retires cleanly**: Queued requests whose client disconnects or deadline expires retire without executing the handler.
4. **Running handlers finish or time out**: In-flight handlers finish cleanly or time out per `handler_timeout_ms` (writes commit or roll back per DB transaction contract).
5. **Idempotent replay safety**: Committed idempotent replies remain retry-safe across client reply timeouts (`504`) and worker restarts.
6. **Durable state survives restart**: Under `runtime/supervision/supervise.py`, crashed workers restart without dropping the bound listener and reopen durable state.
7. **Bounded shutdown**: `serve_production` enforces `drain_grace_ms` as the exit upper bound (`Ok(true)` when drained cleanly, `Ok(false)` when forced).

## Verification

- **Bazel verified build** (`proved`, 0 axioms, 0 unproved modules):
  ```sh
  LOGS=$CASCABEL_SCRATCH/production-contract/verify VERIFY_STRICT=1 ./verify.sh //runtime/production:cascabel_production
  ```
- **Conformance & supervised restart suite** (all runtime checks tested on loopback ports `39100..=39199`):
  ```sh
  OUT=$CASCABEL_SCRATCH/production-contract/prod ./runtime/production/check.sh
  ```
