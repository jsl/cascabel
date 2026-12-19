// expect: a value is dropped while it is borrowed
// deps: core std cascabel_mail cascabel_mailer
// errors: 1
// Must NOT compile: writing a recipient's address into the mail log. Every `MailEvent`
// field is a number, a flag or a `&'static str` written in the source, so text that
// arrived at run time (an address, a subject, a key, a credential) cannot be put in one.
use cascabel_mail::Address;
use cascabel_mailer::{MailEvent, MailLog, NoLog};

fn main() {
    let to = Address::parse(b"ann@example.org").unwrap();
    let shown = String::from_utf8_lossy(&to.to_bytes()).to_string();
    NoLog.record(MailEvent::Failed { code: &shown, transient: false, reply: 550 });
}
