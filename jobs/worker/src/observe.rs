//! The seam to `cascabel_observe`: `ToLog` turns every `JobEvent` into one structured log
//! entry through observe's `Log` trait (its `Logger` and `RequestLog` implement it). Every
//! field is a number, a flag or a code written in the source, so no text from a job's
//! payload or its database row can reach a log line.

use crate::log::{JobEvent, JobLog};
use cascabel_observe::{Level, Log, LogValue};

/// A `JobLog` that writes to any observe `Log`:
/// `reg.open(schema, clock, Arc::new(ToLog(logger.clone())))`.
pub struct ToLog<L>(pub L);

impl<L: Log + Send + Sync + 'static> JobLog for ToLog<L> {
    fn record(&self, event: JobEvent) {
        match event {
            JobEvent::Enqueued { kind, id, deduped } => self.0.log(
                Level::Info,
                "job_enqueued",
                &[("kind", LogValue::Code(kind)), ("id", LogValue::Int(id)), ("deduped", LogValue::Flag(deduped))],
            ),
            JobEvent::Claimed { kind, id, attempt } => self.0.log(
                Level::Info,
                "job_claimed",
                &[("kind", LogValue::Code(kind)), ("id", LogValue::Int(id)), ("attempt", LogValue::Uint(attempt as u64))],
            ),
            JobEvent::Settled { kind, id, attempt, code, state } => self.0.log(
                if state == 3 { Level::Warn } else { Level::Info },
                "job_settled",
                &[
                    ("kind", LogValue::Code(kind)),
                    ("id", LogValue::Int(id)),
                    ("attempt", LogValue::Uint(attempt as u64)),
                    ("code", LogValue::Code(code)),
                    ("state", LogValue::Uint(state as u64)),
                ],
            ),
            JobEvent::LeaseLost { kind, id, attempt } => self.0.log(
                Level::Warn,
                "job_lease_lost",
                &[("kind", LogValue::Code(kind)), ("id", LogValue::Int(id)), ("attempt", LogValue::Uint(attempt as u64))],
            ),
            JobEvent::Reaped { id, attempt, dead } => self.0.log(
                if dead { Level::Warn } else { Level::Info },
                "job_reaped",
                &[("id", LogValue::Int(id)), ("attempt", LogValue::Uint(attempt as u64)), ("dead", LogValue::Flag(dead))],
            ),
            JobEvent::Fired { entry, tick, id, duplicate } => self.0.log(
                Level::Info,
                "schedule_fired",
                &[
                    ("entry", LogValue::Code(entry)),
                    ("tick", LogValue::Uint(tick)),
                    ("id", LogValue::Int(id)),
                    ("duplicate", LogValue::Flag(duplicate)),
                ],
            ),
            JobEvent::StoreError { code } => self.0.log(Level::Error, "job_store_error", &[("code", LogValue::Code(code))]),
            JobEvent::Posted { kind, parcel, job, deduped } => self.0.log(
                Level::Info,
                "outbox_posted",
                &[
                    ("kind", LogValue::Code(kind)),
                    ("parcel", LogValue::Int(parcel)),
                    ("job", LogValue::Int(job)),
                    ("deduped", LogValue::Flag(deduped)),
                ],
            ),
            JobEvent::AlreadyDelivered { kind, parcel, job } => self.0.log(
                Level::Info,
                "outbox_already_delivered",
                &[("kind", LogValue::Code(kind)), ("parcel", LogValue::Int(parcel)), ("job", LogValue::Int(job))],
            ),
        }
    }
}
