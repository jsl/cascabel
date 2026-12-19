// Must NOT compile: a Retry-After is made only by the limiter (or `RetryAfter::at_least`,
// which is never 0); its field is private.
// expect: `RetryAfter` has no visible field `seconds`
// errors: 1
use cascabel_ratelimit::RetryAfter;

fn main() {
    let r = RetryAfter { seconds: 0 };
    let _ = r.seconds();
}
