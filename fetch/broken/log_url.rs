// expect: a value is dropped while it is borrowed
// errors: 1
// deps: core std cascabel_fetch_shell
// Must NOT compile: writing a URL with its query string into the fetch log. Every
// `FetchEvent` field is a number or a `&'static str` written in the source, so text built
// at run time (a URL, a query, a header, a token) cannot be put in one.
use cascabel_fetch_shell::{FetchEvent, FetchLog, NoLog};

fn main() {
    let url = format!("https://api.example/v1/reset?token={}", "abc123");
    NoLog.record(FetchEvent::Failed { endpoint: 0, method: "GET", attempt: 1, code: &url, elapsed_ms: 0 });
}
