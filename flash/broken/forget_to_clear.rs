// Must NOT compile: reading a flash gives a `Taken`, which has no `Drop`. A handler that reads
// the messages and lets the `Taken` go out of scope (never turning it into the clearing
// `Set-Cookie`) is refused, so a flash cannot be shown and left in the browser to show again.
// expect: a value that can't be dropped is lost here
// errors: 1
// deps: core std cascabel_core cascabel_crypto cascabel_flash
use cascabel_crypto::HmacKey;
use cascabel_flash::{take, Binding, Catalogue, Entry, FlashKey, Level};

fn main() {
    let catalogue = Catalogue::new(&[Entry::new("saved", Level::Success, "Saved.")]).ok().unwrap();
    let key = FlashKey::new(HmacKey::new(b"0123456789abcdef0123456789abcdef").ok().unwrap());
    let taken = take(&key, &catalogue, Some(b"__Host-flash=00"), &Binding::anonymous(), 0);
    let html = catalogue.render(taken.flash().as_ref());
    let _ = html;
}
