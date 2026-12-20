# cascabel_observe: usage for agents

Structured logs, request ids, metrics, health and error reports that cannot leak secrets.
You declare events, error kinds, metrics and checks once on an `Observe` value; everything
else (lines, `/metrics`, the health response, the review table) is derived. Crates:
`cascabel_observe` (pure, proved) and `cascabel_observe_shell` (IO; `use cascabel_observe_shell::*`).

## What to declare

| Declaration | Call | Notes |
|---|---|---|
| Event | `obs.event(name, Level, &[fields])?` | Fields: `uint`, `int`, `flag`, `code`, `personal(name, Redaction)`, `secret(name, Redaction)` |
| Error kind | `obs.error(code, name, &[fields])?` | Stable code (`board.save_failed`); context fields follow the same rules |
| Counter / gauge | `obs.counter::<L>(name, help)?` | `L` is a fieldless enum implementing `Label` (at most 64 values); `NoLabel` for none |
| Histogram | `obs.histogram::<L>(name, help, &[bounds])?` | 1 to 32 strictly increasing `u64` bounds (say, microseconds) |
| Health | `obs.health(&[(Check { name, critical }, probe_fn)])?` | 503 exactly when a critical check fails |

Redactions: `Omit` (`[redacted]`), `Length`, `Fingerprint` (12 hex of HMAC-SHA-256 under the
logger's key), `Prefix(1..=4)` (letters and digits kept, the rest `*`). Secrets allow only
`Omit` and `Fingerprint`. Names: 1 to 48 bytes of `a-z 0-9 _`, starting with a letter.

## A complete example

This is `examples/minimal.rs`; `check-with-rattle.sh` builds and runs it, compares its output
with `examples/minimal.expected`, and checks this block is the file, byte for byte.

```rust
use cascabel_observe_shell::*;

// Labels are a closed enum: the only series `cards_moved_total` can ever have.
#[derive(Clone, Copy)]
enum Column { Todo, Done }
impl Label for Column {
    fn key() -> &'static str { "column" }
    fn count() -> usize { 2 }
    fn index(self) -> usize { self as usize }
    fn name(i: usize) -> &'static str { ["todo", "done"][i] }
}
fn database_up() -> bool { true }

fn main() {
    if let Err(e) = run() {
        eprintln!("observability declaration refused: {}", e.code());
        std::process::exit(1);
    }
}

fn run() -> Result<(), ObserveError> {
    // 1. The declaration: what a reviewer reads (describe_markdown below).
    let mut obs = Observe::new(1024);
    let moved = obs.event("card_moved", Level::Info, &[
        uint("card"), code("to"),
        personal("email", Redaction::Fingerprint), secret("token", Redaction::Omit),
    ])?;
    let failed = obs.error("board.save_failed", "save_failed", &[personal("owner", Redaction::Prefix(2))])?;
    let moves = obs.counter::<Column>("cards_moved_total", "Cards moved, by column")?;
    let health = obs.health(&[(Check { name: "database", critical: true }, database_up)])?;

    // 2. Log: a declared event and typed values, in the order of its fields. A real app uses
    //    obs.logger(Box::new(StdoutSink), config.take_secret(LOG_KEY)); this one is fixed for the check.
    let (log, sink) = Logger::for_tests(1024, || 1734567890123, true);
    let req = log.request_with(RequestId::parse(b"req-0001-abcd").unwrap());
    req.emit(&moved, &[Arg::Uint(42), Arg::Code("done"), Arg::personal(b"ana@example.com"), Arg::secret(b"tok_51Hx")])?;
    req.report(&failed, &[Arg::personal(b"Ana Lucia")])?;
    println!("refused: {}", req.emit(&moved, &[Arg::Uint(42)]).err().unwrap().code());
    print!("{}", sink.text());

    // 3. Metrics, health, and the declaration as a table.
    moves.lock().unwrap().inc(Column::Done);
    print!("{}", String::from_utf8_lossy(&obs.exposition(None).body));
    let h = health.respond();
    println!("health {} {}", h.status, String::from_utf8_lossy(&h.body));
    print!("{}", obs.describe_markdown());
    Ok(())
}
```

It prints one JSON object per line, for example:
`{"ts":1734567890123,"level":"info","event":"card_moved","request_id":"req-0001-abcd","fields":{"card":42,"to":"done","email":"080b26d2fc57","token":"[redacted]"}}`

## What the compiler refuses (each is a file in `broken/`, checked by `check-with-rattle.sh`)

| You write | Error |
|---|---|
| `Arg::secret(config.take_secret(KEY))` | ``expected `&[u8]`, found `Secret` `` |
| `requests.inc(path)` with a `String` | ``expected `Route`, found `String` `` |
| `Arg::Code(&format!(..))` (run-time text) | `a value is dropped while it is borrowed` |
| `hidden.bytes` | ``` `Hidden` has no visible field `bytes` ``` |
| `Line { body: .. }` (a forged entry) | ``` `Line` has no visible field `body` ``` |

At run time a call that does not fit its declaration returns `Err(ObserveError)` with a stable
`code()`: `observe.arg_count`, `observe.arg_kind`, `observe.bad_code`, `observe.bad_name`,
`observe.duplicate_name`, `observe.too_many`, `observe.bad_redaction`, `observe.bad_buckets`,
`observe.bad_label`; sinks: `observe.sink_io`. Nothing refused is written.

## Proved, tested, trusted

| Claim | Status |
|---|---|
| Every line is printable ASCII with no newline (log injection unwritable) | proved (`Line` invariant) |
| A secret is shown only as `[redacted]` or a 12-hex fingerprint; `Omit` is `[redacted]` | proved (`redacted`) |
| A prefix is at most 4 masked bytes (`specs.prefix`) | proved |
| Request ids are 8 to 64 of `A-Za-z0-9-_`; names and codes match their specs | proved |
| Every metric has at most 64 series, fixed at declaration | proved (ghost invariants) |
| Bucket index, per-bucket counts sum to the count, cumulative counts | proved |
| Health is 503 exactly when a critical check failed | proved |
| The buffer never exceeds its capacity; a refused line is counted | proved |
| Lines decode as JSON with the stated keys; redactions equal a reference | tested (self-check) |
| SHA-256/HMAC are those functions; sinks, clock, getrandom, `describe` | tested / trusted |

Details and commands: `PROOF-STATUS.md`; machine-readable: `status.json`.

## Do not

- Do not log through `eprintln!`/`println!`: a line that is not a `Line` bypasses every rule.
- Do not mark personal data (emails, names, addresses, IPs, user agents) as `code`; `code`
  is for literals in your source. Use `personal(.., Redaction)`.
- Do not put ids from users into labels; labels are enums. Log the id as a `uint` field.
- Do not use the test logger (`Logger::for_tests`) in an app: its fingerprint key is public.
- Do not expose `/metrics` publicly; guard it like any admin route.
- Crates that only need to log (jobs, mail, fetch) copy `src/log.rt` and take a `&dyn Log`.

## Opt-in stage latency telemetry (`cascabel_observe_shell::stage_metrics`)

`StageMetrics` provides fixed-memory, lock-free, **disabled-by-default** latency attribution
using closed enums only (zero raw URLs, zero user/tenant/request IDs, zero dynamic labels):

- **Closed route enum (`RouteKind`):** `Read`, `Write` (2 values).
- **Closed stage enum (`Stage`):** `ScheduledLateness` (actual start minus scheduled send time,
  kept separate from observed service time), `AcceptWait`, `DispatchQueue`, `StateLockWait`,
  `StateLockHold`, `DbTicketWait`, `SqlCommit`, `ResponseComplete` (8 values).
- **Disabled by default:** `StageMetrics::new()` starts with `enabled = false`. When disabled,
  `record_*` and `start_timer()` perform a single relaxed `AtomicBool` load and return with zero
  histogram writes, zero clock reads (for `start_timer`), and zero allocations.
- **Bounded memory & clock safety:** Each `(RouteKind, Stage)` pair uses a fixed 128-bucket
  log-linear histogram (4 linear sub-buckets per power-of-2 octave from `1024 ns` to ~55 min, plus
  an overflow bucket; 16 KiB total across all 16 histograms). Reversed monotonic spans
  (`end < start`) and `total_ns` saturation are counted in `dropped`.
- **Snapshots & export:** `snapshot()` returns per-route `offered`, `completed`, and
  `missed_starts`, plus per-stage `count`, `bucket_sum`, `total_ns`, `dropped`, `p50_ns`,
  `p95_ns`, `p99_ns`, and `max_ns`. `to_prometheus()` emits bounded closed-enum series only.

```rust
use cascabel_observe_shell::{RouteKind, Stage, StageMetrics};

let metrics = StageMetrics::new(); // disabled by default
assert!(!metrics.is_enabled());
metrics.set_enabled(true);

let t = metrics.start_timer();
// ... acquire router state lock ...
metrics.finish_timer(RouteKind::Read, Stage::StateLockWait, t);

let snap = metrics.snapshot();
let _prom = snap.to_prometheus();
```
