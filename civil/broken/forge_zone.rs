// Must NOT compile: zones come only from the generated tzdata table. A Zone's fields are private
// to the tz crate, so an app cannot invent an offset table that no lookup proof covers.
// expect: `Zone` has no visible field `name`
// errors: 1
// deps: core std cascabel_civil cascabel_civil_tz
use cascabel_civil_tz::Zone;

fn main() {
    let z = Zone { name: "Nowhere/Home", initial: cascabel_civil_tz::data::UTC.period_at(cascabel_civil::Instant::min()), transitions: &[], rule: None, rule_text: "" };
    println!("{}", z.name());
}
