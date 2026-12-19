// Must NOT compile: dollars and euros are different types, so they cannot be added.
// check-with-rattle.sh expects one error: expected `Money<USD>`, found `Money<EUR>`.
// expect: expected `Money<USD>`, found `Money<EUR>`
// errors: 1
// deps: core std cascabel_money
use cascabel_money::{Money, EUR, USD};

fn main() {
    let a: Money<USD> = Money::zero();
    let b: Money<EUR> = Money::zero();
    let _ = a.add(b);
}
