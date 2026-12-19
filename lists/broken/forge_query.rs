// Must NOT compile: a query that skipped `parse`, so no bound, enum or column check ran (a
// page size of a million, a sort on an undeclared column). `ListQuery` has private fields.
// expect: `ListQuery` has no visible field
// deps: core std cascabel_lists
fn main() {
    let q = cascabel_lists::ListQuery { size: 1000000 };
    let _ = q;
}
