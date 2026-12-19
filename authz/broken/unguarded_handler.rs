// Must NOT compile: a secure router has no registration without a rule, and a guarded
// registration takes only a handler that receives the `Allowed` evidence. This handler
// takes none, so `page_for` refuses it (check-with-rattle.sh greps for the error).
// expect: expected `fn(&Cx, &u32, &Allowed) -> Result<Html, Error>`, found `fn(&Cx, &u32) -> Result<Html, Error>`
// errors: 1
// deps: core std cascabel
use cascabel::{Cx, Error, Guard, Html, Router, SecureBuilder};

fn no_evidence(_cx: &Cx, _state: &u32) -> Result<Html, Error> {
    Ok(cascabel::view::text("every account's cards"))
}

fn register(b: SecureBuilder<u32>) -> SecureBuilder<u32> {
    b.page_for("/", Guard::new("card", "view"), no_evidence)
}

fn main() {}
