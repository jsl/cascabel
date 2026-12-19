// Must NOT compile: writing the requester's email address into the accounts log. Every
// `AccountEvent` field is a number, a flag or a `&'static str` written in the source, so text
// that arrived at run time (an address, a token, a password) cannot be put in one.
// expect: a value is dropped while it is borrowed
// errors: 1
// deps: core std cascabel_accounts cascabel_accounts_shell cascabel_crypto cascabel_mail cascabel_mailer cascabel_mail_queue cascabel_jobs cascabel_jobs_worker db_schema db_query db_runtime
use cascabel_accounts_shell::{AccountEvent, AccountLog, NoLog};

fn main() {
    let address = String::from("ann@example.org");
    NoLog.record(AccountEvent::Failed { flow: &address, code: "accounts.store" });
}
