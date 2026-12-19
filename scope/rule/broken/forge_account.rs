// expect: has no visible field `id`
// errors: 1
// deps: core std db_schema db_query cascabel_scope_rule
// An account id is evidence only because `Account::new` is its one constructor: building one
// with a struct literal is refused (the field is private).
use cascabel_scope_rule::Account;

fn main() {
    let a = Account { id: 5 };
    println!("{}", a.id());
}
