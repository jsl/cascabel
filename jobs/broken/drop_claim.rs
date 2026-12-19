// expect: a value that can't be dropped is lost here
// errors: 1
// deps: core std cascabel_jobs cascabel_jobs_worker db_query db_runtime
// Must NOT compile: a handler that returns early on an error and lets its `Claim` go out of
// scope. `Claim` has no `Drop`, so the job cannot be silently abandoned (it would sit
// claimed until its lease expired, and the error would be lost). The fix is to end the claim:
// `return claim.retry();`.
use cascabel_jobs::{Backoff, Claim, Job, Settled};

fn charge(card: u64) -> Result<u64, u64> {
    if card == 0 { Err(1) } else { Ok(card) }
}

fn handler(card: u64, claim: Claim) -> Option<Settled> {
    let _receipt = match charge(card) {
        Ok(r) => r,
        Err(_) => return None,
    };
    Some(claim.complete())
}

fn main() {
    let job = Job::new(3, 0).unwrap().claim(0, 1000).unwrap();
    let claim = Claim::granted(1, &job, Backoff::fixed(10).ok().unwrap()).unwrap();
    let _ = handler(7, claim);
}
