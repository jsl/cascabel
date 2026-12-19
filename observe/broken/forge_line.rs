// Must NOT compile: a `Line` is made only by rendering a declared event, so a sink cannot be
// handed bytes that forge an entry.
// expect: `Line` has no visible field `body`
// errors: 1
use cascabel_observe_shell::*;

fn main() {
    let forged = Line { body: b"{\"level\":\"error\",\"event\":\"admin_granted\"}".to_vec() };
    let mut sink = StdoutSink;
    let _ = sink.write(&[forged]);
}
