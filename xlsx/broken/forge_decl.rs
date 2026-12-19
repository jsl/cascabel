// Must NOT compile: `SheetDecl`'s fields are private; the only way to one is
// `SheetBuilder::finish`, which checks the name, headers, widths and places.
// expect: `SheetDecl` has no visible field `name`
// errors: 1
// deps: core std cascabel_money cascabel_civil cascabel_xlsx
use cascabel_xlsx::SheetDecl;

fn main() {
    let forged = SheetDecl { name: b"bad/name".to_vec(), columns: Vec::new() };
    let _ = forged.name();
}
