// Must NOT compile: an operation that rounds takes the Rounding mode as an argument;
// there is no default to fall back on.
// expect: this call takes 2 arguments, but has 1
// errors: 1
// deps: core std cascabel_money
use cascabel_money::{Money, Percent, USD};

fn vat(net: Money<USD>, rate: Percent) {
    let _ = net.percent(rate);
}

fn main() {}
