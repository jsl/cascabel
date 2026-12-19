// expect: `Verified` has no visible field
// errors: 1
// deps: core std cascabel_fetch_shell
// Must NOT compile: handing a handler a `Verified` that `verify` did not make. Its fields are
// private (check-with-rattle.sh greps for the error).
use cascabel_fetch_shell::Verified;

fn handler(v: Verified) -> usize {
    v.body().len()
}

fn main() {
    let forged = Verified { body: b"{\"event\":\"paid\"}".to_vec() };
    let _ = handler(forged);
}
