// Must NOT compile: `Error` has private fields, so there is no struct literal that could put
// a 5xx detail where the client-facing text goes. `Error::new(500, ..)` and
// `Error::internal(..)` file the text as a log-only detail.
// expect: `Error` has no visible field `status`
// errors: 1
// deps: core std cascabel
use cascabel::Error;

fn main() {
    let e = Error { status: 500, text: String::from("password=hunter2"), detail: None };
    let _ = e.status();
}
