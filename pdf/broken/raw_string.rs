// Must NOT compile: a paragraph takes a `Text`, never a raw string, so every character on a
// page went through `Text::new` (WinAnsi, refused with a typed error otherwise).
// expect: expected `Text`, found `&str`
// errors: 1
// deps: core std cascabel_civil cascabel_pdf
use cascabel_civil::Instant;
use cascabel_pdf::{Align, Document, Font, FontSize, Info, Length, Margins, Page, Style};

fn main() {
    let page = Page::a4(Margins::all(Length::mm(20))).ok().unwrap();
    let mut doc = Document::new(page, Info::new(Instant::from_unix(0, 0).unwrap()));
    let style = Style::new(Font::Helvetica, FontSize::pt(10).ok().unwrap());
    let _ = doc.paragraph(style, Align::Left, "(raw) Tj");
}
