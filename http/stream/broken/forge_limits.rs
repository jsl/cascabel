// Must NOT compile: `Limits` fields are private; limits come from `Limits::new` and the
// clamping setters only, so `max_line` cannot be set below its floor.
// expect: `Limits` has no visible field `max_chunk`
// errors: 1
use cascabel_http_stream::Limits;

fn main() {
    let _l = Limits { max_chunk: 0, max_total: 10, max_line: 0, max_trailers: 0, refuse_extensions: false, refuse_trailers: false };
}
