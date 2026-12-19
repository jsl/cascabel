// Must NOT compile: a counter-nonce `SealingKey` starts only from a `FreshKey` (made from OS
// randomness in this process). A configured key would restart its counter at zero on every
// deploy and repeat nonces.
// expect: expected `FreshKey`, found `Key<32>`
// errors: 1
use cascabel_crypto::{Key, SealingKey};

fn main() {
    let configured: Key<32> = Key::from_base64url(b"AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA").ok().unwrap();
    let (mut sealer, _opener) = SealingKey::new(configured);
    println!("{}", sealer.seal(b"", b"x").is_ok());
}
