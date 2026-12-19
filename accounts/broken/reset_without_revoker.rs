// Must NOT compile: completing a reset through the adapter without saying how the user's
// live sessions end. `reset_request` takes a `&dyn SessionRevoker`; there is no variant without.
// expect: this call takes 5 arguments, but has 4
// deps: core std cascabel_accounts cascabel_accounts_shell cascabel_crypto cascabel_mail cascabel_mailer cascabel_mail_queue cascabel_jobs cascabel_jobs_worker db_schema db_query db_runtime db_sqlite
use cascabel_accounts_shell::{Accounts, Requester};
use db_runtime::Db;
use db_sqlite::MemBackend;

fn reset(accounts: &Accounts, db: &mut Db<MemBackend>) {
    let _ = accounts.reset_request(db, &Requester::ipv4(1, 2, 3, 4), b"token", b"new password");
}

fn main() {
    let _ = reset;
}
