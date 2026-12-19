// Must NOT compile: a CSV cell marked as a number to dodge neutralisation, so `=HYPERLINK(...)`
// would reach a spreadsheet as a formula. Only `Cell::int` makes a number cell.
// expect: `Cell` has no visible field
// deps: core std cascabel_lists
fn main() {
    let cell = cascabel_lists::Cell { bytes: b"=HYPERLINK(\"http://x\")".to_vec(), number: true };
    let _ = cascabel_lists::encode(&[vec![cell]]);
}
