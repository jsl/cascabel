// Must NOT compile: `client_final` consumes the `ScramClient`, so one client nonce cannot answer
// two server challenges.
// expect: this value may have been moved
// errors: 1
// deps: core std db_postgres_wire
use db_postgres_wire::scram::client_first;

fn main() {
    if let Ok((client, _)) = client_first(b"", b"abc") {
        let _ = client.client_final(b"r=abcd,s=AAAA,i=4096", b"pw");
        let _ = client.client_final(b"r=abce,s=AAAA,i=4096", b"pw");
    }
}
