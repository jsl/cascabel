//! The seam to `cascabel_observe`: `ToLog` turns every `FetchEvent` into one structured log
//! entry through observe's `Log` trait. Every field is a number, a flag or a code from this
//! crate's source: `LogValue` has no variant for text that arrived at run time.

use crate::log::{FetchEvent, FetchLog};
use cascabel_observe::{Level, Log, LogValue};

/// A `FetchLog` that writes to any observe `Log`:
/// `Client::new(decl).logging(Arc::new(ToLog(logger.clone())))`.
pub struct ToLog<L>(pub L);

fn n(v: usize) -> LogValue {
    LogValue::Uint(v as u64)
}

impl<L: Log + Send + Sync + 'static> FetchLog for ToLog<L> {
    fn record(&self, event: FetchEvent) {
        match event {
            FetchEvent::Answered { endpoint, method, attempt, status, bytes, elapsed_ms } => self.0.log(
                if status >= 500 { Level::Warn } else { Level::Info },
                "fetch_answered",
                &[
                    ("endpoint", n(endpoint)),
                    ("method", LogValue::Code(method)),
                    ("attempt", LogValue::Uint(attempt as u64)),
                    ("status", LogValue::Uint(status as u64)),
                    ("bytes", LogValue::Uint(bytes)),
                    ("elapsed_ms", LogValue::Uint(elapsed_ms)),
                ],
            ),
            FetchEvent::Failed { endpoint, method, attempt, code, elapsed_ms } => self.0.log(
                Level::Warn,
                "fetch_failed",
                &[
                    ("endpoint", n(endpoint)),
                    ("method", LogValue::Code(method)),
                    ("attempt", LogValue::Uint(attempt as u64)),
                    ("code", LogValue::Code(code)),
                    ("elapsed_ms", LogValue::Uint(elapsed_ms)),
                ],
            ),
            FetchEvent::Redirected { endpoint, to, status } => self.0.log(
                Level::Info,
                "fetch_redirected",
                &[("endpoint", n(endpoint)), ("to", n(to)), ("status", LogValue::Uint(status as u64))],
            ),
            FetchEvent::WebhookVerified { webhook } => self.0.log(Level::Info, "webhook_verified", &[("webhook", n(webhook))]),
            FetchEvent::WebhookRefused { webhook, code, status } => self.0.log(
                Level::Warn,
                "webhook_refused",
                &[("webhook", n(webhook)), ("code", LogValue::Code(code)), ("status", LogValue::Uint(status as u64))],
            ),
        }
    }
}
