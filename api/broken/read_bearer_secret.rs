// Must NOT compile: `ParsedBearer.secret` is private, so callers cannot read or
// log the plaintext Bearer secret after parsing.
// expect: has no visible field `secret`
// errors: 1
use cascabel_api::parse_bearer;

fn main() {
    let parsed = parse_bearer(
        b"Bearer csk_live_ab12cd34_0123456789abcdef0123456789abcdef",
    )
    .ok()
    .unwrap();
    let _leaked = parsed.secret;
}
