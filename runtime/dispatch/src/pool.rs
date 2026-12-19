//! Bounded, off-thread dispatch. Socket ownership stays with the caller.
//! A deadline can retire a response but cannot undo a running write.
use crate::{Pending, Poll};
use cascabel::{Request, Response, Router};
use cascabel_concurrency::{begin_request, send_reply, ReplyReceipt, ReplyToken};
use std::collections::VecDeque;
use std::sync::{Arc, Condvar, Mutex, RwLock};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

enum State {
    Waiting,
    Running,
    Ready(Response),
    Retired,
}

pub(crate) struct Slot {
    state: Mutex<State>,
    /// Signalled after a worker publishes `Ready`, so a waiting transport thread needs no sleep.
    /// Shared so the worker can release its slot reference before it signals: capacity counts
    /// live slots, and a reply the transport has already collected must not still occupy one.
    settled: Arc<Condvar>,
    deadline: Instant,
    used: Arc<AtomicUsize>,
}

impl Slot {
    /// Blocks until a response is published, the slot is retired, `limit` or the deadline passes.
    /// It may return early. The caller still decides through `Pending::poll`.
    pub(crate) fn settle(&self, limit: Instant) {
        let limit = if self.deadline < limit { self.deadline } else { limit };
        let mut state = self.state.lock().unwrap();
        loop {
            if !matches!(*state, State::Waiting | State::Running) { return; }
            let now = Instant::now();
            if now >= limit { return; }
            let left: Duration = limit - now;
            state = self.settled.wait_timeout(state, left).unwrap().0;
        }
    }
}

impl Drop for Slot {
    fn drop(&mut self) {
        self.used.fetch_sub(1, Ordering::SeqCst);
    }
}

struct Work {
    request: Request,
    slot: Arc<Slot>,
}

struct Queue {
    requests: VecDeque<Work>,
    closing: bool,
}

struct Shared {
    queue: Mutex<Queue>,
    available: Condvar,
    used: Arc<AtomicUsize>,
    limit: usize,
    max_reply: usize,
}

pub struct Completion {
    pub receipt: ReplyReceipt,
    pub response: Option<Response>,
    /// True when a deadline/disconnect raced with an already started handler.
    pub started: bool,
}

fn finish(token: ReplyToken, response: Response, started: bool) -> Completion {
    Completion { receipt: send_reply(token, response.status), response: Some(response), started }
}

impl Pending {
    pub fn poll(self) -> Poll {
        let Pending { slot, token } = self;
        let mut state = slot.state.lock().unwrap();
        let started = !matches!(*state, State::Waiting);
        if Instant::now() >= slot.deadline {
            *state = State::Retired;
            return Poll::Done(finish(token, Response::new(504), started));
        }
        if matches!(*state, State::Ready(_)) {
            if let State::Ready(response) = std::mem::replace(&mut *state, State::Retired) {
                return Poll::Done(finish(token, response, true));
            }
        }
        drop(state);
        Poll::Waiting(Pending { slot, token })
    }

    /// Local bookkeeping only. A disconnected socket cannot receive a response.
    pub fn disconnect(self) -> Completion {
        let Pending { slot, token } = self;
        let mut state = slot.state.lock().unwrap();
        let started = !matches!(*state, State::Waiting);
        *state = State::Retired;
        Completion { receipt: send_reply(token, 499), response: None, started }
    }
}

impl Shared {
    fn next(&self) -> Option<Work> {
        let mut q = self.queue.lock().unwrap();
        loop {
            if let Some(work) = q.requests.pop_front() { return Some(work); }
            if q.closing { return None; }
            q = self.available.wait(q).unwrap();
        }
    }

    fn run<S>(&self, router: &Router<S>, app: &RwLock<S>, wake: &dyn Fn()) {
        while let Some(Work { request, slot }) = self.next() {
            let mut state = slot.state.lock().unwrap();
            if matches!(*state, State::Retired) { continue; }
            if Instant::now() >= slot.deadline {
                drop(state);
                wake();
                continue;
            }
            *state = State::Running;
            drop(state);
            let mut response = router.handle(request, app);
            if response.body.len() > self.max_reply ||
                response.to_bytes(true).len() > self.max_reply - response.body.len() {
                response = Response::new(503);
            }
            let mut state = slot.state.lock().unwrap();
            if !matches!(*state, State::Retired) {
                *state = State::Ready(response);
            }
            drop(state);
            let settled = slot.settled.clone();
            drop(slot);
            settled.notify_all();
            wake();
        }
    }
}

pub struct Dispatch {
    shared: Arc<Shared>,
    workers: Vec<JoinHandle<()>>,
}

impl Dispatch {
    /// Capacity includes queued, executing and uncollected responses.
    /// Wake must not block. A reactor can write to its eventfd here.
    pub fn new<S: Send + Sync + 'static, F: Fn() + Send + Sync + 'static>(
        router: Router<S>, state: S, workers: usize, capacity: usize, wake: F,
    ) -> Result<Dispatch, String> {
        Self::bounded(router, state, workers, capacity, usize::MAX, wake)
    }

    pub(crate) fn bounded<S: Send + Sync + 'static, F: Fn() + Send + Sync + 'static>(
        router: Router<S>, state: S, workers: usize, capacity: usize, max_reply: usize, wake: F,
    ) -> Result<Dispatch, String> {
        if workers == 0 || workers > capacity {
            return Err("expected 1 <= workers <= capacity".to_string());
        }
        let shared = Arc::new(Shared {
            queue: Mutex::new(Queue { requests: VecDeque::new(), closing: false }),
            available: Condvar::new(), used: Arc::new(AtomicUsize::new(0)), limit: capacity, max_reply,
        });
        let mut pool = Dispatch { shared, workers: Vec::new() };
        let app = Arc::new((router, RwLock::new(state), wake));
        for _ in 0..workers {
            let current = app.clone();
            let shared = pool.shared.clone();
            let worker = thread::Builder::new().spawn(move || shared.run(&current.0, &current.1, &current.2));
            match worker {
                Ok(handle) => pool.workers.push(handle),
                Err(e) => return Err(e.to_string()),
            }
        }
        Ok(pool)
    }

    pub fn submit(&self, id: u64, request: Request, deadline: Instant) -> Poll {
        let token = begin_request(id);
        let mut q = self.shared.queue.lock().unwrap();
        if Instant::now() >= deadline {
            return Poll::Done(finish(token, Response::new(504), false));
        }
        if q.closing || self.in_flight() >= self.shared.limit {
            return Poll::Done(finish(token, Response::new(503), false));
        }
        self.shared.used.fetch_add(1, Ordering::SeqCst);
        let slot = Arc::new(Slot {
            state: Mutex::new(State::Waiting), settled: Arc::new(Condvar::new()), deadline,
            used: self.shared.used.clone(),
        });
        q.requests.push_back(Work { request, slot: slot.clone() });
        drop(q);
        self.shared.available.notify_one();
        Poll::Waiting(Pending { slot, token })
    }

    pub fn in_flight(&self) -> usize { self.shared.used.load(Ordering::SeqCst) }

    pub fn close(&self) {
        self.shared.queue.lock().unwrap().closing = true;
        self.shared.available.notify_all();
    }

    /// Stop admission immediately. Drain accepted work until the deadline.
    /// Workers still executing after it finish in the background.
    pub fn drain(&self, deadline: Instant) -> bool {
        self.close();
        while self.in_flight() > 0 {
            if Instant::now() >= deadline { return false; }
            thread::sleep(std::time::Duration::from_millis(1));
        }
        true
    }
}

impl Drop for Dispatch {
    fn drop(&mut self) {
        self.close();
    }
}
