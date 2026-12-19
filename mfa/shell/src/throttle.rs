//! Attempts at a code, decided by `cascabel_ratelimit`'s proved sliding window
//! (`Table::admit`): one table keyed by user, one keyed by the client's IP. An attempt goes
//! through only if both admit it. The refusal is the same shape whatever the user's factor
//! (or lack of one): `{"err":"rate_limited","retry_after":N}` with `Retry-After`.

use std::sync::Mutex;

use cascabel_ratelimit::{Key, Params, Table};

/// Keys each table may track before it evicts idle ones (ratelimit's default).
pub const CAPACITY: usize = 4096;

/// A refused attempt: which flow, which limit, how long to wait (whole seconds, at least 1).
#[derive(Clone, Copy, PartialEq)]
pub struct Refusal {
    pub flow: &'static str,
    pub by: &'static str,
    pub retry_after: u64,
}

impl Refusal {
    /// The response body: the same for every limit and flow.
    pub fn body_json(&self) -> String {
        format!("{{\"err\":\"rate_limited\",\"retry_after\":{}}}", self.retry_after)
    }
}

pub struct Throttles {
    user: Mutex<Table>,
    ip: Mutex<Table>,
}

fn admit(table: &Mutex<Table>, key: Key, now_ms: u64) -> Option<u64> {
    let mut t = match table.lock() {
        Ok(t) => t,
        Err(_) => return Some(1),
    };
    let d = t.admit(key, now_ms);
    if d.allowed() {
        None
    } else {
        Some(d.retry_after().map(|r| r.seconds()).unwrap_or(1))
    }
}

impl Throttles {
    pub(crate) fn new(per_user: Params, per_ip: Params) -> Option<Throttles> {
        Some(Throttles { user: Mutex::new(Table::new(per_user, CAPACITY).ok()?), ip: Mutex::new(Table::new(per_ip, CAPACITY).ok()?) })
    }

    /// Counts one attempt of `flow` by `user` from `ip` (an IPv6 address as two halves; IPv4
    /// mapped). The IP is counted first, so a flood from one address does not lock its
    /// targets' accounts beyond the per-user limit.
    pub fn admit(&self, flow: &'static str, user: u64, ip: (u64, u64), now_ms: u64) -> Result<(), Refusal> {
        if let Some(wait) = admit(&self.ip, Key::ip(ip.0, ip.1), now_ms) {
            return Err(Refusal { flow, by: "ip", retry_after: wait });
        }
        if let Some(wait) = admit(&self.user, Key::principal(user), now_ms) {
            return Err(Refusal { flow, by: "user", retry_after: wait });
        }
        Ok(())
    }
}
