// Must NOT compile: a `BodyLimit` above `CEILING` can't be made; `BodyLimit::new` clamps.
// expect: has no visible field
// errors: 1
// deps: core std cascabel_http_body
use cascabel_http_body::BodyLimit;

fn main() {
    let forged = BodyLimit { bytes: u64::MAX };
    let _ = forged.bytes();
}
