// Must NOT compile: a float is not a Number; the exact-text variant cannot be fed an f64
// (which would already have lost the spelling, 24.0 -> 24).
// expect: expected `Number`, found `f64`
// errors: 1
use cascabel::Json;

fn main() {
    let hours: f64 = 24.0;
    let _ = Json::number(hours);
}
