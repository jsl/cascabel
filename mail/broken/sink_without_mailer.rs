// expect: `MemSink` has no method `connect`
// errors: 1
// deps: core std cascabel_mail cascabel_mailer
// Must NOT compile: wiring the test sink under some other mailer (a local-relay mailer here),
// where `describe` would not show it. Only a mailer declared with
// `Mailer::in_memory_test_sink` opens a connection to the sink.
use cascabel_mailer::MemSink;

fn main() {
    let sink = MemSink::new();
    let _t = sink.connect();
}
