// Must NOT compile: a `Secret` (a configuration secret: a key, a password) has no
// `Display`, no `Debug` and no accessor, so it cannot be formatted into a page, a response
// or a log line (check-with-rattle.sh greps for the error).
// expect: `Secret` doesn't implement `Display`
// errors: 1
use cascabel_authz::Secret;

fn main() {
    let key = Secret::new(vec![1, 2, 3]);
    println!("session key: {}", key);
}
