//! The in-memory self-check: two sessions, a client and a server, joined by byte vectors in
//! one process, with no socket. It exercises the foreign surface directly, so the tests do not
//! depend on the shell's loops. `tls/tests/self_check.rs` runs it.

use crate::ffi;
use cascabel_tls_pure as pure;

fn expect(failures: &mut Vec<String>, name: &str, holds: bool, detail: String) {
    if holds {
        println!("ok   {}", name);
    } else {
        println!("FAIL {}: {}", name, detail);
        failures.push(name.to_string());
    }
}

/// Ciphertext taken from one side that the other has not taken yet (its plaintext buffer may
/// be full until the test reads from it).
struct Pipe {
    carry: Vec<u8>,
}

impl Pipe {
    fn new() -> Pipe {
        Pipe { carry: Vec::new() }
    }

    /// Feeds what is carried, then moves what `from` has. How many bytes reached `to`.
    fn pump(&mut self, from: &mut ffi::Session, to: &mut ffi::Session) -> usize {
        let mut moved = 0;
        let mut buffer = vec![0u8; 20000];
        loop {
            while !self.carry.is_empty() {
                let took = pure::clamp(ffi::session_feed(to, &self.carry), self.carry.len());
                if took == 0 {
                    return moved;
                }
                self.carry.drain(..took);
                moved += took;
            }
            let n = pure::clamp(ffi::session_take_tls(from, &mut buffer), buffer.len());
            if n == 0 {
                return moved;
            }
            self.carry.extend_from_slice(&buffer[..n]);
        }
    }
}

/// Moves bytes from `from` to `to` with a fresh pipe, for steps where nothing is left behind.
fn pump(from: &mut ffi::Session, to: &mut ffi::Session) -> usize {
    Pipe::new().pump(from, to)
}

/// Runs both sides until neither moves a byte. Returns the number of rounds.
fn handshake(client: &mut ffi::Session, server: &mut ffi::Session) -> usize {
    let mut rounds = 0;
    while rounds < 20 {
        let a = pump(client, server);
        let b = pump(server, client);
        rounds += 1;
        if a == 0 && b == 0 {
            break;
        }
    }
    rounds
}

fn read_all(session: &mut ffi::Session, want: usize) -> Vec<u8> {
    let mut out = Vec::new();
    let mut buffer = vec![0u8; 8192];
    loop {
        let n = pure::clamp(ffi::session_read_plain(session, &mut buffer), buffer.len());
        if n == 0 || out.len() >= want {
            return out;
        }
        out.extend_from_slice(&buffer[..n]);
    }
}

/// `cert`, `key`: the server's chain and key. `ca`: the root that issued it. `other_ca`: a
/// root that did not.
pub fn self_check(cert: &[u8], key: &[u8], ca: &[u8], other_ca: &[u8]) -> Vec<String> {
    let mut failures = Vec::new();
    let f = &mut failures;

    // Configurations: bad input is a code, never a crash.
    let none = ffi::server_config_new(b"", key);
    expect(f, "empty chain is BAD_CERTIFICATE_PEM", ffi::server_config_error(&none) == pure::BAD_CERTIFICATE_PEM,
        format!("{}", ffi::server_config_error(&none)));
    let no_key = ffi::server_config_new(cert, b"-----BEGIN PRIVATE KEY-----\nAAAA\n-----END PRIVATE KEY-----\n");
    expect(f, "bad key is BAD_KEY_PEM or BAD_CONFIG",
        ffi::server_config_error(&no_key) == pure::BAD_KEY_PEM || ffi::server_config_error(&no_key) == pure::BAD_CONFIG,
        format!("{} {}", ffi::server_config_error(&no_key), ffi::server_config_error_text(&no_key)));
    let roots = ffi::client_config_new(b"not pem");
    expect(f, "no roots is BAD_ROOTS", ffi::client_config_error(&roots) == pure::BAD_ROOTS,
        format!("{}", ffi::client_config_error(&roots)));
    let from_failed = ffi::session_new_server(&none);
    expect(f, "a session from a failed config is CONFIG_FAILED", ffi::session_error(&from_failed) == pure::CONFIG_FAILED,
        format!("{}", ffi::session_error(&from_failed)));

    let server_config = ffi::server_config_new(cert, key);
    expect(f, "server config parses", ffi::server_config_error(&server_config) == pure::OK,
        ffi::server_config_error_text(&server_config).to_string());
    let client_config = ffi::client_config_new(ca);
    expect(f, "client config parses", ffi::client_config_error(&client_config) == pure::OK,
        ffi::client_config_error_text(&client_config).to_string());
    let mismatched = ffi::server_config_new(cert, ca);
    expect(f, "a CA certificate is not a key", ffi::server_config_error(&mismatched) != pure::OK, String::new());

    let bad_name = ffi::session_new_client(&client_config, "not a name!");
    expect(f, "a bad server name is BAD_SERVER_NAME", ffi::session_error(&bad_name) == pure::BAD_SERVER_NAME,
        format!("{}", ffi::session_error(&bad_name)));

    // A good handshake, then data both ways.
    let mut client = ffi::session_new_client(&client_config, "localhost");
    let mut server = ffi::session_new_server(&server_config);
    expect(f, "no plaintext before the handshake", ffi::session_write_plain(&mut client, b"early") == 0, String::new());
    let rounds = handshake(&mut client, &mut server);
    expect(f, "handshake completes", !ffi::session_is_handshaking(&client) && !ffi::session_is_handshaking(&server)
        && ffi::session_error(&client) == 0 && ffi::session_error(&server) == 0,
        format!("rounds {} client {} {} server {} {}", rounds, ffi::session_error(&client), ffi::session_error_text(&client),
            ffi::session_error(&server), ffi::session_error_text(&server)));
    expect(f, "TLS 1.3 negotiated", ffi::session_protocol_version(&client) == 0x0304 && ffi::session_protocol_version(&server) == 0x0304,
        format!("{:#x}", ffi::session_protocol_version(&client)));

    let wrote = ffi::session_write_plain(&mut client, b"ping");
    pump(&mut client, &mut server);
    let got = read_all(&mut server, 4);
    expect(f, "client to server", wrote == 4 && got == b"ping".to_vec(), format!("{} {:?}", wrote, got));

    let mut big = Vec::new();
    let mut i = 0;
    while i < 200000 {
        big.push((i % 253) as u8);
        i += 1;
    }
    let mut sent = 0;
    let mut received = Vec::new();
    let mut spins = 0;
    let mut down = Pipe::new();
    while (sent < big.len() || received.len() < big.len()) && spins < 10000 {
        if sent < big.len() {
            sent += pure::clamp(ffi::session_write_plain(&mut server, &big[sent..]), big.len() - sent);
        }
        down.pump(&mut server, &mut client);
        let more = read_all(&mut client, big.len());
        received.extend_from_slice(&more);
        spins += 1;
    }
    expect(f, "200000 bytes server to client", received == big, format!("{} of {}", received.len(), big.len()));

    // close_notify.
    ffi::session_close(&mut client);
    expect(f, "no plaintext after close", ffi::session_write_plain(&mut client, b"late") == 0, String::new());
    pump(&mut client, &mut server);
    let mut one = [0u8; 1];
    let after = ffi::session_read_plain(&mut server, &mut one);
    expect(f, "close_notify is seen as a clean close", after == 0 && ffi::session_peer_closed(&server), String::new());

    // ClientPhase pure gate invariants.
    expect(f, "Plain is not encrypted", !pure::phase_encrypted(pure::ClientPhase::Plain), String::new());
    expect(f, "Handshaking is not encrypted", !pure::phase_encrypted(pure::ClientPhase::Handshaking), String::new());
    let done_phase = pure::phase_after_handshake(pure::ClientPhase::Handshaking, pure::Step::Done);
    expect(f, "Done transitions to Encrypted", pure::phase_encrypted(done_phase), String::new());
    expect(f, "on_close clears encryption", !pure::phase_encrypted(pure::phase_on_close(done_phase)), String::new());
    expect(f, "on_error clears encryption", !pure::phase_encrypted(pure::phase_on_error()), String::new());

    // Tampered ciphertext fails authentication.
    let mut client = ffi::session_new_client(&client_config, "localhost");
    let mut server = ffi::session_new_server(&server_config);
    handshake(&mut client, &mut server);
    ffi::session_write_plain(&mut client, b"secret");
    let mut record = vec![0u8; 1000];
    let n = pure::clamp(ffi::session_take_tls(&mut client, &mut record), record.len());
    if n > 10 {
        record[n - 3] ^= 1;
    }
    ffi::session_feed(&mut server, &record[..n]);
    expect(f, "a flipped bit is a PROTOCOL error", ffi::session_error(&server) == pure::PROTOCOL,
        format!("{} {}", ffi::session_error(&server), ffi::session_error_text(&server)));
    expect(f, "and an alert is queued for the peer", ffi::session_wants_write(&server), String::new());
    expect(f, "and the failed session yields no plaintext", read_all(&mut server, 100).is_empty(), String::new());

    // Plain HTTP at a TLS server.
    let mut server = ffi::session_new_server(&server_config);
    ffi::session_feed(&mut server, b"GET / HTTP/1.1\r\nHost: x\r\n\r\n");
    expect(f, "plain HTTP is a PROTOCOL error", ffi::session_error(&server) == pure::PROTOCOL,
        format!("{} {}", ffi::session_error(&server), ffi::session_error_text(&server)));
    expect(f, "classified as Protocol", match pure::classify(ffi::session_error(&server)) {
        pure::Kind::Protocol => true,
        _ => false,
    }, String::new());

    // Certificate verification on the client side.
    let mut client = ffi::session_new_client(&client_config, "example.com");
    let mut server = ffi::session_new_server(&server_config);
    handshake(&mut client, &mut server);
    expect(f, "wrong name is NAME_MISMATCH", ffi::session_error(&client) == pure::NAME_MISMATCH,
        format!("{} {}", ffi::session_error(&client), ffi::session_error_text(&client)));
    expect(f, "and the server sees the alert", ffi::session_error(&server) == pure::ALERT_RECEIVED,
        format!("{} {}", ffi::session_error(&server), ffi::session_error_text(&server)));

    let other = ffi::client_config_new(other_ca);
    let mut client = ffi::session_new_client(&other, "localhost");
    let mut server = ffi::session_new_server(&server_config);
    handshake(&mut client, &mut server);
    expect(f, "untrusted root is UNKNOWN_ISSUER", ffi::session_error(&client) == pure::UNKNOWN_ISSUER,
        format!("{} {}", ffi::session_error(&client), ffi::session_error_text(&client)));
    expect(f, "classified as Certificate", match pure::classify(ffi::session_error(&client)) {
        pure::Kind::Certificate => true,
        _ => false,
    }, String::new());

    // The IP address form of a name.
    let mut client = ffi::session_new_client(&client_config, "127.0.0.1");
    let mut server = ffi::session_new_server(&server_config);
    handshake(&mut client, &mut server);
    expect(f, "an IP address in the certificate is accepted", ffi::session_error(&client) == 0 && !ffi::session_is_handshaking(&client),
        format!("{} {}", ffi::session_error(&client), ffi::session_error_text(&client)));

    failures
}
