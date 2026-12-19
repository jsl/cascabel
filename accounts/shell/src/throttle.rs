//! The declared limits, decided by `cascabel_ratelimit`'s proved sliding window (`Table::admit`):
//! per request kind, one table keyed by the client's IP and one keyed by a hash of the email
//! address named in the request. A request is let through only if both admit it.
//!
//! The address key is the first 8 bytes of SHA-256(process salt ‖ normalized address), so the
//! tables never hold an address, and an outsider cannot aim collisions at a known address.
//! The tables live in memory (one per process); the route hook that calls `admit` before a
//! handler belongs to the server (see USAGE.md, "Mounting").

use std::sync::Mutex;

use cascabel_crypto::{random, sha256};
use cascabel_ratelimit::{Key, Params, Table};

use crate::decl::LIMITED;

/// Keys each table may track before it evicts idle ones (ratelimit's default).
pub const CAPACITY: usize = 4096;

/// A refused request: which limit, and how long to wait (whole seconds, at least 1).
#[derive(Clone, Copy, PartialEq)]
pub struct Refusal {
    pub kind: &'static str,
    pub by: &'static str,
    pub retry_after: u64,
}

impl Refusal {
    /// The response body: the same for every limit and kind.
    pub fn body_json(&self) -> String {
        format!("{{\"err\":\"rate_limited\",\"retry_after\":{}}}", self.retry_after)
    }
}

struct Pair {
    ip: Mutex<Table>,
    address: Mutex<Table>,
}

/// The limits of one `AccountsPlan`, ready to count.
pub struct Throttles {
    pairs: Vec<Pair>,
    salt: [u8; 16],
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
    pub(crate) fn new(params: &[(Params, Params)]) -> Option<Throttles> {
        let mut pairs = Vec::new();
        for (ip, address) in params.iter() {
            pairs.push(Pair {
                ip: Mutex::new(Table::new(*ip, CAPACITY).ok()?),
                address: Mutex::new(Table::new(*address, CAPACITY).ok()?),
            });
        }
        let mut salt = [0u8; 16];
        random::fill(&mut salt).ok()?;
        Some(Throttles { pairs, salt })
    }

    fn address_key(&self, normalized: &[u8]) -> Key {
        let mut input = self.salt.to_vec();
        input.extend_from_slice(normalized);
        let h = sha256(&input);
        let mut v: u64 = 0;
        for b in h.iter().take(8) {
            v = (v << 8) | *b as u64;
        }
        Key::login_name(v)
    }

    /// Counts one request of `kind` (`"sign_up"`, `"resend"`, `"forgot"`, `"redeem"`,
    /// `"sign_in"`) from `ip` (an IPv6 address as two halves; IPv4 mapped) naming `address`
    /// (normalized; `None` for redeem). `Err` says which limit refused and for how long.
    pub fn admit(&self, kind: &'static str, ip: (u64, u64), address: Option<&[u8]>, now_ms: u64) -> Result<(), Refusal> {
        let i = match LIMITED.iter().position(|k| *k == kind) {
            Some(i) => i,
            None => return Err(Refusal { kind, by: "unknown_kind", retry_after: 1 }),
        };
        let pair = &self.pairs[i];
        if let Some(wait) = admit(&pair.ip, Key::ip(ip.0, ip.1), now_ms) {
            return Err(Refusal { kind: LIMITED[i], by: "ip", retry_after: wait });
        }
        if let Some(a) = address {
            if let Some(wait) = admit(&pair.address, self.address_key(a), now_ms) {
                return Err(Refusal { kind: LIMITED[i], by: "address", retry_after: wait });
            }
        }
        Ok(())
    }
}
