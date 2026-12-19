//! The logging seam, as fetch, jobs and mail have it: every event is a typed value made only
//! of numbers, flags and codes written in this crate's source (`&'static str`). There is no
//! variant for a token, a code, a state, a verifier, a URL, a setting value or a body, so none
//! can reach a log line (`broken/log_token.rs`).

use cascabel_observe::{Level, Log, LogValue};
use std::sync::Mutex;

/// What happened in one flow or one token call. `provider` is the provider's index in the
/// declaration.
#[derive(Clone, Copy, PartialEq, Debug)]
pub enum OAuthEvent {
    /// `begin` sent a browser to the provider.
    FlowStarted { provider: usize, pending: usize },
    /// A callback or `begin` was refused: the error's stable code.
    FlowRefused { provider: usize, code: &'static str },
    /// A code was exchanged: the token endpoint's status, whether a refresh token came, and
    /// the granted lifetime in seconds.
    Connected { provider: usize, status: u16, refresh: bool, lifetime: u64 },
    /// A refresh succeeded.
    Refreshed { provider: usize, status: u16, lifetime: u64 },
    /// A token call failed: this crate's code and, when fetch failed, fetch's code (else "").
    TokenFailed { provider: usize, code: &'static str, fetch: &'static str },
}

/// Where events go. Implementations must not block for long: the shell calls it inline.
pub trait OAuthLog: Send + Sync + 'static {
    fn record(&self, event: OAuthEvent);
}

/// Discards every event (the default).
pub struct NoLog;

impl OAuthLog for NoLog {
    fn record(&self, _event: OAuthEvent) {}
}

/// Keeps every event, for tests.
pub struct MemoryLog {
    events: Mutex<Vec<OAuthEvent>>,
}

impl MemoryLog {
    pub fn new() -> MemoryLog {
        MemoryLog { events: Mutex::new(Vec::new()) }
    }

    pub fn events(&self) -> Vec<OAuthEvent> {
        match self.events.lock() {
            Ok(e) => e.clone(),
            Err(_) => Vec::new(),
        }
    }
}

impl OAuthLog for MemoryLog {
    fn record(&self, event: OAuthEvent) {
        if let Ok(mut e) = self.events.lock() {
            e.push(event);
        }
    }
}

/// An `OAuthLog` that writes to any observe `Log`: `.logging(Arc::new(ToLog(logger)))`.
pub struct ToLog<L>(pub L);

fn n(v: usize) -> LogValue {
    LogValue::Uint(v as u64)
}

impl<L: Log + Send + Sync + 'static> OAuthLog for ToLog<L> {
    fn record(&self, event: OAuthEvent) {
        match event {
            OAuthEvent::FlowStarted { provider, pending } => {
                self.0.log(Level::Info, "oauth_flow_started", &[("provider", n(provider)), ("pending", n(pending))])
            }
            OAuthEvent::FlowRefused { provider, code } => {
                self.0.log(Level::Warn, "oauth_flow_refused", &[("provider", n(provider)), ("code", LogValue::Code(code))])
            }
            OAuthEvent::Connected { provider, status, refresh, lifetime } => self.0.log(
                Level::Info,
                "oauth_connected",
                &[
                    ("provider", n(provider)),
                    ("status", LogValue::Uint(status as u64)),
                    ("refresh", LogValue::Flag(refresh)),
                    ("lifetime", LogValue::Uint(lifetime)),
                ],
            ),
            OAuthEvent::Refreshed { provider, status, lifetime } => self.0.log(
                Level::Info,
                "oauth_refreshed",
                &[("provider", n(provider)), ("status", LogValue::Uint(status as u64)), ("lifetime", LogValue::Uint(lifetime))],
            ),
            OAuthEvent::TokenFailed { provider, code, fetch } => self.0.log(
                Level::Warn,
                "oauth_token_failed",
                &[("provider", n(provider)), ("code", LogValue::Code(code)), ("fetch", LogValue::Code(fetch))],
            ),
        }
    }
}
