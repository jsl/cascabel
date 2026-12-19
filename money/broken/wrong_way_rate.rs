// Must NOT compile: a Rate<EUR, USD> converts euros, not dollars; conversion goes only
// through a rate that names both currencies the right way round.
// expect: expected `Rate<USD, EUR>`, found `Rate<EUR, USD>`
// errors: 1
// deps: core std cascabel_money
use cascabel_money::{Money, Rate, Rounding, EUR, USD};

fn convert(m: Money<USD>, rate: Rate<EUR, USD>) {
    let _ = m.convert::<EUR>(rate, Rounding::HalfEven);
}

fn main() {}
