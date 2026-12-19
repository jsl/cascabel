//! The release check runs this exact program under the single-worker launcher.
use cascabel::{root, Cx, Error, Response, Route1, Router};
use cascabel_dispatch::listener::{serve, Limits};
use cascabel_endpoints::Endpoints;
use std::sync::{Arc, atomic::AtomicBool};
use std::time::Duration;
use std::io;

fn item() -> Route1<u64> { root().lit("items").param("id") }

fn show(cx: &Cx, _: &u64) -> Result<Response, Error> {
    let id = item().arg(cx)?;
    Ok(Response::new(200).body(id.to_string().into_bytes()))
}

fn app() -> io::Result<(Router<u64>, Vec<String>)> {
    let endpoints = Endpoints::new(Router::<u64>::public());
    let invalid = |_| io::Error::other("invalid endpoint");
    let (endpoints, _) = endpoints.get("item", item(), show).map_err(invalid)?;
    let (endpoints, _) = endpoints.get("health", root().lit("health"),
        |_, _| Ok(Response::new(200))).map_err(invalid)?;
    let (endpoints, _) = endpoints.post("increment", root().lit("increment"), |_, count| {
        *count = count.saturating_add(1);
        Ok(Response::new(200).body(count.to_string().into_bytes()))
    }).map_err(invalid)?;
    let (linked, rows) = endpoints.finish().map_err(|_| io::Error::other("unlinked routes"))?;
    Ok((linked.into_router(), rows))
}

fn limits() -> Limits {
    Limits { connections: 16, handshakes: 4, streams: 0, workers: 2, requests: 4,
        reply_bytes: 8192, request_timeout: Duration::from_secs(1),
        transport_timeout: Duration::from_secs(2), grace: Duration::from_secs(2) }
}

fn main() {
    let l = limits();
    if std::env::args().nth(1).as_deref() == Some("--manifest") {
        let (_, rows) = app().unwrap();
        println!("listener supervised bounded tcp {} {} {} {} {} {} {} {} {}", l.connections,
            l.handshakes, l.streams, l.workers, l.requests, l.reply_bytes,
            l.request_timeout.as_millis(), l.transport_timeout.as_millis(), l.grace.as_millis());
        for row in rows { println!("{}", row); }
        return;
    }
    // Only run under runtime/supervision/supervise.py, which transfers both fds at exec.
    let result = unsafe { cascabel_worker::run(Arc::new(AtomicBool::new(false)), app,
        |listener, application, stop| {
            let (router, _) = application;
            if serve(listener, router, 0, l, stop, Some, |r, _| r)? { Ok(()) }
            else { Err(io::Error::other("drain expired")) }
        }) };
    if result.is_err() { std::process::exit(1); }
}
