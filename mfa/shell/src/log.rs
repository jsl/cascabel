//! What the second-factor flows log. Every field of every `MfaEvent` is a number or a
//! `&'static str` (a literal code from this crate's source), so no event can carry a code, a
//! secret, a recovery code or an address: a run-time string or byte slice does not fit
//! (`broken/log_secret.rs`). `ToLog` sends them to any `cascabel_observe::Log`.

use std::sync::Mutex;

use cascabel_observe::{Level, Log, LogValue};

#[derive(Clone, Copy, PartialEq)]
pub enum MfaEvent {
    /// An enrolment step (`stage`: `started`, `confirmed`, `refused`), for secret `generation`.
    Enrolment { stage: &'static str, user: u64, generation: u64 },
    /// A code or recovery code was checked (`method`: `code`, `recovery_code`; `outcome`:
    /// `accepted`, `rejected`).
    Checked { method: &'static str, outcome: &'static str, user: u64 },
    /// A sign-in step (`outcome`: `password_only`, `challenged`, `completed`, `refused`).
    SignIn { outcome: &'static str, user: u64 },
    /// A new recovery set was issued.
    RecoveryIssued { user: u64, generation: u64 },
    /// The factor was turned off.
    Disabled { user: u64 },
    /// A limit refused an attempt before any check.
    Throttled { flow: &'static str, by: &'static str, retry_after: u64 },
    /// A request failed (`code` is `MfaError::code`).
    Failed { flow: &'static str, code: &'static str },
}

impl MfaEvent {
    pub fn name(&self) -> &'static str {
        match self {
            MfaEvent::Enrolment { .. } => "mfa_enrolment",
            MfaEvent::Checked { .. } => "mfa_checked",
            MfaEvent::SignIn { .. } => "mfa_sign_in",
            MfaEvent::RecoveryIssued { .. } => "mfa_recovery_issued",
            MfaEvent::Disabled { .. } => "mfa_disabled",
            MfaEvent::Throttled { .. } => "mfa_throttled",
            MfaEvent::Failed { .. } => "mfa_failed",
        }
    }

    pub fn level(&self) -> Level {
        match self {
            MfaEvent::Throttled { .. } => Level::Warn,
            MfaEvent::Failed { .. } => Level::Error,
            _ => Level::Info,
        }
    }

    pub fn fields(&self) -> Vec<(&'static str, LogValue)> {
        match *self {
            MfaEvent::Enrolment { stage, user, generation } => {
                vec![("stage", LogValue::Code(stage)), ("user", LogValue::Uint(user)), ("generation", LogValue::Uint(generation))]
            }
            MfaEvent::Checked { method, outcome, user } => {
                vec![("method", LogValue::Code(method)), ("outcome", LogValue::Code(outcome)), ("user", LogValue::Uint(user))]
            }
            MfaEvent::SignIn { outcome, user } => vec![("outcome", LogValue::Code(outcome)), ("user", LogValue::Uint(user))],
            MfaEvent::RecoveryIssued { user, generation } => vec![("user", LogValue::Uint(user)), ("generation", LogValue::Uint(generation))],
            MfaEvent::Disabled { user } => vec![("user", LogValue::Uint(user))],
            MfaEvent::Throttled { flow, by, retry_after } => {
                vec![("flow", LogValue::Code(flow)), ("by", LogValue::Code(by)), ("retry_after", LogValue::Uint(retry_after))]
            }
            MfaEvent::Failed { flow, code } => vec![("flow", LogValue::Code(flow)), ("code", LogValue::Code(code))],
        }
    }
}

/// Where events go.
pub trait MfaLog: Send + Sync {
    fn record(&self, event: MfaEvent);
}

/// Discards events.
pub struct NoLog;

impl MfaLog for NoLog {
    fn record(&self, _event: MfaEvent) {}
}

/// Keeps events in memory (tests, the example).
pub struct MemoryLog {
    events: Mutex<Vec<MfaEvent>>,
}

impl MemoryLog {
    pub fn new() -> MemoryLog {
        MemoryLog { events: Mutex::new(Vec::new()) }
    }

    pub fn events(&self) -> Vec<MfaEvent> {
        match self.events.lock() {
            Ok(e) => e.clone(),
            Err(_) => Vec::new(),
        }
    }
}

impl MfaLog for MemoryLog {
    fn record(&self, event: MfaEvent) {
        if let Ok(mut e) = self.events.lock() {
            e.push(event);
        }
    }
}

/// Sends each event to an observe `Log` as one entry: the event's name, its level, its fields.
pub struct ToLog<L: Log + Send + Sync>(pub L);

impl<L: Log + Send + Sync> MfaLog for ToLog<L> {
    fn record(&self, event: MfaEvent) {
        self.0.log(event.level(), event.name(), &event.fields());
    }
}
