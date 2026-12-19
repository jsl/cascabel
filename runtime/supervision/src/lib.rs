//! Process boundary for the supervised launch protocol.
use std::fs::File;
use std::io::{self, Read, Write};
use std::net::TcpListener;
use std::os::fd::FromRawFd;
use std::sync::{Arc, atomic::{AtomicBool, Ordering}};

fn descriptor(name: &str) -> io::Result<i32> {
    let value = std::env::var(name).ok().and_then(|s| s.parse::<i32>().ok());
    match value {
        Some(n) if n >= 3 => Ok(n),
        _ => Err(io::Error::other("missing inherited descriptor")),
    }
}

/// Call once at startup under supervise.py. The launcher must pass two distinct,
/// owned descriptors for the listener and the bidirectional control socket.
/// Open application state in init. Serve must stop admission when stop becomes true.
pub unsafe fn run<S, I, F>(stop: Arc<AtomicBool>, init: I, serve: F) -> io::Result<()>
where I: FnOnce() -> io::Result<S>,
      F: FnOnce(TcpListener, S, Arc<AtomicBool>) -> io::Result<()>,
{
    let fd = descriptor("CASCABEL_LISTENER")?;
    let ctl = descriptor("CASCABEL_CONTROL")?;
    if fd == ctl { return Err(io::Error::other("duplicate inherited descriptors")); }
    let listener = unsafe { TcpListener::from_raw_fd(fd) };
    let mut control = unsafe { File::from_raw_fd(ctl) };
    let state = init()?;
    let mut reader = control.try_clone()?;
    let flag = stop.clone();
    std::thread::Builder::new().spawn(move || {
        let _ = reader.read(&mut [0u8; 1]);
        flag.store(true, Ordering::SeqCst);
    })?;
    control.write_all(b"R")?;
    serve(listener, state, stop)
}
