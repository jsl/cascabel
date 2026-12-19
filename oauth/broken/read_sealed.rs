// Must NOT compile: the app holds tokens only sealed. `SealedTokens` has no method that gives
// the access token back; only the shell opens it, to add a `Bearer` header or to refresh.
// expect: `SealedTokens` has no method `access_token`
// errors: 1
// deps: core std cascabel_oauth cascabel_oauth_shell
use cascabel_oauth_shell::SealedTokens;

fn main() {
    let stored = SealedTokens::from_stored(b"from the database");
    let token = stored.access_token();
    let _ = token;
}
