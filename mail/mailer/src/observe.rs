//! The seam to `cascabel_observe`: `ToLog` turns every `MailEvent` into one structured log
//! entry through observe's `Log` trait (its `Logger` and `RequestLog` implement it). Every
//! field is a number, a flag or a code from this crate's source: `LogValue` has no variant
//! for text that arrived at run time, so an address or a credential cannot be passed.

use crate::log::{MailEvent, MailLog};
use cascabel_observe::{Level, Log, LogValue};

/// A `MailLog` that writes to any observe `Log`:
/// `Mailer::local_relay_plaintext(..).logging(Arc::new(ToLog(logger.clone())))`.
pub struct ToLog<L>(pub L);

impl<L: Log + Send + Sync + 'static> MailLog for ToLog<L> {
    fn record(&self, event: MailEvent) {
        match event {
            MailEvent::Sent { code, recipients, bytes } => self.0.log(
                Level::Info,
                "mail_sent",
                &[
                    ("code", LogValue::Uint(code as u64)),
                    ("recipients", LogValue::Uint(recipients as u64)),
                    ("bytes", LogValue::Uint(bytes)),
                ],
            ),
            MailEvent::AlreadySent => self.0.log(Level::Info, "mail_already_sent", &[]),
            MailEvent::Failed { code, transient, reply } => self.0.log(
                if transient { Level::Warn } else { Level::Error },
                "mail_failed",
                &[
                    ("code", LogValue::Code(code)),
                    ("transient", LogValue::Flag(transient)),
                    ("reply", LogValue::Uint(reply as u64)),
                ],
            ),
        }
    }
}
