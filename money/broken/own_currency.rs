// Must NOT compile: the currency set is the crate's table; an app cannot make its own
// `Currency` (here one that would claim USD's entry under another name).
// expect: needs an impl of `Sealed`
// errors: 1
// deps: core std cascabel_money
use cascabel_money::{currency_at, Currency, CurrencyInfo};

#[derive(Clone, Copy)]
struct Points;

impl Currency for Points {
    fn info() -> CurrencyInfo {
        currency_at(0).unwrap()
    }
}

fn main() {}
