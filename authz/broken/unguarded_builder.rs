// Must NOT compile: the unguarded `Router::builder()` is no longer public; every router
// starts from `Router::secure(access)` or `Router::public()`, both returning `SecureBuilder`
// (check-with-rattle.sh greps for the error).
// expect: this type or trait has no member `builder`
// errors: 1
// deps: core std cascabel
use cascabel::Router;

fn main() {
    let _ = Router::<u32>::builder();
}
