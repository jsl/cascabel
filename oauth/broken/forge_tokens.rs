// Must NOT compile: a `TokenSet` cannot be built outside the crate, so every token set that
// exists passed the response bounds (visible bytes, lengths, expiry); an app cannot hand the
// shell a token it made up.
// expect: `TokenSet` has no visible field `access`
// errors: 1
// deps: core std cascabel_oauth
use cascabel_oauth::TokenSet;

fn main() {
    let t = TokenSet { access: b"x\r\nHost: evil".to_vec(), refresh: Vec::new(), scope: Vec::new(), id_token: Vec::new(), expires_at: u64::MAX };
    let _ = t.bearer();
}
