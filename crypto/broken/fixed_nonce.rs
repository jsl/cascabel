// Must NOT compile: only the OS random source makes a `Nonce`; there is no way to write one
// from chosen bytes.
// expect: `Nonce` has no visible field `bytes`
// errors: 1
use cascabel_crypto::{Key, Nonce, XKey};

fn main() {
    let key = XKey::new(Key::from_slice(&[7u8; 32]).ok().unwrap());
    let nonce = Nonce { bytes: [0u8; 24] };
    println!("{}", key.seal(nonce, b"", b"x").is_ok());
}
