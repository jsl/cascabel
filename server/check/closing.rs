//! `server_check --closing KIND`: one small router on one entry point, for
//! server/scripts/close_after_reply.py. KIND is `reactor`, `serve_with`, `pool` or `report`.
//! Prints the port and the event channel's key. Then a line on standard input: `end` ends every
//! event stream, `stop` stops the entry point, and the time that the stop took is printed.
use cascabel::proc::{codec, ProcError};
use cascabel::push::Channel;
use cascabel::{Cx, Response, Router};
use std::net::TcpListener;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

const WORKERS: usize = 4;
/// Well below the second that a stop gives a client that still sends (`STOP_MS` in `closing`).
const GRACE: Duration = Duration::from_millis(300);

fn allow(_: &Cx, _: &AtomicUsize) -> Result<(), ProcError> {
    Ok(())
}

pub fn run(kind: &str) {
    let channel = Channel::new("closing", codec::int("n", 0, 10));
    let key = String::from_utf8_lossy(&channel.sig().key()).to_string();
    let router = Router::<AtomicUsize>::public()
        .body_limit(1 << 20)
        .public_post("/notes", |_, notes| {
            notes.fetch_add(1, Ordering::AcqRel);
            Ok(Response::new(204))
        })
        .public_get("/notes", |_, notes| {
            Ok(Response::plain_text(&notes.load(Ordering::Acquire).to_string()))
        })
        .public_get("/large", |_, _| Ok(Response::new(200).body(vec![b'a'; 1_200_000])))
        .public_channel(&channel, allow)
        .build()
        .expect("closing router");
    let listener = TcpListener::bind("127.0.0.1:0").expect("bind");
    println!("{} {}", listener.local_addr().expect("address").port(), key);
    let stop = Arc::new(AtomicBool::new(false));
    let signal = stop.clone();
    let told = Arc::new(Mutex::new(Instant::now()));
    let started = told.clone();
    let hub = router.hub().clone();
    std::thread::spawn(move || {
        let mut input = String::new();
        let _ = std::io::stdin().read_line(&mut input);
        if input.trim() == "end" {
            for id in 1..=8 {
                hub.unsubscribe(id);
            }
            return;
        }
        *started.lock().unwrap() = Instant::now();
        signal.store(true, Ordering::Release);
    });
    let took = || told.lock().unwrap().elapsed().as_millis();
    let notes = AtomicUsize::new(0);
    match kind {
        "reactor" => {
            let clean = cascabel::reactor::serve_until_report(listener, router, notes, &stop).expect("reactor");
            println!("stopped ms={} drained={}", took(), clean);
        }
        "serve_with" => cascabel::server::serve_with(listener, router, notes, Some).expect("serve_with"),
        "pool" => {
            cascabel::server::serve_http_until(listener, router, notes, WORKERS, &stop).expect("pool");
            println!("stopped ms={} drained=true", took());
        }
        "report" => {
            let report = cascabel::server::serve_http_until_report(listener, router, notes, WORKERS, &stop, GRACE)
                .expect("report");
            println!(
                "stopped ms={} drained={} held={} unfinished={}",
                took(),
                report.drained,
                report.active_at_stop,
                report.unfinished_at_deadline
            );
        }
        _ => panic!("unknown kind"),
    }
}
