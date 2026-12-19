// Must NOT compile: a test cannot make up a session. `Session`'s cookie is private, so the
// only sessions are the ones the app's own sign-in route minted (`TestClient::sign_in`).
// expect: `Session` has no visible field `cookie`
// errors: 1
use cascabel_testkit_shell::Session;

fn admin() -> Session {
    Session { user: "mallory".to_string(), cookie: "__Host-cascabel=00".to_string() }
}

fn main() {
    let _ = admin();
}
