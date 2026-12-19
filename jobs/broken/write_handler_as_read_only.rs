// expect: expected `fn(&(), u64, Claim) -> Settled`, found `fn(&(), u64, &mut WriteJobCx<B>, Claim) -> Settled`
// errors: 1
// deps: core std cascabel_jobs cascabel_jobs_worker db_query db_runtime
// Must NOT compile: registering a write-capable handler (one that takes `&mut WriteJobCx<B>`)
// as a read-only kind with `register`/`handle`. Only `register_write`, `register_tx` and
// `deliver_write` lend a write context, with a declared `JobAuthority`, and the review table
// marks those kinds `writes`; `register` gives `&S` only.
use cascabel_jobs_worker::{Backoff, Claim, JobDecl, Settled, Unique, WriteJobCx, WriteRegistry};
use db_query::Backend;

fn mark<B: Backend>(_app: &(), _p: u64, _cx: &mut WriteJobCx<B>, claim: Claim) -> Settled {
    claim.complete()
}

fn register<B: Backend>() -> Option<WriteRegistry<(), B>> {
    let decl: JobDecl<u64> = JobDecl::new("mark", 3, Backoff::fixed(1000).ok()?, 30000, Unique::No).ok()?;
    Some(WriteRegistry::new().register(&decl, mark::<B>))
}

fn main() {}
