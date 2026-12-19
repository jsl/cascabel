// Must NOT compile: the answer to sign-up, resend and forgot-password (`Ack`) has no field a
// caller can read, so no handler can answer differently when the address has an account.
// expect: has no visible field `sealed`
// errors: 1
// deps: core std cascabel_crypto cascabel_accounts
use cascabel_accounts::{acknowledge, plan_sign_up, Known};

fn main() {
    let ack = acknowledge(plan_sign_up(Known::Confirmed));
    if ack.sealed == 0 {
        println!("existed");
    }
}
