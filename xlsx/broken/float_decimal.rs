// Must NOT compile: a decimal cell takes an exact `Decimal`, never a float, so an amount
// cannot pass through binary floating point on its way into the sheet.
// expect: expected `Decimal`, found `f64`
// errors: 1
// deps: core std cascabel_money cascabel_civil cascabel_xlsx
use cascabel_xlsx::Cell;

fn main() {
    let _ = Cell::decimal(0.1 + 0.2);
}
