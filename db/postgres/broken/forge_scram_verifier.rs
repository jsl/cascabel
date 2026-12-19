// Must NOT compile: `ScramVerifier`'s field is private, so nothing outside db_postgres_wire can
// make a verifier that accepts a server signature it chose; the only way to one is
// `ScramClient::client_final`, which computes it from the password.
// expect: `ScramVerifier` has no visible field `server_signature`
// errors: 1
// deps: core std db_postgres_wire
use db_postgres_wire::scram::ScramVerifier;

fn main() {
    let forged = ScramVerifier { server_signature: Vec::new() };
    let _ = forged.verify(b"v=");
}
