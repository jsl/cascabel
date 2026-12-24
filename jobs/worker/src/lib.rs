//! cascabel_jobs_worker: the shell of background jobs (Rust dialect, unproved, tested).
//!
//! It moves job rows between the app's database (through `db_runtime`'s transaction
//! handles) and the pure state machine of `cascabel_jobs`, runs handlers on worker threads,
//! fires schedule entries, and renders the declaration for review. Every decision about a
//! job is made by a `cascabel_jobs` function; this crate only reads and writes rows.
//!
//! - `tables`: the three entities the app adds to its schema, and finding them again.
//! - `store`: enqueue (only through a `WriteTx`), claim, settle and reap, as transactions.
//! - `outbox`: deliveries to the outside world (mail, HTTP) posted in the app's transaction
//!   (`Jobs::post`, only through a `WriteTx`) and sent by a job (`Registry::deliver`).
//! - `worker`: the registry of handlers and the worker threads, with graceful shutdown.
//! - `clock`, `log`: the injected clock and the logging seam; `observe`: `ToLog`, which sends
//!   every event to a `cascabel_observe` `Log`.
//! - `describe`: the reviewable table and JSON.

mod clock;
mod describe;
mod log;
mod observe;
mod outbox;
mod store;
mod tables;
mod worker;

pub use cascabel_jobs as pure;
pub use cascabel_jobs::{
    scoped_key_bytes, valid_local_key, Backoff, Claim, Cron, FailReason, Field, JobDecl, JobError, Payload, Schedule,
    ScheduleEntry, ScopedKeyError, Settled, Unique, MAX_KEY_BYTES, MAX_PARCEL_BYTES, MIN_KEY_BYTES, SCOPED_KEY_PREFIX,
    SCOPED_KEY_SEP,
};
pub use clock::{Clock, ManualClock, SystemClock};
pub use describe::{describe_json, describe_markdown};
pub use log::{JobEvent, JobLog, MemoryLog, NoLog};
pub use observe::ToLog;
pub use outbox::{outbox_entities, Delivery, Key, OutboxDecl, Parcel, Posted, StoredParcel, OUTBOX};
pub use store::{db_error, state_of, Enqueued, Jobs, StoredJob};
pub use tables::{entities, JOB, JOB_TICK, JOB_UNIQUE};
pub use worker::{JobAuthority, Ran, Registry, Scheduler, WorkerConfig, Workers, WriteJobCx, WriteJobError, WriteRegistry};
