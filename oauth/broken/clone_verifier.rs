// Must NOT compile: a PKCE `Verifier` has no `Clone`. It moves into the flow table at `begin`
// and out of it only at the callback, so no copy of it can outlive its flow.
// expect: `Verifier` has no method `clone`
// errors: 1
// deps: core std cascabel_oauth
use cascabel_oauth::Verifier;

fn main() {
    let v = match Verifier::from_random(&[7u8; 32]) { Ok(v) => v, Err(_) => return };
    let copy = v.clone();
    let _ = copy.challenge();
}
