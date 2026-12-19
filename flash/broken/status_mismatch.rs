// Must NOT compile: an `ErrorResponse` has no status field to set. Its status is computed from
// its kind, so a 404 page cannot be sent as 200 (or a 500 page as 404).
// expect: `ErrorResponse` has no visible field `status`
// errors: 1
// deps: core std cascabel_core cascabel_crypto cascabel_flash
use cascabel_flash::{ErrorKind, ErrorPages};

fn main() {
    let pages = ErrorPages::defaults();
    let mut response = pages.respond(ErrorKind::NotFound);
    response.status = 200;
}
