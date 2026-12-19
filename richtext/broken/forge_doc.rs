// Must NOT compile: a `Doc` is made only by `parse`, which bounds its events by the policy's node
// cap; its fields are private, so no caller can build one with more events than its cap.
// expect: `Doc` has no visible field `events`
// errors: 1
// deps: core std cascabel_core cascabel_richtext
use cascabel_richtext::{Doc, Event};

fn main() {
    let doc = Doc { events: Vec::<Event>::new(), cap: 0, overflowed: false };
    let _ = doc;
}
