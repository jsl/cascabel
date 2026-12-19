// Must NOT compile: a `Decoder`'s fields are private, so no code outside the crate can make
// one that starts past its limit or in the middle of a chunk.
// expect: `Decoder` has no visible field `limits`
// errors: 1
use cascabel_http_stream::{BodyLimit, Decoder, Limits};

fn main() {
    let _d = Decoder { limits: Limits::new(BodyLimit::new(10)), phase: 5, n: 1000, line: 0, total: 0, count: 0, error: 0, name: Vec::new() };
}
