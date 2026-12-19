// Must NOT compile: an `InFlightToken` has private fields and can only be minted by
// `Lifecycle::admit` when `Ready` and below `max_in_flight`.
// expect: `InFlightToken` has no visible field `id`
// errors: 1
use cascabel_deploy::{InFlightToken, Lifecycle};

fn main() {
    let mut lc = Lifecycle::new(4).ok().unwrap();
    let forged = InFlightToken { id: 1 };
    lc.finish(forged);
}
