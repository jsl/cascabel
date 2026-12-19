// Must NOT compile: a joined column made by hand, claiming the referenced list has no tenant
// column, so its lookup would read every account's rows. `Join` has private fields; the only
// constructor is `ListBuilder::join`, checked by `finish` against the list it reads through.
// expect: `Join` has no visible field
// deps: core std cascabel_lists
fn main() {
    let join = cascabel_lists::Join { name: String::from("client_name"), tenant: None };
    let _ = join;
}
