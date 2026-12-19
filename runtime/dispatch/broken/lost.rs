// expect: a value that can't be dropped is lost
use cascabel_dispatch::Pending;
fn abandon(pending: Pending) {}
fn main() {}
