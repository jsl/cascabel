// Must NOT compile: a parsed `Doc` lends its events read-only; nothing can append to them after
// the node cap was checked.
// expect: `&[Event]` has no method `push` in scope
// errors: 1
// deps: core std cascabel_core cascabel_richtext
use cascabel_richtext::{parse, Event, Policy};

fn main() {
    let policy = Policy::comment();
    let doc = parse(&policy, b"hello").ok().unwrap();
    doc.events().push(Event::Rule);
}
