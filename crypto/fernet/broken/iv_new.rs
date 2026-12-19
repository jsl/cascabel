// Must NOT compile: `Iv::new` is crate-private, so a chosen IV cannot be passed in either.
// expect: this type or trait has no member `new`
// errors: 1
// deps: core std cascabel_fernet
use cascabel_fernet::Iv;

fn main() {
    let _iv = Iv::new([0u8; 16]);
}
