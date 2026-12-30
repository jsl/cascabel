//! The `cascabel` (server) lane's check binary.
//!
//!   server_check --self-check        cascabel::tests (the existing framework checks),
//!                                    cascabel::tests_calls (procedures, push), tests_ws and
//!                                    tests_safety (error pages, flash, sessions, CSRF), no socket
//!   server_check --hub-threads       8 writer threads + a concurrent reader; 8 hub threads
//!   server_check --serve PORT [HB] [MAX_SUBS]
//!                                    the demo app on 127.0.0.1:PORT (heartbeat HB ms,
//!                                    default 1000; WebSocket idle limit 3 × HB; at most
//!                                    MAX_SUBS streams, default 4), for scripts/live-with-rattle.sh,
//!                                    ws_raw.js, ws_live.js, and load_test.js
//!   server_check --serve-boom PORT   supervisor fault-isolation test (requires supervise feature):
//!                                    GET /ok -> 200, GET /boom -> panics in handler
//!   server_check --closing KIND      one entry point for scripts/close_after_reply.py
//!   server_check --channels          prints the demo's channel keys (NAME.HASH)
//!   server_check --duplicate-proc    registers save_lap twice: must panic
//!   server_check --duplicate-chan    registers two channels named laps: must panic

use cascabel::tests_calls::{demo_router_with, duplicate_channel, duplicate_procedure, hub_threads, Laps};
use cascabel::{Cx, Error, Response, Router};

mod closing;
mod duplex;
mod http_pool;
mod membership;

fn main() {
    let args: Vec<String> = std::env::args().collect();
    let mode = match args.get(1) {
        Some(mode) => mode.clone(),
        None => String::new(),
    };
    if mode == "--closing" { closing::run(args.get(2).map(|kind| kind.as_str()).unwrap_or("")); return; }
    if mode == "--http-pool" { http_pool::run(); return; }
    if mode == "--membership" { membership::run(); return; }
    if mode == "--duplex" { duplex::run(false); return; }
    if mode == "--duplex-workers" { duplex::run(true); return; }
    if mode == "--self-check" {
        let mut failures = cascabel::tests::self_check();
        let existing = failures.len();
        let mut count = String::new();
        for f in cascabel::tests_calls::self_check().into_iter() {
            if f.starts_with("#count ") {
                count = f["#count ".len()..].to_string();
            } else {
                failures.push(f);
            }
        }
        let mut ws_count = String::new();
        for f in cascabel::tests_ws::self_check().into_iter() {
            if f.starts_with("#count ") {
                ws_count = f["#count ".len()..].to_string();
            } else {
                failures.push(f);
            }
        }
        let mut safety_count = String::new();
        for f in cascabel::tests_safety::self_check().into_iter() {
            if f.starts_with("#count ") {
                safety_count = f["#count ".len()..].to_string();
            } else {
                failures.push(f);
            }
        }
        for f in failures.iter() {
            println!("FAILED: {}", f);
        }
        if failures.len() > 0 {
            println!("self-check: {} failed ({} in the existing checks)", failures.len(), existing);
            std::process::exit(1);
        }
        println!("self-check: all passed (existing framework checks + {} procedure/push checks + {} websocket handshake checks + {} request-safety checks)", count, ws_count, safety_count);
        return;
    }
    if mode == "--hub-threads" {
        let failures = hub_threads();
        for f in failures.iter() {
            println!("FAILED: {}", f);
        }
        if failures.len() > 0 {
            std::process::exit(1);
        }
        return;
    }
    if mode == "--channels" {
        for ch in demo_router_with(cascabel::default_push_config()).channels().iter() {
            println!("{}", String::from_utf8_lossy(&ch.key()));
        }
        return;
    }
    if mode == "--duplicate-proc" {
        let _ = duplicate_procedure();
        println!("no panic");
        return;
    }
    if mode == "--duplicate-chan" {
        let _ = duplicate_channel();
        println!("no panic");
        return;
    }
    if mode == "--serve" {
        let port = match args.get(2) {
            Some(port) => port.clone(),
            None => "4711".to_string(),
        };
        let heartbeat: u64 = match args.get(3) {
            Some(text) => match text.parse() {
                Ok(n) => n,
                Err(_) => 1000,
            },
            None => 1000,
        };
        let max_subs: usize = match args.get(4) {
            Some(text) => match text.parse() {
                Ok(n) if n > 0 => n,
                _ => 4,
            },
            None => 4,
        };
        let mut config = cascabel::default_push_config();
        config.heartbeat_ms = heartbeat;
        config.max_subscribers = max_subs;
        config.ws_idle_ms = heartbeat * 3;
        let router = demo_router_with(config);
        let address = format!("127.0.0.1:{}", port);
        let listener = match std::net::TcpListener::bind(address.as_str()) {
            Ok(listener) => listener,
            Err(e) => {
                eprintln!("bind {}: {}", address, e);
                std::process::exit(2);
            }
        };
        eprintln!("listening on http://{}", address);
        let _ = cascabel::serve(listener, router, Laps { laps: Vec::new() });
        return;
    }
    if mode == "--serve-boom" {
        let port = match args.get(2) {
            Some(port) => port.clone(),
            None => "4794".to_string(),
        };
        #[cfg(feature = "supervise")]
        {
            fn ok_handler(_cx: &Cx, _state: &()) -> Result<Response, Error> {
                Ok(Response::plain_text("ok"))
            }
            fn boom_handler(_cx: &Cx, _state: &()) -> Result<Response, Error> {
                panic!("boom handler intentional panic");
            }
            let router = Router::public()
                .public_get("/ok", ok_handler)
                .public_get("/boom", boom_handler)
                .build()
                .expect("boom router");
            let address = format!("127.0.0.1:{}", port);
            let listener = match std::net::TcpListener::bind(address.as_str()) {
                Ok(listener) => listener,
                Err(e) => {
                    eprintln!("bind {}: {}", address, e);
                    std::process::exit(2);
                }
            };
            eprintln!("supervised listening on http://{}", address);
            let _ = cascabel::serve_supervised(listener, router, ());
            return;
        }
        #[cfg(not(feature = "supervise"))]
        {
            let _ = port;
            eprintln!("--serve-boom requires building with --feature cascabel/supervise and --image");
            std::process::exit(2);
        }
    }
    eprintln!("usage: server_check --self-check | --hub-threads | --serve PORT [HEARTBEAT_MS] [MAX_SUBS] | --serve-boom PORT | --duplicate-proc | --duplicate-chan");
    std::process::exit(2);
}
