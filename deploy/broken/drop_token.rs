// Must NOT compile: `InFlightToken` is linear (no `Drop`), so a handler cannot accept
// a request and return without passing the token back to `Lifecycle::finish`.
// expect: a value that can't be dropped is lost here
// errors: 1
use cascabel_deploy::Lifecycle;

fn handle_early_return(lc: &mut Lifecycle) -> u16 {
    match lc.admit() {
        Some(_token) => 500,
        None => 503,
    }
}

fn main() {
    let mut lc = Lifecycle::new(4).ok().unwrap();
    lc.mark_ready();
    let _ = handle_early_return(&mut lc);
}
