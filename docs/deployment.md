# Production Deployment & Operational Readiness

This guide covers building, configuring, fronting, supervising, probing, and backing up a
Cascabel application in production using `cascabel_config`, `cascabel_deploy`,
`cascabel_deploy_shell`, `cascabel_observe_shell`, and `cascabel_tls`.

---

## 1. Building the native binary

Cascabel compiles to native `x86_64-linux` machine code with no VM or runtime
interpreter.

- **Unproved release build** (fast local/CI-less binary build):
  ```bash
  RATTLE_FLAGS="-O3 --threads 8" OUT=$CASCABEL_SCRATCH/prod ./build.sh <your_app>
  ```
- **Verified build (Bazel)** for proved crates:
  ```bash
  VERIFY_STRICT=1 ./verify.sh //deploy:cascabel_deploy //deploy/shell:cascabel_deploy_shell
  ```
- **Supervised worker variant** (`server/scripts/build-supervised.sh`):
  In Rattle, a panic aborts the OS process (`SIGILL`, exit 132) and `catch_unwind` is a
  no-op. Build with `--feature cascabel/supervise` and run with `CASCABEL_SUPERVISE=1` so a
  parent supervisor keeps the listening socket open (`fork`/`waitpid`) and restarts a
  crashed worker without dropping the bind. See `server/scripts/build-supervised.sh` for the
  per-crate `imports` -> `cc` -> `link --image` sequence.

---

## 2. Environment & fail-closed configuration (`cascabel_config`)

Declare every environment variable once in `ConfigDecl` (`config/src/lib.rs`) and load it at
startup with `decl.load_env("myapp")` before binding any socket:

- Missing or invalid settings (wrong range, non-ASCII, bad integer) are **all** reported
  together to `stderr` (names and reasons only—never values) and the process exits `1`.
- Secrets (`decl.secret("SESSION_KEY", 32, ...)` and `decl.secret("LOG_KEY", 32, ...)`)
  have no defaults, must be lowercase hex of at least `min_bytes` bytes, and become
  `cascabel_authz::Secret` values that cannot be cloned, formatted, or logged.

---

## 3. Reverse proxy setup (`TrustedProxies` + `HostPolicy`)

Run the Cascabel listener bound to loopback (`HOST=127.0.0.1 PORT=3000`) behind a reverse
proxy when terminating TLS at the edge.

### Pair proxy config with `TrustedProxies` and `HostPolicy`

1. **`HostPolicy` (`server/src/router.rs`):** `Router::secure` defaults to
   `HostPolicy::Local` (`localhost`, `127.0.0.1`, `[::1]`; `421` otherwise). In production
   behind a public domain, configure `HostPolicy::AllowList(vec!["app.example.com".into()])`
   so unknown `Host` headers are rejected with `421`.
2. **`TrustedProxies` (`cascabel_deploy`):** Declare only your real proxy IPs/CIDRs using
   typed constructors (`TrustedProxies::loopback()`, `Cidr::from_octets(...)`—never raw
   untrusted strings). Call `extract_client(&proxies, peer_ip, &req)`:
   - **Proved:** if `!proxies.is_trusted(peer_ip)`, `X-Forwarded-For`,
     `X-Forwarded-Proto`, and `X-Forwarded-Host` are **always ignored** (`client_ip ==
     peer_ip`, `is_https == false`, `forwarded_host == None`).
   - When trusted, `X-Forwarded-For` is parsed right-to-left (max 16 hops, 2048 bytes),
     stripping trailing trusted proxies and failing closed on malformed hops.

### Caddy template (`/etc/caddy/Caddyfile`)

```caddyfile
app.example.com {
    reverse_proxy 127.0.0.1:3000 {
        header_up Host {host}
        header_up X-Forwarded-For {remote_host}
        header_up X-Forwarded-Proto {scheme}
        header_up X-Forwarded-Host {host}
    }
}
```

### Nginx template (`/etc/nginx/sites-available/cascabel.conf`)

```nginx
server {
    listen 443 ssl http2;
    server_name app.example.com;

    ssl_certificate     /etc/letsencrypt/live/app.example.com/fullchain.pem;
    ssl_certificate_key /etc/letsencrypt/live/app.example.com/privkey.pem;

    location / {
        proxy_pass http://127.0.0.1:3000;
        proxy_http_version 1.1;
        proxy_set_header Host $host;
        proxy_set_header X-Forwarded-For $proxy_add_x_forwarded_for;
        proxy_set_header X-Forwarded-Proto $scheme;
        proxy_set_header X-Forwarded-Host $host;
        proxy_set_header Upgrade $http_upgrade;
        proxy_set_header Connection $connection_upgrade;
    }
}
```

---

## 4. Direct TLS (`cascabel_tls`) vs TLS-terminating proxy

| Mode | When to choose | Notes |
|---|---|---|
| **TLS-terminating reverse proxy** (Caddy/Nginx) | Default production recommendation | Zero foreign TLS C/Rust code in the Cascabel binary; ACME certificate renewal handled by the proxy; pair with `TrustedProxies::loopback()` and `HostPolicy::AllowList`. |
| **Direct TLS via `cascabel_tls`** (`docs/tls.md`) | Direct internet bind or mTLS-free single-binary edge | Uses `rustls` (ring provider) via `extern "Rust"` (`tls/AXIOMS.md`), `serve_with`, and `--foreign-stack` 1 MiB. Adds ~1.9 MB stripped and trusts `rustls`/`ring`. |

---

## 5. Health probes, `SIGTERM` graceful drain, and `systemd`

Use `DrainCoordinator` (`cascabel_deploy_shell`) wrapping `cascabel_deploy::Lifecycle`
with an `Arc<AtomicBool>` shutdown flag and `cascabel_observe_shell::Health`:

- **`/livez` (`livez_response` / `coord.livez()`):** Returns `200` JSON (`Cache-Control:
  no-store`) in `Starting`, `Ready`, and `Draining`, and `503` only once `Stopped`.
- **`/readyz` (`readyz_response` / `coord.readyz(&health)`):** Proved to return `200` **if
  and only if** `Lifecycle` is `Ready` **and** all critical `Health` probes pass; returns
  `503` immediately while `Starting`, `Draining`, or `Stopped`.
- **Graceful drain:** Subscribe to `Signal::Terminate` / `Signal::Interrupt` via
  `std::signal::Signals::new(&[Signal::Terminate, Signal::Interrupt])` **before spawning
  threads**, then flip `coord.begin_drain()` (or `coord.shutdown_signal().store(true, ...)`).
  - Once draining, `Lifecycle::mark_ready()` can never return to `Ready`, `admit()` refuses
    new work, and existing requests hold linear non-`Drop` `InFlightToken`s until
    `finish(token)`.
  - Exit once `coord.can_exit()` is `true` (`in_flight == 0` or `grace_ms` deadline reached),
    then call `coord.mark_stopped()` when `in_flight == 0`.

### Hardened `systemd` unit (`/etc/systemd/system/cascabel-app.service`)

```ini
[Unit]
Description=Cascabel Web Application
After=network-online.target
Wants=network-online.target

[Service]
Type=simple
User=cascabel
Group=cascabel
WorkingDirectory=/var/lib/cascabel
EnvironmentFile=/etc/cascabel/app.env
ExecStart=/usr/local/bin/cascabel-app
Restart=on-failure
RestartSec=2s
TimeoutStopSec=35s
KillSignal=SIGTERM

# Filesystem & privilege hardening
NoNewPrivileges=yes
PrivateTmp=yes
ProtectSystem=strict
ProtectHome=yes
ReadWritePaths=/var/lib/cascabel /var/backups/cascabel
RestrictAddressFamilies=AF_INET AF_INET6 AF_UNIX
CapabilityBoundingSet=
AmbientCapabilities=
LockPersonality=yes
MemoryDenyWriteExecute=yes
SystemCallFilter=@system-service
SystemCallErrorNumber=EPERM

[Install]
WantedBy=multi-user.target
```

---

## 6. SQLite WAL mode, online backups, retention, and restore verification

1. **WAL mode:** Open production SQLite files with WAL enabled (`PRAGMA journal_mode=WAL;
   PRAGMA synchronous=NORMAL; PRAGMA busy_timeout=5000;` — `db/sqlite/src/conn.rs` sets
   WAL and `busy_timeout` on `SqliteConn::open`).
2. **Online snapshot (`VACUUM INTO`):** Never raw-copy a live WAL database while `-wal` is
   non-empty (`cascabel_deploy_shell::sqlite_backup` explicitly refuses with
   `ActiveWalRequiresOnlineSnapshot`). Instead, use `sqlite_backup_with`:
   - `write_snapshot(tmp_path)`: execute `VACUUM INTO '<tmp_path>'` on a `SqliteConn` (or
     checkpoint with `PRAGMA wal_checkpoint(TRUNCATE)` first).
   - `integrity_check(tmp_path)`: open `tmp_path` read-only and verify
     `PRAGMA integrity_check` returns `"ok"`.
   - `sqlite_backup_with` validates the 100-byte SQLite 3 header + page geometry, `fsync`s
     the temp file, atomically `rename`s it to `<prefix>-<ts>.sqlite3`, `fsync`s the
     directory, and prunes old backups using `cascabel_deploy::select_expired_backups`.
3. **Retention guarantee:** With `BackupPolicy::new(keep_count)` (`keep_count >= 1`),
   `select_expired_backups` is **proved** to reject unsorted timestamps, delete zero
   files when `len <= keep_count`, and **never** select the newest backup (`len - 1`).
4. **Restore verification:** Periodically test disaster recovery in a scratch directory using
   `restore_backup(&backup_path, &staging_db)` (which verifies the SQLite 3 header, writes
   atomically via `fsync` + `rename`, and removes stale `-wal`/`-shm` sidecars), then open
   `staging_db` and run `PRAGMA integrity_check`.

---

## 7. Structured log redaction & query-string stripping

- **Query-string stripping (`server/src/server.rs`):** Never log raw `request.target` or
  `request.query` (which may carry reset tokens, OAuth codes, or PII). Use
  `cascabel::format_request_log(&req)` (which passes `request.path` through
  `cascabel_core::path_part`, excluding `query`) or log the matched route's static
  `&'static str` name.
- **Structured logs (`cascabel_observe` / `cascabel_observe_shell`):** Declare every log
  event once on `Observe`. Mark sensitive values `personal(..., Redaction::...)` or
  `secret(..., Redaction::Omit | Redaction::Fingerprint)`:
  - `cascabel_authz::Secret` cannot be passed to any log field at compile time.
  - Every `Line` is proved printable ASCII (`0x20..=0x7e`), preventing CRLF/JSON log
    injection (`docs/observe.md`).

---

## 8. Production Runtime Composition (`cascabel_production`)

`runtime/production/` (`//runtime/production:cascabel_production`, proved in Bazel with 0 axioms
and 0 unproved modules) binds all operational budgets, origin resolution, health probes,
bounded dispatch, and supervision into a single production contract.

### `ProductionPlan` & Aggregate Process Budgets

Declare and validate every operational budget upfront with `ProductionPlan::validate(cfg)`
before binding or accepting traffic (zero, impossible, or inconsistent budgets fail closed
with a structured `PlanError::code()`):

- **Transport & bind:** `transport` (`PlainTcp` | `Tls`), `bind_addr` (`SocketAddr`)
- **Connection & handshake budgets:** `max_connections`, `max_per_peer_connections` (`<= max_connections`),
  `max_tls_handshakes` (`<= max_connections`)
- **Aggregate memory / buffering budgets:** `max_request_bytes`, `max_aggregate_request_bytes`
  (`>= max_request_bytes`), `max_response_bytes` (`>= 1024`), `max_pending_requests`
  (`>= worker_threads`), `max_pending_bytes` (`>= max_request_bytes`)
- **Execution & IO budgets:** `worker_threads`, `max_db_conns`, `max_outbound_conns`,
  `max_stream_subscribers` (`<= max_connections`)
- **Deadlines & drain:** `handshake_timeout_ms`, `read_timeout_ms`, `handler_timeout_ms`,
  `drain_grace_ms`
- **Restart, proxy & readiness policy:** `RestartPolicy` (`max_restarts`, `restart_window_ms`),
  `TrustedProxies`, and `ReadinessPolicy` (`/livez`, `/readyz`, `fail_closed_on_drain == true`)

`ProductionPlan::manifest_lines()` and `ProductionPlan::manifest_json()` (encoded with
`cascabel_json` and parseable by `cascabel_json::decode`) emit a deterministic operational
manifest for release gates and evidence bundles.

In `runtime/dispatch/src/listener.rs`, `serve_bounded` / `serve_bounded_with_gate` enforce
`Budgets` (`max_per_peer_connections` via canonicalized IP tracking and
`max_aggregate_request_bytes` via RAII byte leases held across request parsing and dispatch).

### Single Immutable `RequestOrigin`

Use `resolve_request_origin(&proxies, peer_ip, &req, transport_is_tls)` to obtain one
immutable `RequestOrigin` backed by `cascabel_deploy::resolve_forwarded` (via
`cascabel_deploy_shell::extract_client_ip`):

- `transport_peer()`: raw socket peer IP (retained for pre-TLS admission and per-peer caps)
- `resolved_client()`: right-to-left proxy-resolved client IP (always equals `transport_peer`
  when `!via_trusted_proxy`)
- `effective_scheme()`: `EffectiveScheme::Http | Https` (`Https` iff `transport_is_tls` or
  trusted `X-Forwarded-Proto: https`)
- `effective_host()`: validated `X-Forwarded-Host` from a trusted proxy, else validated `Host`
- `via_trusted_proxy()`: `true` iff `transport_peer` matched `TrustedProxies`

Rate limiting, logging, origin checks, and URL generation consume this single immutable
decision instead of re-parsing headers independently.

### `serve_production` & the 7 Observable Shutdown Guarantees

`serve_production` (and `serve_production_tcp` / `serve_supervised_production`) composes
`ProductionPlan`, `DrainCoordinator`, `listener::serve_bounded_with_gate`, and
`cascabel_worker::run` to enforce:

1. **Admission closes monotonically (`begin_drain`):** `Lifecycle::mark_ready()` can never
   return to `Ready`; new application work receives `503`.
2. **`/readyz` flips `503` immediately on drain:** out-of-band probe handling answers `/readyz`
   with `503` (`Cache-Control: no-store`) and `/livez` with `200` while in-flight work drains.
3. **Queued work retires cleanly without execution:** disconnected or deadline-expired queued
   requests retire before invoking the handler.
4. **Running handlers finish or time out cleanly:** in-flight handlers finish before exit or
   time out cleanly per `handler_timeout_ms` (writes commit or roll back per DB contract).
5. **Committed idempotent replies remain retry-safe:** retries with the same `Idempotency-Key`
   replay the committed outcome rather than double-applying writes.
6. **Durable effects survive worker restart:** supervised workers (`supervise.py`) reopen
   external durable state (SQLite/journals) across crash restarts without dropping the bind.
7. **Graceful shutdown enforces `drain_grace_ms` upper bound:** `serve_production` returns
   within `drain_grace_ms` (`Ok(true)` if drained cleanly, `Ok(false)` if forced at deadline).

### Explicit Differences from Erlang/BEAM Isolation

Cascabel runs as native `x86_64-linux` machine code within a single-node OS process model and
differs explicitly from Erlang/BEAM actor isolation:

- **Panic / fault isolation boundary:** In Rattle, any panic aborts the entire OS process
  (`SIGILL`, exit `132`) and `std::panic::catch_unwind` is a no-op (`Ok(f())`). Request
  threads do **not** isolate panics. Fault recovery is strictly at the **OS process boundary**
  via `runtime/supervision/supervise.py` + `cascabel_worker::run` (keeping the listening
  socket open across worker restarts and bounding restart frequency via `RestartPolicy`).
  A worker that fails more often than `--restarts` per `--window` before any worker was ready
  makes the supervisor exit with status 1. Once a worker has been ready, the supervisor stays:
  it prints `throttled` and waits longer before each restart, up to `--max-backoff` (or `--backoff`, if that is larger), until a worker
  has stayed ready for `--window`. Alert on
  `throttled`, or pass `--escalate` to make the supervisor exit then too. `supervise_args()`
  sets neither option, so add them to the command if you want other than the defaults.
- **Memory & backpressure isolation:** Instead of per-actor heaps and mailboxes, Cascabel
  isolates load through upfront **aggregate process budgets** (`ProductionPlan`,
  `listener::Budgets`, and `Dispatch` bounded capacity).
- **Single-node scope:** Operational guarantees apply to one OS host/process supervision tree;
  distributed multi-node clustering and cross-machine supervision are out of scope.

### Verification Guarantees

| Component | Guarantee level |
|---|---|
| `//deploy:cascabel_deploy`, `//runtime/production:cascabel_production`, `//runtime/dispatch:cascabel_dispatch`, `//deploy/shell:cascabel_deploy_shell`, `//runtime/supervision:cascabel_worker` | **Proved** in Bazel (`VERIFY_STRICT=1 ./verify.sh`, 0 axioms, 0 unproved modules) |
| Linear `InFlightToken`, `ReplyToken`, immutable `ProductionPlan`, `RequestOrigin` | **Types** (Rattle linearity & field visibility) |
| End-to-end TCP bounds, `/livez`/`/readyz`, drain grace, crash restart, durable replay | **Tested** (`./runtime/production/check.sh`, `./runtime/dispatch/check-listeners.sh`) |
