// Must NOT compile: requests as a principal take a `Session`, not a cookie string, so a test
// cannot present a hand-written cookie and believe it tested a signed-in user.
// expect: expected `&Session`, found `&String`
// errors: 1
use cascabel_testkit_shell::TestClient;

fn probe(kit: &TestClient<u32>) {
    let cookie = String::from("__Host-cascabel=0123");
    let _ = kit.as_(&cookie).get_raw("/");
}

fn main() {}
