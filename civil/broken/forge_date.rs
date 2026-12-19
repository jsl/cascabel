// Must NOT compile: a Date is valid by construction. Its only field is private, so 2023-02-30
// cannot be written as a struct literal; Date::new refuses it with civil.day_out_of_range.
// expect: `Date` has no visible field `days`
// errors: 1
// deps: core std cascabel_civil cascabel_civil_tz
use cascabel_civil::Date;

fn main() {
    let d = Date { days: 4000000 };
    println!("{}", d.year());
}
