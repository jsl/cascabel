// Must NOT compile: `Freshness` has private fields; the only ways to make one are
// `unchecked()` and `max_age(ttl, now)`, so an age check cannot be half-filled.
// expect: `Freshness` has no visible field `ttl`
// errors: 1
// deps: core std cascabel_fernet
use cascabel_fernet::Freshness;

fn main() {
    let _f = Freshness { ttl: 60, now: 0, checked: false };
}
