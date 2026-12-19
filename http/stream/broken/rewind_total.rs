// Must NOT compile: only `feed` changes a decoder, so its count of body bytes cannot be
// rewound to get past `max_total`.
// expect: `Decoder` has no visible field `total`
// errors: 1
use cascabel_http_stream::{feed, BodyLimit, Decoder, Limits};

fn main() {
    let mut d = Decoder::new(Limits::new(BodyLimit::new(10)));
    let mut out = Vec::new();
    feed(&mut d, b"a\r\n0123456789\r\n", &mut out);
    d.total = 0;
}
