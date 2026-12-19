//! The logging seam, as `jobs` and `mail` have it: every event is a typed value made only of
//! numbers, flags and codes written in this crate's source (`&'static str`), so an
//! implementation (observe's `Log`, through `ToLog`) can write it as one structured line.
//! An endpoint appears as its index in the declaration and a method as its name; there is no
//! variant for a URL, a query string, a header, a body, a key or a signature, so none can
//! reach a log line.

use std::sync::Mutex;

/// What happened to one outbound request or one inbound webhook.
#[derive(Clone, Copy, PartialEq, Debug)]
pub enum FetchEvent {
    /// An attempt got a complete response: the endpoint's index, the method, the attempt
    /// (from 1), the status, the body's size and how long it took.
    Answered { endpoint: usize, method: &'static str, attempt: u32, status: u16, bytes: u64, elapsed_ms: u64 },
    /// An attempt failed before a complete response: the error's stable code.
    Failed { endpoint: usize, method: &'static str, attempt: u32, code: &'static str, elapsed_ms: u64 },
    /// A declared redirect was followed to the endpoint `to`.
    Redirected { endpoint: usize, to: usize, status: u16 },
    /// An inbound webhook passed `verify` (its index among the app's inbound hooks).
    WebhookVerified { webhook: usize },
    /// An inbound webhook was refused: the error's code and the status sent back.
    WebhookRefused { webhook: usize, code: &'static str, status: u16 },
}

/// Where events go. Implementations must not block for long: the client calls it inline.
pub trait FetchLog: Send + Sync + 'static {
    fn record(&self, event: FetchEvent);
}

/// Discards every event (the default of every `Client`).
pub struct NoLog;

impl FetchLog for NoLog {
    fn record(&self, _event: FetchEvent) {}
}

/// Keeps every event, for tests.
pub struct MemoryLog {
    events: Mutex<Vec<FetchEvent>>,
}

impl MemoryLog {
    pub fn new() -> MemoryLog {
        MemoryLog { events: Mutex::new(Vec::new()) }
    }

    pub fn events(&self) -> Vec<FetchEvent> {
        self.events.lock().unwrap().clone()
    }
}

impl FetchLog for MemoryLog {
    fn record(&self, event: FetchEvent) {
        self.events.lock().unwrap().push(event);
    }
}
