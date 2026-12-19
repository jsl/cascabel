// Must NOT compile: the handler's count can't be rewound to re-read or skip bytes; only
// `Pipe::consume` moves it, by at most what is buffered.
// expect: has no visible field
// errors: 1
// deps: core std cascabel_http_body
use cascabel_http_body::{BodyLimit, Pipe};

fn main() {
    if let Ok(mut p) = Pipe::open(10, BodyLimit::new(10), 4) {
        p.consumed = 0;
        let _ = p.credit();
    }
}
