// expect: no visible field
// deps: core std cascabel_accounts cascabel_mfa
//! A SecondFactor is evidence that a code or recovery code was checked: only the pure crate's
//! `Factor::verify`, `Factor::confirm` and `Recovery::redeem` make one. Building one by hand
//! is refused (its fields are private and it has no public constructor).
use cascabel_mfa::{Method, SecondFactor};

fn main() {
    let forged = SecondFactor { user: 1, generation: 1, at: 0, method: Method::Code };
    let _ = forged;
}
