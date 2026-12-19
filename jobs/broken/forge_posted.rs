// expect: `Posted` has no visible field `parcel`
// errors: 1
// deps: core std cascabel_jobs cascabel_jobs_worker db_query db_runtime
// Must NOT compile: claiming an email or HTTP call was posted without a transaction.
// `Posted` has private fields and only `Jobs::post` returns one, which takes the `WriteTx`
// of the transaction that writes the app's own rows: a delivery is queued exactly when
// that transaction commits.
use cascabel_jobs_worker::Posted;

fn pretend() -> Posted {
    Posted { parcel: 1, job: 1, deduped: false }
}

fn main() {
    let _ = pretend();
}
