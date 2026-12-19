// Must NOT compile: a sheet's rows are private, so a row goes in only through `push_row`,
// which checks its length and every cell's kind against the declaration.
// expect: `Sheet` has no visible field `rows`
// errors: 1
// deps: core std cascabel_money cascabel_civil cascabel_xlsx
use cascabel_xlsx::{sheet, Cell};

fn main() {
    let decl = match sheet("S").integer("n", 10).finish() {
        Ok(d) => d,
        Err(_) => return,
    };
    let mut data = decl.data();
    data.rows.push(vec![Cell::boolean(true), Cell::boolean(false)]);
}
