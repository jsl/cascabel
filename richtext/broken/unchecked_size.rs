// Must NOT compile: `to_html` returns a `Result`; an input over the policy's size limit is an
// `Err(TooLarge)` the caller has to handle, not markup.
// expect: expected `Html`, found `Result<Html, Error>`
// errors: 1
// deps: core std cascabel_core cascabel_richtext
use cascabel_core::Html;
use cascabel_richtext::{to_html, Policy};

fn main() {
    let policy = Policy::comment();
    let html: Html = to_html(&policy, b"*hello*");
    let _ = html;
}
