// Must NOT compile: an admin page cannot be added without a rule. `Admin::register` takes a
// `SecureBuilder`, which has no `page`/`post`; an app that tries to add its own unguarded
// admin page beside it is refused (check-with-rattle.sh greps for the error).
// expect: has no method `page`
// deps: core std cascabel
// errors: 1
use cascabel::{Cx, Error, Html, SecureBuilder};

fn wide_open(_cx: &Cx, _state: &u32) -> Result<Html, Error> {
    Ok(cascabel::view::text("every project"))
}

fn register(b: SecureBuilder<u32>) -> SecureBuilder<u32> {
    b.page("/admin/project", wide_open)
}

fn main() {}
