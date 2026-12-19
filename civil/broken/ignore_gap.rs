// Must NOT compile: a LocalResult has three cases, and the match must cover the gap (clocks went
// forward) as well as the repeat (clocks went back).
// expect: cover `LocalResult::Gap`
// errors: 1
// deps: core std cascabel_civil cascabel_civil_tz
use cascabel_civil::DateTime;
use cascabel_civil_tz::data::EUROPE_MADRID;
use cascabel_civil_tz::LocalResult;

fn seconds(local: DateTime) -> i64 {
    match EUROPE_MADRID.from_local(local) {
        Ok(LocalResult::Single(at)) => at.unix_seconds(),
        Ok(LocalResult::Ambiguous(first, _)) => first.unix_seconds(),
        Err(_) => 0,
    }
}

fn main() {}
