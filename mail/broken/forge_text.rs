// expect: `Text` has no visible field `bytes`
// errors: 1
// deps: core std cascabel_core cascabel_mail
// Must NOT compile: header text built around its checking constructor. `Text`'s field is
// private, so a CR LF (and so a new header line) cannot be put into a subject this way.
fn main() {
    let subject = cascabel_mail::Text { bytes: b"Hi\r\nBcc: victim@example.com".to_vec() };
    let _ = subject;
}
