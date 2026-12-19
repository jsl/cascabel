// expect: `&Gate` has no visible field `key`
// deps: core std cascabel cascabel_accounts cascabel_mfa cascabel_mfa_web
//! Once the key is inside `cascabel_mfa_web::Gate`, app code cannot reach it to attest a
//! password-only sign-in: the field is private.
use cascabel::Cx;
use cascabel_accounts::{Account, SignInPolicy};
use cascabel_mfa_web::Gate;

fn start(cx: &Cx, gate: &Gate) {
    let verified = Account::restore(1, true, 0, 0, 0).unwrap().sign_in(SignInPolicy::VerifiedOnly).unwrap();
    let _ = cx.start_session_gated(gate.key.attest(&verified), 1, "member");
}

fn main() {}
