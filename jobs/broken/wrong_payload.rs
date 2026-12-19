// expect: expected `&u64`, found `&(u64, u64)`
// errors: 1
// deps: core std cascabel_jobs cascabel_jobs_worker db_query db_runtime
// Must NOT compile: enqueueing a payload of the wrong type. `send_invoice` is a
// `JobDecl<u64>`, so `enqueue` takes a `&u64`.
use cascabel_jobs::{Backoff, JobDecl, Unique};
use cascabel_jobs_worker::{db_error, Jobs};
use db_query::{Connection, DbError};
use db_runtime::WriteTx;

fn create<C: Connection>(tx: &mut WriteTx<C>, jobs: &Jobs) -> Result<i64, DbError> {
    let send_invoice: JobDecl<u64> = JobDecl::new("send_invoice", 5, Backoff::fixed(1000).ok().unwrap(), 60000, Unique::No).ok().unwrap();
    let done = jobs.enqueue(tx, &send_invoice, &(7u64, 8u64)).map_err(db_error)?;
    Ok(done.id())
}

fn main() {}
