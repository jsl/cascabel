//! cascabel_ratelimit_shell: the declarations, the clock and the lock around
//! `cascabel_ratelimit` (Rust dialect; tested, not proved).
//!
//! An app declares its limits once, as plain values a reviewer reads as a table:
//!
//! ```ignore
//! let mut decl = LimitsDecl::new();
//! let per_ip = decl.limit("sign_in_ip", KeyKind::IpAndRoute,
//!     Algorithm::sliding_window(10, Window::minutes(1)), OnRefusal::TooManyRequests);
//! let lock = decl.lockout("sign_in_name", LockoutRule::new(5, Window::seconds(1), Window::minutes(15), Window::hours(24)));
//! let sign_in = decl.sign_in_gate(per_ip, lock);
//! let limits = decl.build()?;        // every problem at once, with stable codes
//! ```
//!
//! Every decision is made by the proved crate (`../src/lib.rt`); this file only keeps one
//! `Table` per limit behind a mutex, reads the clock, turns a request into a key, and renders
//! refusals and the review table. See ../USAGE.md.

use std::io::Read;
use std::sync::{Arc, Mutex};

use cascabel_authz::Hmac;
use cascabel_json::{Json, Member, Number};
use cascabel_ratelimit::{Attempt, Decision, Key, Params, ParamsError, Reason, RetryAfter, Table};

pub use cascabel_ratelimit as pure;

/// Keys a table holds unless a declaration says otherwise.
pub const DEFAULT_CAPACITY: usize = 4096;

// ---------------------------------------------------------------- building blocks

/// A length of time, in milliseconds. Made only by these constructors.
#[derive(Clone, Copy)]
pub struct Window {
    ms: u64,
}

impl Window {
    pub fn millis(n: u64) -> Window {
        Window { ms: n }
    }
    pub fn seconds(n: u64) -> Window {
        Window { ms: n.saturating_mul(1000) }
    }
    pub fn minutes(n: u64) -> Window {
        Window { ms: n.saturating_mul(60000) }
    }
    pub fn hours(n: u64) -> Window {
        Window { ms: n.saturating_mul(3600000) }
    }
    pub fn as_millis(&self) -> u64 {
        self.ms
    }
    /// "1 min", "15 s", "250 ms", "24 h".
    pub fn text(&self) -> String {
        let ms = self.ms;
        if ms != 0 && ms % 3600000 == 0 {
            format!("{} h", ms / 3600000)
        } else if ms != 0 && ms % 60000 == 0 {
            format!("{} min", ms / 60000)
        } else if ms != 0 && ms % 1000 == 0 {
            format!("{} s", ms / 1000)
        } else {
            format!("{} ms", ms)
        }
    }
}

/// What a limit counts by. Closed: there is no free-form key.
#[derive(Clone, Copy, PartialEq)]
pub enum KeyKind {
    /// The client's IP address.
    Ip,
    /// The signed-in subject's account (tenant).
    Account,
    /// The signed-in subject.
    Principal,
    /// The client's IP address on one route.
    IpAndRoute,
}

impl KeyKind {
    pub fn code(self) -> &'static str {
        match self {
            KeyKind::Ip => "ip",
            KeyKind::Account => "account",
            KeyKind::Principal => "principal",
            KeyKind::IpAndRoute => "ip_route",
        }
    }
    fn label(self) -> &'static str {
        match self {
            KeyKind::Ip => "IP address",
            KeyKind::Account => "account",
            KeyKind::Principal => "signed-in user",
            KeyKind::IpAndRoute => "IP address and route",
        }
    }
}

/// How a limit counts. Integer arithmetic only.
#[derive(Clone, Copy)]
pub enum Algorithm {
    /// At most `limit` admissions in any window of `window`.
    SlidingWindow { limit: u32, window: Window },
    /// A burst of `burst`, then one admission every `refill_every`.
    TokenBucket { burst: u32, refill_every: Window },
}

impl Algorithm {
    pub fn sliding_window(limit: u32, window: Window) -> Algorithm {
        Algorithm::SlidingWindow { limit, window }
    }
    pub fn token_bucket(burst: u32, refill_every: Window) -> Algorithm {
        Algorithm::TokenBucket { burst, refill_every }
    }
    fn params(&self) -> Result<Params, ParamsError> {
        match *self {
            Algorithm::SlidingWindow { limit, window } => Params::sliding_window(limit, window.ms),
            Algorithm::TokenBucket { burst, refill_every } => Params::token_bucket(burst, refill_every.ms),
        }
    }
}

/// The response a refused request gets. Both carry `Retry-After` and the same body.
#[derive(Clone, Copy)]
pub enum OnRefusal {
    /// `429 Too Many Requests`.
    TooManyRequests,
    /// `503 Service Unavailable` (for a limit that protects a shared resource).
    ServiceUnavailable,
}

impl OnRefusal {
    pub fn status(self) -> u16 {
        match self {
            OnRefusal::TooManyRequests => 429,
            OnRefusal::ServiceUnavailable => 503,
        }
    }
}

/// Sign-in lockout: after `threshold` counted failures for one sign-in name, lock it for
/// `first_lock`, doubling with each further failure up to `longest_lock`; failures stop
/// counting `forget_after` after the latest one.
#[derive(Clone, Copy)]
pub struct LockoutRule {
    threshold: u32,
    first_lock: Window,
    longest_lock: Window,
    forget_after: Window,
}

impl LockoutRule {
    pub fn new(threshold: u32, first_lock: Window, longest_lock: Window, forget_after: Window) -> LockoutRule {
        LockoutRule { threshold, first_lock, longest_lock, forget_after }
    }
    fn params(&self) -> Result<Params, ParamsError> {
        Params::lockout(self.threshold, self.first_lock.ms, self.longest_lock.ms, self.forget_after.ms)
    }
}

// ---------------------------------------------------------------- errors with codes

/// Why a declaration was refused. `code()` is stable and machine-readable.
#[derive(Clone, Copy, PartialEq, Debug)]
pub enum LimitError {
    InvalidName,
    DuplicateName,
    LimitZero,
    LimitTooLarge,
    PeriodZero,
    PeriodTooLong,
    LockOrder,
    ForgetTooLong,
    CapacityZero,
    CapacityTooLarge,
    ForeignHandle,
    GateNeedsIp,
}

impl LimitError {
    pub fn code(self) -> &'static str {
        match self {
            LimitError::InvalidName => "invalid_name",
            LimitError::DuplicateName => "duplicate_name",
            LimitError::LimitZero => "limit_zero",
            LimitError::LimitTooLarge => "limit_too_large",
            LimitError::PeriodZero => "period_zero",
            LimitError::PeriodTooLong => "period_too_long",
            LimitError::LockOrder => "lock_order",
            LimitError::ForgetTooLong => "forget_too_long",
            LimitError::CapacityZero => "capacity_zero",
            LimitError::CapacityTooLarge => "capacity_too_large",
            LimitError::ForeignHandle => "foreign_handle",
            LimitError::GateNeedsIp => "gate_needs_ip",
        }
    }

    fn from_params(e: ParamsError) -> LimitError {
        match e {
            ParamsError::LimitZero => LimitError::LimitZero,
            ParamsError::LimitTooLarge => LimitError::LimitTooLarge,
            ParamsError::PeriodZero => LimitError::PeriodZero,
            ParamsError::PeriodTooLong => LimitError::PeriodTooLong,
            ParamsError::LockOrder => LimitError::LockOrder,
            ParamsError::ForgetTooLong => LimitError::ForgetTooLong,
            ParamsError::CapacityZero => LimitError::CapacityZero,
            ParamsError::CapacityTooLarge => LimitError::CapacityTooLarge,
            ParamsError::WrongKind => LimitError::ForeignHandle,
        }
    }
}

/// One problem in a declaration: which limit, and what.
#[derive(Clone, Debug)]
pub struct LimitIssue {
    pub limit: String,
    pub error: LimitError,
}

impl LimitIssue {
    pub fn code(&self) -> &'static str {
        self.error.code()
    }
}

// ---------------------------------------------------------------- the declaration

enum Rule {
    Rate { key: KeyKind, algorithm: Algorithm, on_refusal: OnRefusal },
    Lockout(LockoutRule),
}

struct Declared {
    name: &'static str,
    rule: Rule,
    capacity: usize,
}

/// A declared rate limit. Only `LimitsDecl::limit` makes one.
#[derive(Clone, Copy)]
pub struct LimitRef {
    set: u64,
    index: usize,
}

/// A declared lockout. Only `LimitsDecl::lockout` makes one.
#[derive(Clone, Copy)]
pub struct LockoutRef {
    set: u64,
    index: usize,
}

/// A sign-in route's protection: a per-IP limit and a per-name lockout, both declared. The
/// server's sign-in registration takes one (docs/ratelimit.md, "Seams").
#[derive(Clone, Copy)]
pub struct SignInGate {
    set: u64,
    per_ip: usize,
    lockout: usize,
}

struct GateDecl {
    per_ip: usize,
    lockout: usize,
}

/// Every limit an app declares. `build` checks all of it at once.
pub struct LimitsDecl {
    set: u64,
    declared: Vec<Declared>,
    gates: Vec<GateDecl>,
    issues: Vec<LimitIssue>,
}

fn valid_name(name: &str) -> bool {
    let b = name.as_bytes();
    if b.is_empty() || b.len() > 40 || !(b[0] >= b'a' && b[0] <= b'z') {
        return false;
    }
    b.iter().all(|&c| (c >= b'a' && c <= b'z') || (c >= b'0' && c <= b'9') || c == b'_')
}

impl LimitsDecl {
    pub fn new() -> LimitsDecl {
        let r = random_bytes(8);
        let mut set = 0u64;
        for b in r {
            set = set * 256 + b as u64;
        }
        LimitsDecl { set, declared: Vec::new(), gates: Vec::new(), issues: Vec::new() }
    }

    /// A rate limit named `name` (lowercase letters, digits, `_`), counted per `key`.
    pub fn limit(&mut self, name: &'static str, key: KeyKind, algorithm: Algorithm, on_refusal: OnRefusal) -> LimitRef {
        self.declared.push(Declared { name, rule: Rule::Rate { key, algorithm, on_refusal }, capacity: DEFAULT_CAPACITY });
        LimitRef { set: self.set, index: self.declared.len() - 1 }
    }

    /// A sign-in lockout named `name`, counted per sign-in name (known or not).
    pub fn lockout(&mut self, name: &'static str, rule: LockoutRule) -> LockoutRef {
        self.declared.push(Declared { name, rule: Rule::Lockout(rule), capacity: DEFAULT_CAPACITY });
        LockoutRef { set: self.set, index: self.declared.len() - 1 }
    }

    /// How many keys a limit's table holds (default 4096, at most 1,048,576).
    pub fn limit_capacity(&mut self, limit: LimitRef, capacity: usize) {
        self.set_capacity(limit.set, limit.index, capacity);
    }

    pub fn lockout_capacity(&mut self, lockout: LockoutRef, capacity: usize) {
        self.set_capacity(lockout.set, lockout.index, capacity);
    }

    fn set_capacity(&mut self, set: u64, index: usize, capacity: usize) {
        if set != self.set || index >= self.declared.len() {
            self.issues.push(LimitIssue { limit: "?".to_string(), error: LimitError::ForeignHandle });
            return;
        }
        self.declared[index].capacity = capacity;
    }

    /// The protection a sign-in route needs: `per_ip` must be keyed by IP (alone or with
    /// the route).
    pub fn sign_in_gate(&mut self, per_ip: LimitRef, lockout: LockoutRef) -> SignInGate {
        if per_ip.set != self.set || lockout.set != self.set {
            self.issues.push(LimitIssue { limit: "sign_in_gate".to_string(), error: LimitError::ForeignHandle });
        } else if let Rule::Rate { key, .. } = &self.declared[per_ip.index].rule {
            if *key != KeyKind::Ip && *key != KeyKind::IpAndRoute {
                self.issues.push(LimitIssue { limit: self.declared[per_ip.index].name.to_string(), error: LimitError::GateNeedsIp });
            }
        }
        self.gates.push(GateDecl { per_ip: per_ip.index, lockout: lockout.index });
        SignInGate { set: self.set, per_ip: per_ip.index, lockout: lockout.index }
    }

    /// The limits, ready, with the system clock; or every problem with its code.
    pub fn build(self) -> Result<Limits, Vec<LimitIssue>> {
        self.build_with_clock(Arc::new(SystemClock))
    }

    /// The same with an injected clock (tests use `ManualClock`).
    pub fn build_with_clock(self, clock: Arc<dyn Clock>) -> Result<Limits, Vec<LimitIssue>> {
        let mut issues = self.issues;
        let mut tables = Vec::new();
        for (i, d) in self.declared.iter().enumerate() {
            if !valid_name(d.name) {
                issues.push(LimitIssue { limit: d.name.to_string(), error: LimitError::InvalidName });
            }
            if self.declared[..i].iter().any(|e| e.name == d.name) {
                issues.push(LimitIssue { limit: d.name.to_string(), error: LimitError::DuplicateName });
            }
            let params = match &d.rule {
                Rule::Rate { algorithm, .. } => algorithm.params(),
                Rule::Lockout(rule) => rule.params(),
            };
            match params {
                Err(e) => issues.push(LimitIssue { limit: d.name.to_string(), error: LimitError::from_params(e) }),
                Ok(p) => match Table::new(p, d.capacity) {
                    Ok(t) => tables.push(Mutex::new(t)),
                    Err(e) => issues.push(LimitIssue { limit: d.name.to_string(), error: LimitError::from_params(e) }),
                },
            }
        }
        if !issues.is_empty() {
            return Err(issues);
        }
        let name_key = Hmac::new(&random_bytes(32));
        Ok(Limits { set: self.set, declared: self.declared, gates: self.gates, tables, clock, name_key })
    }
}

// ---------------------------------------------------------------- the clock

/// Where the limiter reads the time, in milliseconds since the Unix epoch.
pub trait Clock: Send + Sync {
    fn now_ms(&self) -> u64;
}

pub struct SystemClock;

impl Clock for SystemClock {
    fn now_ms(&self) -> u64 {
        match std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH) {
            Ok(d) => d.as_millis() as u64,
            Err(_) => 0,
        }
    }
}

/// A clock a test sets by hand (it may also go backwards).
pub struct ManualClock {
    ms: Mutex<u64>,
}

impl ManualClock {
    pub fn new(ms: u64) -> Arc<ManualClock> {
        Arc::new(ManualClock { ms: Mutex::new(ms) })
    }
    pub fn set(&self, ms: u64) {
        if let Ok(mut g) = self.ms.lock() {
            *g = ms;
        }
    }
    pub fn advance(&self, ms: u64) {
        if let Ok(mut g) = self.ms.lock() {
            *g = g.saturating_add(ms);
        }
    }
}

impl Clock for ManualClock {
    fn now_ms(&self) -> u64 {
        match self.ms.lock() {
            Ok(g) => *g,
            Err(_) => 0,
        }
    }
}

// ---------------------------------------------------------------- who is asking

/// What the server knows about a request, from which a limit's key is made.
#[derive(Clone, Copy)]
pub struct Requester {
    ip: (u64, u64),
    route: Option<u64>,
    account: Option<u64>,
    principal: Option<u64>,
}

impl Requester {
    /// An IPv4 client (kept as its IPv4-mapped IPv6 address).
    pub fn ipv4(a: u8, b: u8, c: u8, d: u8) -> Requester {
        let low = 0xffff_0000_0000u64 | ((a as u64) << 24) | ((b as u64) << 16) | ((c as u64) << 8) | d as u64;
        Requester { ip: (0, low), route: None, account: None, principal: None }
    }
    /// An IPv6 client, as its two 64-bit halves.
    pub fn ipv6(high: u64, low: u64) -> Requester {
        Requester { ip: (high, low), route: None, account: None, principal: None }
    }
    /// The route's index in the router's table.
    pub fn on_route(mut self, route: u64) -> Requester {
        self.route = Some(route);
        self
    }
    /// The signed-in subject (from a verified session only).
    pub fn signed_in(mut self, principal: u64, account: u64) -> Requester {
        self.principal = Some(principal);
        self.account = Some(account);
        self
    }

    fn key(&self, kind: KeyKind) -> Option<Key> {
        match kind {
            KeyKind::Ip => Some(Key::ip(self.ip.0, self.ip.1)),
            KeyKind::IpAndRoute => self.route.map(|r| Key::ip_route(self.ip.0, self.ip.1, r)),
            KeyKind::Account => self.account.map(Key::account),
            KeyKind::Principal => self.principal.map(Key::principal),
        }
    }
}

// ---------------------------------------------------------------- refusals

/// Why a request was refused, with a stable code. The response body is the same for all.
#[derive(Clone, Copy, PartialEq, Debug)]
pub enum Cause {
    RateLimited,
    TableFull,
    LockedOut,
    /// The limit's key needs a part the request lacks (an account-keyed limit on a route
    /// with no session): refused, never let through.
    KeyUnavailable,
}

impl Cause {
    pub fn code(self) -> &'static str {
        match self {
            Cause::RateLimited => "rate_limited",
            Cause::TableFull => "table_full",
            Cause::LockedOut => "locked_out",
            Cause::KeyUnavailable => "key_unavailable",
        }
    }
}

/// A refused request: a status, a typed `Retry-After`, and a body that is the same for
/// every cause (so a client cannot tell a locked name from a busy table or an unknown name).
pub struct Refusal {
    limit: &'static str,
    cause: Cause,
    status: u16,
    retry_after: RetryAfter,
}

impl Refusal {
    pub fn status(&self) -> u16 {
        self.status
    }
    pub fn cause(&self) -> Cause {
        self.cause
    }
    /// The declared name of the limit that refused (for logs; never sent).
    pub fn limit(&self) -> &'static str {
        self.limit
    }
    pub fn retry_after(&self) -> RetryAfter {
        self.retry_after
    }
    /// `("Retry-After", "<seconds>")`.
    pub fn retry_after_header(&self) -> (&'static str, String) {
        ("Retry-After", format!("{}", self.retry_after.seconds()))
    }
    /// `{"err":"rate_limited","retry_after":N}`, the same for every cause.
    pub fn body_json(&self) -> Vec<u8> {
        cascabel_json::encode(&Json::Object(vec![
            member("err", Json::Str(b"rate_limited".to_vec())),
            member("retry_after", Json::Number(Number::from_u64(self.retry_after.seconds()))),
        ]))
    }
}

fn member(key: &str, value: Json) -> Member {
    Member { key: key.as_bytes().to_vec(), value }
}

fn refusal_of(limit: &'static str, decision: &Decision, status: u16) -> Option<Refusal> {
    let retry_after = decision.retry_after()?;
    let cause = match decision.reason() {
        Some(Reason::TableFull) => Cause::TableFull,
        Some(Reason::LockedOut) => Cause::LockedOut,
        _ => Cause::RateLimited,
    };
    Some(Refusal { limit, cause, status, retry_after })
}

/// A refusal for a request whose key cannot be made: retry after a minute.
fn key_unavailable(limit: &'static str, status: u16) -> Refusal {
    Refusal { limit, cause: Cause::KeyUnavailable, status, retry_after: RetryAfter::at_least(60) }
}

// ---------------------------------------------------------------- the running limits

/// Evidence that a sign-in passed a declared `SignInGate` and its password matched. Only
/// `Limits::sign_in_succeeded` makes one; the server's `start_session` is to require it
/// (docs/ratelimit.md, "Seams").
pub struct SignedIn {
    _gate: usize,
}

/// The limits of a running app: one table per declared limit, each behind a mutex, and
/// the clock. Shared between connection threads (`Arc<Limits>`).
pub struct Limits {
    set: u64,
    declared: Vec<Declared>,
    gates: Vec<GateDecl>,
    tables: Vec<Mutex<Table>>,
    clock: Arc<dyn Clock>,
    name_key: Hmac,
}

impl Limits {
    fn table(&self, index: usize) -> std::sync::MutexGuard<'_, Table> {
        match self.tables[index].lock() {
            Ok(g) => g,
            Err(_) => panic!("ratelimit: a table's lock is poisoned"),
        }
    }

    fn check_set(&self, set: u64, index: usize) {
        if set != self.set || index >= self.declared.len() {
            panic!("ratelimit: a handle from another declaration");
        }
    }

    /// Counts one request against `limit`. `Err` is the response to send.
    pub fn admit(&self, limit: LimitRef, who: &Requester) -> Result<(), Refusal> {
        self.check_set(limit.set, limit.index);
        let d = &self.declared[limit.index];
        let (kind, status) = match &d.rule {
            Rule::Rate { key, on_refusal, .. } => (*key, on_refusal.status()),
            Rule::Lockout(_) => panic!("ratelimit: a lockout used as a rate limit"),
        };
        let key = match who.key(kind) {
            Some(k) => k,
            None => return Err(key_unavailable(d.name, status)),
        };
        let now = self.clock.now_ms();
        let decision = self.table(limit.index).admit(key, now);
        match refusal_of(d.name, &decision, status) {
            None => Ok(()),
            Some(r) => Err(r),
        }
    }

    fn name_key(&self, name: &[u8]) -> Key {
        let tag = self.name_key.tag(name);
        let mut h = 0u64;
        for &b in tag.iter().take(8) {
            h = h * 256 + b as u64;
        }
        Key::login_name(h)
    }

    /// Before checking a password: the per-IP limit, then the lockout of the typed name
    /// (known or not, hashed the same way). `Err` is the response to send, and the
    /// password must not be checked.
    /// The `Attempt` cannot be dropped: end it with `sign_in_failed` or `sign_in_succeeded`.
    pub fn begin_sign_in(&self, gate: SignInGate, who: &Requester, name: &[u8]) -> Result<Attempt, Refusal> {
        self.check_set(gate.set, gate.lockout);
        self.admit(LimitRef { set: gate.set, index: gate.per_ip }, who)?;
        let key = self.name_key(name);
        let now = self.clock.now_ms();
        let status = OnRefusal::TooManyRequests.status();
        let name = self.declared[gate.lockout].name;
        match self.table(gate.lockout).begin(key, now) {
            Ok(attempt) => Ok(attempt),
            Err(decision) => match refusal_of(name, &decision, status) {
                Some(r) => Err(r),
                None => panic!("ratelimit: a refused begin with no wait"),
            },
        }
    }

    /// After checking the password, when it did not match: the failure counts against the
    /// name. The answer to this attempt is "wrong name or password" either way; the result
    /// only reports whether the name is now locked (for logs).
    pub fn sign_in_failed(&self, gate: SignInGate, attempt: Attempt) -> Option<Refusal> {
        self.check_set(gate.set, gate.lockout);
        let now = self.clock.now_ms();
        let decision = self.table(gate.lockout).finished(attempt, false, now);
        refusal_of(self.declared[gate.lockout].name, &decision, OnRefusal::TooManyRequests.status())
    }

    /// After checking the password, when it matched: the name's failures are forgotten, and
    /// the result is the evidence a session needs (`SignedIn` has a private constructor, so
    /// a session cannot be started by code that did not pass a declared gate).
    pub fn sign_in_succeeded(&self, gate: SignInGate, attempt: Attempt) -> SignedIn {
        self.check_set(gate.set, gate.lockout);
        let now = self.clock.now_ms();
        let _ = self.table(gate.lockout).finished(attempt, true, now);
        SignedIn { _gate: gate.lockout }
    }

    /// How many keys a limit holds now (at most its capacity: proved).
    pub fn keys_held(&self, limit: LimitRef) -> usize {
        self.check_set(limit.set, limit.index);
        self.table(limit.index).len()
    }

    pub fn lockout_keys_held(&self, lockout: LockoutRef) -> usize {
        self.check_set(lockout.set, lockout.index);
        self.table(lockout.index).len()
    }

    // ------------------------------------------------------------ describe

    fn rows(&self) -> Vec<Row> {
        let mut rows = Vec::new();
        for d in self.declared.iter() {
            rows.push(row(d));
        }
        rows
    }

    /// The declaration as a Markdown table, for review.
    pub fn describe_markdown(&self) -> String {
        let mut out = String::from("| limit | kind | counted per | rule | guarantee | on refusal | capacity |\n|---|---|---|---|---|---|---|\n");
        for r in self.rows() {
            out.push_str(&format!(
                "| `{}` | {} | {} | {} | {} | {} | {} keys |\n",
                r.name, r.kind, r.per, r.rule, r.guarantee, r.on_refusal, r.capacity
            ));
        }
        if !self.gates.is_empty() {
            out.push_str("\n| sign-in gate | per IP | lockout | unknown names |\n|---|---|---|---|\n");
            for g in self.gates.iter() {
                out.push_str(&format!(
                    "| sign-in | `{}` | `{}` | counted and locked like known ones |\n",
                    self.declared[g.per_ip].name, self.declared[g.lockout].name
                ));
            }
        }
        out
    }

    /// The declaration as JSON, for tooling.
    pub fn describe_json(&self) -> Vec<u8> {
        let mut limits = Vec::new();
        for r in self.rows() {
            limits.push(Json::Object(vec![
                member("name", Json::Str(r.name.as_bytes().to_vec())),
                member("kind", Json::Str(r.kind_code.as_bytes().to_vec())),
                member("key", Json::Str(r.key_code.as_bytes().to_vec())),
                member("limit", Json::Number(Number::from_u64(r.limit))),
                member("period_ms", Json::Number(Number::from_u64(r.period_ms))),
                member("longest_ms", Json::Number(Number::from_u64(r.longest_ms))),
                member("forget_ms", Json::Number(Number::from_u64(r.forget_ms))),
                member("status", Json::Number(Number::from_u64(r.status as u64))),
                member("capacity", Json::Number(Number::from_u64(r.capacity as u64))),
                member("guarantee", Json::Str(r.guarantee.as_bytes().to_vec())),
            ]));
        }
        let mut gates = Vec::new();
        for g in self.gates.iter() {
            gates.push(Json::Object(vec![
                member("per_ip", Json::Str(self.declared[g.per_ip].name.as_bytes().to_vec())),
                member("lockout", Json::Str(self.declared[g.lockout].name.as_bytes().to_vec())),
            ]));
        }
        cascabel_json::encode(&Json::Object(vec![member("limits", Json::Array(limits)), member("sign_in_gates", Json::Array(gates))]))
    }
}

struct Row {
    name: &'static str,
    kind: &'static str,
    kind_code: &'static str,
    per: &'static str,
    key_code: &'static str,
    rule: String,
    guarantee: String,
    on_refusal: String,
    status: u16,
    capacity: usize,
    limit: u64,
    period_ms: u64,
    longest_ms: u64,
    forget_ms: u64,
}

fn row(d: &Declared) -> Row {
    match &d.rule {
        Rule::Rate { key, algorithm, on_refusal } => {
            let status = on_refusal.status();
            let refusal = format!("{}, Retry-After", status);
            match *algorithm {
                Algorithm::SlidingWindow { limit, window } => Row {
                    name: d.name,
                    kind: "sliding window",
                    kind_code: "sliding_window",
                    per: key.label(),
                    key_code: key.code(),
                    rule: format!("{} per {}", limit, window.text()),
                    guarantee: format!("at most {} in any {} per key (proved)", limit, window.text()),
                    on_refusal: refusal,
                    status,
                    capacity: d.capacity,
                    limit: limit as u64,
                    period_ms: window.ms,
                    longest_ms: 0,
                    forget_ms: 0,
                },
                Algorithm::TokenBucket { burst, refill_every } => Row {
                    name: d.name,
                    kind: "token bucket",
                    kind_code: "token_bucket",
                    per: key.label(),
                    key_code: key.code(),
                    rule: format!("burst {}, then 1 per {}", burst, refill_every.text()),
                    guarantee: format!("at most {} + (L - 1) / {} in any L per key (proved)", burst, refill_every.text()),
                    on_refusal: refusal,
                    status,
                    capacity: d.capacity,
                    limit: burst as u64,
                    period_ms: refill_every.ms,
                    longest_ms: 0,
                    forget_ms: 0,
                },
            }
        }
        Rule::Lockout(rule) => Row {
            name: d.name,
            kind: "lockout",
            kind_code: "lockout",
            per: "sign-in name",
            key_code: "sign_in_name",
            rule: format!(
                "after {} failures: {}, doubling to {}; forgotten after {}",
                rule.threshold,
                rule.first_lock.text(),
                rule.longest_lock.text(),
                rule.forget_after.text()
            ),
            guarantee: format!("a lock never lasts longer than {} (proved)", rule.longest_lock.text()),
            on_refusal: "429, Retry-After".to_string(),
            status: 429,
            capacity: d.capacity,
            limit: rule.threshold as u64,
            period_ms: rule.first_lock.ms,
            longest_ms: rule.longest_lock.ms,
            forget_ms: rule.forget_after.ms,
        },
    }
}

/// `n` bytes from the kernel's generator. Panics if it cannot be read.
fn random_bytes(n: usize) -> Vec<u8> {
    let mut out = vec![0u8; n];
    let mut file = match std::fs::File::open("/dev/urandom") {
        Ok(f) => f,
        Err(_) => panic!("cannot open /dev/urandom"),
    };
    if file.read_exact(&mut out).is_err() {
        panic!("cannot read /dev/urandom");
    }
    out
}
