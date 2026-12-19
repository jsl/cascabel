// expect: this value may have been moved
use cascabel_dispatch::Pending;
fn double(pending: Pending) {
    pending.disconnect();
    pending.disconnect();
}
fn main() {}
