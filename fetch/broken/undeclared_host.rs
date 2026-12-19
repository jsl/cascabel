// expect: has no method `get`
// errors: 1
// deps: core std cascabel_fetch_shell
// Must NOT compile: a request to a host that was never declared. There is no way to build a
// request from a URL or a host string: a `Client` only takes an `EndpointId`, which only
// `OutboundDecl::add` returns (check-with-rattle.sh greps for the error).
use cascabel_fetch_shell::{Client, OutboundDecl};

fn main() {
    let client = Client::new(OutboundDecl::new());
    let _ = client.get("http://169.254.169.254/latest/meta-data/");
}
