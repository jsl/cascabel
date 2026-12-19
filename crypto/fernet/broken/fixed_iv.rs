// Must NOT compile: `Iv`'s field is private, so code outside the crate cannot write a
// constant IV; the only IVs come from `random::iv()`.
// expect: `Iv` has no visible field `bytes`
// errors: 1
// deps: core std cascabel_fernet
use cascabel_fernet::{FernetKey, Iv, UnixTime};

fn main() {
    let key = match FernetKey::from_bytes(&[7u8; 32]) { Ok(k) => k, Err(_) => return };
    let _t = key.encrypt(b"x", Iv { bytes: [0u8; 16] }, UnixTime::from_seconds(1));
}
