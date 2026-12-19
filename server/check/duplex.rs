//! Two synthetic principals for the loopback comparison. Never credentials.
use cascabel::duplex::{Notify, NotifyError, RejectedMessage, Workers};
use cascabel::duplex::{Refusal, Reply, Session};
use cascabel::{Cx, Error, Response, Router};
use cascabel_json::{encode, Json};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{
    mpsc::{sync_channel, Receiver, SyncSender},
    Arc, Mutex,
};
use std::time::Duration;

struct Fixture {
    workers: Workers,
    targets: Mutex<Vec<Notify>>,
    tx: SyncSender<()>,
    rx: Mutex<Receiver<()>>,
    waiting: AtomicUsize,
    hub: Arc<cascabel::Hub>,
}

#[derive(Default)]
struct Counts {
    fixture: Option<Fixture>,
    admitted: AtomicUsize,
    dispatched: AtomicUsize,
    mutated: AtomicUsize,
    live: AtomicUsize,
}

struct Evidence {
    id: u8,
    counts: Arc<Counts>,
}

impl Drop for Evidence {
    fn drop(&mut self) {
        self.counts.live.fetch_sub(1, Ordering::SeqCst);
    }
}

enum Command {
    Who,
    Wait,
    Change,
    Done,
    Big,
    Oversize,
}

fn first(value: Json) -> Result<u8, Refusal> {
    match value {
        Json::Str(s) if s == b"wait" => Ok(3),
        Json::Str(s) if s == b"silent" => Err(Refusal::Close(4403)),
        Json::Str(s) if s == b"invalid" => Err(Refusal::Close(1005)),
        Json::Bool(true) => Ok(1),
        Json::Str(s) if s == b"second" => Ok(2),
        Json::Null => Err(Refusal::Public {
            code: 4100,
            json: b"false".to_vec(),
        }),
        Json::Array(_) => Err(Refusal::Public {
            code: 999,
            json: b"false".to_vec(),
        }),
        Json::Object(_) => Err(Refusal::Public {
            code: 4100,
            json: b"{".to_vec(),
        }),
        Json::Str(_) => Err(Refusal::Public {
            code: 4100,
            json: vec![32; 4097],
        }),
        _ => Ok(0),
    }
}

fn command(value: Json) -> Result<Command, Refusal> {
    match encode(&value).as_slice() {
        b"\"wait\"" => Ok(Command::Wait),
        b"\"who\"" => Ok(Command::Who),
        b"\"change\"" => Ok(Command::Change),
        b"\"big\"" => Ok(Command::Big),
        b"\"oversize\"" => Ok(Command::Oversize),
        b"{\"n\":2}" => Ok(Command::Done),
        _ => Err(Refusal::Policy),
    }
}

fn wait(state: &Counts) -> Result<(), Refusal> {
    let f = state.fixture.as_ref().ok_or(Refusal::Policy)?;
    f.waiting.fetch_add(1, Ordering::SeqCst);
    let result = f.rx.lock().unwrap().recv_timeout(Duration::from_secs(5));
    f.waiting.fetch_sub(1, Ordering::SeqCst);
    result.map_err(|_| Refusal::Policy)
}

fn open(cx: &Cx, state: &Arc<Counts>) -> Result<Session, Error> {
    let counts = state.clone();
    fn reject(principal: &mut Evidence, reason: RejectedMessage) -> Result<Reply, Refusal> {
        let kind = match reason {
            RejectedMessage::InvalidJson => 1,
            RejectedMessage::Binary => 2,
        };
        Ok(Reply::Send(
            format!("[{},{}]", principal.id, kind).into_bytes(),
        ))
    }
    let session = Session::with_rejections(
        first,
        move |id, target| {
            if id == 3 {
                wait(&counts)?;
            }
            if id == 0 {
                return Err(Refusal::Policy);
            }
            if let Some(f) = &counts.fixture {
                f.targets.lock().unwrap().push(target);
            }
            counts.admitted.fetch_add(1, Ordering::SeqCst);
            counts.live.fetch_add(1, Ordering::SeqCst);
            Ok((Evidence { id, counts }, b"true".to_vec()))
        },
        command,
        |principal, command| {
            principal.counts.dispatched.fetch_add(1, Ordering::SeqCst);
            match command {
                Command::Wait => {
                    wait(&principal.counts)?;
                    Ok(Reply::Send(b"true".to_vec()))
                }
                Command::Who => Ok(Reply::Send(principal.id.to_string().into_bytes())),
                Command::Change if principal.id == 1 => {
                    principal.counts.mutated.fetch_add(1, Ordering::SeqCst);
                    Ok(Reply::Send(b"true".to_vec()))
                }
                Command::Change => Err(Refusal::Policy),
                Command::Done => Ok(Reply::Finish(b"{\"n\":2}".to_vec())),
                Command::Big => Ok(Reply::Send(
                    format!("\"{}\"", "x".repeat(32766)).into_bytes(),
                )),
                Command::Oversize => Ok(Reply::Send(
                    format!("\"{}\"", "x".repeat(32767)).into_bytes(),
                )),
            }
        },
        |principal, bytes| {
            if bytes == b"stop" {
                return Err(Refusal::Close(4403));
            }
            let n = bytes.first().ok_or(Refusal::Policy)?;
            Ok(Reply::Send(
                format!("[{},{}]", principal.id, n).into_bytes(),
            ))
        },
        if cx.param("room") == Some("recover") {
            Some(reject)
        } else {
            None
        },
    );
    let session = match cx.param("room") {
        Some("blocked") => {
            let state = state.clone();
            session.before_first(move || wait(&state))
        }
        Some("limited") => session.before_first(|| Ok(())).before_first(|| {
            Err(Refusal::Public {
                code: 4429,
                json: b"false".to_vec(),
            })
        }),
        _ => session,
    };
    Ok(match &state.fixture {
        Some(f) => session.on_workers(&f.workers),
        None => session,
    })
}

fn stats(_cx: &Cx, state: &Arc<Counts>) -> Result<Response, Error> {
    let read = |v: &AtomicUsize| v.load(Ordering::SeqCst);
    Response::json_text(
        200,
        &format!(
            "[{},{},{},{}]",
            read(&state.admitted),
            read(&state.dispatched),
            read(&state.mutated),
            read(&state.live)
        ),
        None,
    )
}

fn status(_cx: &Cx, state: &Arc<Counts>) -> Result<Response, Error> {
    let f = state.fixture.as_ref().unwrap();
    Response::json_text(
        200,
        &format!(
            "[{},{},{}]",
            f.workers.in_flight(),
            f.waiting.load(Ordering::SeqCst),
            f.hub.stats().subscribers
        ),
        None,
    )
}
fn signal(cx: &Cx, state: &Arc<Counts>) -> Result<Response, Error> {
    let f = state.fixture.as_ref().unwrap();
    let index = cx.param("target").unwrap().parse::<usize>().unwrap();
    let targets = f.targets.lock().unwrap();
    let Some(target) = targets.get(index) else {
        return Ok(Response::new(404));
    };
    let bytes = match cx.param("value").unwrap() {
        "stop" => b"stop".to_vec(),
        "oversize" => vec![1; 4097],
        "max" => vec![2; 4096],
        v => vec![v.parse::<u8>().unwrap()],
    };
    let answer = match target.send(&bytes) {
        Ok(()) => "1",
        Err(NotifyError::Closed) => "2",
        Err(NotifyError::TooLarge) => "3",
        Err(NotifyError::Full) => "4",
    };
    Response::json_text(200, answer, None)
}
fn release(_cx: &Cx, state: &Arc<Counts>) -> Result<Response, Error> {
    let f = state.fixture.as_ref().unwrap();
    f.tx.try_send(()).unwrap();
    Ok(Response::new(204))
}
pub fn run(workers: bool) {
    let mut cfg = cascabel::default_push_config();
    cfg.max_subscribers = if workers { 5 } else { 2 };
    cfg.max_event_bytes = 32768;
    cfg.write_timeout_ms = 1500;
    let router = Router::public()
        .push_config(cfg)
        .duplex("/example", open)
        .duplex("/example/{room}/", open)
        .public_get("/stats", stats);
    let router = if workers {
        router
            .public_get("/signal/{target}/{value}", signal)
            .public_get("/worker", status)
            .public_get("/release", release)
    } else {
        router
    };
    let router = router.build().expect("router");
    let listener = std::net::TcpListener::bind("127.0.0.1:0").expect("listen");
    eprintln!("port={}", listener.local_addr().expect("port").port());
    let stop = Arc::new(AtomicBool::new(false));
    let signal = stop.clone();
    std::thread::spawn(move || {
        let mut input = String::new();
        let _ = std::io::stdin().read_line(&mut input);
        signal.store(true, Ordering::Release);
    });
    let mut counts = Counts::default();
    if workers {
        let timeout = Duration::from_millis(1500);
        assert!(Workers::new(0, 2, timeout).is_err());
        assert!(Workers::new(2, 1, timeout).is_err());
        assert!(Workers::new(1, 1, Duration::ZERO).is_err());
        let (tx, rx) = sync_channel(2);
        counts.fixture = Some(Fixture {
            targets: Mutex::new(Vec::new()),
            workers: Workers::new(2, 3, timeout).unwrap(),
            waiting: AtomicUsize::new(0),
            tx,
            rx: Mutex::new(rx),
            hub: router.hub().clone(),
        });
    }
    let state = Arc::new(counts);
    // A transport using ordinary HTTP serialization cannot take over this socket.
    let req = cascabel::Request::new(cascabel::Method::Get, "/example")
        .with_header("Host", "localhost")
        .with_header("Origin", "https://localhost")
        .with_header("Upgrade", "websocket")
        .with_header("Connection", "Upgrade")
        .with_header("Sec-WebSocket-Version", "13")
        .with_header("Sec-WebSocket-Key", "dGhlIHNhbXBsZSBub25jZQ==");
    let response = router.handle(req, &std::sync::RwLock::new(state.clone()));
    assert_eq!(response.status, 101);
    for head in [false, true] {
        assert!(response.to_bytes(head).starts_with(b"HTTP/1.1 501 Not Implemented\r\n"));
    }
    drop(response);
    cascabel::reactor::serve_until(listener, router, state, &stop).expect("reactor");
}
