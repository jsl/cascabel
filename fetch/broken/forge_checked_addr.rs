// expect: `CheckedAddr` has no visible field
// errors: 1
// deps: core std cascabel_fetch_shell
// Must NOT compile: connecting to an address that did not pass the range check. A
// `CheckedAddr` comes only from `OutboundDecl::check_address` (check-with-rattle.sh greps for
// the error).
use cascabel_fetch_shell::CheckedAddr;

fn main() {
    let metadata = CheckedAddr { is_v6: false, bits: 2852039166, port: 80, endpoint: 0, internal: true };
    let _ = cascabel_fetch_shell::socket_addr(&metadata);
}
