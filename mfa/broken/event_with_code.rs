// expect: expected `&str`, found `Vec<u8
// deps: core std cascabel_accounts cascabel_crypto cascabel_ratelimit cascabel_observe db_schema db_query db_runtime cascabel_mfa cascabel_mfa_shell
//! Log events carry literal codes (`&'static str`) and numbers only: a code the user typed
//! (run-time bytes) does not fit any field.
use cascabel_mfa_shell::MfaEvent;

fn main() {
    let typed: Vec<u8> = b"123456".to_vec();
    let _ = MfaEvent::Checked { method: typed, outcome: "rejected", user: 1 };
}
