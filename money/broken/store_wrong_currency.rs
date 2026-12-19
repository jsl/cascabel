// Must NOT compile: a TaxLine<USD> holds dollars; its tax cannot be added to euros.
// expect: expected `Money<EUR>`, found `Money<USD>`
// errors: 1
// deps: core std cascabel_money
use cascabel_money::{Money, TaxLine, EUR, USD};

fn mix(line: TaxLine<USD>, other: Money<EUR>) {
    let _ = other.add(line.tax());
}

fn main() {}
