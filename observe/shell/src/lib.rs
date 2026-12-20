//! cascabel_observe_shell: the IO half of observability (Rust dialect; tested, not proved).
//!
//! - `Observe`: the app's one observability declaration. Events, error kinds, metrics and
//!   health checks are declared on it; `describe_markdown` / `describe_json` render it.
//! - `Logger`: renders lines through the pure crate, keeps them in its bounded `Buffer`
//!   (drop newest, counted) and writes them to a `Sink` (stdout, a file, or memory).
//! - `new_request_id`: 16 bytes from `getrandom`, as 32 hex digits.
//! - `Registry`: the declared metrics behind shared handles, and the `/metrics` text.
//! - `Health`: declared checks with their probes, giving a typed `HealthResponse`.
//! - `stage_metrics`: opt-in, disabled-by-default zero-PII monotonic stage telemetry.
//!
//! Nothing here formats a value into a line: every line is a `cascabel_observe::Line`.

pub mod stage_metrics;
pub use stage_metrics::{
    MetricsSnapshot, RouteKind, RouteSnapshot, Stage, StageMetrics, StageSnapshot,
    NUM_BUCKETS, ROUTE_COUNT, STAGE_COUNT,
};

use std::sync::{Arc, Mutex};
use std::time::Duration;

use cascabel_authz::{Hmac, Secret};
use cascabel_json::{encode, Json, Member, Number};
pub use cascabel_observe::*;

// ---------------------------------------------------------------------------
// Sinks
// ---------------------------------------------------------------------------

/// Why a sink could not write. Writing is retried at the next flush; lines that could not
/// be written are counted, never re-sent as raw text.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum SinkError {
    Io,
}

impl SinkError {
    pub fn code(self) -> &'static str {
        match self {
            SinkError::Io => "observe.sink_io",
        }
    }
}

/// Where lines go. A sink is handed `Line`s only, never bytes, so it cannot be used to write
/// text that did not come from a declaration.
pub trait Sink: Send {
    fn write(&mut self, lines: &[Line]) -> Result<(), SinkError>;
}

fn joined(lines: &[Line]) -> Vec<u8> {
    let mut out = Vec::new();
    for line in lines.iter() {
        line.write_to(&mut out);
    }
    out
}

/// Standard output, one write per flush.
pub struct StdoutSink;

impl Sink for StdoutSink {
    fn write(&mut self, lines: &[Line]) -> Result<(), SinkError> {
        use std::io::Write;
        let bytes = joined(lines);
        let mut out = std::io::stdout();
        match out.write_all(&bytes) {
            Ok(()) => match out.flush() {
                Ok(()) => Ok(()),
                Err(_) => Err(SinkError::Io),
            },
            Err(_) => Err(SinkError::Io),
        }
    }
}

/// A file opened for appending.
pub struct FileSink {
    file: std::fs::File,
}

impl FileSink {
    pub fn append(path: &str) -> Result<FileSink, SinkError> {
        match std::fs::OpenOptions::new().append(true).create(true).open(path) {
            Ok(file) => Ok(FileSink { file }),
            Err(_) => Err(SinkError::Io),
        }
    }
}

impl Sink for FileSink {
    fn write(&mut self, lines: &[Line]) -> Result<(), SinkError> {
        use std::io::Write;
        match self.file.write_all(&joined(lines)) {
            Ok(()) => Ok(()),
            Err(_) => Err(SinkError::Io),
        }
    }
}

/// Lines kept in memory, for tests: `lines()` returns what was written, one per entry.
#[derive(Clone)]
pub struct MemorySink {
    lines: Arc<Mutex<Vec<Vec<u8>>>>,
}

impl MemorySink {
    pub fn new() -> MemorySink {
        MemorySink { lines: Arc::new(Mutex::new(Vec::new())) }
    }

    /// Each written line, without its newline.
    pub fn lines(&self) -> Vec<Vec<u8>> {
        self.lines.lock().unwrap().clone()
    }

    pub fn text(&self) -> String {
        let mut out = String::new();
        for l in self.lines().iter() {
            out.push_str(&String::from_utf8_lossy(l));
            out.push('\n');
        }
        out
    }
}

impl Sink for MemorySink {
    fn write(&mut self, lines: &[Line]) -> Result<(), SinkError> {
        let mut kept = self.lines.lock().unwrap();
        for line in lines.iter() {
            kept.push(line.body().to_vec());
        }
        Ok(())
    }
}

// ---------------------------------------------------------------------------
// Clock and request ids
// ---------------------------------------------------------------------------

/// Milliseconds since the Unix epoch.
pub fn now_millis() -> u64 {
    match std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH) {
        Ok(d) => d.as_millis() as u64,
        Err(_) => 0,
    }
}

/// A fresh request id: 16 bytes from the kernel's random source, as 32 hex digits. Should
/// `getrandom` fail, the id is the SHA-256 of the clock and a process counter instead, so
/// it is still unique within the process (not unpredictable).
pub fn new_request_id() -> RequestId {
    let mut bytes = [0u8; 16];
    let n = std::os::linux::getrandom(&mut bytes, 0);
    if n != 16 {
        static COUNTER: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
        let c = COUNTER.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        let mut material = now_millis().to_be_bytes().to_vec();
        material.extend_from_slice(&c.to_be_bytes());
        let digest = cascabel_authz::sha256(&material);
        bytes.copy_from_slice(&digest[..16]);
    }
    RequestId::from_random(&bytes)
}

// ---------------------------------------------------------------------------
// The logger
// ---------------------------------------------------------------------------

struct State {
    buffer: Buffer,
    dropped_total: u64,
    write_failures: u64,
}

struct Inner {
    state: Mutex<State>,
    sink: Mutex<Box<dyn Sink>>,
    key: Hmac,
    clock: fn() -> u64,
    auto_flush: bool,
}

/// Renders declared events and writes them through a bounded buffer to a sink. Cloning
/// shares the same buffer and sink.
#[derive(Clone)]
pub struct Logger {
    inner: Arc<Inner>,
}

impl Logger {
    /// A logger writing to `sink`, holding at most `capacity` unwritten lines, fingerprinting
    /// with `key` (a configuration secret: `config.take_secret(LOG_KEY)`). Each entry is
    /// written at once; see `buffered` for a background writer.
    pub fn new(sink: Box<dyn Sink>, capacity: usize, key: Secret) -> Logger {
        Logger::build(sink, capacity, Hmac::from_secret(key), now_millis, true)
    }

    /// Like `new`, but entries wait in the buffer until `flush` or the thread that
    /// `start_flusher` starts. A full buffer drops the newest entry and counts it.
    pub fn buffered(sink: Box<dyn Sink>, capacity: usize, key: Secret) -> Logger {
        Logger::build(sink, capacity, Hmac::from_secret(key), now_millis, false)
    }

    /// For tests: a memory sink, a fixed clock, and a fixed fingerprint key.
    pub fn for_tests(capacity: usize, clock: fn() -> u64, auto_flush: bool) -> (Logger, MemorySink) {
        let sink = MemorySink::new();
        let logger = Logger::build(Box::new(sink.clone()), capacity, Hmac::new(b"cascabel-observe-test-key"), clock, auto_flush);
        (logger, sink)
    }

    fn build(sink: Box<dyn Sink>, capacity: usize, key: Hmac, clock: fn() -> u64, auto_flush: bool) -> Logger {
        let state = State { buffer: Buffer::new(capacity), dropped_total: 0, write_failures: 0 };
        Logger { inner: Arc::new(Inner { state: Mutex::new(state), sink: Mutex::new(sink), key, clock, auto_flush }) }
    }

    fn keep(&self, line: Line) {
        {
            let mut state = self.inner.state.lock().unwrap();
            if !state.buffer.push(line) {
                state.dropped_total = state.dropped_total.saturating_add(1);
            }
        }
        if self.inner.auto_flush {
            self.flush();
        }
    }

    /// Logs `event` with `args` in the order of its fields.
    pub fn emit(&self, event: &Event, args: &[Arg]) -> Result<(), ObserveError> {
        let line = render(event, args, (self.inner.clock)(), None, &self.inner.key)?;
        self.keep(line);
        Ok(())
    }

    /// Logs `event` as part of the request `id`.
    pub fn emit_in(&self, id: &RequestId, event: &Event, args: &[Arg]) -> Result<(), ObserveError> {
        let line = render(event, args, (self.inner.clock)(), Some(id), &self.inner.key)?;
        self.keep(line);
        Ok(())
    }

    /// Reports an error of the declared kind `decl`, with its context `args`.
    pub fn report(&self, decl: &ErrorDecl, args: &[Arg], id: Option<&RequestId>) -> Result<(), ObserveError> {
        let line = render_error(decl, args, (self.inner.clock)(), id, &self.inner.key)?;
        self.keep(line);
        Ok(())
    }

    /// A handle that adds a fresh request id to every entry.
    pub fn request(&self) -> RequestLog {
        RequestLog { logger: self.clone(), id: new_request_id() }
    }

    /// A handle for a request whose id is already known.
    pub fn request_with(&self, id: RequestId) -> RequestLog {
        RequestLog { logger: self.clone(), id }
    }

    /// Writes every buffered line (after a `log_dropped` entry if any were dropped).
    pub fn flush(&self) {
        let mut sink = self.inner.sink.lock().unwrap();
        let (mut lines, dropped) = {
            let mut state = self.inner.state.lock().unwrap();
            state.buffer.drain()
        };
        if lines.is_empty() && dropped == 0 {
            return;
        }
        if dropped > 0 {
            lines.insert(0, render_dropped(dropped, (self.inner.clock)()));
        }
        if sink.write(&lines).is_err() {
            let mut state = self.inner.state.lock().unwrap();
            state.write_failures = state.write_failures.saturating_add(lines.len() as u64);
        }
    }

    /// Starts a thread that flushes every `every`. It runs until the process ends.
    pub fn start_flusher(&self, every: Duration) {
        let logger = self.clone();
        let _ = std::thread::spawn(move || loop {
            std::thread::sleep(every);
            logger.flush();
        });
    }

    /// Entries dropped because the buffer was full, since start.
    pub fn dropped_total(&self) -> u64 {
        self.inner.state.lock().unwrap().dropped_total
    }

    /// Lines a sink failed to write, since start.
    pub fn write_failures(&self) -> u64 {
        self.inner.state.lock().unwrap().write_failures
    }

    /// The buffer's capacity in lines.
    pub fn capacity(&self) -> usize {
        self.inner.state.lock().unwrap().buffer.capacity()
    }

    /// The logger's own metrics in the exposition format.
    pub fn expose(&self, out: &mut Vec<u8>) {
        let (dropped, failures) = {
            let state = self.inner.state.lock().unwrap();
            (state.dropped_total, state.write_failures)
        };
        out.extend_from_slice(b"# HELP observe_log_dropped_total Log entries dropped because the buffer was full\n");
        out.extend_from_slice(b"# TYPE observe_log_dropped_total counter\n");
        out.extend_from_slice(format!("observe_log_dropped_total {}\n", dropped).as_bytes());
        out.extend_from_slice(b"# HELP observe_log_write_failures_total Log lines a sink failed to write\n");
        out.extend_from_slice(b"# TYPE observe_log_write_failures_total counter\n");
        out.extend_from_slice(format!("observe_log_write_failures_total {}\n", failures).as_bytes());
    }
}

impl Log for Logger {
    fn log(&self, level: Level, event: &'static str, fields: &[(&'static str, LogValue)]) {
        self.keep(render_log(level, event, fields, (self.inner.clock)(), None));
    }
}

/// A logger bound to one request's id.
#[derive(Clone)]
pub struct RequestLog {
    logger: Logger,
    id: RequestId,
}

impl RequestLog {
    pub fn id(&self) -> &RequestId {
        &self.id
    }

    pub fn id_text(&self) -> String {
        String::from_utf8_lossy(self.id.text()).to_string()
    }

    pub fn emit(&self, event: &Event, args: &[Arg]) -> Result<(), ObserveError> {
        self.logger.emit_in(&self.id, event, args)
    }

    pub fn report(&self, decl: &ErrorDecl, args: &[Arg]) -> Result<(), ObserveError> {
        self.logger.report(decl, args, Some(&self.id))
    }
}

impl Log for RequestLog {
    fn log(&self, level: Level, event: &'static str, fields: &[(&'static str, LogValue)]) {
        let line = render_log(level, event, fields, (self.logger.inner.clock)(), Some(&self.id));
        self.logger.keep(line);
    }
}

// ---------------------------------------------------------------------------
// Metrics
// ---------------------------------------------------------------------------

/// A metric shared between the code that updates it and the exposition.
pub type Shared<T> = Arc<Mutex<T>>;

/// What `describe` shows of a metric.
#[derive(Clone, Debug)]
pub struct MetricInfo {
    pub name: &'static str,
    pub help: &'static str,
    pub kind: &'static str,
    pub label: &'static str,
    pub values: Vec<&'static str>,
    pub buckets: Vec<u64>,
}

fn label_values<L: Label>() -> Vec<&'static str> {
    let mut out = Vec::new();
    if L::key().is_empty() {
        return out;
    }
    for i in 0..L::count() {
        out.push(L::name(i));
    }
    out
}

/// A typed text response, such as `/metrics`.
#[derive(Clone, Debug)]
pub struct TextResponse {
    pub status: u16,
    pub content_type: &'static str,
    pub body: Vec<u8>,
}

// ---------------------------------------------------------------------------
// Health
// ---------------------------------------------------------------------------

/// Declared checks with the functions that run them.
pub struct Health {
    decl: HealthDecl,
    probes: Vec<fn() -> bool>,
}

impl Health {
    /// The response for the current state: 503 when a critical check fails, else 200.
    pub fn respond(&self) -> HealthResponse {
        let ok: Vec<bool> = self.probes.iter().map(|p| p()).collect();
        health(&self.decl, &ok)
    }
}

// ---------------------------------------------------------------------------
// The declaration
// ---------------------------------------------------------------------------

/// An app's observability, declared in one place. Every `event`, `error`, metric and check
/// declared here is listed by `describe_markdown` and `describe_json`.
pub struct Observe {
    events: Vec<Event>,
    errors: Vec<ErrorDecl>,
    metrics: Vec<MetricInfo>,
    exposers: Vec<Box<dyn Fn(&mut Vec<u8>) + Send + Sync>>,
    checks: Option<HealthDecl>,
    capacity: usize,
}

impl Observe {
    /// A declaration whose logger buffers at most `capacity` lines.
    pub fn new(capacity: usize) -> Observe {
        Observe { events: Vec::new(), errors: Vec::new(), metrics: Vec::new(), exposers: Vec::new(), checks: None, capacity }
    }

    fn event_name_taken(&self, name: &str) -> bool {
        self.events.iter().any(|e| e.name() == name)
    }

    /// Declares an event.
    pub fn event(&mut self, name: &'static str, level: Level, fields: &[Field]) -> Result<Event, ObserveError> {
        if self.event_name_taken(name) {
            return Err(ObserveError::DuplicateName);
        }
        let event = Event::declare(name, level, fields)?;
        self.events.push(event.clone());
        Ok(event)
    }

    /// Declares an error kind with a stable code; its context fields follow the same rules.
    pub fn error(&mut self, code: &'static str, name: &'static str, fields: &[Field]) -> Result<ErrorDecl, ObserveError> {
        if self.errors.iter().any(|e| e.code() == code) {
            return Err(ObserveError::DuplicateName);
        }
        let event = self.event(name, Level::Error, fields)?;
        let decl = ErrorDecl::declare(code, event)?;
        self.errors.push(decl.clone());
        Ok(decl)
    }

    fn metric_name_taken(&self, name: &str) -> bool {
        self.metrics.iter().any(|m| m.name == name)
    }

    pub fn counter<L: Label + Send + 'static>(&mut self, name: &'static str, help: &'static str) -> Result<Shared<Counter<L>>, ObserveError> {
        if self.metric_name_taken(name) {
            return Err(ObserveError::DuplicateName);
        }
        let metric = Arc::new(Mutex::new(Counter::<L>::declare(name, help)?));
        let seen = metric.clone();
        self.exposers.push(Box::new(move |out: &mut Vec<u8>| seen.lock().unwrap().expose(out)));
        self.metrics.push(MetricInfo { name, help, kind: "counter", label: L::key(), values: label_values::<L>(), buckets: Vec::new() });
        Ok(metric)
    }

    pub fn gauge<L: Label + Send + 'static>(&mut self, name: &'static str, help: &'static str) -> Result<Shared<Gauge<L>>, ObserveError> {
        if self.metric_name_taken(name) {
            return Err(ObserveError::DuplicateName);
        }
        let metric = Arc::new(Mutex::new(Gauge::<L>::declare(name, help)?));
        let seen = metric.clone();
        self.exposers.push(Box::new(move |out: &mut Vec<u8>| seen.lock().unwrap().expose(out)));
        self.metrics.push(MetricInfo { name, help, kind: "gauge", label: L::key(), values: label_values::<L>(), buckets: Vec::new() });
        Ok(metric)
    }

    /// A histogram with fixed `bounds` (strictly increasing, 1 to 32 of them).
    pub fn histogram<L: Label + Send + 'static>(&mut self, name: &'static str, help: &'static str, bounds: &[u64]) -> Result<Shared<Histogram<L>>, ObserveError> {
        if self.metric_name_taken(name) {
            return Err(ObserveError::DuplicateName);
        }
        let b = Bounds::new(bounds)?;
        let metric = Arc::new(Mutex::new(Histogram::<L>::declare(name, help, b)?));
        let seen = metric.clone();
        self.exposers.push(Box::new(move |out: &mut Vec<u8>| seen.lock().unwrap().expose(out)));
        self.metrics.push(MetricInfo { name, help, kind: "histogram", label: L::key(), values: label_values::<L>(), buckets: bounds.to_vec() });
        Ok(metric)
    }

    /// Declares the health checks, each with the function that runs it.
    pub fn health(&mut self, checks: &[(Check, fn() -> bool)]) -> Result<Health, ObserveError> {
        let only: Vec<Check> = checks.iter().map(|c| c.0).collect();
        let decl = HealthDecl::declare(&only)?;
        self.checks = Some(decl.clone());
        Ok(Health { decl, probes: checks.iter().map(|c| c.1).collect() })
    }

    /// The logger for this declaration.
    pub fn logger(&self, sink: Box<dyn Sink>, key: Secret) -> Logger {
        Logger::new(sink, self.capacity, key)
    }

    /// `/metrics`: every declared metric, then the logger's own counters.
    pub fn exposition(&self, logger: Option<&Logger>) -> TextResponse {
        let mut body = Vec::new();
        for e in self.exposers.iter() {
            e(&mut body);
        }
        if let Some(l) = logger {
            l.expose(&mut body);
        }
        TextResponse { status: 200, content_type: "text/plain; version=0.0.4", body }
    }

    pub fn events(&self) -> &[Event] {
        &self.events
    }

    pub fn metrics(&self) -> &[MetricInfo] {
        &self.metrics
    }

    /// The declaration as Markdown tables, for review.
    pub fn describe_markdown(&self) -> String {
        let mut out = String::new();
        out.push_str("### Events\n\n| event | level | field | kind | sensitivity | shown as |\n|---|---|---|---|---|---|\n");
        for e in self.events.iter() {
            if e.fields().is_empty() {
                out.push_str(&format!("| `{}` | {} | | | | |\n", e.name(), e.level().name()));
            }
            for f in e.fields().iter() {
                out.push_str(&format!("| `{}` | {} | `{}` | {} | {} | {} |\n", e.name(), e.level().name(), f.name(), f.kind().name(), f.kind().sensitivity(), shown_as(f.kind())));
            }
        }
        out.push_str("\n### Error kinds\n\n| code | event | fingerprint |\n|---|---|---|\n");
        for d in self.errors.iter() {
            out.push_str(&format!("| `{}` | `{}` | `{}` |\n", d.code(), d.event().name(), String::from_utf8_lossy(d.fingerprint())));
        }
        out.push_str("\n### Metrics\n\n| metric | kind | label | values (series) | buckets | help |\n|---|---|---|---|---|---|\n");
        for m in self.metrics.iter() {
            let series = if m.values.is_empty() { 1 } else { m.values.len() };
            let buckets: Vec<String> = m.buckets.iter().map(|b| b.to_string()).collect();
            out.push_str(&format!("| `{}` | {} | {} | {} ({}) | {} | {} |\n", m.name, m.kind, if m.label.is_empty() { "none" } else { m.label }, m.values.join(", "), series, buckets.join(", "), m.help));
        }
        out.push_str("\n### Health checks\n\n| check | critical |\n|---|---|\n");
        if let Some(h) = &self.checks {
            for c in h.checks().iter() {
                out.push_str(&format!("| `{}` | {} |\n", c.name, if c.critical { "yes (503)" } else { "no (degraded)" }));
            }
        }
        out.push_str(&format!("\n### Logger\n\n| buffer | when full | line format |\n|---|---|---|\n| {} lines | drop newest, counted (`observe_log_dropped_total`, `log_dropped` entry) | one JSON object per line, printable ASCII |\n", self.capacity));
        out
    }

    /// The declaration as JSON (cascabel_json's encoder), for tooling.
    pub fn describe_json(&self) -> Vec<u8> {
        let mut events = Vec::new();
        for e in self.events.iter() {
            let mut fields = Vec::new();
            for f in e.fields().iter() {
                fields.push(object(vec![
                    ("name", text(f.name())),
                    ("kind", text(f.kind().name())),
                    ("sensitivity", text(f.kind().sensitivity())),
                    ("shown_as", text(&shown_as(f.kind()))),
                ]));
            }
            events.push(object(vec![("name", text(e.name())), ("level", text(e.level().name())), ("fields", Json::Array(fields))]));
        }
        let mut errors = Vec::new();
        for d in self.errors.iter() {
            errors.push(object(vec![
                ("code", text(d.code())),
                ("event", text(d.event().name())),
                ("fingerprint", text(&String::from_utf8_lossy(d.fingerprint()))),
            ]));
        }
        let mut metrics = Vec::new();
        for m in self.metrics.iter() {
            let values: Vec<Json> = m.values.iter().map(|v| text(v)).collect();
            let buckets: Vec<Json> = m.buckets.iter().map(|b| Json::Number(Number::from_u64(*b))).collect();
            metrics.push(object(vec![
                ("name", text(m.name)),
                ("kind", text(m.kind)),
                ("label", text(m.label)),
                ("values", Json::Array(values)),
                ("buckets", Json::Array(buckets)),
                ("help", text(m.help)),
            ]));
        }
        let mut checks = Vec::new();
        if let Some(h) = &self.checks {
            for c in h.checks().iter() {
                checks.push(object(vec![("name", text(c.name)), ("critical", Json::Bool(c.critical))]));
            }
        }
        let logger = object(vec![
            ("buffer_lines", Json::Number(Number::from_u64(self.capacity as u64))),
            ("when_full", text("drop_newest")),
            ("dropped_metric", text("observe_log_dropped_total")),
        ]);
        let all = object(vec![
            ("events", Json::Array(events)),
            ("errors", Json::Array(errors)),
            ("metrics", Json::Array(metrics)),
            ("health", Json::Array(checks)),
            ("logger", logger),
        ]);
        let bytes = encode(&all);
        cascabel_json::dispose(all);
        bytes
    }
}

/// How a field's value appears in a line.
pub fn shown_as(kind: Kind) -> String {
    match kind {
        Kind::Int | Kind::Uint => "number".to_string(),
        Kind::Flag => "true/false".to_string(),
        Kind::Code => "code from source".to_string(),
        Kind::Personal(r) | Kind::Secret(r) => match r {
            Redaction::Prefix(n) => format!("prefix({})", n),
            other => other.name().to_string(),
        },
    }
}

fn text(s: &str) -> Json {
    Json::Str(s.as_bytes().to_vec())
}

fn object(members: Vec<(&str, Json)>) -> Json {
    let mut out = Vec::new();
    for (k, v) in members {
        out.push(Member { key: k.as_bytes().to_vec(), value: v });
    }
    Json::Object(out)
}
