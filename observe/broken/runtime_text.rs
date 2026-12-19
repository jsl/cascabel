// Must NOT compile: a code value is a `&'static str` written in the source. Text made at run
// time (here a header value formatted into a string) cannot be passed as one.
// expect: a value is dropped while it is borrowed
// errors: 1
use cascabel_observe_shell::*;

fn main() {
    let event = Event::declare("refused", Level::Warn, &[code("reason")]).ok().unwrap();
    let (log, _sink) = Logger::for_tests(8, || 0, true);
    let user_agent = String::from("curl/8.0\n{\"level\":\"error\"}");
    let reason = format!("bad agent {}", user_agent);
    let _ = log.emit(&event, &[Arg::Code(&reason)]);
}
