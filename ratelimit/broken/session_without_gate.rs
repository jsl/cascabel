// Must NOT compile: `SignedIn`, the evidence a session needs, comes only from
// `Limits::sign_in_succeeded`, after a declared gate let the attempt through.
// expect: `SignedIn` has no visible field `_gate`
// errors: 1
use cascabel_ratelimit_shell::SignedIn;

fn start_session(_evidence: SignedIn) {}

fn main() {
    start_session(SignedIn { _gate: 0 });
}
