// Must NOT compile: a key cannot be cloned by an app; there is one holder of each key.
// expect: `Key<32>` has no method `clone`
// errors: 1
use cascabel_crypto::Key;

fn main() {
    let key: Key<32> = Key::from_slice(&[7u8; 32]).ok().unwrap();
    let copy = key.clone();
    println!("{}", copy.to_base64url().len());
}
