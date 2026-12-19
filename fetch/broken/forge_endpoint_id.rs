// expect: `EndpointId` has no visible field `index`
// errors: 1
// deps: core std cascabel_fetch_shell
// Must NOT compile: making up an `EndpointId` to reach an endpoint by number. Its field is
// private; only `OutboundDecl::add` makes one (check-with-rattle.sh greps for the error).
use cascabel_fetch_shell::{EndpointId, Method, OutboundDecl};

fn main() {
    let decl = OutboundDecl::new();
    let _ = decl.request(EndpointId { index: 0 }, Method::Get);
}
