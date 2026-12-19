// Must NOT compile: AnyMoney arithmetic takes another AnyMoney; a typed amount must be
// tagged with its currency first (`to_any`), so the currency check cannot be skipped.
// expect: expected `AnyMoney`, found `Money<EUR>`
// errors: 1
// deps: core std cascabel_money
use cascabel_money::{AnyMoney, Money, EUR};

fn total(row: AnyMoney, fee: Money<EUR>) {
    let _ = row.add(fee);
}

fn main() {}
