//! A one-shot reply slot: the join handle of a submitted job (tokio's `JoinHandle` /
//! `oneshot`, without async). The producing half, `Reply`, resolves the ticket to
//! `DbError::Closed` when it is dropped without sending, so a job that is dropped unrun
//! (queue closed, worker gone) can never leave a waiter hanging.

use db_query::DbError;
use std::sync::{Arc, Condvar, Mutex};
use std::time::{Duration, Instant};

enum SlotState<R> {
    Pending,
    Ready(Result<R, DbError>),
    Taken,
}

struct Slot<R> {
    state: Mutex<SlotState<R>>,
    ready: Condvar,
}

/// The reply half of a submitted job: a one-shot slot (Mutex<Option<..>> + Condvar).
pub struct Ticket<R> {
    slot: Arc<Slot<R>>,
}

/// The sending half. Exactly one result reaches the ticket: the one sent, or `Closed` if the
/// reply is dropped first.
pub struct Reply<R> {
    slot: Option<Arc<Slot<R>>>,
}

/// A connected ticket and reply.
pub fn ticket<R>() -> (Ticket<R>, Reply<R>) {
    let slot = Arc::new(Slot { state: Mutex::new(SlotState::Pending), ready: Condvar::new() });
    (Ticket { slot: slot.clone() }, Reply { slot: Some(slot) })
}

fn fill<R>(slot: &Slot<R>, result: Result<R, DbError>) {
    let mut state = slot.state.lock().unwrap();
    if let SlotState::Pending = *state {
        *state = SlotState::Ready(result);
    }
    drop(state);
    slot.ready.notify_all();
}

fn take_ready<R>(state: &mut SlotState<R>) -> Option<Result<R, DbError>> {
    match state {
        SlotState::Pending => None,
        SlotState::Taken => Some(Err(DbError::Misuse(String::from("ticket already taken")))),
        SlotState::Ready(_) => match std::mem::replace(state, SlotState::Taken) {
            SlotState::Ready(result) => Some(result),
            _ => None,
        },
    }
}

impl<R> Reply<R> {
    pub fn send(mut self, result: Result<R, DbError>) {
        if let Some(slot) = self.slot.take() {
            fill(&slot, result);
        }
    }
}

impl<R> Drop for Reply<R> {
    fn drop(&mut self) {
        if let Some(slot) = self.slot.take() {
            fill(&slot, Err(DbError::Closed));
        }
    }
}

impl<R> Ticket<R> {
    /// A ticket that is already resolved.
    pub fn ready(result: Result<R, DbError>) -> Ticket<R> {
        let (ticket, reply) = ticket();
        reply.send(result);
        ticket
    }

    /// Blocks until the job's result arrives.
    pub fn wait(self) -> Result<R, DbError> {
        let mut state = self.slot.state.lock().unwrap();
        loop {
            if let Some(result) = take_ready(&mut state) {
                return result;
            }
            state = self.slot.ready.wait(state).unwrap();
        }
    }

    /// `Err(Timeout)` if nothing arrives within `millis`; the job still runs and its result
    /// is discarded.
    pub fn wait_timeout(self, millis: u64) -> Result<R, DbError> {
        let deadline = match Instant::now().checked_add(Duration::from_millis(millis)) {
            Some(deadline) => deadline,
            None => return self.wait(),
        };
        let mut state = self.slot.state.lock().unwrap();
        loop {
            if let Some(result) = take_ready(&mut state) {
                return result;
            }
            let now = Instant::now();
            if now >= deadline {
                return Err(DbError::Timeout);
            }
            let (next, _) = self.slot.ready.wait_timeout(state, deadline - now).unwrap();
            state = next;
        }
    }

    /// The result if it has arrived; never blocks. After it returned `Some`, the ticket is
    /// spent: later calls (and `wait`) give `Misuse`.
    pub fn try_take(&mut self) -> Option<Result<R, DbError>> {
        let mut state = self.slot.state.lock().unwrap();
        take_ready(&mut state)
    }

    /// Whether a result (or the spent marker) is present.
    pub fn is_ready(&self) -> bool {
        !matches!(*self.slot.state.lock().unwrap(), SlotState::Pending)
    }
}
