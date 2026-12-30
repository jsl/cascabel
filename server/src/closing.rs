//! Closing in stages (RFC 9112 section 9.6). A socket that is closed while the client still sends
//! is reset by the kernel, and the reset can destroy a reply that the client has not read yet. So
//! after the last byte of a reply the server shuts down its write side, reads on and discards
//! what arrives, and closes when the client closes or a limit below ends it. The epoll reactor,
//! `serve_with` and the HTTP pools share the limits and the reading step of this module.

use std::io::{ErrorKind, Read};
use std::net::TcpStream;
use std::time::{Duration, Instant};

/// The longest a connection is read on in all. `server.rs`, `server/pool.rs` and `reactor.rs`
/// give a client at least as long to send its request (`READ_TIMEOUT_SECONDS`,
/// `READ_TIMEOUT_SECS`), so a client cannot hold a connection longer after its reply than
/// before it. There is no limit of bytes: clients that sent as fast as they could after a refusal
/// cost the server about as much processor time as the same clients with accepted uploads.
const READ_ON_SECS: u64 = 10;

/// The longest wait for a client that sends nothing. TCP sends a lost segment again after about
/// 0.2, 0.6 and 1.4 s: a client in the middle of an upload was silent for 1.5 s when the
/// network lost everything for 0.7 to 1.2 s.
const READ_ON_QUIET_MS: u64 = 2000;

/// Both limits once the server was told to stop. Short, so that clients that have their reply and
/// keep the connection open do not delay the stop. The reactor gives all its connections the
/// same second (`WS_CLOSE_TIMEOUT_MS`).
const STOP_MS: u64 = 1000;
const STOP_QUIET_MS: u64 = 100;

pub(crate) enum Step {
    /// Bytes arrived and were discarded.
    Read,
    /// Nothing to read at the moment.
    Blocked,
    /// The client closed, or the socket failed.
    Closed,
}

/// The limits of one connection that is read on.
pub(crate) struct ReadOn {
    end: Instant,
    quiet: Duration,
    quiet_end: Instant,
}

impl ReadOn {
    pub(crate) fn new(now: Instant) -> ReadOn {
        let quiet = Duration::from_millis(READ_ON_QUIET_MS);
        ReadOn { end: now + Duration::from_secs(READ_ON_SECS), quiet, quiet_end: now + quiet }
    }

    /// The server was told to stop. A second call changes nothing.
    pub(crate) fn stop(&mut self, now: Instant) {
        self.quiet = Duration::from_millis(STOP_QUIET_MS);
        self.quiet_end = self.quiet_end.min(now + self.quiet);
        self.end = self.end.min(now + Duration::from_millis(STOP_MS));
    }

    /// How long to wait for input, `None` when a limit is reached.
    pub(crate) fn left(&self, now: Instant) -> Option<Duration> {
        let end = self.end.min(self.quiet_end);
        if now >= end {
            None
        } else {
            Some(end.duration_since(now))
        }
    }

    /// Reads once and discards. The read may wait, on a blocking socket.
    pub(crate) fn step(&mut self, mut socket: &TcpStream) -> Step {
        let mut discard = [0u8; 4096];
        match socket.read(&mut discard) {
            Ok(0) => Step::Closed,
            Ok(_) => {
                self.quiet_end = Instant::now() + self.quiet;
                Step::Read
            }
            Err(e) if e.kind() == ErrorKind::Interrupted => Step::Read,
            Err(e) if e.kind() == ErrorKind::WouldBlock || e.kind() == ErrorKind::TimedOut => Step::Blocked,
            Err(_) => Step::Closed,
        }
    }
}

/// Reads on from a blocking socket whose write side is shut down.
pub(crate) fn read_on(socket: &TcpStream) {
    let mut limits = ReadOn::new(Instant::now());
    loop {
        let left = match limits.left(Instant::now()) {
            Some(left) => left,
            None => return,
        };
        if socket.set_read_timeout(Some(left)).is_err() {
            return;
        }
        if let Step::Closed = limits.step(socket) {
            return;
        }
    }
}
