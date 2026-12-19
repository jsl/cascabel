// Must NOT compile: `ByteRange` fields are private, so a validated range cannot be
// mutated past `total_len`.
// expect: `ByteRange` has no visible field `end`
// errors: 1
use cascabel_assets::{parse_single_range, RangeOutcome};

fn main() {
    if let RangeOutcome::Satisfiable(mut br) = parse_single_range(Some(b"bytes=0-3"), 10) {
        br.end = 999;
    }
}
