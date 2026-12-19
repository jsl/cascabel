// Must NOT compile: a wall-clock reading is not an instant. A DateTime (no zone) cannot be passed
// where an Instant is needed; the app must go through a zone, which says whether the reading is
// single, repeated or skipped.
// expect: expected `Instant`, found `DateTime`
// errors: 1
// deps: core std cascabel_civil cascabel_civil_tz
use cascabel_civil::text::{format_rfc3339, parse_datetime};

fn main() {
    if let Ok(local) = parse_datetime(b"2026-11-01T01:30:00") {
        let text = format_rfc3339(local);
        println!("{}", text.len());
    }
}
