// Must NOT compile: a read-only `Registry::register` handler receives `&S` only and CANNOT
// acquire `&mut Db` or perform database writes.
// expect: this place can't be borrowed as mutable
// errors: 1
// deps: core std cascabel_jobs cascabel_jobs_worker db_schema db_query db_sqlite db_runtime
use cascabel_jobs::{Backoff, Claim, JobDecl, Settled, Unique};
use cascabel_jobs_worker::Registry;
use db_query::Filter;
use db_runtime::Db;
use db_sqlite::MemBackend;

struct State {
    db: Db<MemBackend>,
}

fn bad_readonly_handler(state: &State, _payload: u64, claim: Claim) -> Settled {
    let _ = state.db.transaction(|tx| tx.delete_where(0, Filter::All));
    claim.complete()
}

fn main() {
    let decl = JobDecl::new("ro_job", 1, Backoff::fixed(100).ok().unwrap(), 1000, Unique::No).ok().unwrap();
    let _reg = Registry::<State>::new().register(&decl, bad_readonly_handler);
}
