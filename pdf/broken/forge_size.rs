// Must NOT compile: a `FontSize` is between 1 pt and 500 pt; its field is private, so the only
// way to make one is `FontSize::pt` or `FontSize::milli`, which refuse anything else.
// expect: has no visible field `milli`
// errors: 1
// deps: core std cascabel_pdf
use cascabel_pdf::FontSize;

fn main() {
    let zero = FontSize { milli: 0 };
    let _ = zero.get();
}
