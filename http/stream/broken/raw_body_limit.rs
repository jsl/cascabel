// Must NOT compile: chunked limits take the same `BodyLimit` as a body of known length
// (cascabel_http_body), never a bare number, so there is one definition of a body limit.
// expect: expected `BodyLimit`, found
// errors: 1
use cascabel_http_stream::Limits;

fn main() {
    let _l = Limits::new(1048576u64);
}
