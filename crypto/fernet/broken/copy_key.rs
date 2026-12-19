// Must NOT compile: a `FernetKey` cannot be cloned; there is one holder of key material.
// expect: `FernetKey` has no method `clone`
// errors: 1
// deps: core std cascabel_fernet
use cascabel_fernet::FernetKey;

fn main() {
    let key = match FernetKey::from_bytes(&[7u8; 32]) { Ok(k) => k, Err(_) => return };
    let _copy = key.clone();
}
