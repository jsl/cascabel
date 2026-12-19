// Must NOT compile: a list declaration made without `finish`, so nothing checked that its
// sort field is non-null or that the tenant column is not filterable. `ListDecl` has private
// fields; the only constructor is `ListBuilder::finish`.
// expect: `ListDecl` has no visible field
// deps: core std cascabel_lists
fn main() {
    let decl = cascabel_lists::ListDecl { name: String::from("notes"), entity: 1 };
    let _ = decl;
}
