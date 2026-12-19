//! What the account flows log. Every field of every `AccountEvent` is a number, a flag or a
//! `&'static str` (a literal code from this crate's source), so no event can carry an email
//! address, a token or a password: a run-time string does not fit (`broken/log_address.rs`).
//! `ToLog` sends them to any `cascabel_observe::Log`.

use std::sync::Mutex;

use cascabel_observe::{Level, Log, LogValue};

#[derive(Clone, Copy, PartialEq)]
pub enum AccountEvent {
    /// A sign-up, resend or forgot request was answered (`plan` says which mail went out; it
    /// is for operators, never for the requester).
    Requested { flow: &'static str, plan: &'static str, user: u64 },
    /// A token was redeemed or refused (`outcome` is `Outcome::code`).
    Redeemed { purpose: &'static str, outcome: &'static str, user: u64 },
    /// A reset completed: the user's sessions and tokens were revoked (`superseded` rows).
    Revoked { user: u64, epoch: u64, superseded: u64 },
    /// A sign-in was decided (`outcome`: `signed_in`, `invalid`, `unverified`, `locked`).
    SignIn { outcome: &'static str, user: u64 },
    /// A request was refused by a limit before any lookup.
    Throttled { flow: &'static str, by: &'static str, retry_after: u64 },
    /// A mail was posted to the outbox (in the request's transaction).
    MailPosted { mail: &'static str, parcel: u64 },
    /// A request failed (`code` is `AccountError::code`).
    Failed { flow: &'static str, code: &'static str },
}

impl AccountEvent {
    pub fn name(&self) -> &'static str {
        match self {
            AccountEvent::Requested { .. } => "account_requested",
            AccountEvent::Redeemed { .. } => "account_token_redeemed",
            AccountEvent::Revoked { .. } => "account_sessions_revoked",
            AccountEvent::SignIn { .. } => "account_sign_in",
            AccountEvent::Throttled { .. } => "account_throttled",
            AccountEvent::MailPosted { .. } => "account_mail_posted",
            AccountEvent::Failed { .. } => "account_failed",
        }
    }

    pub fn level(&self) -> Level {
        match self {
            AccountEvent::Throttled { .. } => Level::Warn,
            AccountEvent::Failed { .. } => Level::Error,
            _ => Level::Info,
        }
    }

    pub fn fields(&self) -> Vec<(&'static str, LogValue)> {
        match *self {
            AccountEvent::Requested { flow, plan, user } => {
                vec![("flow", LogValue::Code(flow)), ("plan", LogValue::Code(plan)), ("user", LogValue::Uint(user))]
            }
            AccountEvent::Redeemed { purpose, outcome, user } => {
                vec![("purpose", LogValue::Code(purpose)), ("outcome", LogValue::Code(outcome)), ("user", LogValue::Uint(user))]
            }
            AccountEvent::Revoked { user, epoch, superseded } => {
                vec![("user", LogValue::Uint(user)), ("epoch", LogValue::Uint(epoch)), ("superseded", LogValue::Uint(superseded))]
            }
            AccountEvent::SignIn { outcome, user } => vec![("outcome", LogValue::Code(outcome)), ("user", LogValue::Uint(user))],
            AccountEvent::Throttled { flow, by, retry_after } => {
                vec![("flow", LogValue::Code(flow)), ("by", LogValue::Code(by)), ("retry_after", LogValue::Uint(retry_after))]
            }
            AccountEvent::MailPosted { mail, parcel } => vec![("mail", LogValue::Code(mail)), ("parcel", LogValue::Uint(parcel))],
            AccountEvent::Failed { flow, code } => vec![("flow", LogValue::Code(flow)), ("code", LogValue::Code(code))],
        }
    }
}

/// Where account events go.
pub trait AccountLog: Send + Sync {
    fn record(&self, event: AccountEvent);
}

/// Discards events.
pub struct NoLog;

impl AccountLog for NoLog {
    fn record(&self, _event: AccountEvent) {}
}

/// Keeps events in memory (tests, the example).
pub struct MemoryLog {
    events: Mutex<Vec<AccountEvent>>,
}

impl MemoryLog {
    pub fn new() -> MemoryLog {
        MemoryLog { events: Mutex::new(Vec::new()) }
    }

    pub fn events(&self) -> Vec<AccountEvent> {
        match self.events.lock() {
            Ok(e) => e.clone(),
            Err(_) => Vec::new(),
        }
    }
}

impl AccountLog for MemoryLog {
    fn record(&self, event: AccountEvent) {
        if let Ok(mut e) = self.events.lock() {
            e.push(event);
        }
    }
}

/// Sends each event to an observe `Log` as one entry: the event's name, its level, its fields.
pub struct ToLog<L: Log + Send + Sync>(pub L);

impl<L: Log + Send + Sync> AccountLog for ToLog<L> {
    fn record(&self, event: AccountEvent) {
        self.0.log(event.level(), event.name(), &event.fields());
    }
}
