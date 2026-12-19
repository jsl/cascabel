// expect: `Enqueued` has no visible field `id`
// errors: 1
// deps: core std cascabel_jobs cascabel_jobs_worker db_query db_runtime
// Must NOT compile: claiming a job was enqueued without a transaction. `Enqueued` has
// private fields, and the only functions that return one take the `WriteTx` of the
// transaction that writes the business row, so "wrote the row but lost the job" (or the
// reverse) cannot be expressed.
use cascabel_jobs_worker::Enqueued;

fn pretend() -> Enqueued {
    Enqueued { id: 1, deduped: false }
}

fn main() {
    let _ = pretend();
}
