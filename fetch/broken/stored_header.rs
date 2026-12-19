// expect: `Call` has no method `header`
// errors: 1
// deps: core std cascabel_fetch_shell cascabel_fetch_queue
// Must NOT compile: storing a header (an API token, say) in a queued call. A `Call` is
// written to the app's database, so it has no header field at all: credentials are added
// at send time by `SendsHttp::authorize`, from the app's configuration.
use cascabel_fetch_queue::Call;
use cascabel_fetch_shell::Method;

fn main() {
    let _ = Call::new(b"payments", Method::Post).header(b"Authorization", b"Bearer tok_live");
}
