// Must NOT compile: placed operations are made only by layout; their fields are private to
// the crate, so no app can put its own position or codes into a content stream.
// expect: has no visible field `font`
// deps: core std cascabel_pdf
use cascabel_pdf::layout::TextOp;
use cascabel_pdf::{Color, Font};

fn main() {
    let op = TextOp { font: Font::Helvetica, size: 10000, color: Color::black(), x: 0, y: 0, codes: vec![41] };
    let _ = op.x();
}
