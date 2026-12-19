//! A bounded multi-producer multi-consumer queue: `Mutex<VecDeque<T>>` plus two condition
//! variables (not-full, not-empty). It is the back-pressure point of the pool, as a bounded
//! channel is in tokio. Every wait is in a loop on its predicate, so spurious wakeups are
//! harmless.

use std::collections::VecDeque;
use std::sync::{Condvar, Mutex};

struct QueueState<T> {
    items: VecDeque<T>,
    closed: bool,
}

/// A bounded multi-producer multi-consumer queue: Mutex<VecDeque<T>> + two Condvars.
pub struct BoundedQueue<T> {
    state: Mutex<QueueState<T>>,
    not_empty: Condvar,
    not_full: Condvar,
    bound: usize,
}

impl<T> BoundedQueue<T> {
    /// A bound of 0 is raised to 1, so a push can always eventually succeed.
    pub fn new(bound: usize) -> BoundedQueue<T> {
        let bound = if bound == 0 { 1 } else { bound };
        BoundedQueue {
            state: Mutex::new(QueueState { items: VecDeque::new(), closed: false }),
            not_empty: Condvar::new(),
            not_full: Condvar::new(),
            bound,
        }
    }

    /// Blocks while full; Err(item) when closed (also when it closes during the wait).
    pub fn push(&self, item: T) -> Result<(), T> {
        let mut state = self.state.lock().unwrap();
        loop {
            if state.closed {
                return Err(item);
            }
            if state.items.len() < self.bound {
                break;
            }
            state = self.not_full.wait(state).unwrap();
        }
        state.items.push_back(item);
        drop(state);
        self.not_empty.notify_one();
        Ok(())
    }

    /// Err(item) when full or closed; never blocks on capacity.
    pub fn try_push(&self, item: T) -> Result<(), T> {
        let mut state = self.state.lock().unwrap();
        if state.closed || state.items.len() >= self.bound {
            return Err(item);
        }
        state.items.push_back(item);
        drop(state);
        self.not_empty.notify_one();
        Ok(())
    }

    /// Blocks while empty; None once closed and drained. Items pushed before `close` are
    /// still handed out after it.
    pub fn pop(&self) -> Option<T> {
        let mut state = self.state.lock().unwrap();
        loop {
            if let Some(item) = state.items.pop_front() {
                drop(state);
                self.not_full.notify_one();
                return Some(item);
            }
            if state.closed {
                return None;
            }
            state = self.not_empty.wait(state).unwrap();
        }
    }

    /// Refuses further pushes and wakes every waiter on both sides. Idempotent.
    pub fn close(&self) {
        let mut state = self.state.lock().unwrap();
        state.closed = true;
        drop(state);
        self.not_empty.notify_all();
        self.not_full.notify_all();
    }

    pub fn len(&self) -> usize {
        self.state.lock().unwrap().items.len()
    }

    pub fn is_closed(&self) -> bool {
        self.state.lock().unwrap().closed
    }

    /// Takes every queued item at once (used when the last consumer is gone, so that the
    /// items' drop guards run instead of the items waiting forever).
    pub(crate) fn drain(&self) -> Vec<T> {
        let mut state = self.state.lock().unwrap();
        let mut out = Vec::new();
        while let Some(item) = state.items.pop_front() {
            out.push(item);
        }
        drop(state);
        self.not_full.notify_all();
        out
    }
}
