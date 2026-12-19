//! The logging seam. Every event is a typed value with no free text, so an implementation
//! (the `observe` library, through `ToLog`) can encode it as one structured line. This crate
//! ships two: `NoLog` and `MemoryLog` (for tests).

use std::sync::Mutex;

/// What happened to a job or a schedule entry.
#[derive(Clone, Copy, PartialEq, Eq)]
pub enum JobEvent {
    /// A job row was written (`deduped`: an equal pending job already existed; no new row).
    Enqueued { kind: &'static str, id: i64, deduped: bool },
    /// A worker took the job; `attempt` is its lease token.
    Claimed { kind: &'static str, id: i64, attempt: u32 },
    /// The handler's decision was stored. `code` is `Settled::code()`; `state` is the
    /// resulting state code (0 ready, 2 done, 3 dead).
    Settled { kind: &'static str, id: i64, attempt: u32, code: &'static str, state: u8 },
    /// The decision arrived after the lease was lost; nothing was stored.
    LeaseLost { kind: &'static str, id: i64, attempt: u32 },
    /// An expired lease was reaped: the job is ready again (`dead` false) or dead.
    Reaped { id: i64, attempt: u32, dead: bool },
    /// A schedule entry fired its tick and enqueued job `id` (`duplicate`: another scheduler
    /// had already fired this tick; nothing was enqueued).
    Fired { entry: &'static str, tick: u64, id: i64, duplicate: bool },
    /// A store operation failed with this error code.
    StoreError { code: &'static str },
    /// A parcel was posted to an outbox kind (`deduped`: its key had been posted before; the
    /// first parcel and job are returned and nothing was written).
    Posted { kind: &'static str, parcel: i64, job: i64, deduped: bool },
    /// A claimed outbox job found its parcel already delivered: completed without sending.
    AlreadyDelivered { kind: &'static str, parcel: i64, job: i64 },
}

/// Where events go. Implementations must not block for long: workers call it inline.
pub trait JobLog: Send + Sync + 'static {
    fn record(&self, event: JobEvent);
}

/// Discards every event.
pub struct NoLog;

impl JobLog for NoLog {
    fn record(&self, _event: JobEvent) {}
}

/// Keeps every event, for tests.
pub struct MemoryLog {
    events: Mutex<Vec<JobEvent>>,
}

impl MemoryLog {
    pub fn new() -> MemoryLog {
        MemoryLog { events: Mutex::new(Vec::new()) }
    }

    pub fn events(&self) -> Vec<JobEvent> {
        self.events.lock().unwrap().clone()
    }
}

impl JobLog for MemoryLog {
    fn record(&self, event: JobEvent) {
        self.events.lock().unwrap().push(event);
    }
}
