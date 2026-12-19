// Must NOT compile: an amount whose currency is data is not a Money<USD>; it re-enters the
// typed world only through `Money::<USD>::from_any`, which checks the currency.
// expect: expected `Money<USD>`, found `AnyMoney`
// errors: 1
// deps: core std cascabel_money
use cascabel_money::{AnyMoney, Money, USD};

fn total(rate: Money<USD>, row: AnyMoney) {
    let _ = rate.add(row);
}

fn main() {}
