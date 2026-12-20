//! The socket shell: non-blocking Linux `epoll` reactor (`crate::reactor`) for plain TCP,
//! optional out-of-process worker supervision (`serve_supervised` under `feature = "supervise"`),
//! and `Transport` + `serve_with` for wrapped listeners such as `cascabel_tls::TlsStream`
//! (`docs/tls.md`).

mod pool;
pub use pool::{serve_http_until, serve_http_until_report, HttpPoolShutdown};

use std::io::{self, Read, Write};
use std::net::{TcpListener, TcpStream};
use std::sync::{Arc, RwLock};
use std::thread;
use std::time::Duration;

use crate::error::Error;
use crate::http::{self, Method, Request, Response};
use crate::pure;
use crate::router::Router;

/// How long a connection on `serve_with` may take to send its request.
const READ_TIMEOUT_SECONDS: u64 = 10;

pub(crate) struct App<S> {
    pub(crate) router: Router<S>,
    pub(crate) state: RwLock<S>,
}

/// Binds to `HOST`:`PORT` (default 127.0.0.1:3000, as Topcoat's `start`) and
/// serves forever.
pub fn start<S: Send + Sync + 'static>(router: Router<S>, state: S) -> std::io::Result<()> {
    let host = match std::env::var("HOST") {
        Ok(host) => host,
        Err(_) => "127.0.0.1".to_string(),
    };
    let port = match std::env::var("PORT") {
        Ok(port) => port,
        Err(_) => "3000".to_string(),
    };
    let address = format!("{}:{}", host, port);
    let listener = TcpListener::bind(address.as_str())?;
    eprintln!("listening on http://{}", address);
    let supervise = match std::env::var("CASCABEL_SUPERVISE") {
        Ok(val) => val == "1",
        Err(_) => false,
    };
    if supervise {
        #[cfg(feature = "supervise")]
        {
            return serve_supervised(listener, router, state);
        }
        #[cfg(not(feature = "supervise"))]
        {
            return Err(std::io::Error::other(
                "CASCABEL_SUPERVISE=1 requires building with --feature cascabel/supervise",
            ));
        }
    }
    serve(listener, router, state)
}

/// Serves on a listener that the caller bound using the single-threaded `epoll` reactor.
pub fn serve<S: Send + Sync + 'static>(listener: TcpListener, router: Router<S>, state: S) -> std::io::Result<()> {
    crate::reactor::run(listener, router, state)
}

#[cfg(feature = "supervise")]
unsafe extern "C" {
    fn fork() -> std::ffi::c_int;
    fn waitpid(pid: std::ffi::c_int, status: *mut std::ffi::c_int, options: std::ffi::c_int) -> std::ffi::c_int;
    fn __errno_location() -> *const std::ffi::c_int;
}

#[cfg(feature = "supervise")]
fn last_libc_error() -> std::io::Error {
    let errno = unsafe { *__errno_location() };
    std::io::Error::from_raw_os_error(errno)
}

/// Supervises a worker child running the `epoll` reactor on `listener`.
///
/// In Rattle, any `panic!` aborts the OS process (`SIGILL`, exit 132) and
/// `std::panic::catch_unwind` is a no-op `Ok(f())`. When a handler panics, the worker
/// child terminates while the supervisor parent keeps `listener` bound and immediately
/// forks a fresh worker with zero socket rebind.
///
/// Note: in-memory `S` resets to its pre-fork snapshot in the new worker; durable state
/// must live in an external store (e.g. SQLite opened in the worker).
/// Requires `--feature cascabel/supervise` and linking with an `--image` (libc) because
/// Rattle's `std::os::linux` has no `fork` or `wait4`.
#[cfg(feature = "supervise")]
pub fn serve_supervised<S: Send + Sync + 'static>(
    listener: TcpListener,
    router: Router<S>,
    state: S,
) -> std::io::Result<()> {
    let app = App { router, state: RwLock::new(state) };
    loop {
        let pid = unsafe { fork() };
        if pid < 0 {
            return Err(last_libc_error());
        }
        if pid == 0 {
            let code = match crate::reactor::run_with_app(&listener, &app) {
                Ok(()) => 0,
                Err(e) => {
                    eprintln!("worker error: {}", e);
                    1
                }
            };
            std::process::exit(code);
        }
        let mut status: std::ffi::c_int = 0;
        loop {
            let waited = unsafe { waitpid(pid, &mut status as *mut std::ffi::c_int, 0) };
            if waited < 0 {
                let err = last_libc_error();
                if err.kind() == std::io::ErrorKind::Interrupted {
                    continue;
                }
                return Err(err);
            }
            break;
        }
        let term_sig = status & 0x7f;
        if term_sig != 0 {
            eprintln!("supervisor: worker {} terminated by signal {} (status {}); respawning", pid, term_sig, status);
            continue;
        }
        let exit_code = (status >> 8) & 0xff;
        if exit_code == 0 {
            return Ok(());
        }
        eprintln!("supervisor: worker {} exited with code {}; respawning", pid, exit_code);
    }
}

/// A connection that the server speaks HTTP over. `TcpStream` is one; a wrapper that
/// encrypts (`cascabel_tls::TlsStream`) is another. The timeouts bound how long a read or a
/// write may wait, as they do on the socket.
pub trait Transport: Read + Write {
    fn set_read_timeout(&self, timeout: Option<Duration>) -> io::Result<()>;
    fn set_write_timeout(&self, timeout: Option<Duration>) -> io::Result<()>;
}

impl Transport for TcpStream {
    fn set_read_timeout(&self, timeout: Option<Duration>) -> io::Result<()> {
        TcpStream::set_read_timeout(self, timeout)
    }

    fn set_write_timeout(&self, timeout: Option<Duration>) -> io::Result<()> {
        TcpStream::set_write_timeout(self, timeout)
    }
}

/// Formats a request summary (`METHOD /path`) for server logs.
///
/// Strips any query string (`?`) or fragment (`#`) using `pure::path_part` so
/// query-borne secrets never reach logs, and never includes `Authorization` or
/// `Cookie` header values.
pub fn format_request_log(request: &Request) -> String {
    let clean = pure::path_part(request.path.as_bytes());
    let path = String::from_utf8_lossy(clean);
    format!("{} {}", request.method.as_str(), path)
}

/// Serves on a listener that the caller bound, passing each accepted socket through `wrap` on
/// the connection's own thread first (a TLS handshake, say). `None` drops the connection.
pub fn serve_with<S, T, F>(listener: TcpListener, router: Router<S>, state: S, wrap: F) -> std::io::Result<()>
where
    S: Send + Sync + 'static,
    T: Transport + Send + 'static,
    F: Fn(TcpStream) -> Option<T> + Send + Sync + 'static,
{
    let app = Arc::new(App { router, state: RwLock::new(state) });
    let wrap = Arc::new(wrap);
    loop {
        let (stream, peer) = match listener.accept() {
            Ok(accepted) => accepted,
            Err(error) => {
                eprintln!("accept failed: {}", error);
                continue;
            }
        };
        let app = app.clone();
        let wrap = wrap.clone();
        thread::spawn(move || {
            if let Some(connection) = (*wrap)(stream) {
                handle_connection(connection, &app, Some(peer.ip()), true);
            }
        });
    }
}

fn handle_connection<S, T: Transport>(mut stream: T, app: &App<S>, peer: Option<std::net::IpAddr>, allow_stream: bool) {
    let _ = stream.set_read_timeout(Some(Duration::from_secs(READ_TIMEOUT_SECONDS)));
    let (response, head_only, line) = match read_request(&mut stream, app.router.body_limit()) {
        Ok(mut request) => {
            request.peer = peer;
            let head_only = request.method == Method::Head;
            let line = app.router.request_log(&request);
            (app.router.handle(request, &app.state), head_only, line)
        }
        Err(error) => (Response::from_error(&error), false, "(unparsed)".to_string()),
    };
    // Duplex state belongs exclusively to the epoll reactor; serve_http_until refuses streams too.
    let response = if response.duplex.is_some() || (!allow_stream && response.stream.is_some()) { Response::new(501) } else { response };
    eprintln!("{} -> {}", line, response.status);
    if response.stream.is_some() {
        // An event stream: no Content-Length, and the connection stays with this
        // thread until a write fails (`sse::run`) or the WebSocket closes (`ws::run`).
        // HEAD gets the head alone (the router never upgrades a HEAD).
        if head_only {
            let _ = stream.set_write_timeout(Some(Duration::from_secs(READ_TIMEOUT_SECONDS)));
            let _ = stream.write_all(&response.stream_head());
            let _ = stream.flush();
            return;
        }
        let websocket = match &response.stream {
            Some(events) => events.websocket.is_some(),
            None => false,
        };
        if websocket {
            let ending = crate::ws::run(&mut stream, &response);
            eprintln!("{} websocket ended: {:?}", line, ending);
        } else {
            crate::sse::run(&mut stream, &response);
        }
        return;
    }
    let _ = stream.write_all(&response.to_bytes(head_only));
    let _ = stream.flush();
}

/// Reads one request: the head up to `MAX_HEAD_BYTES`, then exactly
/// `Content-Length` bytes of body up to the router's limit.
pub fn read_request<T: Transport>(stream: &mut T, body_limit: usize) -> Result<Request, Error> {
    let mut buffer: Vec<u8> = Vec::new();
    let mut chunk = [0u8; 4096];
    let mut scanner = pure::HeadScanner::new(pure::MAX_HEAD_BYTES);
    let end = loop {
        let n = match stream.read(&mut chunk) {
            Ok(n) => n,
            Err(_) => return Err(Error::new(408, "request timeout")),
        };
        if n == 0 {
            return Err(Error::bad_request("connection closed before the head ended"));
        }
        buffer.extend_from_slice(&chunk[..n]);
        match scanner.advance(&buffer) {
            pure::HeadScanStatus::Found(end) => break end,
            pure::HeadScanStatus::TooLarge => return Err(Error::new(431, "request head too large")),
            pure::HeadScanStatus::Pending => {}
        }
    };
    let head = http::parse_head(&buffer[..end])?;
    let length = http::body_length(&head, body_limit)?;
    http::validate_host_header(&head.headers)?;
    http::validate_content_type_header(&head.headers)?;
    let mut body: Vec<u8> = buffer[end..].to_vec();
    if body.len() > length {
        body.truncate(length);
    }
    if body.len() < length {
        let mut expects_continue = false;
        for (key, value) in head.headers.iter() {
            if key.eq_ignore_ascii_case("expect") && value.eq_ignore_ascii_case("100-continue") {
                expects_continue = true;
            }
        }
        if expects_continue {
            let _ = stream.write_all(b"HTTP/1.1 100 Continue\r\n\r\n");
        }
    }
    while body.len() < length {
        let want = length - body.len();
        let take = if want < chunk.len() { want } else { chunk.len() };
        let n = match stream.read(&mut chunk[..take]) {
            Ok(n) => n,
            Err(_) => return Err(Error::new(408, "request timeout")),
        };
        if n == 0 {
            return Err(Error::bad_request("connection closed before the body ended"));
        }
        body.extend_from_slice(&chunk[..n]);
    }
    Ok(Request { method: head.method, path: head.path, query: head.query, headers: head.headers, body, peer: None })
}
