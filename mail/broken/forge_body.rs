// expect: `Body` has no visible field
// errors: 1
// deps: core std cascabel_core cascabel_mail
// Must NOT compile: a body whose HTML part is raw bytes, built around `Body::alternative`.
// `Body`'s fields are private.
use cascabel_mail::{Body, PlainBody};

fn main() {
    let _b = Body { text: PlainBody::new(b"hi").unwrap(), html: Some(b"<script>x</script>".to_vec()) };
}
