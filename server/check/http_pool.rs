use cascabel::proc::{codec, ProcError};
use cascabel::push::Channel;
use cascabel::{Cx, Error, Response, Router};
use std::io::{Read, Write};
use std::net::{TcpListener, TcpStream};
use std::sync::{
    atomic::{AtomicBool, Ordering},
    mpsc::{sync_channel, Receiver},
    Arc, Mutex,
};

fn hold(_: &Cx, release: &Mutex<Receiver<()>>) -> Result<Response, Error> {
    println!("entered");
    release.lock().unwrap().recv().unwrap();
    Ok(Response::new(204))
}

fn allow_stream(_: &Cx, _: &()) -> Result<(), ProcError> {
    Ok(())
}

fn check_boundary_workers(count: usize, check_stream_501: bool) {
    let ch = Channel::new("pool_ch", codec::int("n", 0, 10));
    let ch_key = String::from_utf8_lossy(&ch.sig().key()).to_string();
    let socket = TcpListener::bind("127.0.0.1:0").unwrap();
    let port = socket.local_addr().unwrap().port();
    let router = Router::<()>::public()
        .public_get("/ok", |_, _| Ok(Response::new(204)))
        .public_channel(&ch, allow_stream)
        .build()
        .expect("boundary router");
    let stop = Arc::new(AtomicBool::new(false));
    let stop_srv = stop.clone();
    let handle = std::thread::spawn(move || {
        cascabel::server::serve_http_until(socket, router, (), count, &stop_srv).unwrap();
    });

    // Verify plain HTTP succeeds at exact worker boundary (1 and 64).
    let mut conn = TcpStream::connect(format!("127.0.0.1:{}", port)).unwrap();
    conn.write_all(b"GET /ok HTTP/1.1\r\nHost: localhost\r\n\r\n").unwrap();
    let mut buf = [0u8; 256];
    let n = conn.read(&mut buf).unwrap();
    let resp = String::from_utf8_lossy(&buf[..n]);
    assert!(resp.starts_with("HTTP/1.1 204 "), "boundary {} expected 204, got {}", count, resp);

    // Verify SSE streaming route returns 501 HTTP-only on serve_http_until.
    if check_stream_501 {
        let mut sconn = TcpStream::connect(format!("127.0.0.1:{}", port)).unwrap();
        let req = format!("GET /_cascabel/events?ch={} HTTP/1.1\r\nHost: localhost\r\n\r\n", ch_key);
        sconn.write_all(req.as_bytes()).unwrap();
        let mut sbuf = [0u8; 256];
        let sn = sconn.read(&mut sbuf).unwrap();
        let sresp = String::from_utf8_lossy(&sbuf[..sn]);
        assert!(sresp.starts_with("HTTP/1.1 501 "), "stream expected 501, got {}", sresp);
    }

    stop.store(true, Ordering::Release);
    handle.join().unwrap();
}

pub fn run() {
    for count in [0, 65] {
        let socket = TcpListener::bind("127.0.0.1:0").unwrap();
        let router = Router::<()>::public().build().expect("empty router");
        assert!(cascabel::server::serve_http_until(
            socket,
            router,
            (),
            count,
            &AtomicBool::new(false)
        )
        .is_err());
    }
    // Pre-stopped flag returns Ok(()) immediately even at boundary counts.
    let pre_stop = AtomicBool::new(true);
    let socket = TcpListener::bind("127.0.0.1:0").unwrap();
    assert!(cascabel::server::serve_http_until(
        socket,
        Router::<()>::public().build().expect("prestop router"),
        (),
        1,
        &pre_stop
    )
    .is_ok());

    // Exact valid boundaries: 1 (with stream 501 check) and 64.
    check_boundary_workers(1, true);
    check_boundary_workers(64, false);

    let socket = TcpListener::bind("127.0.0.1:0").unwrap();
    let router = Router::public()
        .body_limit(8)
        .public_get("/hold", hold)
        .public_get("/ok", |_, _| Ok(Response::new(204)))
        .build()
        .expect("pool router");
    let (release, wait) = sync_channel(2);
    let stop = Arc::new(AtomicBool::new(false));
    let signal = stop.clone();
    std::thread::spawn(move || loop {
        let mut input = String::new();
        if std::io::stdin().read_line(&mut input).unwrap() == 0 {
            break;
        }
        match input.trim() {
            "stop" => signal.store(true, Ordering::Release),
            "go" => release.send(()).unwrap(),
            _ => panic!("invalid control"),
        }
    });
    println!("{}", socket.local_addr().unwrap().port());
    cascabel::server::serve_http_until(socket, router, Mutex::new(wait), 2, &stop).unwrap();
    println!("drained");
}
