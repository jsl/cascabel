// Must NOT compile: reading has no default for the age check; the caller says
// `Freshness::unchecked()` or `Freshness::max_age(ttl, now)`.
// expect: this call takes 2 arguments, but has 1
// errors: 1
// deps: core std cascabel_fernet
use cascabel_fernet::FernetKey;

fn main() {
    let key = match FernetKey::from_bytes(&[7u8; 32]) { Ok(k) => k, Err(_) => return };
    let _ = key.decrypt(b"gAAAAA==");
}
