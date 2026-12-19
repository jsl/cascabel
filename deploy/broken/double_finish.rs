// Must NOT compile: `InFlightToken` is non-Copy / non-Clone, so a caller cannot finish
// the same admitted request twice to underflow `in_flight`.
// expect: this value may have been moved
// errors: 1
use cascabel_deploy::Lifecycle;

fn main() {
    let mut lc = Lifecycle::new(4).ok().unwrap();
    lc.mark_ready();
    if let Some(token) = lc.admit() {
        lc.finish(token);
        lc.finish(token);
    }
}
