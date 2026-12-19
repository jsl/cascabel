// expect: expected `Authenticated`, found `Verified`
// deps: core std cascabel cascabel_accounts cascabel_mfa cascabel_mfa_web
//! The adapter takes only `Authenticated`: the password step's `Verified` alone does not
//! type-check here. (On a gated router the server refuses `Cx::start_session_verified` at run
//! time too: `mfa_web_check`, server_check's gate checks.)
use cascabel::Cx;
use cascabel_accounts::{Account, SignInPolicy};
use cascabel_mfa_web::Gate;

fn start(cx: &Cx, gate: &Gate) {
    let verified = Account::restore(1, true, 0, 0, 0).unwrap().sign_in(SignInPolicy::VerifiedOnly).unwrap();
    let _ = gate.start_session(cx, verified, 1, "member");
}

fn main() {}
