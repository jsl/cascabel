// Must NOT compile: a token lifetime is a `Lifetime` (60 s to 30 days, checked by
// `Lifetime::new`), not a number, so a declaration cannot ask for a token that never expires.
// expect: expected `Lifetime`, found `u64`
// deps: core std cascabel_crypto cascabel_accounts
use cascabel_accounts::{Account, Moment, Purpose};

fn main() {
    let a = Account::new(1);
    let _ = a.issue(Purpose::Reset, Moment::at(0).unwrap(), u64::MAX);
}
