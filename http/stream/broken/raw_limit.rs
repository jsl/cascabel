// Must NOT compile: a decoder takes declared `Limits`, not a bare number.
// expect: expected `Limits`, found `u64`
// errors: 1
use cascabel_http_stream::Decoder;

fn main() {
    let _d = Decoder::new(1048576u64);
}
