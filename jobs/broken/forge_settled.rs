// expect: `Settled` has no visible field `id`
// errors: 1
// deps: core std cascabel_jobs cascabel_jobs_worker db_query db_runtime
// Must NOT compile: a handler making up a decision without a claim. `Settled` has private
// fields; only the methods of `Claim` make one.
use cascabel_jobs::Settled;

fn handler() -> Settled {
    Settled { id: 1, attempt: 1, outcome: 0, delay: 0, reason: 0 }
}

fn main() {
    let _ = handler();
}
