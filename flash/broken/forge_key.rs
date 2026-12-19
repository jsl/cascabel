// Must NOT compile: a `MessageKey`'s index is private; only `Catalogue::key` makes one, from a
// declared name.
// expect: `MessageKey` has no visible field `index`
// errors: 1
// deps: core std cascabel_core cascabel_crypto cascabel_flash
use cascabel_flash::MessageKey;

fn main() {
    let forged = MessageKey { index: 200 };
    let _ = forged.index();
}
