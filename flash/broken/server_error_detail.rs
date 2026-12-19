// Must NOT compile: an internal error's detail is private to the server crate. A handler (or
// any code outside the server) cannot read it back to put it in a response body; only the
// router's log line reads it (server/src/error.rs).
// expect: `Error` has no visible field `detail`
// errors: 1
// deps: core std cascabel
use cascabel::Error;

fn main() {
    let e = Error::internal("state lock poisoned");
    let leaked = e.detail;
    let _ = leaked;
}
