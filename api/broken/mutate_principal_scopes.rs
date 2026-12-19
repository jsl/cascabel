// Must NOT compile: `ApiPrincipal::granted_scopes` is private, so callers cannot
// escalate scopes after verification.
// expect: has no visible field `granted_scopes`
// errors: 1
use cascabel_api::{parse_bearer, verify_token, TokenRecord};

fn main() {
    let parsed = parse_bearer(
        b"Bearer csk_live_ab12cd34_0123456789abcdef0123456789abcdef",
    )
    .ok()
    .unwrap();
    let rec = TokenRecord::from_raw_secret(
        1,
        1,
        b"live",
        b"ab12cd34",
        b"0123456789abcdef0123456789abcdef",
        1,
        9999,
        false,
    );
    let mut p = verify_token(&parsed, &rec, 100, 1).ok().unwrap();
    p.granted_scopes = 0xffff;
}
