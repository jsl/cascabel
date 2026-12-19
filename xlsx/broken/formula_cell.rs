// Must NOT compile: there is no formula cell. A cell is text, a number, a date, a boolean or
// empty; nothing can put a formula into a sheet.
// expect: has no member `formula`
// errors: 1
// deps: core std cascabel_money cascabel_civil cascabel_xlsx
use cascabel_xlsx::Cell;

fn main() {
    let _ = Cell::formula("=HYPERLINK(\"http://example.invalid\")");
}
