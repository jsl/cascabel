// expect: this value may have been moved
// errors: 1
// deps: core std cascabel_jobs cascabel_jobs_worker db_query db_runtime
// Must NOT compile: deciding twice about one claim. Each of `complete`, `retry`,
// `retry_after` and `fail` takes the `Claim` by value, so the second use is refused.
use cascabel_jobs::{Backoff, Claim, FailReason, Job, Settled};

fn handler(claim: Claim) -> Settled {
    let _first = claim.complete();
    claim.fail(FailReason::Permanent)
}

fn main() {
    let job = Job::new(3, 0).unwrap().claim(0, 1000).unwrap();
    let _ = handler(Claim::granted(1, &job, Backoff::fixed(10).ok().unwrap()).unwrap());
}
