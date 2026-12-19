// Must NOT compile: a key has no `Display` (nor `Debug`), so it cannot reach a log line, a
// page or a response.
// expect: `Key<32>` doesn't implement `Display`
// errors: 1
use cascabel_crypto::Key;

fn main() {
    let key: Key<32> = Key::from_slice(&[7u8; 32]).ok().unwrap();
    println!("key = {}", key);
}
