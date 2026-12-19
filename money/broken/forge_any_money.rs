// Must NOT compile: an AnyMoney is made only by its checked constructors, so minor units
// past 10^18 or a negative zero cannot exist, whatever currency the row names.
// expect: `AnyMoney` has no visible field `neg`
// errors: 1
// deps: core std cascabel_money
use cascabel_money::{currency, AnyMoney};

fn main() {
    let usd = currency(b"USD").ok().unwrap();
    let _ = AnyMoney { neg: true, minor: 0, currency: usd };
}
