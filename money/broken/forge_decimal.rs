// Must NOT compile: a Decimal is made only by its checked constructors, so a scale of 40
// or a magnitude past 10^18 cannot exist.
// expect: `Decimal` has no visible field `neg`
// errors: 1
// deps: core std cascabel_money
use cascabel_money::Decimal;

fn main() {
    let _ = Decimal { neg: false, mag: 5, scale: 40 };
}
