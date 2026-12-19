// expect: Debug
// deps: core std cascabel_accounts cascabel_mfa
//! A TOTP secret has no `Debug` (and no `Display`): it cannot be formatted into a log line.
use cascabel_mfa::Secret;

fn main() {
    let s = Secret::from_bytes(b"12345678901234567890").ok().unwrap();
    println!("{:?}", s);
}
