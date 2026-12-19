//! The worker's self-check on the in-memory backend (`jobs_worker_check`).

mod outbox_suite;
mod suite;
mod writing_suite;

use cascabel_jobs_worker::{JobEvent, JobLog, ToLog};
use cascabel_observe::{Level, Log, LogValue};
use db_sqlite::MemBackend;
use std::sync::Mutex;

/// An observe `Log` that keeps (level, event, field names, rendered values).
struct Recorder {
    entries: Mutex<Vec<(Level, &'static str, Vec<(&'static str, String)>)>>,
}

impl Log for Recorder {
    fn log(&self, level: Level, event: &'static str, fields: &[(&'static str, LogValue)]) {
        let mut shown = Vec::new();
        for (name, value) in fields.iter() {
            let text = match value {
                LogValue::Int(v) => format!("{}", v),
                LogValue::Uint(v) => format!("{}", v),
                LogValue::Flag(v) => format!("{}", v),
                LogValue::Code(v) => format!("{}", v),
            };
            shown.push((*name, text));
        }
        self.entries.lock().unwrap().push((level, event, shown));
    }
}

/// The seam to cascabel_observe: every JobEvent becomes one entry, with its fields and level.
fn observe_seam(c: &mut suite::Checks) {
    let log = ToLog(Recorder { entries: Mutex::new(Vec::new()) });
    log.record(JobEvent::Enqueued { kind: "send_invoice", id: 7, deduped: false });
    log.record(JobEvent::Claimed { kind: "send_invoice", id: 7, attempt: 1 });
    log.record(JobEvent::Settled { kind: "send_invoice", id: 7, attempt: 1, code: "ok", state: 2 });
    log.record(JobEvent::Settled { kind: "send_invoice", id: 8, attempt: 5, code: "failed", state: 3 });
    log.record(JobEvent::LeaseLost { kind: "send_invoice", id: 9, attempt: 2 });
    log.record(JobEvent::Reaped { id: 9, attempt: 2, dead: false });
    log.record(JobEvent::Fired { entry: "nightly", tick: 86400000, id: 10, duplicate: true });
    log.record(JobEvent::StoreError { code: "jobs.store_failed" });
    log.record(JobEvent::Posted { kind: "send_note", parcel: 3, job: 11, deduped: false });
    log.record(JobEvent::AlreadyDelivered { kind: "send_note", parcel: 3, job: 11 });
    let entries = log.0.entries.lock().unwrap();
    let events: Vec<&str> = entries.iter().map(|e| e.1).collect();
    c.check(
        events == vec!["job_enqueued", "job_claimed", "job_settled", "job_settled", "job_lease_lost", "job_reaped", "schedule_fired", "job_store_error", "outbox_posted", "outbox_already_delivered"],
        "observe seam: one entry per event, named",
    );
    let fields = |i: usize| -> Vec<String> { entries[i].2.iter().map(|(n, v)| format!("{}={}", n, v)).collect() };
    c.check(fields(0) == vec!["kind=send_invoice", "id=7", "deduped=false"], "observe seam: enqueued fields");
    c.check(fields(2) == vec!["kind=send_invoice", "id=7", "attempt=1", "code=ok", "state=2"], "observe seam: settled fields");
    c.check(fields(6) == vec!["entry=nightly", "tick=86400000", "id=10", "duplicate=true"], "observe seam: fired fields");
    c.check(entries[2].0 == Level::Info && entries[3].0 == Level::Warn, "observe seam: a dead job is a warning, a done one info");
    c.check(fields(8) == vec!["kind=send_note", "parcel=3", "job=11", "deduped=false"] && fields(9) == vec!["kind=send_note", "parcel=3", "job=11"], "observe seam: outbox fields (ids and codes only)");
    c.check(entries[4].0 == Level::Warn && entries[5].0 == Level::Info && entries[7].0 == Level::Error, "observe seam: lease lost warns, store error is an error");
}

fn main() {
    let mut c = suite::Checks::new();
    let fresh = |_case: &str| MemBackend::new();
    suite::run_all(&mut c, &fresh, 4);
    outbox_suite::run_all(&mut c, &fresh);
    writing_suite::run_all(&mut c, &fresh);
    observe_seam(&mut c);
    println!("jobs worker self-check (memory): {} passed, {} failed", c.passed, c.failed);
    println!("{} checks, {} failed", c.passed + c.failed, c.failed);
    if c.failed > 0 {
        std::process::exit(1);
    }
}
