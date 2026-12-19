// Must NOT compile: the 500 page is chosen by `ErrorKind` alone. An `InternalError` (which holds
// the failure's detail) is not an `ErrorKind`, so its detail cannot become page content.
// expect: expected `ErrorKind`, found `InternalError`
// errors: 1
// deps: core std cascabel_core cascabel_crypto cascabel_flash
use cascabel_flash::{ErrorPages, InternalError};

fn main() {
    let pages = ErrorPages::defaults();
    let failure = InternalError::new("db.down", b"password authentication failed for user admin");
    let response = pages.respond(failure);
    let _ = response.status();
}
