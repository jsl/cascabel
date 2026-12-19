// Must NOT compile: a `Page` leaves at least 36 pt of content each way; its fields are private,
// so the only way to make one is `Page::new` (or `a4`, `letter`), which refuses margins that
// leave less.
// expect: has no visible field `width`
// deps: core std cascabel_pdf
use cascabel_pdf::Page;

fn main() {
    let page = Page { width: 0, height: 0, top: 0, right: 0, bottom: 0, left: 0 };
    let _ = page.content_width();
}
