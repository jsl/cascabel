//! Self-check of cascabel_jobs, the pure half (Rust dialect; run by jobs/check-with-rattle.sh
//! as `jobs_check`).
//!
//! What the proofs do not cover is checked here against independently written references:
//! that `month_day` is the Gregorian calendar (every day from 1970 to 2400), that
//! `Cron::matches` is cron's rule and `Cron::next_after` returns the *least* matching minute
//! (brute force), and a long random walk of the state machine against a reference model.
//! The proved properties are re-checked too, as a guard against a stale verified build.

use cascabel_jobs::{
    census, later, month_day, scoped_key_bytes, step, transition, valid_key, valid_local_key, valid_name, Backoff,
    Claim, Cron, Cursor, Event, FailReason, Field, Job, JobDecl, JobError, Payload, Schedule, ScopedKeyError, State,
    Unique, MAX_TIME_MS,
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

/// xorshift64*, for reproducible random inputs.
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

fn is_leap(y: u64) -> bool {
    (y % 4 == 0 && y % 100 != 0) || y % 400 == 0
}

fn month_len(y: u64, m: u64) -> u64 {
    match m {
        1 | 3 | 5 | 7 | 8 | 10 | 12 => 31,
        4 | 6 | 9 | 11 => 30,
        _ => {
            if is_leap(y) {
                29
            } else {
                28
            }
        }
    }
}

/// Reference cron rule, written from the crontab(5) description, over (minute, hour, day,
/// month, weekday) sets given as lists.
struct RefCron {
    minute: Vec<u64>,
    hour: Vec<u64>,
    day: Vec<u64>,
    month: Vec<u64>,
    weekday: Vec<u64>,
    day_star: bool,
    weekday_star: bool,
}

fn ref_matches(c: &RefCron, minute_index: u64, calendar: &[(u64, u64)]) -> bool {
    let days = minute_index / 1440;
    let mi = minute_index % 60;
    let h = (minute_index % 1440) / 60;
    let (m, d) = calendar[days as usize];
    let wd = (days + 4) % 7;
    if !c.minute.contains(&mi) || !c.hour.contains(&h) || !c.month.contains(&m) {
        return false;
    }
    let dom = c.day.contains(&d);
    let dow = c.weekday.contains(&wd);
    if c.day_star || c.weekday_star {
        dom && dow
    } else {
        dom || dow
    }
}

fn field_of(values: &[u64], star: bool) -> Field {
    if star {
        return Field::any();
    }
    let mut f = Field::at(values[0] as u8);
    for v in &values[1..] {
        f = f.or(Field::at(*v as u8));
    }
    f
}

fn pick(rng: &mut Rng, lo: u64, hi: u64, max_count: u64) -> Vec<u64> {
    let n = 1 + rng.below(max_count);
    let mut out = Vec::new();
    for _ in 0..n {
        let v = lo + rng.below(hi - lo + 1);
        if !out.contains(&v) {
            out.push(v);
        }
    }
    out
}

fn all(lo: u64, hi: u64) -> Vec<u64> {
    (lo..=hi).collect()
}

/// The reference state machine, written from the doc comments of `Job`.
#[derive(Clone, Copy, PartialEq)]
struct RefJob {
    state: u8,
    attempts: u32,
    max: u32,
    run_at: u64,
    lease_until: u64,
}

fn same(j: &Job, r: &RefJob) -> bool {
    j.state_code() == r.state && j.attempts() == r.attempts && j.max_attempts() == r.max && j.run_at() == r.run_at
        && j.lease_until() == r.lease_until
}

fn main() {
    let mut c = Checks { passed: 0, failed: 0 };

    // ---- error codes: stable, distinct, prefixed
    let errors = [
        JobError::BadName, JobError::BadAttempts, JobError::BadBackoff, JobError::BadTimeout, JobError::BadInterval,
        JobError::BadCron, JobError::DuplicateName, JobError::UnknownKind, JobError::KindMismatch, JobError::PayloadTooLarge,
        JobError::TablesMissing, JobError::BadRow, JobError::LeaseLost, JobError::StoreBusy, JobError::StoreFailed,
        JobError::Closed, JobError::ClockOutOfRange,
    ];
    let mut codes: Vec<&str> = Vec::new();
    for e in errors.iter() {
        let code = e.code();
        c.check(code.starts_with("jobs.") && !codes.contains(&code), code);
        codes.push(code);
    }
    c.check(JobError::LeaseLost.code() == "jobs.lease_lost", "lease_lost code");

    // ---- names
    for (name, ok) in [("send_invoice", true), ("a", true), ("a1_b2", true), ("", false), ("Send", false),
        ("1abc", false), ("a-b", false), ("a b", false), ("abcdefghijklmnopqrstuvwxyzabcdefghijklmnopqrstuvw", false),
        ("abcdefghijklmnopqrstuvwxyzabcdefghijklmnopqrstuv", true)]
    {
        c.check(valid_name(name) == ok, name);
    }

    // ---- time arithmetic
    c.check(later(10, 5) == 15, "later adds");
    c.check(later(MAX_TIME_MS - 1, 5) == MAX_TIME_MS, "later saturates");
    c.check(later(u64::MAX, 0) == MAX_TIME_MS, "later clamps a past-max time");

    // ---- backoff
    let exp = Backoff::exponential(1000, 60000).ok().unwrap();
    let want = [1000u64, 1000, 2000, 4000, 8000, 16000, 32000, 60000, 60000, 60000];
    for (n, w) in want.iter().enumerate() {
        c.check(exp.delay(n as u32) == *w, "exponential delay");
    }
    c.check(exp.delay(u32::MAX) == 60000, "exponential delay of a huge attempt is the cap");
    let lin = Backoff::linear(500, 2000).ok().unwrap();
    let want = [500u64, 500, 1000, 1500, 2000, 2000];
    for (n, w) in want.iter().enumerate() {
        c.check(lin.delay(n as u32) == *w, "linear delay");
    }
    c.check(lin.delay(u32::MAX) == 2000, "linear delay of a huge attempt is the cap");
    let fixed = Backoff::fixed(250).ok().unwrap();
    c.check(fixed.delay(1) == 250 && fixed.delay(99) == 250, "fixed delay");
    c.check(matches!(Backoff::fixed(0), Err(JobError::BadBackoff)), "fixed 0 refused");
    c.check(matches!(Backoff::exponential(5, 4), Err(JobError::BadBackoff)), "cap below base refused");
    c.check(matches!(Backoff::linear(1, 2592000001), Err(JobError::BadBackoff)), "cap past 30 days refused");
    let mut rng = Rng(0x9e3779b97f4a7c15);
    for _ in 0..20000 {
        let base = 1 + rng.below(100000);
        let cap = base + rng.below(2592000000 - base + 1);
        let b = match rng.below(3) {
            0 => Backoff::fixed(base),
            1 => Backoff::linear(base, cap),
            _ => Backoff::exponential(base, cap),
        }
        .ok()
        .unwrap();
        let n = rng.below(70) as u32;
        let d0 = b.delay(n);
        let d1 = b.delay(n + 1);
        c.check(b.base() <= d0 && d0 <= b.cap() && d0 <= d1, "backoff bounded and monotone");
    }

    // ---- declarations
    let decl: JobDecl<u64> = JobDecl::new("send_invoice", 5, exp, 30000, Unique::ByPayload).ok().unwrap();
    c.check(decl.name() == "send_invoice" && decl.max_attempts() == 5 && decl.timeout() == 30000, "decl fields");
    c.check(matches!(JobDecl::<u64>::new("Bad", 5, exp, 30000, Unique::No), Err(JobError::BadName)), "bad name");
    c.check(matches!(JobDecl::<u64>::new("x", 0, exp, 30000, Unique::No), Err(JobError::BadAttempts)), "0 attempts");
    c.check(matches!(JobDecl::<u64>::new("x", 1001, exp, 30000, Unique::No), Err(JobError::BadAttempts)), "1001 attempts");
    c.check(matches!(JobDecl::<u64>::new("x", 3, exp, 0, Unique::No), Err(JobError::BadTimeout)), "0 timeout");
    c.check(matches!(JobDecl::<u64>::new("x", 3, exp, 86400001, Unique::No), Err(JobError::BadTimeout)), "long timeout");

    // ---- payloads
    for v in [0u64, 1, 255, 256, u64::MAX, 0x0102030405060708] {
        let mut out = Vec::new();
        v.encode(&mut out);
        c.check(out.len() == 8 && u64::decode(&out) == Some(v), "u64 payload round trip");
    }
    let mut out = Vec::new();
    (7u64, u64::MAX).encode(&mut out);
    c.check(<(u64, u64)>::decode(&out) == Some((7, u64::MAX)), "pair payload round trip");
    c.check(u64::decode(&[1, 2, 3]).is_none() && <(u64, u64)>::decode(&[0; 15]).is_none(), "wrong length refused");

    // ---- the state machine against the reference, on a random walk
    let mut rng = Rng(42);
    let mut walks = 0u64;
    for _ in 0..2000 {
        let max = 1 + rng.below(6) as u32;
        let mut now = rng.below(1000);
        let mut job = Job::new(max, now).unwrap();
        let mut r = RefJob { state: 0, attempts: 0, max, run_at: now, lease_until: 0 };
        let b = Backoff::exponential(1 + rng.below(50), 200).ok().unwrap();
        for _ in 0..40 {
            now += rng.below(120);
            let before = job;
            match rng.below(5) {
                0 | 1 => {
                    let lease = 1 + rng.below(100);
                    let got = job.claim(now, lease);
                    let can = r.state == 0 && r.run_at <= now;
                    c.check(got.is_some() == can, "claim iff ready and due");
                    if let Some(j) = got {
                        r = RefJob { state: 1, attempts: r.attempts + 1, max, run_at: r.run_at, lease_until: now + lease };
                        c.check(same(&j, &r) && j.held_at(now), "claim result");
                        job = j;
                    }
                }
                2 => {
                    let j = job.reap(now);
                    if r.state == 1 && r.lease_until <= now {
                        r = if r.attempts < max {
                            RefJob { state: 0, run_at: now, lease_until: 0, ..r }
                        } else {
                            RefJob { state: 3, lease_until: 0, ..r }
                        };
                    }
                    c.check(same(&j, &r), "reap");
                    job = j;
                }
                _ => {
                    // A decision under the current token, or (one in four) a stale one.
                    let stale = rng.below(4) == 0;
                    let holder = if job.state_code() == 1 { Claim::granted(9, &job, b) } else { None };
                    let decision = match holder {
                        Some(claim) => match rng.below(3) {
                            0 => claim.complete(),
                            1 => claim.retry(),
                            _ => claim.fail(FailReason::Permanent),
                        },
                        None => {
                            let fake = Job::restore(1, 1, 5, 0, 1).unwrap();
                            Claim::granted(9, &fake, b).unwrap().complete()
                        }
                    };
                    let token = if stale { decision.attempt().wrapping_add(1) } else { decision.attempt() };
                    let applies = r.state == 1 && r.attempts == token && !stale;
                    let got = if stale {
                        // Re-make the same decision under a wrong token: a fresh claim of another job.
                        let other = Job::restore(1, (token % max.max(1)).max(1), max, 0, 1);
                        let d = match other {
                            Some(o) if o.attempts() != job.attempts() => Some(Claim::granted(9, &o, b).unwrap().complete()),
                            _ => None,
                        };
                        match d {
                            Some(d) => job.settle(&d, now),
                            None => None,
                        }
                    } else {
                        job.settle(&decision, now)
                    };
                    if !stale {
                        c.check(got.is_some() == (r.state == 1 && r.attempts == decision.attempt()), "settle iff token");
                    } else {
                        c.check(got.is_none(), "a stale token settles nothing");
                    }
                    if let (Some(j), true) = (got, applies) {
                        r = match decision.outcome() {
                            0 => RefJob { state: 2, lease_until: 0, ..r },
                            1 if r.attempts < max => RefJob { state: 0, run_at: now + b.delay(r.attempts), lease_until: 0, ..r },
                            _ => RefJob { state: 3, lease_until: 0, ..r },
                        };
                        c.check(same(&j, &r), "settle result");
                        job = j;
                    }
                }
            }
            c.check(job.attempts() <= job.max_attempts() && job.attempts() >= before.attempts(), "attempts bounded and grow");
            if before.held_at(now) {
                c.check(job.attempts() == before.attempts(), "a valid lease is never taken over");
            }
            walks += 1;
        }
    }
    c.check(walks == 80000, "random walk length");

    // ---- census and step: the number of jobs never changes
    let mut jobs: Vec<Job> = Vec::new();
    for i in 0..50u64 {
        jobs.push(Job::new(3, i).unwrap());
    }
    let mut rng = Rng(7);
    for _ in 0..5000 {
        let at = rng.below(55) as usize;
        let now = rng.below(100);
        let event = match rng.below(3) {
            0 => Event::Claim { now, lease_ms: 10 },
            1 => Event::Reap { now },
            _ => match jobs.get(at).and_then(|j| Claim::granted(1, j, exp)) {
                Some(claim) => Event::Settle { decision: claim.retry_after(5), now },
                None => Event::Reap { now },
            },
        };
        let next = step(&jobs, at, &event);
        let k = census(&next);
        let unchanged = (0..jobs.len()).all(|i| i == at || same(&next[i], &RefJob {
            state: jobs[i].state_code(), attempts: jobs[i].attempts(), max: jobs[i].max_attempts(),
            run_at: jobs[i].run_at(), lease_until: jobs[i].lease_until(),
        }));
        c.check(next.len() == 50 && k.ready + k.claimed + k.done + k.dead == 50 && unchanged, "step keeps every job");
        if at < jobs.len() {
            let t = transition(&jobs[at], &event);
            c.check(same(&next[at], &RefJob { state: t.state_code(), attempts: t.attempts(), max: t.max_attempts(),
                run_at: t.run_at(), lease_until: t.lease_until() }), "step applies transition");
        }
        jobs = next;
    }
    c.check(matches!(Job::new(3, 0).unwrap().state(), State::Ready), "new is ready");
    c.check(Job::restore(0, 3, 3, 0, 0).is_none(), "restore refuses a ready job with no attempt left");
    c.check(Job::restore(1, 0, 3, 0, 0).is_none(), "restore refuses a claimed job with no attempt used");
    c.check(Job::restore(4, 0, 3, 0, 0).is_none() && Job::restore(0, 0, 0, 0, 0).is_none(), "restore refuses bad codes");

    // ---- claims
    let held = Job::new(3, 0).unwrap().claim(0, 100).unwrap();
    let claim = Claim::granted(5, &held, exp).unwrap();
    c.check(claim.id() == 5 && claim.attempt() == 1 && !claim.is_last_attempt(), "claim fields");
    let s = claim.retry_after(1);
    c.check(s.outcome() == 1 && s.delay() == 1000 && s.code() == "retry", "retry_after is never sooner than the backoff");
    let s = Claim::granted(5, &held, exp).unwrap().retry_after(99999999999);
    c.check(s.delay() == 2592000000, "retry_after is at most 30 days");
    let s = Claim::granted(5, &held, exp).unwrap().fail(FailReason::BadPayload);
    c.check(s.outcome() == 2 && s.code() == "bad_payload", "fail code");
    let none = match Claim::granted(5, &Job::new(3, 0).unwrap(), exp) {
        Some(claim) => {
            let _settled = claim.complete();
            false
        }
        None => true,
    };
    c.check(none, "no claim on a ready job");
    let last = Job::new(1, 0).unwrap().claim(0, 10).unwrap();
    let lc = Claim::granted(1, &last, exp).unwrap();
    c.check(lc.is_last_attempt(), "last attempt");
    let s = lc.retry();
    c.check(matches!(last.settle(&s, 5).unwrap().state(), State::Dead), "a retry on the last attempt is dead");

    // ---- the calendar: every day from 1970-01-01 to 2400-12-31
    let mut calendar: Vec<(u64, u64)> = Vec::new();
    let mut ok = true;
    for y in 1970..2401u64 {
        for m in 1..13u64 {
            for d in 1..=month_len(y, m) {
                if month_day(calendar.len() as u64) != (m, d) {
                    if ok {
                        println!("calendar: day {} is {}-{}-{}, month_day says {:?}", calendar.len(), y, m, d, month_day(calendar.len() as u64));
                    }
                    ok = false;
                }
                calendar.push((m, d));
            }
        }
    }
    c.check(ok && calendar.len() == 157420, "month_day is the Gregorian calendar, 1970-2400");

    // ---- cron: refusals
    let any = Field::any;
    c.check(matches!(Cron::new(Field::at(60), any(), any(), any(), any()), Err(JobError::BadCron)), "minute 60 refused");
    c.check(matches!(Cron::new(any(), Field::at(24), any(), any(), any()), Err(JobError::BadCron)), "hour 24 refused");
    c.check(matches!(Cron::new(any(), any(), Field::at(0), any(), any()), Err(JobError::BadCron)), "day 0 refused");
    c.check(matches!(Cron::new(any(), any(), any(), Field::at(13), any()), Err(JobError::BadCron)), "month 13 refused");
    c.check(matches!(Cron::new(any(), any(), any(), any(), Field::at(7)), Err(JobError::BadCron)), "weekday 7 refused");
    c.check(matches!(Cron::new(any(), any(), any(), any(), Field::at(200)), Err(JobError::BadCron)), "weekday 200 refused");
    c.check(matches!(Cron::new(any(), any(), Field::between(5, 3), any(), any()), Err(JobError::BadCron)), "empty field refused");
    c.check(matches!(Cron::new(any(), any(), Field::at(30), Field::at(2), any()), Err(JobError::BadCron)), "30 February refused");
    c.check(Cron::new(Field::at(0), Field::at(0), Field::at(29), Field::at(2), any()).is_ok(), "29 February accepted");
    c.check(matches!(Cron::new(Field::every(0, 0, 59), any(), any(), any(), any()), Err(JobError::BadCron)), "step 0 refused");
    c.check(matches!(Cron::new(Field::every(0, 15, 63), any(), any(), any(), any()), Err(JobError::BadCron)), "*/15 past 59 refused");

    // "0 2 * * *": 02:00 every day.
    let nightly = Cron::new(Field::at(0), Field::at(2), any(), any(), any()).ok().unwrap();
    c.check(nightly.next_after(0) == Some(2 * 3600000), "0 2 * * * after the epoch");
    c.check(nightly.next_after(2 * 3600000) == Some(26 * 3600000), "0 2 * * * strictly after a tick");
    // "*/15 * * * *"
    let quarter = Cron::new(Field::every(0, 15, 59), any(), any(), any(), any()).ok().unwrap();
    c.check(quarter.next_after(1) == Some(900000) && quarter.next_after(899999) == Some(900000), "*/15");

    // ---- cron: random schedules against the reference and brute force
    let mut rng = Rng(2024);
    let mut compared = 0u64;
    for round in 0..300 {
        let rc = RefCron {
            minute: if round % 3 == 0 { all(0, 59) } else { pick(&mut rng, 0, 59, 4) },
            hour: if round % 2 == 0 { all(0, 23) } else { pick(&mut rng, 0, 23, 3) },
            day: pick(&mut rng, 1, 31, 3),
            month: if round % 4 == 0 { pick(&mut rng, 1, 12, 2) } else { all(1, 12) },
            weekday: pick(&mut rng, 0, 6, 2),
            day_star: round % 5 == 1,
            weekday_star: round % 5 == 2,
        };
        let cron = Cron::new(
            field_of(&rc.minute, rc.minute.len() == 60),
            field_of(&rc.hour, rc.hour.len() == 24),
            field_of(&rc.day, rc.day_star),
            field_of(&rc.month, rc.month.len() == 12),
            field_of(&rc.weekday, rc.weekday_star),
        );
        let rc = RefCron {
            day: if rc.day_star { all(1, 31) } else { rc.day.clone() },
            weekday: if rc.weekday_star { all(0, 6) } else { rc.weekday.clone() },
            ..rc
        };
        let cron = match cron {
            Ok(cron) => cron,
            Err(_) => continue,
        };
        // matches, minute by minute, over two random days
        for _ in 0..2 {
            let day = rng.below(150000);
            for mi in 0..1440 {
                let m = day * 1440 + mi;
                c.check(cron.matches(m) == ref_matches(&rc, m, &calendar), "cron matches the reference");
                compared += 1;
            }
        }
        // next_after is the least matching minute strictly after t (brute force up to a year)
        for _ in 0..3 {
            let t = rng.below(150000 * 86400000);
            let got = cron.next_after(t);
            let mut m = t / 60000 + 1;
            let limit = m + 366 * 1440;
            while m < limit && !ref_matches(&rc, m, &calendar) {
                m += 1;
            }
            if m < limit {
                c.check(got == Some(m * 60000), "next_after is the least match");
            } else {
                c.check(got.map_or(true, |g| g >= limit * 60000), "next_after finds none sooner");
            }
        }
    }
    c.check(compared > 500000, "cron comparisons");

    // ---- schedules and cursors
    c.check(matches!(Schedule::every(999), Err(JobError::BadInterval)), "interval under 1 s refused");
    c.check(matches!(Schedule::every(31622400001), Err(JobError::BadInterval)), "interval over 366 days refused");
    let minute = Schedule::every(60000).ok().unwrap();
    c.check(minute.next_after(0) == Some(60000) && minute.next_after(59999) == Some(60000)
        && minute.next_after(60000) == Some(120000), "every: next multiple");
    let mut cursor = Cursor::start(&minute, 30000);
    c.check(cursor.next() == 60000, "cursor start");
    let mut fired: Vec<u64> = Vec::new();
    let mut now = 30000u64;
    let mut rng = Rng(5);
    for _ in 0..10000 {
        now += rng.below(90000);
        let before = cursor.next();
        match cursor.poll(&minute, now) {
            Some(tick) => {
                c.check(tick == before && tick <= now && cursor.next() > now, "poll fires the due tick and moves past now");
                c.check(fired.last().map_or(true, |l| *l < tick), "ticks strictly increase");
                fired.push(tick);
            }
            None => c.check(cursor.next() == before && now < before, "poll waits"),
        }
    }
    let mut nc = Cursor::start(&Schedule::cron(nightly), 0);
    c.check(nc.poll(&Schedule::cron(nightly), 7200000) == Some(7200000) && nc.next() == 93600000, "cron cursor");
    c.check(nc.poll(&Schedule::cron(nightly), 7200000).is_none(), "the same tick never fires twice");

    // ---- scoped_key_bytes and valid_local_key
    c.check(!valid_local_key(b""), "empty local key refused");
    c.check(valid_local_key(b"a"), "single valid byte local key accepted");
    c.check(!valid_local_key(b"a b"), "space in local key refused");
    c.check(!valid_local_key(b"a/b"), "slash in local key refused");
    c.check(!valid_local_key(b"a\nb"), "newline in local key refused");
    c.check(!valid_local_key(b"a:b"), "colon in local key refused");
    c.check(!valid_local_key(b"a\0b"), "nul in local key refused");
    c.check(matches!(scoped_key_bytes(0, b"order-42"), Err(ScopedKeyError::InvalidAccount)), "account 0 refused");
    c.check(matches!(scoped_key_bytes(101, b""), Err(ScopedKeyError::InvalidLocalKey)), "empty local key refused by scoped_key_bytes");
    c.check(matches!(scoped_key_bytes(101, b"ord 42"), Err(ScopedKeyError::InvalidLocalKey)), "bad byte refused by scoped_key_bytes");
    c.check(matches!(scoped_key_bytes(1, b"ab"), Err(ScopedKeyError::KeyTooShort)), "t1_ab (5 bytes) refused as too short");
    let lo = scoped_key_bytes(1, b"abcde").ok().unwrap();
    c.check(lo == b"t1_abcde" && valid_key(&lo), "t1_abcde (8 bytes) accepted");
    let k59 = vec![b'a'; 59];
    let hi = scoped_key_bytes(101, &k59).ok().unwrap();
    c.check(hi.len() == 64 && valid_key(&hi), "t101_ + 59 (64 bytes) accepted");
    let k60 = vec![b'a'; 60];
    c.check(matches!(scoped_key_bytes(101, &k60), Err(ScopedKeyError::KeyTooLong)), "t101_ + 60 (65 bytes) refused");
    let k42 = vec![b'z'; 42];
    let umax = scoped_key_bytes(u64::MAX, &k42).ok().unwrap();
    c.check(umax.len() == 64 && valid_key(&umax) && umax.starts_with(b"t18446744073709551615_"), "u64::MAX + 42 accepted");
    let k43 = vec![b'z'; 43];
    c.check(matches!(scoped_key_bytes(u64::MAX, &k43), Err(ScopedKeyError::KeyTooLong)), "u64::MAX + 43 refused");
    let w1 = scoped_key_bytes(101, b"order-42").ok().unwrap();
    let w2 = scoped_key_bytes(202, b"order-42").ok().unwrap();
    c.check(w1 == b"t101_order-42" && w2 == b"t202_order-42" && w1 != w2, "t101 vs t202 distinct");
    let s1 = scoped_key_bytes(1, b"0_order42").ok().unwrap();
    let s2 = scoped_key_bytes(10, b"order42").ok().unwrap();
    c.check(s1 == b"t1_0_order42" && s2 == b"t10_order42" && s1 != s2, "t1_0_order42 vs t10_order42 distinct");

    println!("jobs self-check: {} passed, {} failed", c.passed, c.failed);
    if c.failed > 0 {
        std::process::exit(1);
    }
}
