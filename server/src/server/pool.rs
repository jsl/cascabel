//! Blocking, one-request HTTP. Keep excess connections in the kernel backlog
//! until a worker has returned its slot. Never queue a second job for a worker.
use super::{handle_connection, App, Transport};
use crate::router::Router;
use std::io::{self, ErrorKind, Read, Write};
use std::net::{SocketAddr, TcpListener, TcpStream};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{sync_channel, Receiver, RecvTimeoutError, SyncSender};
use std::sync::{Arc, RwLock};
use std::time::{Duration, Instant};

const STOP_MS: u32 = 50;
type Job = (TcpStream, SocketAddr);

// Partial progress must not continually reset the socket budget. Give
// response writes their own window, independent of handler execution.
struct Connection {
    socket: TcpStream,
    reading: Instant,
    writing: Option<Instant>,
}

fn remaining(start: &Instant) -> io::Result<Option<Duration>> {
    let left = Duration::from_secs(super::READ_TIMEOUT_SECONDS).saturating_sub(start.elapsed());
    if left.is_zero() {
        return Err(io::Error::new(ErrorKind::TimedOut, "HTTP socket deadline"));
    }
    Ok(Some(left))
}

impl Read for Connection {
    fn read(&mut self, bytes: &mut [u8]) -> io::Result<usize> {
        self.writing = None;
        self.socket.set_read_timeout(remaining(&self.reading)?)?;
        self.socket.read(bytes)
    }
}
impl Write for Connection {
    fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
        // A 100 Continue belongs to the request phase. Reading resumes
        // afterwards and the final response gets a new budget.
        let start = self.writing.get_or_insert_with(Instant::now);
        self.socket.set_write_timeout(remaining(start)?)?;
        self.socket.write(bytes)
    }
    fn flush(&mut self) -> io::Result<()> {
        self.socket.flush()
    }
}
impl Transport for Connection {
    fn set_read_timeout(&self, timeout: Option<Duration>) -> io::Result<()> {
        self.socket.set_read_timeout(timeout)
    }
    fn set_write_timeout(&self, timeout: Option<Duration>) -> io::Result<()> {
        self.socket.set_write_timeout(timeout)
    }
}

fn dispatch(
    listener: TcpListener,
    stop: &AtomicBool,
    idle: Receiver<usize>,
    jobs: &[SyncSender<Job>],
) -> io::Result<()> {
    let epfd = crate::reactor::watch_listener(&listener)?;
    while !stop.load(Ordering::Acquire) {
        let index = match idle.recv_timeout(Duration::from_millis(STOP_MS as u64)) {
            Ok(index) => index,
            Err(RecvTimeoutError::Timeout) => continue,
            Err(RecvTimeoutError::Disconnected) => {
                return Err(io::Error::other("HTTP workers stopped"))
            }
        };
        loop {
            if stop.load(Ordering::Acquire) {
                return Ok(());
            }
            if !crate::reactor::listener_ready(&epfd, STOP_MS)? {
                continue;
            }
            if stop.load(Ordering::Acquire) {
                return Ok(());
            }
            match listener.accept() {
                Ok(job) => {
                    if stop.load(Ordering::Acquire) {
                        return Ok(());
                    }
                    jobs[index]
                        .send(job)
                        .map_err(|_| io::Error::other("HTTP worker stopped"))?;
                    break;
                }
                Err(e)
                    if matches!(
                        e.kind(),
                        ErrorKind::WouldBlock
                            | ErrorKind::Interrupted
                            | ErrorKind::ConnectionAborted
                    ) =>
                {
                    continue
                }
                Err(e) => return Err(e),
            }
        }
    }
    Ok(())
}

/// Serve plain HTTP with 1–64 blocking workers. Stop admission on observing
/// the flag, drop the listener, then join all admitted work. Applications
/// must bound their handlers. Streaming and duplex responses receive 501.
pub fn serve_http_until<S: Send + Sync + 'static>(
    listener: TcpListener,
    router: Router<S>,
    state: S,
    workers: usize,
    stop: &AtomicBool,
) -> io::Result<()> {
    if !(1..=64).contains(&workers) {
        return Err(io::Error::new(
            ErrorKind::InvalidInput,
            "invalid HTTP worker count",
        ));
    }
    if stop.load(Ordering::Acquire) {
        return Ok(());
    }
    let app = Arc::new(App {
        router,
        state: RwLock::new(state),
    });
    let (available, idle) = sync_channel(workers);
    let mut handles = Vec::new();
    let mut jobs = Vec::new();
    let mut result = Ok(());
    for index in 0..workers {
        let (submit, next) = sync_channel::<Job>(1);
        let ready = available.clone();
        let app = app.clone();
        let worker = std::thread::Builder::new().spawn(move || {
            while ready.send(index).is_ok() {
                let Ok((socket, peer)) = next.recv() else {
                    break;
                };
                let conn = Connection {
                    socket,
                    reading: Instant::now(),
                    writing: None,
                };
                handle_connection(conn, &app, Some(peer.ip()), false);
            }
        });
        match worker {
            Ok(handle) => {
                jobs.push(submit);
                handles.push(handle);
            }
            Err(e) => {
                result = Err(e);
                break;
            }
        }
    }
    drop(available);
    if result.is_ok() {
        result = dispatch(listener, stop, idle, &jobs);
    }
    drop(jobs);
    for handle in handles {
        if handle.join().is_err() {
            result = Err(io::Error::other("HTTP worker failed"));
        }
    }
    result
}
