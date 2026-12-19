// Must NOT compile: `Accept`'s ranges field is private, so callers cannot bypass MAX_RANGES.
// expect: `Accept` has no visible field `ranges`
// errors: 1
// deps: core std shed_media_type
use shed_media_type::Accept;

fn main() {
    let _a = Accept { ranges: Vec::new() };
}
