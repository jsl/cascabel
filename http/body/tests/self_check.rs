//! Self-check of cascabel_http_body (Rust dialect; built as `http_body_check`). What the proofs
//! cover is in ../PROOF-STATUS.md; this checks the same behaviour at run time with counted checks:
//! hand cases, and random schedules of reads and consumes against a reference count.

use cascabel_http_body::{
    buffered_limit, stream_capacity, AggregateBudget, BodyLimit, CloseReason, Error, LeaseError,
    Pipe, RequestLease, CEILING, MAX_CAPACITY,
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

struct Rng(u64);

impl Rng {
    fn next(&mut self) -> u64 {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        self.0
    }
    fn below(&mut self, n: u64) -> u64 {
        if n == 0 { 0 } else { self.next() % n }
    }
}

fn invariant(p: &Pipe) -> bool {
    p.consumed() <= p.received()
        && p.received() <= p.declared()
        && p.buffered() <= p.capacity()
        && p.buffered() + p.consumed() == p.received()
        && p.capacity() >= 1
        && p.capacity() <= MAX_CAPACITY
        && p.buffered() <= p.reservation()
}

fn limits(c: &mut Checks) {
    c.check(BodyLimit::new(10).bytes() == 10, "BodyLimit keeps 10");
    c.check(BodyLimit::new(u64::MAX).bytes() == CEILING, "BodyLimit clamps to CEILING");
    c.check(BodyLimit::new(5).tighter(BodyLimit::new(3)).bytes() == 3, "tighter takes the smaller (other)");
    c.check(BodyLimit::new(2).tighter(BodyLimit::new(9)).bytes() == 2, "tighter takes the smaller (self)");
    let route = BodyLimit::new(1000);
    c.check(buffered_limit(route, 65536, 200).bytes() == 1000, "buffered_limit: route limit when the budget has room");
    c.check(buffered_limit(route, 1100, 200).bytes() == 900, "buffered_limit: what the budget leaves after the head");
    c.check(buffered_limit(route, 200, 200).bytes() == 0, "buffered_limit: 0 when the head fills the budget");
    c.check(buffered_limit(route, 100, 200).bytes() == 0, "buffered_limit: 0 when the head is over the budget");
    c.check(stream_capacity(16384, 65536, 300) == Ok(16384), "stream_capacity: wanted, when it fits");
    c.check(stream_capacity(65536, 65536, 300) == Ok(65236), "stream_capacity: what the budget leaves");
    c.check(stream_capacity(0, 65536, 300) == Ok(1), "stream_capacity: at least 1");
    c.check(stream_capacity(u64::MAX, u64::MAX, 0) == Ok(MAX_CAPACITY), "stream_capacity: at most MAX_CAPACITY");
    c.check(stream_capacity(100, 300, 300) == Err(Error::TooLarge), "stream_capacity: no room is TooLarge");
}

fn hand_cases(c: &mut Checks) {
    c.check(Pipe::open(11, BodyLimit::new(10), 4).err() == Some(Error::TooLarge), "open refuses a length above the limit");
    c.check(Error::TooLarge.status() == 413 && Error::TooLarge.code() == "body.too_large", "TooLarge is 413 body.too_large");
    c.check(Error::Truncated.status() == 400 && Error::Truncated.code() == "body.truncated", "Truncated is 400 body.truncated");
    c.check(Error::Overrun.status() == 500 && Error::Overrun.code() == "body.overrun", "Overrun is 500 body.overrun");
    let mut p = match Pipe::open(10, BodyLimit::new(10), 4) {
        Ok(p) => p,
        Err(_) => { c.check(false, "open accepts a length equal to the limit"); return; }
    };
    c.check(p.credit() == 4 && p.wants_read(), "fresh pipe: credit is the capacity");
    c.check(p.reservation() == 4, "reservation is min(declared, capacity)");
    c.check(p.accept(5) == Err(Error::Overrun), "accept above the credit is Overrun");
    c.check(p.received() == 0, "Overrun leaves the pipe unchanged");
    c.check(p.accept(4) == Ok(()), "accept up to the credit");
    c.check(p.credit() == 0 && !p.wants_read(), "full buffer: credit 0, stop reading (backpressure)");
    c.check(!p.is_complete() && p.end_of_input() == Err(Error::Truncated), "early end is Truncated");
    c.check(p.consume(3) == 3 && p.credit() == 3, "consuming frees credit");
    c.check(p.consume(100) == 1 && p.buffered() == 0, "consume takes at most what is buffered");
    c.check(p.accept(4) == Ok(()) && p.credit() == 0, "full again after reading the freed room");
    c.check(p.consume(4) == 4 && p.credit() == 2, "credit stops at the declared length");
    c.check(p.accept(2) == Ok(()) && p.is_complete() && !p.wants_read(), "complete at exactly the declared length");
    c.check(p.accept(1) == Err(Error::Overrun), "nothing past the declared length");
    c.check(p.end_of_input() == Ok(()), "end of input after a complete body is fine");
    c.check(!p.is_drained(), "not drained while bytes are buffered");
    c.check(p.consume(6) == 2 && p.is_drained(), "drained after the handler took every byte");
    let z = Pipe::open(0, BodyLimit::new(0), 0);
    c.check(match z { Ok(p) => p.is_complete() && p.capacity() == 1 && p.credit() == 0, Err(_) => false },
            "an empty body is complete at once; capacity clamps to 1");
    let big = Pipe::open(5, BodyLimit::new(5), u64::MAX);
    c.check(match big { Ok(p) => p.capacity() == MAX_CAPACITY && p.reservation() == 5, Err(_) => false },
            "capacity clamps to MAX_CAPACITY; reservation is the declared length when smaller");
}

/// Random schedules: the shell reads up to its credit (sometimes asking for more, which must be
/// refused), the handler consumes random amounts; the invariant holds at every step and the
/// body ends exactly at the declared length.
fn schedules(c: &mut Checks) {
    let mut rng = Rng(0x9e3779b97f4a7c15);
    let mut runs = 0u64;
    let mut ok_runs = 0u64;
    let mut stalls = 0u64;
    let mut overruns = 0u64;
    for _ in 0..2000 {
        let declared = rng.below(5000);
        let capacity = 1 + rng.below(700);
        let mut p = match Pipe::open(declared, BodyLimit::new(declared + rng.below(3)), capacity) {
            Ok(p) => p,
            Err(_) => { c.check(false, "open within limit"); continue; }
        };
        runs += 1;
        let mut good = true;
        let mut steps = 0;
        let mut handed = 0u64;
        while !p.is_drained() && steps < 100000 {
            steps += 1;
            if rng.below(3) == 0 {
                let credit = p.credit();
                let ask = rng.below(credit + 3);
                let before = p;
                match p.accept(ask) {
                    Ok(()) => good &= ask <= credit && p.received() == before.received() + ask,
                    Err(Error::Overrun) => { overruns += 1; good &= ask > credit && p == before; }
                    Err(_) => good = false,
                }
                if p.credit() == 0 && !p.is_complete() {
                    stalls += 1;
                    good &= !p.wants_read() && p.buffered() == p.capacity();
                }
            } else {
                let want = rng.below(400);
                let got = p.consume(want);
                handed += got;
                good &= got <= want && handed == p.consumed();
            }
            good &= invariant(&p);
            good &= p.wants_read() == (p.credit() > 0);
        }
        good &= p.is_complete() && p.received() == declared && handed == declared && p.end_of_input() == Ok(());
        if good { ok_runs += 1; }
    }
    c.check(runs == 2000 && ok_runs == runs, &format!("random schedules: {} of {} kept every bound", ok_runs, runs));
    c.check(stalls > 0 && overruns > 0, &format!("random schedules exercised backpressure ({} stalls) and overrun ({})", stalls, overruns));
}

fn budget_and_leases(c: &mut Checks) {
    let mut b = AggregateBudget::new(320);
    c.check(b.cap() == 320 && b.in_flight() == 0 && b.available() == 320, "AggregateBudget::new initializes empty");
    c.check(AggregateBudget::new(u64::MAX).cap() == CEILING, "AggregateBudget::new clamps to CEILING");
    c.check(b.try_reserve(100) && b.in_flight() == 100 && b.available() == 220, "try_reserve tracks reserved bytes");
    c.check(!b.try_reserve(221) && b.in_flight() == 100, "try_reserve refuses overrun without mutating");
    c.check(b.release(40) == 40 && b.in_flight() == 60, "release returns exact amount");
    c.check(b.release(100) == 60 && b.in_flight() == 0, "release clamps to in_flight");
    c.check(LeaseError::TooLarge.status() == 413 && LeaseError::TooLarge.code() == "body.too_large", "LeaseError::TooLarge is 413");
    c.check(LeaseError::AggregateExceeded.status() == 503 && LeaseError::AggregateExceeded.code() == "body.aggregate_exceeded", "LeaseError::AggregateExceeded is 503");
    c.check(LeaseError::Overrun.status() == 500 && LeaseError::Overrun.code() == "body.overrun", "LeaseError::Overrun is 500");

    let route = BodyLimit::new(256);
    // 1. Completion (exact fit 256, 2 chunks).
    let mut l1 = match RequestLease::admit(&mut b, route, 256, 100, 156, 156) {
        Ok(l) => l,
        Err(_) => { c.check(false, "admit exact fit 256"); return; }
    };
    c.check(b.in_flight() == 100 && l1.leased_bytes() == 100 && l1.body_bytes() == 0, "admit reserves head_bytes");
    c.check(l1.accept_body(&mut b, 80) == Ok(()) && b.in_flight() == 180, "accept_body chunk 1");
    c.check(l1.accept_body(&mut b, 77) == Err(LeaseError::Overrun) && b.in_flight() == 180, "accept_body overrun leaves budget unchanged");
    c.check(l1.accept_body(&mut b, 76) == Ok(()) && b.in_flight() == 256, "accept_body chunk 2");
    c.check(l1.consume_body(156) == 156 && l1.leased_bytes() == 256, "consume_body preserves reservation");
    c.check(l1.close(&mut b, CloseReason::Completed) == Ok(()) && b.in_flight() == 0, "Completed close releases all bytes");

    // 2. 413 TooLarge before admission.
    c.check(RequestLease::admit(&mut b, route, 256, 100, 157, 157).err() == Some(LeaseError::TooLarge) && b.in_flight() == 0, "admit 257 > 256 returns TooLarge with no budget change");
    c.check(RequestLease::admit(&mut b, route, 256, 257, 0, 16).err() == Some(LeaseError::TooLarge) && b.in_flight() == 0, "admit head > max_request_bytes returns TooLarge");

    // 3. Truncated (early EOF after 40 of 100 bytes).
    let mut l2 = match RequestLease::admit(&mut b, route, 256, 100, 100, 100) {
        Ok(l) => l,
        Err(_) => { c.check(false, "admit for truncation"); return; }
    };
    c.check(l2.accept_body(&mut b, 40) == Ok(()) && b.in_flight() == 140, "accept partial body before truncation");
    c.check(l2.close(&mut b, CloseReason::Truncated) == Err(Error::Truncated) && b.in_flight() == 0, "Truncated close returns Truncated and releases all bytes");

    // 4. Cancellation at full backpressure (credit == 0).
    let mut l3 = match RequestLease::admit(&mut b, route, 256, 100, 80, 10) {
        Ok(l) => l,
        Err(_) => { c.check(false, "admit for cancellation"); return; }
    };
    c.check(l3.accept_body(&mut b, 10) == Ok(()) && l3.credit() == 0 && b.in_flight() == 110, "backpressure credit == 0");
    c.check(l3.close(&mut b, CloseReason::Cancelled) == Ok(()) && b.in_flight() == 0, "Cancelled close returns Ok and releases all bytes");

    // 5. 503 aggregate saturation & recovery.
    let mut la = match RequestLease::admit(&mut b, route, 256, 100, 140, 140) {
        Ok(l) => l,
        Err(_) => { c.check(false, "admit saturating lease"); return; }
    };
    c.check(la.accept_body(&mut b, 140) == Ok(()) && b.in_flight() == 240, "saturating lease holds 240/320");
    c.check(RequestLease::admit(&mut b, route, 256, 160, 0, 16).err() == Some(LeaseError::AggregateExceeded) && b.in_flight() == 240, "503 AggregateExceeded leaves budget unchanged");
    c.check(la.close(&mut b, CloseReason::Cancelled) == Ok(()) && b.in_flight() == 0, "cancelling saturating lease frees all 240 bytes");
    let mut lc = match RequestLease::admit(&mut b, route, 256, 100, 156, 156) {
        Ok(l) => l,
        Err(_) => { c.check(false, "admit recovery lease"); return; }
    };
    c.check(lc.accept_body(&mut b, 156) == Ok(()) && lc.close(&mut b, CloseReason::Completed) == Ok(()) && b.in_flight() == 0, "recovery lease succeeds and releases all bytes");
}

fn main() {
    let mut c = Checks { passed: 0, failed: 0 };
    limits(&mut c);
    hand_cases(&mut c);
    schedules(&mut c);
    budget_and_leases(&mut c);
    println!("cascabel_http_body self-check: {} checks, {} failed", c.passed + c.failed, c.failed);
    if c.failed > 0 {
        std::process::exit(1);
    }
}
