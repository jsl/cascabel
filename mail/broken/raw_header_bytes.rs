// expect: `Folded` has no method `push_clean`
// errors: 1
// deps: core std cascabel_core cascabel_mail
// Must NOT compile: raw bytes appended to a header value. `Folded`'s only public ways in
// take checked values (`Text`, `Domain`, `Address`, numbers); `push_clean` is the crate's own.
use cascabel_mail::Folded;

fn main() {
    let mut v = Folded::new();
    v.push_clean(b"x\r\nBcc: victim@example.com");
}
