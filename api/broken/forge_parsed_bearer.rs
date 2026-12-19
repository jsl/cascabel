// Must NOT compile: `ParsedBearer` fields are private, so callers cannot forge an
// unvalidated Bearer token bypassing `parse_bearer`.
// expect: has no visible field `env`
// errors: 1
use cascabel_api::ParsedBearer;

fn main() {
    let _forged = ParsedBearer {
        env: b"live".to_vec(),
        prefix: b"ab12cd34".to_vec(),
        secret: b"bad".to_vec(),
    };
}
