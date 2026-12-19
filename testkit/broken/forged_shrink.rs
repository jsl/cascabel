// Must NOT compile: a shrink interval is made only by `Shrink::new`, which keeps lo ≤ hi (its
// ghost invariant), so the proved termination argument applies to every Shrink that exists.
// expect: `Shrink` has no visible field `lo`
// errors: 1
use cascabel_testkit::Shrink;

fn main() {
    let s = Shrink { lo: 9, hi: 1 };
    let _ = s.candidate();
}
