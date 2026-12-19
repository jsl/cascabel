// Must NOT compile: a flash holds catalogue keys only. There is no text message, so request
// data (a name, a search term) cannot be put into a flash cookie or shown as a message.
// expect: expected `MessageKey`, found `&str`
// errors: 1
// deps: core std cascabel_core cascabel_crypto cascabel_flash
use cascabel_flash::{Catalogue, Entry, Level};

fn main() {
    let catalogue = Catalogue::new(&[Entry::new("saved", Level::Success, "Saved.")]).ok().unwrap();
    let mut flash = catalogue.flash(0).ok().unwrap();
    let _ = flash.push("Saved <script>alert(1)</script>");
}
