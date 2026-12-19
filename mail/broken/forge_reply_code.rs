// expect: `ReplyCode` has no visible field `code`
// errors: 1
// deps: core std cascabel_mail cascabel_mailer
// Must NOT compile: injecting a success as a "failure". `ReplyCode` is 400..=599 and only
// `ReplyCode::new` builds one, so a scripted failure can never make the test sink accept.
use cascabel_mailer::{Failure, MemSink, ReplyCode, Verb};

fn main() {
    let sink = MemSink::new();
    sink.fail_next(Failure::Reply(Verb::Message, ReplyCode { code: 250 }));
}
