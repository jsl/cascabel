//! Blocking, one-request HTTP. Keep excess connections in the kernel backlog
//! until a worker has returned its slot. Never queue a second job for a worker.
use super::{handle_connection, App, Transport};
use crate::router::Router;
use std::io::{self, ErrorKind, Read, Write};
use std::net::{SocketAddr, TcpListener, TcpStream};
use std::os::fd::{AsRawFd, FromRawFd, OwnedFd, RawFd};
use std::os::linux;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::mpsc::{sync_channel, Receiver, RecvTimeoutError, SyncSender};
use std::sync::{Arc, Condvar, Mutex, RwLock};
use std::time::{Duration, Instant};

const STOP_MS: u32 = 50;
const DISPATCH_POLL_MS: u32 = 10;
const EPOLLIN: u32 = 0x001;
const EPOLLOUT: u32 = 0x004;
const EPOLL_CTL_ADD: u32 = 1;
const EPOLL_CLOEXEC: u32 = 0x8_0000;
const EFD_NONBLOCK: u32 = 0x800;
const EFD_CLOEXEC: u32 = 0x8_0000;
const EINTR: i32 = 4;
const EAGAIN: i32 = 11;
const TAG_SOCKET: u64 = 1;
const TAG_STOP: u64 = 2;
const WAKE_WRITE_RETRIES: usize = 4;
type Job = (TcpStream, SocketAddr);

/// Explicit shutdown outcome returned by [`serve_http_until_report`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct HttpPoolShutdown {
    /// `true` iff all admitted work finished within `grace` and no idle or
    /// partially-read socket had to be cancelled during shutdown.
    pub drained: bool,
    /// Number of accepted sockets held by workers when shutdown began.
    pub active_at_stop: usize,
    /// Number of accepted sockets still active when `grace` expired.
    pub unfinished_at_deadline: usize,
    /// Number of idle or partially-read sockets cancelled on shutdown.
    pub cancelled_idle: usize,
    /// Wall time in milliseconds from observing `stop` until return.
    pub elapsed_ms: u64,
}

fn sys_ok(answer: isize) -> io::Result<u32> {
    if answer < 0 {
        Err(io::Error::from_raw_os_error((-answer) as i32))
    } else {
        Ok(answer as u32)
    }
}

fn encode_event(events: u32, tag: u64) -> [u8; 12] {
    let e = events.to_le_bytes();
    let d = tag.to_le_bytes();
    [
        e[0], e[1], e[2], e[3], d[0], d[1], d[2], d[3], d[4], d[5], d[6], d[7],
    ]
}

fn decode_event(buf: &[u8], index: usize) -> (u32, u64) {
    let base = match index {
        0 => 0,
        1 => 12,
        _ => return (0, 0),
    };
    if base + 12 > buf.len() {
        return (0, 0);
    }
    let events = u32::from_le_bytes([buf[base], buf[base + 1], buf[base + 2], buf[base + 3]]);
    let tag = u64::from_le_bytes([
        buf[base + 4],
        buf[base + 5],
        buf[base + 6],
        buf[base + 7],
        buf[base + 8],
        buf[base + 9],
        buf[base + 10],
        buf[base + 11],
    ]);
    (events, tag)
}

fn create_eventfd() -> io::Result<Arc<OwnedFd>> {
    let raw = sys_ok(linux::eventfd2(0, EFD_NONBLOCK | EFD_CLOEXEC))?;
    Ok(Arc::new(unsafe { OwnedFd::from_raw_fd(raw as RawFd) }))
}

fn signal_eventfd(fd: &OwnedFd) {
    let one = 1u64.to_le_bytes();
    let raw = fd.as_raw_fd() as u32;
    let mut attempt = 0usize;
    while attempt <= WAKE_WRITE_RETRIES {
        let rc = linux::write(raw, &one);
        if rc == 8 || rc == -(EAGAIN as isize) {
            return;
        }
        if rc == -(EINTR as isize) {
            attempt += 1;
            continue;
        }
        return;
    }
}

fn watch_pair(socket_fd: u32, socket_events: u32, wake_fd: u32) -> io::Result<OwnedFd> {
    let raw = sys_ok(linux::epoll_create1(EPOLL_CLOEXEC))?;
    let epfd = unsafe { OwnedFd::from_raw_fd(raw as RawFd) };
    let sock_ev = encode_event(socket_events, TAG_SOCKET);
    sys_ok(linux::epoll_ctl_add(raw, EPOLL_CTL_ADD, socket_fd, Some(&sock_ev)))?;
    let wake_ev = encode_event(EPOLLIN, TAG_STOP);
    sys_ok(linux::epoll_ctl_add(raw, EPOLL_CTL_ADD, wake_fd, Some(&wake_ev)))?;
    Ok(epfd)
}

fn wait_timeout_ms(left: Duration) -> u32 {
    let ms = left.as_millis();
    if ms == 0 {
        1
    } else if ms > (u32::MAX as u128) {
        u32::MAX
    } else {
        ms as u32
    }
}

// Returns `true` if `wake_fd` signaled, `false` if the socket became ready or timeout elapsed.
fn wait_socket_or_wake(epfd: &OwnedFd, left: Duration) -> io::Result<bool> {
    let mut events = [0u8; 24];
    let n = linux::epoll_wait(
        epfd.as_raw_fd() as u32,
        &mut events,
        2,
        wait_timeout_ms(left),
    );
    if n == -(EINTR as isize) {
        return Ok(false);
    }
    let count = (sys_ok(n)? as usize).min(2);
    let mut i = 0usize;
    while i < count {
        let (_, tag) = decode_event(&events, i);
        if tag == TAG_STOP {
            return Ok(true);
        }
        i += 1;
    }
    Ok(false)
}

struct PoolControl {
    stop_fd: Arc<OwnedFd>,
    cancel_fd: Arc<OwnedFd>,
    stopping: AtomicBool,
    cancel_writes: AtomicBool,
    active_count: AtomicUsize,
    cancelled_idle: AtomicUsize,
    done_lock: Mutex<()>,
    done_cv: Condvar,
}

impl PoolControl {
    fn new() -> io::Result<Arc<Self>> {
        Ok(Arc::new(PoolControl {
            stop_fd: create_eventfd()?,
            cancel_fd: create_eventfd()?,
            stopping: AtomicBool::new(false),
            cancel_writes: AtomicBool::new(false),
            active_count: AtomicUsize::new(0),
            cancelled_idle: AtomicUsize::new(0),
            done_lock: Mutex::new(()),
            done_cv: Condvar::new(),
        }))
    }

    fn signal_stop(&self) {
        self.stopping.store(true, Ordering::Release);
        signal_eventfd(&self.stop_fd);
    }

    fn signal_cancel_writes(&self) {
        self.cancel_writes.store(true, Ordering::Release);
        signal_eventfd(&self.cancel_fd);
    }

    fn finish_one(&self) {
        let prev = self.active_count.fetch_sub(1, Ordering::AcqRel);
        if prev == 1 || self.stopping.load(Ordering::Acquire) {
            let _guard = self.done_lock.lock().unwrap();
            self.done_cv.notify_all();
        }
    }

    fn wait_active_zero(&self, deadline: Instant) {
        let mut guard = self.done_lock.lock().unwrap();
        while self.active_count.load(Ordering::Acquire) > 0 {
            let now = Instant::now();
            if now >= deadline {
                break;
            }
            let left = deadline - now;
            guard = self.done_cv.wait_timeout(guard, left).unwrap().0;
        }
    }
}

struct ActiveGuard {
    control: Arc<PoolControl>,
}

impl Drop for ActiveGuard {
    fn drop(&mut self) {
        self.control.finish_one();
    }
}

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

// Non-blocking connection used by `serve_http_until_report`: waits on `(socket, stop_fd)`
// while reading so idle/partially-read sockets abort immediately on shutdown without waiting
// out `READ_TIMEOUT_SECONDS`, and avoids emitting a spurious `408` response after abort.
struct BoundedConnection {
    socket: TcpStream,
    control: Arc<PoolControl>,
    read_epfd: Option<OwnedFd>,
    write_epfd: Option<OwnedFd>,
    reading: Instant,
    writing: Option<Instant>,
    aborted: bool,
}

impl BoundedConnection {
    fn new(socket: TcpStream, control: Arc<PoolControl>) -> Self {
        BoundedConnection {
            socket,
            control,
            read_epfd: None,
            write_epfd: None,
            reading: Instant::now(),
            writing: None,
            aborted: false,
        }
    }

    fn record_cancelled_idle(&mut self) {
        if !self.aborted {
            self.aborted = true;
            self.control.cancelled_idle.fetch_add(1, Ordering::AcqRel);
        }
    }
}

impl Read for BoundedConnection {
    fn read(&mut self, bytes: &mut [u8]) -> io::Result<usize> {
        self.writing = None;
        if self.aborted || self.control.stopping.load(Ordering::Acquire) {
            self.record_cancelled_idle();
            return Err(io::Error::new(
                ErrorKind::ConnectionAborted,
                "HTTP server stopping",
            ));
        }
        loop {
            let left = remaining(&self.reading)?.unwrap_or(Duration::ZERO);
            match self.socket.read(bytes) {
                Ok(n) => return Ok(n),
                Err(e) if e.kind() == ErrorKind::Interrupted => continue,
                Err(e) if e.kind() == ErrorKind::WouldBlock => {
                    if self.control.stopping.load(Ordering::Acquire) {
                        self.record_cancelled_idle();
                        return Err(io::Error::new(
                            ErrorKind::ConnectionAborted,
                            "HTTP server stopping",
                        ));
                    }
                    if self.read_epfd.is_none() {
                        let ep = watch_pair(
                            self.socket.as_raw_fd() as u32,
                            EPOLLIN,
                            self.control.stop_fd.as_raw_fd() as u32,
                        )?;
                        self.read_epfd = Some(ep);
                    }
                    let woke_stop = match &self.read_epfd {
                        Some(ep) => wait_socket_or_wake(ep, left)?,
                        None => false,
                    };
                    if woke_stop || self.control.stopping.load(Ordering::Acquire) {
                        self.record_cancelled_idle();
                        return Err(io::Error::new(
                            ErrorKind::ConnectionAborted,
                            "HTTP server stopping",
                        ));
                    }
                }
                Err(e) => return Err(e),
            }
        }
    }
}

impl Write for BoundedConnection {
    fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
        // Suppress `Response::from_error(408)` synthesized by `read_request` when
        // shutdown aborted an idle or partially-read socket.
        if self.aborted {
            return Err(io::Error::new(
                ErrorKind::ConnectionAborted,
                "HTTP server stopping",
            ));
        }
        if self.control.cancel_writes.load(Ordering::Acquire) {
            return Err(io::Error::new(
                ErrorKind::ConnectionAborted,
                "HTTP shutdown deadline expired",
            ));
        }
        let start = self.writing.get_or_insert_with(Instant::now);
        loop {
            let left = remaining(start)?.unwrap_or(Duration::ZERO);
            if self.control.cancel_writes.load(Ordering::Acquire) {
                return Err(io::Error::new(
                    ErrorKind::ConnectionAborted,
                    "HTTP shutdown deadline expired",
                ));
            }
            match self.socket.write(bytes) {
                Ok(n) => return Ok(n),
                Err(e) if e.kind() == ErrorKind::Interrupted => continue,
                Err(e) if e.kind() == ErrorKind::WouldBlock => {
                    if self.write_epfd.is_none() {
                        let ep = watch_pair(
                            self.socket.as_raw_fd() as u32,
                            EPOLLOUT,
                            self.control.cancel_fd.as_raw_fd() as u32,
                        )?;
                        self.write_epfd = Some(ep);
                    }
                    let woke_cancel = match &self.write_epfd {
                        Some(ep) => wait_socket_or_wake(ep, left)?,
                        None => false,
                    };
                    if woke_cancel || self.control.cancel_writes.load(Ordering::Acquire) {
                        return Err(io::Error::new(
                            ErrorKind::ConnectionAborted,
                            "HTTP shutdown deadline expired",
                        ));
                    }
                }
                Err(e) => return Err(e),
            }
        }
    }

    fn flush(&mut self) -> io::Result<()> {
        if self.aborted {
            return Err(io::Error::new(
                ErrorKind::ConnectionAborted,
                "HTTP server stopping",
            ));
        }
        Ok(())
    }
}

impl Transport for BoundedConnection {
    fn set_read_timeout(&self, _timeout: Option<Duration>) -> io::Result<()> {
        Ok(())
    }
    fn set_write_timeout(&self, _timeout: Option<Duration>) -> io::Result<()> {
        Ok(())
    }
}

fn dispatch_bounded(
    listener: TcpListener,
    stop: &AtomicBool,
    idle: Receiver<usize>,
    jobs: &[SyncSender<Job>],
    control: &Arc<PoolControl>,
) -> io::Result<()> {
    let epfd = crate::reactor::watch_listener(&listener)?;
    let poll = Duration::from_millis(DISPATCH_POLL_MS as u64);
    while !stop.load(Ordering::Acquire) {
        let index = match idle.recv_timeout(poll) {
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
            if !crate::reactor::listener_ready(&epfd, DISPATCH_POLL_MS)? {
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
                    control.active_count.fetch_add(1, Ordering::AcqRel);
                    if jobs[index].send(job).is_err() {
                        control.finish_one();
                        return Err(io::Error::other("HTTP worker stopped"));
                    }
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

/// Serve plain HTTP with 1–64 blocking workers and bounded graceful shutdown.
///
/// On observing `stop`, admission stops immediately and the owned listener is
/// dropped so the port can be rebound without any external wake client. Workers
/// waiting on idle or partially-read sockets wake immediately via `eventfd`,
/// increment `cancelled_idle`, and close without emitting a spurious `408`.
/// Active in-flight handlers get up to `grace` to complete; if `grace` expires
/// while work is still running, writes are cancelled, unfinished workers are
/// detached to clean up autonomously once their handlers return, and the
/// returned [`HttpPoolShutdown`] reports `drained: false` with the exact count.
pub fn serve_http_until_report<S: Send + Sync + 'static>(
    listener: TcpListener,
    router: Router<S>,
    state: S,
    workers: usize,
    stop: &AtomicBool,
    grace: Duration,
) -> io::Result<HttpPoolShutdown> {
    if !(1..=64).contains(&workers) {
        return Err(io::Error::new(
            ErrorKind::InvalidInput,
            "invalid HTTP worker count",
        ));
    }
    if stop.load(Ordering::Acquire) {
        drop(listener);
        return Ok(HttpPoolShutdown {
            drained: true,
            active_at_stop: 0,
            unfinished_at_deadline: 0,
            cancelled_idle: 0,
            elapsed_ms: 0,
        });
    }
    let control = PoolControl::new()?;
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
        let worker_control = control.clone();
        let worker = std::thread::Builder::new().spawn(move || {
            while ready.send(index).is_ok() {
                let Ok((socket, peer)) = next.recv() else {
                    break;
                };
                let _active = ActiveGuard {
                    control: worker_control.clone(),
                };
                if worker_control.stopping.load(Ordering::Acquire) {
                    worker_control
                        .cancelled_idle
                        .fetch_add(1, Ordering::AcqRel);
                    drop(socket);
                    continue;
                }
                if socket.set_nonblocking(true).is_err() {
                    worker_control
                        .cancelled_idle
                        .fetch_add(1, Ordering::AcqRel);
                    drop(socket);
                    continue;
                }
                let conn = BoundedConnection::new(socket, worker_control.clone());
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
        result = dispatch_bounded(listener, stop, idle, &jobs, &control);
    }
    let stop_started = Instant::now();
    let deadline = stop_started + grace;
    drop(jobs);
    let active_at_stop = control.active_count.load(Ordering::Acquire);
    control.signal_stop();
    if result.is_err() {
        control.signal_cancel_writes();
        for handle in handles {
            if handle.join().is_err() {
                result = Err(io::Error::other("HTTP worker failed"));
            }
        }
        return result.map(|()| HttpPoolShutdown {
            drained: false,
            active_at_stop,
            unfinished_at_deadline: 0,
            cancelled_idle: control.cancelled_idle.load(Ordering::Acquire),
            elapsed_ms: stop_started.elapsed().as_millis() as u64,
        });
    }
    if grace.is_zero() {
        control.signal_cancel_writes();
    } else {
        control.wait_active_zero(deadline);
    }
    let unfinished_at_deadline = control.active_count.load(Ordering::Acquire);
    if unfinished_at_deadline > 0 {
        control.signal_cancel_writes();
    }
    let cancelled_idle = control.cancelled_idle.load(Ordering::Acquire);
    let drained = unfinished_at_deadline == 0 && cancelled_idle == 0;
    let mut join_err = false;
    if unfinished_at_deadline == 0 {
        for handle in handles {
            if handle.join().is_err() {
                join_err = true;
            }
        }
    } else {
        for handle in handles {
            if handle.is_finished() && handle.join().is_err() {
                join_err = true;
            }
        }
    }
    if join_err {
        return Err(io::Error::other("HTTP worker failed"));
    }
    let elapsed_ms = stop_started.elapsed().as_millis() as u64;
    Ok(HttpPoolShutdown {
        drained,
        active_at_stop,
        unfinished_at_deadline,
        cancelled_idle,
        elapsed_ms,
    })
}
