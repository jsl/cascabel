// Must NOT compile: making a `SealedMail` from bytes that were never sealed. Its field is
// private; `SealedMail::seal` (XChaCha20-Poly1305 under the app's key) is the only way to one
// outside the jobs worker's decoding.
// expect: expected a value
// errors: 1
// deps: core std cascabel_accounts cascabel_accounts_shell cascabel_crypto cascabel_mail cascabel_mailer cascabel_mail_queue cascabel_jobs cascabel_jobs_worker db_schema db_query db_runtime
use cascabel_accounts_shell::SealedMail;

fn main() {
    let forged = SealedMail(b"To: ann@example.org\r\n\r\nhttps://x/account/reset?t=00".to_vec());
    let _ = forged.as_bytes();
}
