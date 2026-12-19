// Must NOT compile: a personal value's bytes cannot be read back out of its `Hidden`.
// expect: `Hidden` has no visible field `bytes`
// errors: 1
use cascabel_observe_shell::*;

fn main() {
    match Arg::personal(b"ana@example.com") {
        Arg::Personal(hidden) => println!("{:?}", hidden.bytes),
        _ => {}
    }
}
