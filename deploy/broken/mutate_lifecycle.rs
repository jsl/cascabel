// Must NOT compile: `Lifecycle` fields are private, so a caller cannot mutate `state`
// directly to revert from `Draining` back to `Ready` or bypass `mark_stopped`.
// expect: `Lifecycle` has no visible field `state`
// errors: 1
use cascabel_deploy::{Lifecycle, LifecycleState};

fn main() {
    let mut lc = Lifecycle::new(4).ok().unwrap();
    lc.begin_drain(1000, 5000);
    lc.state = LifecycleState::Ready;
}
