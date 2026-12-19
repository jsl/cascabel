// Must NOT compile: aggregate totals written by hand, so they need not be the sums of the
// groups. `Grouping`, `Groups` and `GroupRow` have private fields; only `Grouping::add` changes them, and it
// updates a group and the totals together.
// expect: `GroupRow` has no visible field
// deps: core std cascabel_lists
fn main() {
    let total = cascabel_lists::GroupRow { key: Vec::new(), count: 1, sums: vec![i64::MAX] };
    let _ = total;
}
