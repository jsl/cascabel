//! Self-check of {{crate}} (Rust dialect; built as `{{name}}_check`). What the proofs cover
//! is in ../PROOF-STATUS.md; this checks behaviour at run time, with counted checks.

use {{crate}}::{clamp, Error, Level, MAX_LEVEL};

struct Checks {
    passed: u64,
    failed: u64,
}

impl Checks {
    fn check(&mut self, ok: bool, what: &str) {
        if ok {
            self.passed += 1;
        } else {
            self.failed += 1;
            println!("FAIL {}", what);
        }
    }
}

fn main() {
    let mut c = Checks { passed: 0, failed: 0 };
    for v in 0..=MAX_LEVEL + 5 {
        match Level::new(v) {
            Ok(l) => c.check(v <= MAX_LEVEL && l.get() == v, &format!("Level::new({}) keeps the value", v)),
            Err(e) => c.check(v > MAX_LEVEL && e.code() == "too_large", &format!("Level::new({}) refused as too_large", v)),
        }
    }
    let error = Error::TooLarge;
    c.check(error.code() == "too_large", "Error::TooLarge has the stable code too_large");
    for (v, lo, hi, want) in [(5u64, 1u64, 10u64, 5u64), (0, 1, 10, 1), (11, 1, 10, 10), (7, 7, 7, 7), (u64::MAX, 0, 3, 3)] {
        c.check(clamp(v, lo, hi) == want, &format!("clamp({}, {}, {}) == {}", v, lo, hi, want));
    }
    println!("{{crate}} self-check: {} checks, {} failed", c.passed + c.failed, c.failed);
    if c.failed > 0 {
        std::process::exit(1);
    }
}
