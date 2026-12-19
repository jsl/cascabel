// Must NOT compile: `Text`'s field is private, so no code outside cascabel_pdf can make a
// `Text` holding a code WinAnsi lacks; the only way in is `Text::new`, which checks.
// expect: has no visible field `bytes`
// errors: 1
// deps: core std cascabel_pdf
use cascabel_pdf::Text;

fn main() {
    let forged = Text { bytes: vec![129, 0] };
    let _ = forged.len();
}
