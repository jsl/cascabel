//! Self-check of cascabel_ratelimit and its shell (Rust dialect; run as `ratelimit_check`).
//!
//! What the proofs do not cover is checked here, against references written independently
//! of the crate: the table (with eviction) against a per-key model over random traces, the
//! token bucket against a classic token counter, the shell's lock under many threads, the
//! clock stepping back, a full table, bursts at window edges, the lockout's backoff, the
//! declaration's error codes, the uniform refusal body, and the review table.
//! Prints `ratelimit_check: N passed, 0 failed`; exits 1 on any failure.

use std::sync::Arc;

use cascabel_ratelimit::{Key, Params, Reason, Table};
use cascabel_ratelimit_shell::{
    Algorithm, Cause, KeyKind, LimitError, LimitsDecl, LockoutRule, ManualClock, OnRefusal, Requester, Window,
};

struct Checks {
    passed: u64,
    failed: u64,
}

impl Checks {
    fn check(&mut self, ok: bool, what: &str) {
        if ok {
            self.passed += 1;
        } else {
            self.failed += 1;
            println!("FAIL {}", what);
        }
    }
}

/// xorshift64*, for reproducible random traces.
struct Rng(u64);

impl Rng {
    fn next(&mut self) -> u64 {
        self.0 ^= self.0 >> 12;
        self.0 ^= self.0 << 25;
        self.0 ^= self.0 >> 27;
        self.0.wrapping_mul(2685821657736338717)
    }
    fn below(&mut self, n: u64) -> u64 {
        self.next() % n
    }
}

fn table(p: Params, capacity: usize) -> Table {
    match Table::new(p, capacity) {
        Ok(t) => t,
        Err(e) => panic!("table: {}", e.code()),
    }
}

fn sliding(n: u32, w: u64) -> Params {
    match Params::sliding_window(n, w) {
        Ok(p) => p,
        Err(e) => panic!("params: {}", e.code()),
    }
}

fn bucket(b: u32, every: u64) -> Params {
    match Params::token_bucket(b, every) {
        Ok(p) => p,
        Err(e) => panic!("params: {}", e.code()),
    }
}

/// The reference for one key of a sliding window: every admitted time, admit when fewer
/// than `n` are inside `(t - w, t]`.
fn ref_sliding(admitted: &mut Vec<u64>, n: usize, w: u64, t: u64) -> bool {
    let inside = admitted.iter().filter(|&&x| t < x + w).count();
    if inside < n {
        admitted.push(t);
        true
    } else {
        false
    }
}

/// The reference for one key of a token bucket: a counter of milli-tokens (scaled by the
/// refill interval), full at first, refilled by elapsed time, one token per admission.
fn ref_bucket(state: &mut Option<(u64, u64)>, b: u64, every: u64, t: u64) -> bool {
    let full = b * every;
    let (mut tokens, last) = match *state {
        None => (full, t),
        Some(s) => s,
    };
    tokens = std::cmp::min(full, tokens + (t - last));
    let ok = tokens >= every;
    if ok {
        tokens -= every;
    }
    *state = Some((tokens, t));
    ok
}

/// Most admissions of one key inside any window `[s, s + w)`.
fn max_in_window(times: &[u64], w: u64) -> usize {
    let mut best = 0;
    for &s in times {
        let c = times.iter().filter(|&&x| x >= s && x < s + w).count();
        if c > best {
            best = c;
        }
    }
    best
}

fn differential(c: &mut Checks, seed: u64) {
    let mut rng = Rng(seed);
    let n = 1 + rng.below(6) as usize;
    let w = 1 + rng.below(50);
    let keys = 1 + rng.below(9);
    let capacity = 1 + rng.below(6) as usize;
    let use_bucket = rng.below(2) == 1;
    let p = if use_bucket { bucket(n as u32, w) } else { sliding(n as u32, w) };
    let mut t = table(p, capacity);
    let mut model_s: Vec<Vec<u64>> = (0..keys).map(|_| Vec::new()).collect();
    let mut model_b: Vec<Option<(u64, u64)>> = (0..keys).map(|_| None).collect();
    let mut now: u64 = 1000;
    let mut clock: u64 = 0;
    let mut agree = true;
    let mut over = false;
    let mut held_ok = true;
    for _ in 0..400 {
        // Mostly forward, sometimes backwards.
        let step = rng.below(30);
        if rng.below(10) == 0 && now > step {
            now -= step;
        } else {
            now += step / 3;
        }
        clock = std::cmp::max(clock, now);
        let k = rng.below(keys);
        let d = t.admit(Key::account(k), now);
        held_ok &= t.len() <= capacity;
        if let Some(Reason::TableFull) = d.reason() {
            continue;
        }
        let want = if use_bucket {
            ref_bucket(&mut model_b[k as usize], n as u64, w, clock)
        } else {
            ref_sliding(&mut model_s[k as usize], n, w, clock)
        };
        if d.allowed() != want {
            agree = false;
        }
        if !use_bucket && max_in_window(&model_s[k as usize], w) > n {
            over = true;
        }
    }
    c.check(agree, &format!("seed {}: table (with eviction) agrees with the per-key reference", seed));
    c.check(!over, &format!("seed {}: never more than n in a window", seed));
    c.check(held_ok, &format!("seed {}: never more keys than capacity", seed));
}

fn edges(c: &mut Checks) {
    // 3 per 1000 ms: a burst at the end of one window and the start of the next.
    let mut t = table(sliding(3, 1000), 8);
    let k = Key::ip(0, 1);
    for i in 0..3 {
        c.check(t.admit(k, 999).allowed(), &format!("edge: admission {} at 999", i));
    }
    let r = t.admit(k, 1000);
    c.check(!r.allowed() && r.wait_ms() == 999, "edge: the 4th at 1000 is refused, wait 999 ms");
    c.check(!t.admit(k, 1998).allowed(), "edge: still refused at 1998 (999 + 1000 is outside)");
    let mut admitted = 0;
    for _ in 0..5 {
        if t.admit(k, 1999).allowed() {
            admitted += 1;
        }
    }
    c.check(admitted == 3, "edge: exactly 3 at 1999, when the first three have left");
    match r.retry_after() {
        Some(ra) => c.check(ra.seconds() == 1, "edge: Retry-After rounds 999 ms up to 1 s"),
        None => c.check(false, "edge: a refusal has a Retry-After"),
    }
}

fn backwards(c: &mut Checks) {
    let mut t = table(sliding(2, 100), 4);
    let k = Key::principal(7);
    c.check(t.admit(k, 5000).allowed() && t.admit(k, 5000).allowed(), "backwards: two at 5000");
    c.check(!t.admit(k, 10).allowed(), "backwards: a clock at 10 is read as 5000, refused");
    c.check(t.clock() == 5000, "backwards: the limiter's clock did not go back");
    c.check(t.admit(k, 5100).allowed(), "backwards: admitted at 5100");
    // The token bucket: going back never refills.
    let mut b = table(bucket(1, 100), 4);
    c.check(b.admit(k, 1000).allowed(), "backwards bucket: first");
    c.check(!b.admit(k, 0).allowed() && !b.admit(k, 1050).allowed(), "backwards bucket: no refill from a step back");
    c.check(b.admit(k, 1100).allowed(), "backwards bucket: refilled at 1100");
}

fn full_table(c: &mut Checks) {
    let mut t = table(sliding(1, 10000), 4);
    for k in 0..4 {
        c.check(t.admit(Key::account(k), 0).allowed(), &format!("full: key {} admitted", k));
    }
    let d = t.admit(Key::account(99), 2000);
    c.check(matches!(d.reason(), Some(Reason::TableFull)), "full: a fifth key is refused (table_full)");
    c.check(d.wait_ms() == 8000, "full: it waits until the oldest key is idle");
    c.check(t.len() == 4, "full: still 4 keys");
    c.check(!t.admit(Key::account(0), 2000).allowed(), "full: a busy key is not forgotten");
    c.check(t.admit(Key::account(99), 10000).allowed(), "full: once a key is idle, the new key takes its slot");
    c.check(t.len() == 4, "full: still 4 keys after taking a slot");
    c.check(t.admit(Key::account(1), 10000).allowed(), "full: an evicted key starts fresh, exactly as it would have");
}

fn retry_honest(c: &mut Checks) {
    let mut rng = Rng(77);
    let mut honest = true;
    for _ in 0..2000 {
        let n = 1 + rng.below(4) as u32;
        let w = 1 + rng.below(5000);
        let p = if rng.below(2) == 0 { sliding(n, w) } else { bucket(n, w) };
        let mut t = table(p, 2);
        let k = Key::ip(1, 2);
        let mut now = rng.below(1000);
        let mut d = t.admit(k, now);
        while d.allowed() {
            now += rng.below(3);
            d = t.admit(k, now);
        }
        let wait = d.wait_ms();
        let seconds = match d.retry_after() {
            Some(r) => r.seconds(),
            None => 0,
        };
        honest &= seconds * 1000 >= wait && seconds * 1000 < wait + 1000;
        honest &= t.admit(k, now + wait).allowed();
    }
    c.check(honest, "retry: 2000 refusals, each admitted exactly at its wait, Retry-After rounds up");
}

fn lockout(c: &mut Checks) {
    let clock = ManualClock::new(1_000_000);
    let mut decl = LimitsDecl::new();
    let per_ip = decl.limit("sign_in_ip", KeyKind::Ip, Algorithm::sliding_window(1000, Window::minutes(1)), OnRefusal::TooManyRequests);
    let lock = decl.lockout("sign_in_name", LockoutRule::new(3, Window::seconds(1), Window::seconds(8), Window::hours(1)));
    let gate = decl.sign_in_gate(per_ip, lock);
    let limits = match decl.build_with_clock(clock.clone()) {
        Ok(l) => l,
        Err(_) => panic!("lockout decl"),
    };
    let who = Requester::ipv4(192, 0, 2, 1);
    let mut fail = |name: &[u8]| -> Option<u64> {
        match limits.begin_sign_in(gate, &who, name) {
            Err(r) => Some(r.retry_after().seconds() + 1000000),
            Ok(a) => limits.sign_in_failed(gate, a).map(|r| r.retry_after().seconds()),
        }
    };
    // Unknown and known names take the same path; "nobody" is unknown to any app.
    for name in [b"alice".as_slice(), b"nobody".as_slice()] {
        let r1 = fail(name);
        let r2 = fail(name);
        let r3 = fail(name);
        c.check(r1.is_none() && r2.is_none() && r3 == Some(1), "lockout: third failure locks for 1 s");
        c.check(fail(name).map(|s| s > 1000000) == Some(true), "lockout: locked, the password is not even tried");
        clock.advance(1000);
        c.check(fail(name) == Some(2), "lockout: next failure doubles to 2 s");
        clock.advance(2000);
        c.check(fail(name) == Some(4), "lockout: then 4 s");
        clock.advance(4000);
        c.check(fail(name) == Some(8), "lockout: then 8 s");
        clock.advance(8000);
        c.check(fail(name) == Some(8), "lockout: capped at the longest lock, 8 s");
        clock.advance(8000);
    }
    match limits.begin_sign_in(gate, &who, b"carol") {
        Ok(a) => {
            let _evidence = limits.sign_in_succeeded(gate, a);
            c.check(true, "lockout: a success yields SignedIn");
        }
        Err(_) => c.check(false, "lockout: carol is open"),
    }
    // A success forgets the failures.
    let _ = fail(b"dave");
    let _ = fail(b"dave");
    match limits.begin_sign_in(gate, &who, b"dave") {
        Ok(a) => {
            let _ = limits.sign_in_succeeded(gate, a);
        }
        Err(_) => c.check(false, "lockout: dave open after two failures"),
    }
    c.check(fail(b"dave").is_none() && fail(b"dave").is_none(), "lockout: after a success, two more failures do not lock");
    // Failures are forgotten after the forget window.
    let _ = fail(b"erin");
    let _ = fail(b"erin");
    clock.advance(3600 * 1000);
    c.check(fail(b"erin").is_none(), "lockout: failures older than an hour are forgotten");
    // Going backwards does not unlock.
    let _ = fail(b"frank");
    let _ = fail(b"frank");
    let _ = fail(b"frank");
    clock.set(0);
    c.check(fail(b"frank").map(|s| s > 1000000) == Some(true), "lockout: a clock set back does not unlock");
}

fn lockout_full(c: &mut Checks) {
    let p = match Params::lockout(1, 1000, 1000, 5000) {
        Ok(p) => p,
        Err(e) => panic!("params: {}", e.code()),
    };
    let mut t = table(p, 2);
    for k in 0..2 {
        match t.begin(Key::login_name(k), 0) {
            Ok(a) => c.check(!t.finished(a, false, 0).allowed(), "lockout full: one failure locks"),
            Err(_) => c.check(false, "lockout full: open"),
        }
    }
    match t.begin(Key::login_name(9), 10) {
        Ok(a) => {
            let _ = t.finished(a, false, 10);
            c.check(false, "lockout full: a new name is refused while every slot is busy");
        }
        Err(d) => c.check(
            matches!(d.reason(), Some(Reason::TableFull)) && d.wait_ms() == 4990,
            "lockout full: a new name is refused (table_full) until a name is forgotten",
        ),
    }
    match t.begin(Key::login_name(9), 5000) {
        Ok(a) => c.check(!t.finished(a, false, 5000).allowed() && t.len() == 2, "lockout full: once forgotten, the slot is reused"),
        Err(_) => c.check(false, "lockout full: open after forget"),
    }
}

fn threads(c: &mut Checks) {
    let clock = ManualClock::new(50_000);
    let mut decl = LimitsDecl::new();
    let api = decl.limit("api", KeyKind::Principal, Algorithm::sliding_window(25, Window::minutes(1)), OnRefusal::TooManyRequests);
    let tb = decl.limit("bulk", KeyKind::Ip, Algorithm::token_bucket(40, Window::seconds(1)), OnRefusal::ServiceUnavailable);
    let limits = match decl.build_with_clock(clock.clone()) {
        Ok(l) => Arc::new(l),
        Err(_) => panic!("threads decl"),
    };
    let mut handles = Vec::new();
    for th in 0..16u64 {
        let limits = limits.clone();
        handles.push(std::thread::spawn(move || {
            let mut admitted = [0u64; 4];
            for i in 0..2000u64 {
                let user = (i + th) % 3;
                let who = Requester::ipv4(10, 0, 0, (user + 1) as u8).signed_in(user + 1, 1);
                if limits.admit(api, &who).is_ok() {
                    admitted[user as usize] += 1;
                }
                if limits.admit(tb, &who).is_ok() {
                    admitted[3] += 1;
                }
            }
            admitted
        }));
    }
    let mut total = [0u64; 4];
    for h in handles {
        match h.join() {
            Ok(a) => {
                for i in 0..4 {
                    total[i] += a[i];
                }
            }
            Err(_) => c.check(false, "threads: join"),
        }
    }
    c.check(total[0] == 25 && total[1] == 25 && total[2] == 25, "threads: 16 threads x 2000 requests, exactly 25 per user");
    c.check(total[3] == 120, "threads: token bucket, exactly 40 per IP for 3 IPs with the clock still");
    clock.advance(1000);
    let who = Requester::ipv4(10, 0, 0, 1);
    c.check(limits.admit(tb, &who).is_ok() && limits.admit(tb, &who).is_err(), "threads: one more token after 1 s");
    match limits.admit(tb, &who) {
        Err(r) => c.check(r.status() == 503, "threads: declared 503 on refusal"),
        Ok(_) => c.check(false, "threads: refused"),
    }
}

fn declarations(c: &mut Checks) {
    let mut decl = LimitsDecl::new();
    let _ = decl.limit("Bad Name", KeyKind::Ip, Algorithm::sliding_window(1, Window::seconds(1)), OnRefusal::TooManyRequests);
    let _ = decl.limit("dup", KeyKind::Ip, Algorithm::sliding_window(1, Window::seconds(1)), OnRefusal::TooManyRequests);
    let _ = decl.limit("dup", KeyKind::Ip, Algorithm::sliding_window(1, Window::seconds(1)), OnRefusal::TooManyRequests);
    let _ = decl.limit("zero", KeyKind::Ip, Algorithm::sliding_window(0, Window::seconds(1)), OnRefusal::TooManyRequests);
    let _ = decl.limit("huge", KeyKind::Ip, Algorithm::sliding_window(5000, Window::seconds(1)), OnRefusal::TooManyRequests);
    let _ = decl.limit("instant", KeyKind::Ip, Algorithm::token_bucket(5, Window::millis(0)), OnRefusal::TooManyRequests);
    let _ = decl.limit("forever", KeyKind::Ip, Algorithm::token_bucket(5, Window::hours(24 * 365)), OnRefusal::TooManyRequests);
    let _ = decl.lockout("order", LockoutRule::new(3, Window::minutes(5), Window::minutes(1), Window::hours(1)));
    let per_account = decl.limit("per_account", KeyKind::Account, Algorithm::sliding_window(1, Window::seconds(1)), OnRefusal::TooManyRequests);
    let ok_lock = decl.lockout("ok_lock", LockoutRule::new(3, Window::seconds(1), Window::minutes(1), Window::hours(1)));
    decl.lockout_capacity(ok_lock, 0);
    let _ = decl.sign_in_gate(per_account, ok_lock);
    let codes: Vec<String> = match decl.build() {
        Ok(_) => Vec::new(),
        Err(issues) => issues.iter().map(|i| format!("{}:{}", i.limit, i.code())).collect(),
    };
    for want in [
        "Bad Name:invalid_name",
        "dup:duplicate_name",
        "zero:limit_zero",
        "huge:limit_too_large",
        "instant:period_zero",
        "forever:period_too_long",
        "order:lock_order",
        "ok_lock:capacity_zero",
        "per_account:gate_needs_ip",
    ] {
        c.check(codes.iter().any(|x| x == want), &format!("declaration: reports {}", want));
    }
    c.check(codes.len() == 9, &format!("declaration: exactly 9 issues, all at once (got {})", codes.len()));
    c.check(LimitError::DuplicateName.code() == "duplicate_name", "declaration: codes are stable strings");
}

fn refusals(c: &mut Checks) {
    let clock = ManualClock::new(0);
    let mut decl = LimitsDecl::new();
    let mine = decl.limit("mine", KeyKind::Principal, Algorithm::sliding_window(1, Window::seconds(10)), OnRefusal::TooManyRequests);
    let tiny = decl.limit("tiny", KeyKind::IpAndRoute, Algorithm::sliding_window(1, Window::seconds(10)), OnRefusal::TooManyRequests);
    decl.limit_capacity(tiny, 1);
    let limits = match decl.build_with_clock(clock.clone()) {
        Ok(l) => l,
        Err(_) => panic!("refusals decl"),
    };
    let anon = Requester::ipv4(10, 1, 1, 1).on_route(2);
    let bodies: Vec<Vec<u8>> = [
        limits.admit(mine, &anon).err().map(|r| (r.cause(), r.body_json())),
        { let _ = limits.admit(tiny, &anon); limits.admit(tiny, &anon).err().map(|r| (r.cause(), r.body_json())) },
        limits.admit(tiny, &Requester::ipv4(10, 1, 1, 2).on_route(2)).err().map(|r| (r.cause(), r.body_json())),
    ]
    .into_iter()
    .map(|x| match x {
        Some((cause, body)) => {
            c.check(cause != Cause::LockedOut, "refusals: cause recorded");
            body
        }
        None => Vec::new(),
    })
    .collect();
    c.check(
        limits.admit(mine, &anon).err().map(|r| r.cause()) == Some(Cause::KeyUnavailable),
        "refusals: a principal-keyed limit without a session refuses (key_unavailable), never admits",
    );
    c.check(
        limits.admit(tiny, &Requester::ipv4(10, 1, 1, 3).on_route(2)).err().map(|r| r.cause()) == Some(Cause::TableFull),
        "refusals: a busy table of one refuses a new key (table_full)",
    );
    c.check(bodies[1] == b"{\"err\":\"rate_limited\",\"retry_after\":10}".to_vec(), "refusals: body of a rate-limited request");
    c.check(bodies[0] == b"{\"err\":\"rate_limited\",\"retry_after\":60}".to_vec(), "refusals: key_unavailable body has the same shape");
    c.check(bodies[2] == bodies[1], "refusals: table_full and rate_limited bodies are byte-identical");
    match limits.admit(tiny, &anon) {
        Err(r) => {
            let (name, value) = r.retry_after_header();
            c.check(name == "Retry-After" && value == "10" && r.status() == 429, "refusals: 429 with Retry-After: 10");
        }
        Ok(_) => c.check(false, "refusals: still refused"),
    }
    let md = limits.describe_markdown();
    c.check(md.contains("| `mine` | sliding window | signed-in user | 1 per 10 s |"), "describe: Markdown row");
    let json = String::from_utf8(limits.describe_json()).unwrap_or_default();
    c.check(json.starts_with("{\"limits\":[{\"name\":\"mine\",\"kind\":\"sliding_window\",\"key\":\"principal\",\"limit\":1,\"period_ms\":10000"), "describe: JSON");
}

fn main() {
    let mut c = Checks { passed: 0, failed: 0 };
    let mut seed = 1u64;
    while seed <= 300 {
        differential(&mut c, seed * 7919);
        seed += 1;
    }
    edges(&mut c);
    backwards(&mut c);
    full_table(&mut c);
    retry_honest(&mut c);
    lockout(&mut c);
    lockout_full(&mut c);
    threads(&mut c);
    declarations(&mut c);
    refusals(&mut c);
    println!("ratelimit_check: {} passed, {} failed", c.passed, c.failed);
    if c.failed > 0 {
        std::process::exit(1);
    }
}
