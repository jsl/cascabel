// The PostgreSQL side of the scope suite: which server CASCABEL_PG_* names, its version, and the
// schemas the suite makes and drops there. Nothing here is on the path the suite checks: the
// scoped layer runs over db_postgres's PgBackend, unchanged.
use std::io::{Read, Write};
use std::net::{IpAddr, TcpStream};
use std::time::Duration;

use db_postgres::{PgBackend, PgConfig};
use db_postgres_wire::frame::{self, Auth, Split};
use db_postgres_wire::scram::client_first;
use db_query::{describe, DbError};

/// The database of every live run, as for pg_check (db/postgres/USAGE.md). A server that anything
/// else uses must not have one of this name.
const DATABASE: &str = "cascabel_disposable";

/// Each part of the suite has a schema of its own, `PREFIX_PART`.
const PARTS: [&str; 7] = ["run", "refs", "same", "strict", "table", "contacts", "expenses"];

fn need(name: &str) -> Result<String, String> {
    setting(name).ok_or_else(|| format!("{} is not set", name))
}

fn setting(name: &str) -> Option<String> {
    std::env::var(name).ok().filter(|v| !v.is_empty())
}

/// Whether a live run is asked for. Then a wrong setting fails; it never skips.
pub fn configured() -> bool {
    setting("CASCABEL_PG_HOST").is_some()
}

/// The server that a live run may use: a loopback address and a database named `DATABASE`. Checked
/// before anything connects, for a run and for `--drop`.
pub fn allowed() -> Result<IpAddr, String> {
    let host = need("CASCABEL_PG_HOST")?;
    let ip = match host.parse::<IpAddr>() {
        Ok(ip) if ip.is_loopback() => ip,
        _ => return Err("the host must be a loopback address such as 127.0.0.1".to_string()),
    };
    if need("CASCABEL_PG_DATABASE")? != DATABASE {
        return Err(format!("the database must be {}", DATABASE));
    }
    Ok(ip)
}

pub fn backend(prefix: &str, part: &str) -> Result<PgBackend, String> {
    allowed()?;
    let config = match PgConfig::from_env(&format!("{}_{}", prefix, part)) {
        Some(c) => c,
        None => return Err("CASCABEL_PG_HOST is set, but CASCABEL_PG_PORT, _USER or _DATABASE is missing or wrong".to_string()),
    };
    PgBackend::new(config).map_err(|e| describe(&e))
}

/// Drops the suite's schemas of `prefix`. It tries every one of them. A schema that is not there
/// (SQLSTATE 3F000) is not an error; every other error is reported at the end.
pub fn drop_schemas(prefix: &str) -> Result<(), String> {
    let mut errors: Vec<String> = Vec::new();
    for part in PARTS {
        match backend(prefix, part)?.drop_schema_dangerously() {
            Ok(()) => {}
            Err(DbError::Io(why)) if why.starts_with("postgres 3F000:") => {}
            Err(e) => errors.push(format!("{}_{}: {}", prefix, part, describe(&e))),
        }
    }
    if errors.is_empty() { Ok(()) } else { Err(errors.join("; ")) }
}

fn receive(stream: &mut TcpStream, buf: &mut Vec<u8>) -> Result<(u8, Vec<u8>), String> {
    loop {
        match frame::split(buf, 1024 * 1024) {
            Split::Frame { tag, start, end } => {
                let body = buf[start..end].to_vec();
                buf.drain(..end);
                return Ok((tag, body));
            }
            Split::Need => {}
            _ => return Err("bad message".to_string()),
        }
        let mut chunk = [0u8; 4096];
        let n = stream.read(&mut chunk).map_err(|e| format!("read: {}", e))?;
        if n == 0 {
            return Err("the server closed the connection".to_string());
        }
        buf.extend_from_slice(&chunk[..n]);
    }
}

/// The `server_version` that the server reports when a session opens. The library does not expose
/// it, so this opens one session of its own, with SCRAM-SHA-256 or without a password.
pub fn server_version() -> Result<String, String> {
    let ip = allowed()?;
    let port: u16 = need("CASCABEL_PG_PORT")?.parse().map_err(|_| "CASCABEL_PG_PORT is not a port".to_string())?;
    let user = need("CASCABEL_PG_USER")?;
    let database = need("CASCABEL_PG_DATABASE")?;
    let password = setting("CASCABEL_PG_PASSWORD");

    let mut stream = TcpStream::connect((ip, port)).map_err(|e| format!("connect: {}", e))?;
    let _ = stream.set_read_timeout(Some(Duration::from_secs(5)));
    let _ = stream.set_write_timeout(Some(Duration::from_secs(5)));
    let mut buf: Vec<u8> = Vec::new();
    let hello = frame::startup(&[("user".to_string(), user), ("database".to_string(), database)]).map_err(|e| e.code().to_string())?;
    stream.write_all(&hello).map_err(|e| format!("write: {}", e))?;
    let mut client = None;
    let mut verifier = None;
    let mut verified = false;
    let mut version = None;
    loop {
        let (tag, body) = receive(&mut stream, &mut buf)?;
        let reply = match tag {
            b'R' => match frame::decode_auth(&body).ok_or_else(|| "bad authentication message".to_string())? {
                Auth::Ok if password.is_some() && !verified => return Err("the server did not check the password".to_string()),
                Auth::Ok => continue,
                Auth::Sasl(offered) if password.is_some() && offered.iter().any(|m| m.as_slice() == b"SCRAM-SHA-256") => {
                    let mut raw = [0u8; 18];
                    cascabel_crypto::random::fill(&mut raw).map_err(|_| "no OS randomness".to_string())?;
                    let (state, first) = client_first(b"", &cascabel_crypto::base64_encode(&raw)).map_err(|e| e.code().to_string())?;
                    client = Some(state);
                    frame::sasl_initial(b"SCRAM-SHA-256", &first)
                }
                Auth::SaslContinue(data) => {
                    let state = client.take().ok_or_else(|| "unexpected SASL message".to_string())?;
                    let secret = password.as_deref().ok_or_else(|| "no password".to_string())?;
                    let (next, last) = state.client_final(&data, secret.as_bytes()).map_err(|e| e.code().to_string())?;
                    verifier = Some(next);
                    frame::sasl_response(&last)
                }
                Auth::SaslFinal(data) => {
                    let check = verifier.take().ok_or_else(|| "unexpected SASL message".to_string())?;
                    check.verify(&data).map_err(|e| e.code().to_string())?;
                    verified = true;
                    continue;
                }
                _ => return Err("the server asks for another kind of authentication".to_string()),
            },
            b'S' => {
                if let Some((name, value)) = frame::decode_parameter_status(&body) {
                    if name.as_slice() == b"server_version" {
                        version = Some(String::from_utf8_lossy(&value).to_string());
                    }
                }
                continue;
            }
            b'E' => {
                let why = frame::decode_error(&body).map(|f| f.message).unwrap_or_else(|| "malformed error".to_string());
                return Err(why);
            }
            b'Z' => {
                let _ = stream.write_all(&frame::terminate());
                return version.ok_or_else(|| "the server did not report its version".to_string());
            }
            _ => continue,
        };
        let reply = reply.map_err(|e| e.code().to_string())?;
        stream.write_all(&reply).map_err(|e| format!("write: {}", e))?;
    }
}
