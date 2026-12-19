# Observability (`observe/`)

Logs, request ids, metrics, health checks and error reports, declared once and unable to
leak a secret. The agent-facing summary is [observe/USAGE.md](../observe/USAGE.md); what is
proved is [observe/PROOF-STATUS.md](../observe/PROOF-STATUS.md).

## Shape

| Crate | Dialect | What |
|---|---|---|
| `cascabel_observe` (`observe/src`) | plain Rattle, proved | declarations, values, rendering, redaction, request ids, metrics, histogram arithmetic, health status, the bounded buffer |
| `cascabel_observe_shell` (`observe/shell/src`) | Rust dialect, tested | `Observe` (the app's one declaration), `Logger`, sinks, the clock, `getrandom` request ids, the metrics registry, `describe_markdown`/`describe_json` |

## The rules, and what enforces each

| Rule | Enforced by |
|---|---|
| A line is one JSON object of printable ASCII; a value cannot end it or start another | proved: `Line`'s ghost invariant; every string goes through cascabel_json's `push_string` after non-ASCII bytes become `?` |
| A sink writes only lines that came from a declaration | types: `Line` has a private field; `Sink::write` takes `&[Line]` |
| A personal or secret value reaches a line only through its declared redaction | types: `Hidden` has no accessor, `Clone` or formatter; proved: `redacted` (secrets only `[redacted]` or a fingerprint; prefixes at most 4 masked bytes) |
| A configuration `Secret` cannot be logged at all | types: no log value accepts one (`broken/log_secret.rs`) |
| Text made at run time cannot be logged as public | types: a public text value is a `&'static str` (`code`), which Rattle cannot make at run time (`broken/runtime_text.rs`) |
| A metric's series are fixed when it is declared | types: labels are the app's enum (`broken/unbounded_label.rs`); proved: at most 64 series |
| Histogram counts are exact | proved: bucket index, per-bucket counts summing to the count, cumulative counts |
| Logging never blocks on a full buffer, and memory is bounded | proved: the buffer never exceeds its capacity; full means drop newest, counted |

## Line format

```
{"ts":<unix ms>,"level":"info|warn|error|debug","event":"<name>"[,"error_code":"…","fingerprint":"<16 hex>"][,"request_id":"…"],"fields":{…}}
```

Fields keep their declared order. Numbers are decimal, flags `true`/`false`, codes and
redactions JSON strings. A dropped-lines notice is the event `log_dropped` with `count`.

## Drop policy

`Buffer` holds at most `capacity` lines (1 to 65,536). When it is full the **newest** line is
dropped and counted; lines already buffered are kept, in order. The next flush writes a
`log_dropped` entry with the count first. `observe_log_dropped_total` and
`observe_log_write_failures_total` appear in `/metrics` when the logger is passed to
`exposition`. `Logger::new` writes each entry at once (the buffer then only absorbs bursts
while another thread writes); `Logger::buffered` plus `start_flusher` decouples the request
path from the sink.

## Seams

**Sibling libraries (jobs, mail, fetch).** Copy `observe/src/log.rt` (53 lines): `Level`,
`LogValue` (numbers, flags, `&'static str` codes) and `trait Log`. Take a `&dyn Log`;
`Logger` and `RequestLog` implement it, and `Discard` is the no-op. Nothing personal can pass
through it; a library that must log personal data takes a declared `Event` instead.

**Configuration.** The fingerprint key is a `cascabel_authz::Secret`, read with
`config.secret("LOG_KEY", 32, "fingerprint key for logs")` and `config.take_secret(key)`, and
consumed by `Logger::new` through `Hmac::from_secret`. The secret's bytes never leave authz.

**The server: the two-line change** (in `server/src/server.rs`, `handle_connection`; not made
here). Today the server prints `"{method} {path} -> {status}"` with `eprintln!`, which writes
the raw path (query strings included) to standard error. With an `Observe`d app it becomes:

```rust
let req = app.log.request();                                        // 1: a request id for this request
// … handle as now, passing `req.id()` into `Cx` …
let _ = req.emit(&app.access, &[Arg::Code(route_name), Arg::Uint(status as u64), Arg::Uint(micros)]); // 2: replaces the eprintln!
```

where `app.access` is declared as `event("http_request", Level::Info, &[code("route"),
uint("status"), uint("micros")])` and `route_name` is the matched route's declared
`&'static str` (never the raw path; the router would return it with the response). `Cx` gains
a `request_id()` accessor. `/metrics` and `/healthz` are two guarded routes whose handlers
return `obs.exposition(Some(&log))` and `health.respond()` (a `TextResponse` and a
`HealthResponse`, each a status, a content type and a body).

**Panics.** A panic aborts the whole process (RATTLE-FINDINGS §2.2), so no in-process error
report for a panic is possible. The report needs per-request isolation or a supervisor that
records the exit and the last request id; until then, error reports cover `Err` paths only.

**Fingerprinting a configuration secret.** A secret field takes `Arg::secret(bytes)`, and a
configuration `Secret` cannot be passed at all. To log *which* key was used, authz would need
`Secret::fingerprint(&self, key: &Hmac) -> Vec<u8>` (6 bytes of the HMAC, proved length);
`observe` would then accept that `Vec` as a `Hidden` by a crate-private constructor.

## Not done

- That a whole line is in cascabel_json's grammar is tested, not proved (see PROOF-STATUS).
- No OpenTelemetry exporter (needs `fetch`); no log rotation (an operator's job, or a file sink
  that reopens on a signal).
- The registry's metrics are behind one `Mutex` each; under heavy contention a sharded counter
  would be faster. Not measured.
