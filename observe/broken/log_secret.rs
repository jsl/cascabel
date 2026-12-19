// Must NOT compile: a configuration `Secret` (cascabel_authz, what cascabel_config's
// `take_secret` returns) has no accessor and no formatter, and no log value accepts one.
// expect: expected `&[u8]`, found `Secret`
// errors: 1
// deps: core std cascabel_authz cascabel_observe cascabel_observe_shell
use cascabel_authz::Secret;
use cascabel_observe_shell::*;

fn main() {
    let key = Secret::new(vec![1, 2, 3]);
    let event = Event::declare("key_loaded", Level::Info, &[secret("key", Redaction::Fingerprint)]).ok().unwrap();
    let (log, _sink) = Logger::for_tests(8, || 0, true);
    let _ = log.emit(&event, &[Arg::secret(key)]);
}
