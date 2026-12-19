//! Seeded property checks. Inputs come from `cascabel_testkit::Rng` (SplitMix64) from a fixed
//! seed, so a run is the same every time; there is no unseeded randomness and no wall clock.
//! A falsified property is shrunk toward the low end of its range with
//! `cascabel_testkit::Shrink`, whose every step is proved to narrow its interval, so the
//! shrink ends (at most 65 steps for 64-bit values).

use cascabel_testkit::{bias, int_between, unbias, Rng, Shrink};

use crate::error::{Failure, KitError};

/// What a property check found.
#[derive(Clone, Debug, PartialEq)]
pub enum PropOutcome {
    /// Held on every case tried.
    Held { cases: u64 },
    /// Falsified: the first failing input, the shrunk one, and how many shrink steps it took.
    Falsified { first: i64, shrunk: i64, steps: u32, case: u64 },
}

impl PropOutcome {
    pub fn into_result(self, name: &str) -> Result<u64, Failure> {
        match self {
            PropOutcome::Held { cases } => Ok(cases),
            PropOutcome::Falsified { first, shrunk, steps, case } => Err(Failure::new(
                KitError::Property,
                format!("{} falsified at case {} by {}; shrunk in {} steps to {}", name, case, first, steps, shrunk),
            )),
        }
    }
}

/// Checks `holds(x)` for `cases` integers drawn from `lo..=hi` with `seed`; on the first
/// failure, shrinks toward `lo` by halving and returns the smallest failing value found.
pub fn for_all_ints(seed: u64, cases: u64, lo: i64, hi: i64, holds: impl Fn(i64) -> bool) -> PropOutcome {
    let mut rng = Rng::new(seed);
    for case in 0..cases {
        let x = int_between(&mut rng, lo, hi);
        if !holds(x) {
            let (shrunk, steps) = shrink(lo, x, &holds);
            return PropOutcome::Falsified { first: x, shrunk, steps, case };
        }
    }
    PropOutcome::Held { cases }
}

/// The smallest failing value the halving search finds between `lo` and `failing`, and the
/// number of steps. It finds the least failing value when failures are upward closed.
pub fn shrink(lo: i64, failing: i64, holds: &impl Fn(i64) -> bool) -> (i64, u32) {
    let mut s = Shrink::new(bias(lo), bias(failing));
    let mut steps = 0;
    while let Some(c) = s.candidate() {
        s = s.record(!holds(unbias(c)));
        steps += 1;
    }
    (unbias(s.best()), steps)
}

/// Shrinks a length (of a text, a list) toward `min` the same way.
pub fn shrink_len(min: usize, failing: usize, holds: &impl Fn(usize) -> bool) -> (usize, u32) {
    let mut s = Shrink::new(min as u64, failing as u64);
    let mut steps = 0;
    while let Some(c) = s.candidate() {
        s = s.record(!holds(c as usize));
        steps += 1;
    }
    (s.best() as usize, steps)
}
