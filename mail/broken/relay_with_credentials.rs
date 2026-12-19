// expect: this doesn't match how a struct or a variant is declared
// errors: 1
// deps: core std cascabel_core cascabel_mail
// Must NOT compile: credentials on the plain-text opt-out. `Security::LocalRelayPlaintext`
// holds no credentials, so they can only travel under `Security::Tls`, where the session
// sends them only once the transport is encrypted.
use cascabel_mail::{Credentials, Security};

fn main() {
    let creds = Credentials::new(b"user", b"secret").unwrap();
    let _s = Security::LocalRelayPlaintext(creds);
}
