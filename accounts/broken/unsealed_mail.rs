// Must NOT compile: posting a rendered account mail (which holds a live token in clear) to
// the accounts outbox. Its kind is an `OutboxDecl<SealedMail>`, so only a sealed parcel fits.
// expect: expected `&SealedMail`, found `&Rendered`
// deps: core std cascabel_accounts cascabel_accounts_shell cascabel_crypto cascabel_mail cascabel_mailer cascabel_mail_queue cascabel_jobs cascabel_jobs_worker db_schema db_query db_runtime
use cascabel_accounts_shell::mail_outbox;
use cascabel_jobs_worker::{Jobs, Key};
use cascabel_mail_queue::Rendered;
use db_query::{Connection, DbError};
use db_runtime::WriteTx;

fn post<C: Connection>(jobs: &Jobs, tx: &mut WriteTx<C>, rendered: &Rendered) -> Result<(), DbError> {
    let kind = mail_outbox("accounts_mail").map_err(|_| DbError::NotFound)?;
    let key = Key::new(b"acct-0123456789").ok_or(DbError::NotFound)?;
    let _ = jobs.post(tx, &kind, &key, rendered);
    Ok(())
}

fn main() {}
