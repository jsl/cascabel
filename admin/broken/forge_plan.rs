// Must NOT compile: an `AdminPlan` is evidence that the declaration was checked; its fields
// are private and `cascabel_admin::plan` is its only constructor, so routes cannot be
// written into one by hand (check-with-rattle.sh greps for the error).
// expect: `AdminPlan` has no visible field `declared`
// deps: core std cascabel_admin
// errors: 1
use cascabel_admin::{AdminPlan, Route, RuleRef};

fn forge(routes: Vec<Route>) -> AdminPlan {
    AdminPlan { declared: Vec::new(), entities: Vec::new(), audit: RuleRef { resource: 0, action: 0 }, routes }
}

fn main() {}
