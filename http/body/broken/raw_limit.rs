// Must NOT compile: a pipe's limit is a `BodyLimit`, not a bare number, so it always went through
// the clamp and is the same type the chunked decoder takes.
// expect: expected `BodyLimit`
// errors: 1
// deps: core std cascabel_http_body
use cascabel_http_body::Pipe;

fn main() {
    let _ = Pipe::open(10, 10, 4);
}
