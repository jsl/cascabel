// Must NOT compile: the page a mail link opens (a GET) spending the token itself. A page gets
// the state by `&S`, so it reaches only `HasAccounts::accounts_db` (`&Db`); `verify_request`
// writes and needs the write capability (`&mut Db`), which only a write route's `&mut S` has.
// expect: expected `&mut Db<
// errors: 1
// deps: core std cascabel cascabel_accounts cascabel_accounts_shell cascabel_accounts_web cascabel_crypto cascabel_mail cascabel_mailer cascabel_mail_queue cascabel_jobs cascabel_jobs_worker db_schema db_query db_runtime db_sqlite
use cascabel::{Cx, Error, Html};
use cascabel_accounts_shell::Requester;
use cascabel_accounts_web::HasAccounts;

fn verify_page<S: HasAccounts>(_cx: &Cx, s: &S) -> Result<Html, Error> {
    let _ = s.accounts().verify_request(s.accounts_db(), &Requester::ipv4(1, 2, 3, 4), b"token");
    Err(Error::not_found())
}

fn main() {}
