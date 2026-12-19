// Must NOT compile: `plain_text` gives bytes, not `Html`; text reaches a page only through
// `Html::text`, which escapes it.
// expect: expected `Html`, found `Vec<u8, Global>`
// errors: 1
// deps: core std cascabel_core cascabel_richtext
use cascabel_core::Html;
use cascabel_richtext::{plain_text, Policy};

fn main() {
    let policy = Policy::comment();
    let text = plain_text(&policy, b"<b>hi</b>").ok().unwrap();
    let html: Html = text;
    let _ = html;
}
