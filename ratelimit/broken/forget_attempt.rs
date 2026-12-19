// Must NOT compile: a sign-in attempt that passed the gate is dropped without recording
// whether the password matched (`Attempt` has no `Drop`; only `sign_in_failed` or
// `sign_in_succeeded` consume it).
// expect: a value that can't be dropped is lost here
// errors: 1
use cascabel_ratelimit_shell::{Limits, Requester, SignInGate};

fn handler(limits: &Limits, gate: SignInGate, who: &Requester) -> u16 {
    match limits.begin_sign_in(gate, who, b"alice") {
        Ok(_attempt) => 401,
        Err(refusal) => refusal.status(),
    }
}

fn main() {}
