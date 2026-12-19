// Must NOT compile: randomness in a test comes only from `Rng::new(seed)`, so every run is
// reproducible from its seed. The state is private; there is no constructor from the clock
// or the OS.
// expect: `Rng` has no visible field `state`
// errors: 1
use cascabel_testkit::Rng;

fn main() {
    let now = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_nanos() as u64).unwrap_or(0);
    let mut rng = Rng { state: now };
    let _ = rng.next_u64();
}
