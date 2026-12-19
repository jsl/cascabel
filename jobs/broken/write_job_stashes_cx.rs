// expect: a lifetime may not live long enough
// errors: 1
// deps: core std cascabel_jobs cascabel_jobs_worker db_query db_runtime
// Must NOT compile: a write-capable job handler keeping its write handle after the job, by
// stashing it in the app state for later (here, for a read-only job to write through). The
// context is lent as `&mut WriteJobCx<B>` for the duration of the call; `db_mut()` borrows
// from it, so the reference cannot outlive the handler.
use cascabel_jobs_worker::{Claim, Settled, WriteJobCx};
use db_query::Backend;
use db_runtime::Db;
use std::sync::Mutex;

struct App<B: Backend + 'static> {
    stash: Mutex<Option<&'static mut Db<B>>>,
}

fn mark<B: Backend>(app: &App<B>, _p: u64, cx: &mut WriteJobCx<B>, claim: Claim) -> Settled {
    if let Ok(db) = cx.db_mut() {
        *app.stash.lock().unwrap() = Some(db);
    }
    claim.complete()
}

fn main() {}
