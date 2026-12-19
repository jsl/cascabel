// expect: expected `Html`, found `Vec<u8
// errors: 1
// deps: core std cascabel_core cascabel_mail
// Must NOT compile: an HTML body from raw bytes. `Body::alternative` takes cascabel_core's
// `Html`, which is built only from typed, escaped parts.
use cascabel_mail::{Body, PlainBody};

fn main() {
    let _b = Body::alternative(PlainBody::new(b"hi").unwrap(), b"<script>steal()</script>".to_vec());
}
