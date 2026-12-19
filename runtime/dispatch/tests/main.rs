use cascabel::{Cx, Error, Method, Request, Response, Router};
use cascabel_dispatch::{Completion, Dispatch, Pending, Poll};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::time::{Instant, Duration};
use std::thread;

struct App {
    started: AtomicBool,
    release: AtomicBool,
    hits: AtomicUsize,
}

fn future() -> Instant { Instant::now() + Duration::from_secs(5) }

fn wait_for<F: Fn() -> bool>(ready: F) {
    let limit = future();
    while !ready() {
        if Instant::now() > limit { panic!("worker did not progress"); }
        thread::yield_now();
    }
}

fn slow(_: &Cx, state: &Arc<App>) -> Result<Response, Error> {
    state.started.store(true, Ordering::SeqCst);
    wait_for(|| state.release.load(Ordering::SeqCst));
    Ok(Response::new(202))
}

fn quick(_: &Cx, state: &Arc<App>) -> Result<Response, Error> {
    state.hits.fetch_add(1, Ordering::SeqCst);
    Ok(Response::new(200))
}

fn request(path: &str) -> Request {
    Request::new(Method::Get, path).with_header("Host", "localhost")
}

fn pool(workers: usize, bound: usize) -> (Dispatch, Arc<App>, Arc<AtomicUsize>) {
    let state = Arc::new(App { started: AtomicBool::new(false), release: AtomicBool::new(false), hits: AtomicUsize::new(0) });
    let router = Router::public().public_get("/slow", slow).public_get("/health", quick).build().unwrap();
    let wakes = Arc::new(AtomicUsize::new(0));
    let notify = wakes.clone();
    let pool = Dispatch::new(router, state.clone(), workers, bound, move || {
        notify.fetch_add(1, Ordering::SeqCst);
    }).unwrap();
    (pool, state, wakes)
}

fn waiting(result: Poll) -> Pending {
    match result {
        Poll::Waiting(pending) => pending,
        Poll::Done(_) => panic!("expected admission"),
    }
}

fn done(result: Poll) -> Completion {
    match result {
        Poll::Done(c) => c,
        Poll::Waiting(p) => {
            p.disconnect();
            panic!("expected completion")
        }
    }
}

fn main() {
    let (pool1, state, wakes) = pool(1, 3);
    let slow = waiting(pool1.submit(1, request("/slow"), future()));
    wait_for(|| state.started.load(Ordering::SeqCst));
    let cancelled = waiting(pool1.submit(2, request("/health"), future())).disconnect();
    assert!(!cancelled.started && cancelled.receipt.status == 499 && cancelled.response.is_none());
    let expires = Instant::now() + Duration::from_millis(20);
    let late = waiting(pool1.submit(3, request("/health"), expires));
    assert!(pool1.in_flight() == 3);
    let refused = done(pool1.submit(4, request("/health"), future()));
    assert!(refused.receipt.req_id == 4 && refused.receipt.status == 503 && !refused.started);
    wait_for(|| Instant::now() >= expires);
    let expired = done(late.poll());
    assert!(expired.receipt.status == 504 && !expired.started);
    let gone = slow.disconnect();
    assert!(gone.started && gone.receipt.req_id == 1);
    assert!(!pool1.drain(Instant::now()));
    state.release.store(true, Ordering::SeqCst);
    assert!(pool1.drain(future()));
    assert!(state.hits.load(Ordering::SeqCst) == 0);
    assert!(wakes.load(Ordering::SeqCst) == 1);
    assert!(done(pool1.submit(5, request("/health"), future())).receipt.status == 503);

    let (pool2, state, wakes) = pool(2, 2);
    let slow = waiting(pool2.submit(6, request("/slow"), future()));
    wait_for(|| state.started.load(Ordering::SeqCst));
    let ready = waiting(pool2.submit(7, request("/health"), future()));
    wait_for(|| wakes.load(Ordering::SeqCst) == 1);
    assert!(done(pool2.submit(8, request("/health"), future())).receipt.status == 503);
    let ok = done(ready.poll());
    assert!(ok.receipt.status == 200 && ok.receipt.req_id == 7 && ok.started);
    let pending = waiting(slow.poll());
    pool2.close();
    state.release.store(true, Ordering::SeqCst);
    wait_for(|| wakes.load(Ordering::SeqCst) == 2);
    assert!(done(pending.poll()).receipt.status == 202);
    assert!(pool2.drain(future()));
    let (pool3, state, _) = pool(1, 1);
    assert!(done(pool3.submit(9, request("/health"), Instant::now())).receipt.status == 504);
    let expires = Instant::now() + Duration::from_millis(250);
    let running = waiting(pool3.submit(10, request("/slow"), expires));
    wait_for(|| state.started.load(Ordering::SeqCst));
    wait_for(|| Instant::now() >= expires);
    let timed_out = done(running.poll());
    assert!(timed_out.started && timed_out.receipt.status == 504);
    // A timeout does not free a running worker's capacity.
    assert!(done(pool3.submit(11, request("/health"), future())).receipt.status == 503);
    state.release.store(true, Ordering::SeqCst);
    assert!(pool3.drain(future()));
    println!("dispatch: capacity, progress, timeout, disconnect and shutdown passed");
}
