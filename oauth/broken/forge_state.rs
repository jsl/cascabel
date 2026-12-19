// Must NOT compile: `State`'s field is private, so an app cannot pick a state (a guessable or
// replayed one); the only way in is `State::from_random`, which checks 43 base64url bytes.
// expect: `State` has no visible field `bytes`
// errors: 1
// deps: core std cascabel_oauth
use cascabel_oauth::State;

fn main() {
    let forged = State { bytes: b"0000000000000000000000000000000000000000000".to_vec() };
    let _ = forged.as_bytes();
}
