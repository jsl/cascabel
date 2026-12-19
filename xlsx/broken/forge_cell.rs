// Must NOT compile: `Cell`'s fields are private, so no code outside cascabel_xlsx can make a
// cell that skipped its checks (a "number" holding markup, text with a control character).
// expect: `Cell` has no visible field `kind`
// errors: 1
// deps: core std cascabel_money cascabel_civil cascabel_xlsx
use cascabel_xlsx::{Cell, CellKind};

fn main() {
    let forged = Cell { kind: Some(CellKind::Integer), value: b"<f>1+1</f>".to_vec(), places: 0, formula_like: false };
    let _ = forged.value();
}
