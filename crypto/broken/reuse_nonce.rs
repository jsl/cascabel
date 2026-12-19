// Must NOT compile: a `Nonce` is consumed by the `seal` that uses it, so one nonce cannot seal
// two messages.
// expect: this value may have been moved
// errors: 1
use cascabel_crypto::{random, Key, XKey};

fn main() {
    let key = XKey::new(Key::from_slice(&[7u8; 32]).ok().unwrap());
    let nonce = random::nonce().ok().unwrap();
    let a = key.seal(nonce, b"ctx", b"first");
    let b = key.seal(nonce, b"ctx", b"second");
    println!("{} {}", a.is_ok(), b.is_ok());
}
