// Must NOT compile: a row is a list of checked `Cell`s, not raw strings, so unescaped or
// unchecked text cannot reach the sheet.
// expect: expected `Cell`, found `&str`
// errors: 1
// deps: core std cascabel_money cascabel_civil cascabel_xlsx
use cascabel_xlsx::sheet;

fn main() {
    let decl = match sheet("S").text("a", 10).finish() {
        Ok(d) => d,
        Err(_) => return,
    };
    let mut data = decl.data();
    let _ = data.push_row(vec!["<script>"]);
}
