// Must NOT compile: a `FernetKey` has no `Display` (nor `Debug`), so it cannot reach a log
// line or a response.
// expect: `FernetKey` doesn't implement `Display`
// errors: 1
// deps: core std cascabel_fernet
use cascabel_fernet::FernetKey;

fn main() {
    let key = match FernetKey::from_bytes(&[7u8; 32]) { Ok(k) => k, Err(_) => return };
    println!("{}", key);
}
