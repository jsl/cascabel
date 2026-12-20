use cascabel::proc::{codec, ProcError};
use cascabel::push::Channel;
use cascabel::{Cx, Error, Response, Router};
use std::io::{Read, Write};
use std::net::{TcpListener, TcpStream};
use std::sync::{
    atomic::{AtomicBool, AtomicUsize, Ordering},
    mpsc::{sync_channel, Receiver},
    Arc, Mutex,
};
use std::time::{Duration, Instant};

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

fn count_open_fds() -> usize {
    match std::fs::read_dir("/proc/self/fd") {
        Ok(entries) => entries.count(),
        Err(_) => 0,
    }
}

fn assert_rebind(port: u16) {
    let rebound = TcpListener::bind(format!("127.0.0.1:{}", port))
        .expect("port must rebind immediately after serve_http_until_report");
    drop(rebound);
}

fn slow_40(_: &Cx, _: &()) -> Result<Response, Error> {
    std::thread::sleep(Duration::from_millis(40));
    Ok(Response::new(200))
}

fn slow_250(_: &Cx, done: &Arc<AtomicBool>) -> Result<Response, Error> {
    std::thread::sleep(Duration::from_millis(250));
    done.store(true, Ordering::Release);
    Ok(Response::new(200))
}

fn entered_and_hold(_: &Cx, gate: &(Arc<AtomicUsize>, Mutex<Receiver<()>>)) -> Result<Response, Error> {
    gate.0.fetch_add(1, Ordering::AcqRel);
    let _ = gate.1.lock().unwrap().recv();
    Ok(Response::new(200))
}

fn wait_until_fds_at_most(limit: usize, max_wait: Duration) -> usize {
    let start = Instant::now();
    loop {
        let cur = count_open_fds();
        if cur <= limit || start.elapsed() >= max_wait {
            return cur;
        }
        std::thread::sleep(Duration::from_millis(10));
    }
}

fn run_bounded_matrix() {
    // 1. Pre-stopped & invalid worker count checks on additive API.
    for bad in [0usize, 65usize] {
        let sock = TcpListener::bind("127.0.0.1:0").unwrap();
        let router = Router::<()>::public().build().unwrap();
        assert!(cascabel::server::serve_http_until_report(
            sock,
            router,
            (),
            bad,
            &AtomicBool::new(false),
            Duration::from_millis(50),
        )
        .is_err());
    }
    let pre_stop_sock = TcpListener::bind("127.0.0.1:0").unwrap();
    let pre_stop_port = pre_stop_sock.local_addr().unwrap().port();
    let pre_rep = cascabel::server::serve_http_until_report(
        pre_stop_sock,
        Router::<()>::public().build().unwrap(),
        (),
        1,
        &AtomicBool::new(true),
        Duration::ZERO,
    )
    .unwrap();
    assert!(pre_rep.drained && pre_rep.active_at_stop == 0 && pre_rep.cancelled_idle == 0);
    assert_rebind(pre_stop_port);

    // Case 1: Idle socket (0 bytes sent), grace = 100ms -> exits bounded (not 10s),
    // drained == false, cancelled_idle >= 1, no spurious 408, FDs recovered, rebinds.
    {
        let fds_before = count_open_fds();
        let sock = TcpListener::bind("127.0.0.1:0").unwrap();
        let port = sock.local_addr().unwrap().port();
        let router = Router::<()>::public()
            .public_get("/health", |_, _| Ok(Response::new(200)))
            .build()
            .unwrap();
        let stop = Arc::new(AtomicBool::new(false));
        let stop_srv = stop.clone();
        let handle = std::thread::spawn(move || {
            cascabel::server::serve_http_until_report(
                sock,
                router,
                (),
                2,
                &stop_srv,
                Duration::from_millis(100),
            )
            .unwrap()
        });
        let mut client = TcpStream::connect(format!("127.0.0.1:{}", port)).unwrap();
        let _ = client.set_read_timeout(Some(Duration::from_millis(500)));
        std::thread::sleep(Duration::from_millis(50));
        let t0 = Instant::now();
        stop.store(true, Ordering::Release);
        let rep = handle.join().unwrap();
        let wall_ms = t0.elapsed().as_millis();
        assert!(wall_ms < 1000, "case 1 idle socket took {}ms", wall_ms);
        assert!(!rep.drained, "case 1 expected drained=false, got {:?}", rep);
        assert!(rep.cancelled_idle >= 1, "case 1 expected cancelled_idle>=1, got {:?}", rep);
        assert_eq!(rep.unfinished_at_deadline, 0, "case 1 unfinished={:?}", rep);
        let mut buf = [0u8; 64];
        let n = client.read(&mut buf).unwrap_or(0);
        assert_eq!(n, 0, "case 1 expected clean EOF, got {:?}", String::from_utf8_lossy(&buf[..n]));
        drop(client);
        assert_rebind(port);
        let fds_after = wait_until_fds_at_most(fds_before, Duration::from_millis(200));
        assert!(fds_after <= fds_before, "case 1 FD leak: {} > {}", fds_after, fds_before);
    }

    // Case 2: Partially-read socket (incomplete head), grace = 100ms -> exits bounded (not 10s),
    // drained == false, cancelled_idle >= 1, no spurious 408, FDs recovered, rebinds.
    {
        let fds_before = count_open_fds();
        let sock = TcpListener::bind("127.0.0.1:0").unwrap();
        let port = sock.local_addr().unwrap().port();
        let router = Router::<()>::public()
            .public_get("/health", |_, _| Ok(Response::new(200)))
            .build()
            .unwrap();
        let stop = Arc::new(AtomicBool::new(false));
        let stop_srv = stop.clone();
        let handle = std::thread::spawn(move || {
            cascabel::server::serve_http_until_report(
                sock,
                router,
                (),
                2,
                &stop_srv,
                Duration::from_millis(100),
            )
            .unwrap()
        });
        let mut client = TcpStream::connect(format!("127.0.0.1:{}", port)).unwrap();
        let _ = client.set_read_timeout(Some(Duration::from_millis(500)));
        client.write_all(b"GET /health HTTP/1.1\r\nHost: x\r\n").unwrap();
        std::thread::sleep(Duration::from_millis(50));
        let t0 = Instant::now();
        stop.store(true, Ordering::Release);
        let rep = handle.join().unwrap();
        let wall_ms = t0.elapsed().as_millis();
        assert!(wall_ms < 1000, "case 2 partial socket took {}ms", wall_ms);
        assert!(!rep.drained, "case 2 expected drained=false, got {:?}", rep);
        assert!(rep.cancelled_idle >= 1, "case 2 expected cancelled_idle>=1, got {:?}", rep);
        assert_eq!(rep.unfinished_at_deadline, 0, "case 2 unfinished={:?}", rep);
        let mut buf = [0u8; 64];
        let n = client.read(&mut buf).unwrap_or(0);
        assert_eq!(n, 0, "case 2 expected clean EOF, got {:?}", String::from_utf8_lossy(&buf[..n]));
        drop(client);
        assert_rebind(port);
        let fds_after = wait_until_fds_at_most(fds_before, Duration::from_millis(200));
        assert!(fds_after <= fds_before, "case 2 FD leak: {} > {}", fds_after, fds_before);
    }

    // Case 3: Active in-flight request completing within grace (40ms < 300ms) -> 200 OK,
    // drained == true, unfinished_at_deadline == 0, FDs recovered, rebinds.
    {
        let fds_before = count_open_fds();
        let sock = TcpListener::bind("127.0.0.1:0").unwrap();
        let port = sock.local_addr().unwrap().port();
        let router = Router::<()>::public()
            .public_get("/slow", slow_40)
            .build()
            .unwrap();
        let stop = Arc::new(AtomicBool::new(false));
        let stop_srv = stop.clone();
        let handle = std::thread::spawn(move || {
            cascabel::server::serve_http_until_report(
                sock,
                router,
                (),
                2,
                &stop_srv,
                Duration::from_millis(300),
            )
            .unwrap()
        });
        let mut client = TcpStream::connect(format!("127.0.0.1:{}", port)).unwrap();
        client.write_all(b"GET /slow HTTP/1.1\r\nHost: localhost\r\n\r\n").unwrap();
        std::thread::sleep(Duration::from_millis(15));
        stop.store(true, Ordering::Release);
        let rep = handle.join().unwrap();
        assert!(rep.drained, "case 3 expected drained=true, got {:?}", rep);
        assert_eq!(rep.unfinished_at_deadline, 0, "case 3 {:?}", rep);
        assert_eq!(rep.cancelled_idle, 0, "case 3 {:?}", rep);
        let mut buf = [0u8; 256];
        let n = client.read(&mut buf).unwrap();
        let resp = String::from_utf8_lossy(&buf[..n]);
        assert!(resp.starts_with("HTTP/1.1 200 "), "case 3 expected 200, got {}", resp);
        drop(client);
        assert_rebind(port);
        let fds_after = wait_until_fds_at_most(fds_before, Duration::from_millis(200));
        assert!(fds_after <= fds_before, "case 3 FD leak: {} > {}", fds_after, fds_before);
    }

    // Case 4: Saturated pool (2/2 workers busy + queued backlog); stop signaled ->
    // admitted requests finish 200 OK within grace, listener dropped promptly, clean recovery.
    {
        let fds_before = count_open_fds();
        let sock = TcpListener::bind("127.0.0.1:0").unwrap();
        let port = sock.local_addr().unwrap().port();
        let router = Router::public()
            .public_get("/hold", entered_and_hold)
            .build()
            .unwrap();
        let (tx, rx) = sync_channel(2);
        let entered = Arc::new(AtomicUsize::new(0));
        let stop = Arc::new(AtomicBool::new(false));
        let stop_srv = stop.clone();
        let state = (entered.clone(), Mutex::new(rx));
        let handle = std::thread::spawn(move || {
            cascabel::server::serve_http_until_report(
                sock,
                router,
                state,
                2,
                &stop_srv,
                Duration::from_millis(400),
            )
            .unwrap()
        });
        let mut held = Vec::new();
        for _ in 0..2 {
            let mut c = TcpStream::connect(format!("127.0.0.1:{}", port)).unwrap();
            c.write_all(b"GET /hold HTTP/1.1\r\nHost: localhost\r\n\r\n").unwrap();
            held.push(c);
        }
        let wait_start = Instant::now();
        while entered.load(Ordering::Acquire) < 2 && wait_start.elapsed() < Duration::from_secs(2) {
            std::thread::sleep(Duration::from_millis(5));
        }
        assert_eq!(entered.load(Ordering::Acquire), 2, "case 4 workers never saturated");
        let mut backlog = Vec::new();
        for _ in 0..4 {
            let mut q = TcpStream::connect(format!("127.0.0.1:{}", port)).unwrap();
            let _ = q.set_read_timeout(Some(Duration::from_millis(500)));
            let _ = q.write_all(b"GET /hold HTTP/1.1\r\nHost: localhost\r\n\r\n");
            backlog.push(q);
        }
        stop.store(true, Ordering::Release);
        std::thread::sleep(Duration::from_millis(25));
        tx.send(()).unwrap();
        tx.send(()).unwrap();
        let rep = handle.join().unwrap();
        assert!(rep.drained, "case 4 expected drained=true, got {:?}", rep);
        assert_eq!(rep.active_at_stop, 2, "case 4 {:?}", rep);
        assert_eq!(rep.unfinished_at_deadline, 0, "case 4 {:?}", rep);
        for mut c in held {
            let mut buf = [0u8; 256];
            let n = c.read(&mut buf).unwrap();
            assert!(String::from_utf8_lossy(&buf[..n]).starts_with("HTTP/1.1 200 "));
        }
        for mut q in backlog {
            let mut buf = [0u8; 64];
            let n = q.read(&mut buf).unwrap_or(0);
            assert_eq!(n, 0, "case 4 queued backlog connection must not get a reply");
        }
        assert_rebind(port);
        let fds_after = wait_until_fds_at_most(fds_before, Duration::from_millis(200));
        assert!(fds_after <= fds_before, "case 4 FD leak: {} > {}", fds_after, fds_before);
    }

    // Case 5: Exhausted grace (active handler 250ms > grace 60ms) -> returns promptly near 60ms
    // with drained == false, unfinished_at_deadline >= 1, immediate rebind, autonomous cleanup.
    {
        let fds_before = count_open_fds();
        let sock = TcpListener::bind("127.0.0.1:0").unwrap();
        let port = sock.local_addr().unwrap().port();
        let router = Router::public()
            .public_get("/slow", slow_250)
            .build()
            .unwrap();
        let done = Arc::new(AtomicBool::new(false));
        let done_srv = done.clone();
        let stop = Arc::new(AtomicBool::new(false));
        let stop_srv = stop.clone();
        let handle = std::thread::spawn(move || {
            cascabel::server::serve_http_until_report(
                sock,
                router,
                done_srv,
                2,
                &stop_srv,
                Duration::from_millis(60),
            )
            .unwrap()
        });
        let mut client = TcpStream::connect(format!("127.0.0.1:{}", port)).unwrap();
        client.write_all(b"GET /slow HTTP/1.1\r\nHost: localhost\r\n\r\n").unwrap();
        std::thread::sleep(Duration::from_millis(20));
        let t0 = Instant::now();
        stop.store(true, Ordering::Release);
        let rep = handle.join().unwrap();
        let wall_ms = t0.elapsed().as_millis();
        assert!(wall_ms < 200, "case 5 blocked past grace: {}ms", wall_ms);
        assert!(!rep.drained, "case 5 expected drained=false, got {:?}", rep);
        assert!(rep.unfinished_at_deadline >= 1, "case 5 expected unfinished>=1, got {:?}", rep);
        assert_rebind(port);
        drop(client);
        let wait_done = Instant::now();
        while !done.load(Ordering::Acquire) && wait_done.elapsed() < Duration::from_secs(2) {
            std::thread::sleep(Duration::from_millis(10));
        }
        assert!(done.load(Ordering::Acquire), "case 5 detached handler did not finish");
        let fds_after = wait_until_fds_at_most(fds_before, Duration::from_millis(300));
        assert!(fds_after <= fds_before, "case 5 FD leak: {} > {}", fds_after, fds_before);
    }

    // Case 6a: Zero grace with NO connections -> prompt exit, drained == true, immediate rebind.
    {
        let fds_before = count_open_fds();
        let sock = TcpListener::bind("127.0.0.1:0").unwrap();
        let port = sock.local_addr().unwrap().port();
        let router = Router::<()>::public()
            .public_get("/health", |_, _| Ok(Response::new(200)))
            .build()
            .unwrap();
        let stop = Arc::new(AtomicBool::new(false));
        let stop_srv = stop.clone();
        let handle = std::thread::spawn(move || {
            cascabel::server::serve_http_until_report(
                sock,
                router,
                (),
                2,
                &stop_srv,
                Duration::ZERO,
            )
            .unwrap()
        });
        std::thread::sleep(Duration::from_millis(30));
        let t0 = Instant::now();
        stop.store(true, Ordering::Release);
        let rep = handle.join().unwrap();
        let wall_ms = t0.elapsed().as_millis();
        assert!(wall_ms < 200, "case 6a quiet zero-grace took {}ms", wall_ms);
        assert!(rep.drained, "case 6a expected drained=true, got {:?}", rep);
        assert_eq!(rep.unfinished_at_deadline, 0);
        assert_eq!(rep.cancelled_idle, 0);
        assert_rebind(port);
        let fds_after = wait_until_fds_at_most(fds_before, Duration::from_millis(200));
        assert!(fds_after <= fds_before, "case 6a FD leak: {} > {}", fds_after, fds_before);
    }

    // Case 6b: Zero grace WITH idle socket -> prompt exit, drained == false, immediate rebind,
    // autonomous FD recovery without external wake client.
    {
        let fds_before = count_open_fds();
        let sock = TcpListener::bind("127.0.0.1:0").unwrap();
        let port = sock.local_addr().unwrap().port();
        let router = Router::<()>::public()
            .public_get("/health", |_, _| Ok(Response::new(200)))
            .build()
            .unwrap();
        let stop = Arc::new(AtomicBool::new(false));
        let stop_srv = stop.clone();
        let handle = std::thread::spawn(move || {
            cascabel::server::serve_http_until_report(
                sock,
                router,
                (),
                2,
                &stop_srv,
                Duration::ZERO,
            )
            .unwrap()
        });
        let mut client = TcpStream::connect(format!("127.0.0.1:{}", port)).unwrap();
        let _ = client.set_read_timeout(Some(Duration::from_millis(500)));
        std::thread::sleep(Duration::from_millis(50));
        let t0 = Instant::now();
        stop.store(true, Ordering::Release);
        let rep = handle.join().unwrap();
        let wall_ms = t0.elapsed().as_millis();
        assert!(wall_ms < 200, "case 6b idle zero-grace took {}ms", wall_ms);
        assert!(!rep.drained, "case 6b expected drained=false, got {:?}", rep);
        assert!(
            rep.unfinished_at_deadline >= 1 || rep.cancelled_idle >= 1,
            "case 6b expected unfinished or cancelled_idle >= 1, got {:?}",
            rep
        );
        let mut buf = [0u8; 64];
        let n = client.read(&mut buf).unwrap_or(0);
        assert_eq!(n, 0, "case 6b expected clean EOF, got {:?}", String::from_utf8_lossy(&buf[..n]));
        drop(client);
        assert_rebind(port);
        let fds_after = wait_until_fds_at_most(fds_before, Duration::from_millis(300));
        assert!(fds_after <= fds_before, "case 6b FD leak: {} > {}", fds_after, fds_before);
    }
}

pub fn run() {
    run_bounded_matrix();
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
