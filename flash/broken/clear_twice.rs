// Must NOT compile: the obligation is discharged once. `clearing` takes the `Taken` by value,
// so the same read cannot be cleared twice or read again after it was cleared.
// expect: this value may have been moved
// errors: 1
// deps: core std cascabel_core cascabel_crypto cascabel_flash
use cascabel_crypto::HmacKey;
use cascabel_flash::{take, Binding, Catalogue, Entry, FlashKey, Level};

fn main() {
    let catalogue = Catalogue::new(&[Entry::new("saved", Level::Success, "Saved.")]).ok().unwrap();
    let key = FlashKey::new(HmacKey::new(b"0123456789abcdef0123456789abcdef").ok().unwrap());
    let taken = take(&key, &catalogue, None, &Binding::anonymous(), 0);
    let first = taken.clearing();
    let again = taken.flash();
    let _ = (first, again);
}
