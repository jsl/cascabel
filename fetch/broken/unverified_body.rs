// expect: `Body` has no visible field `bytes`
// errors: 1
// deps: core std cascabel_fetch_shell cascabel_json
// Must NOT compile: a webhook handler that reads (and parses) the body before the signature
// is checked. A `Body` has no accessor; its bytes come out only through `verify`, as a
// `Verified` (check-with-rattle.sh greps for the error).
use cascabel_fetch_shell::Body;

fn handle(body: Body) -> usize {
    match cascabel_json::decode(body.bytes.as_slice()) {
        Ok(_) => 200,
        Err(_) => 400,
    }
}

fn main() {
    let _ = handle(Body::new(b"{}".to_vec()));
}
