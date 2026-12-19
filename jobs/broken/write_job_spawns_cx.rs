// expect: a lifetime may not live long enough
// errors: 1
// deps: core std cascabel_jobs cascabel_jobs_worker db_query db_runtime
// Must NOT compile: a write-capable job handler handing its write context to a thread that
// outlives the job. `std::thread::spawn` needs a `'static` closure; the context is only
// borrowed for the call.
use cascabel_jobs_worker::{Claim, Settled, WriteJobCx};
use db_query::{Backend, DbError};

fn mark<B: Backend>(_app: &(), _p: u64, cx: &mut WriteJobCx<B>, claim: Claim) -> Settled {
    std::thread::spawn(move || {
        let _ = cx.transaction(|tx| -> Result<bool, DbError> { tx.delete(0, 1) });
    });
    claim.complete()
}

fn main() {}
