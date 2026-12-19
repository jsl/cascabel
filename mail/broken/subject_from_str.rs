// expect: expected `Text`, found `&str`
// errors: 1
// deps: core std cascabel_core cascabel_mail
// Must NOT compile: a subject from a raw string. `Message::new` takes a `Text`, which only
// `Text::new` makes (and it refuses CR, LF and every other control byte).
use cascabel_mail::{Address, Body, Mailbox, Message, PlainBody};

fn main() {
    let from = Mailbox::new(Address::parse(b"a@example.com").unwrap());
    let to = Mailbox::new(Address::parse(b"b@example.com").unwrap());
    let body = Body::text(PlainBody::new(b"hi").unwrap());
    let _m = Message::new(from, to, "Hi\r\nBcc: victim@example.com", body);
}
