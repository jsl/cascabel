// expect: `MemTransport` has no visible field `sink`
// errors: 1
// deps: core std cascabel_mail cascabel_mailer
// Must NOT compile: building a sink connection that claims what it is not. `MemTransport`
// has private fields and no public constructor; only `MemSink::connect` (or a test-sink
// `Mailer`) opens one, and it is never encrypted.
use cascabel_mailer::{MemSink, MemTransport};

fn main() {
    let sink = MemSink::new();
    let _t = MemTransport { sink, injected: None, pending: Vec::new(), buf: Vec::new(), in_data: false, sender: Vec::new(), recipients: Vec::new(), closed: false };
}
