// Must NOT compile: `PathHole`'s fields are private, so a reload path can come only from
// `IntPath::from_pattern`/`TextPath::from_pattern` (client/DESIGN.md §12.2), never from
// hand-built literal segments that skip `is_literal_segment`.
// expect: `PathHole` has no visible field `before`
// errors: 1
// deps: core std cascabel_core client_expr
use client_expr::hole::PathHole;

fn main() {
    let _h = PathHole { before: Vec::new(), after: Vec::new(), text: true };
}
