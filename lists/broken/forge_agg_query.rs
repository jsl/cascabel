// Must NOT compile: an aggregate query with a page of 100000 groups, past the declared maximum
// (and the proved bound of 500). `AggQuery` has private fields; `parse_agg` makes it.
// expect: `AggQuery` has no visible field
// deps: core std cascabel_lists
fn main() {
    let q = cascabel_lists::AggQuery { size: 100000, page: 1 };
    let _ = q;
}
