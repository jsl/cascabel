// Must NOT compile: an `Iv` is consumed by `encrypt`, so one IV cannot encrypt two tokens
// (CBC with a repeated IV leaks whether two plaintexts start the same).
// expect: this value may have been moved
// errors: 1
// deps: core std cascabel_fernet
use cascabel_fernet::{random, FernetKey, UnixTime};

fn main() {
    let key = match FernetKey::from_bytes(&[7u8; 32]) { Ok(k) => k, Err(_) => return };
    let iv = match random::iv() { Ok(v) => v, Err(_) => return };
    let now = UnixTime::from_seconds(1);
    let _a = key.encrypt(b"first", iv, now);
    let _b = key.encrypt(b"second", iv, now);
}
