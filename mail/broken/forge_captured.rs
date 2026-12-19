// expect: `Captured` has no visible field `sender`
// errors: 1
// deps: core std cascabel_mail cascabel_mailer
// Must NOT compile: a test fabricating a "sent" message. Only the sink makes a `Captured`,
// at the end of an SMTP conversation it accepted, so an assertion on what was sent is an
// assertion on what went through the real session.
use cascabel_mailer::Captured;

fn main() {
    let _c = Captured { sender: b"a@example.com".to_vec(), recipients: Vec::new(), bytes: Vec::new() };
}
