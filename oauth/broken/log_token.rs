// Must NOT compile: an `OAuthEvent` field holds only numbers and `&'static str` codes written
// in the crate's source, so a token, code or state that arrived at run time cannot be logged.
// expect: a value is dropped while it is borrowed
// errors: 1
// deps: core std cascabel_observe cascabel_oauth cascabel_oauth_shell
use cascabel_oauth_shell::{MemoryLog, OAuthEvent, OAuthLog};

fn main() {
    let log = MemoryLog::new();
    let token = String::from("at-1");
    log.record(OAuthEvent::FlowRefused { provider: 0, code: &token });
}
