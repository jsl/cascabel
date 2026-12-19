// Must NOT compile: `SecureBuilder` has no `page`, `get`, `post`, `procedure` or `channel`;
// a registration names a rule (`page_for`) or says `public` (`public_page`). This one does
// neither (check-with-rattle.sh greps for the error).
// expect: `SecureBuilder<u32>` has no method `page`
// errors: 1
// deps: core std cascabel
use cascabel::{Cx, Error, Html, SecureBuilder};

fn everyone(_cx: &Cx, _state: &u32) -> Result<Html, Error> {
    Ok(cascabel::view::text("hello"))
}

fn register(b: SecureBuilder<u32>) -> SecureBuilder<u32> {
    b.page("/", everyone)
}

fn main() {}
