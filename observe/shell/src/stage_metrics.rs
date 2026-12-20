//! Opt-in, zero-PII monotonic stage-latency telemetry for mixed-load tail attribution.
//!
//! Design invariants:
//! - **Disabled by default:** `StageMetrics::new()` initializes `enabled` to `false`.
//!   When disabled, `record_*` and `start_timer` perform a single relaxed atomic load
//!   and branch with zero histogram writes and zero heap allocations.
//! - **Closed enums only:** Series are indexed strictly by `RouteKind` (2 values) and
//!   `Stage` (8 values). No raw URLs, user/tenant/request IDs, or caller-supplied strings
//!   are accepted anywhere in this API.
//! - **Bounded fixed memory:** Each `(RouteKind, Stage)` pair owns one fixed-size
//!   128-bucket log-linear histogram (4 linear sub-buckets per power-of-2 octave from
//!   1024 ns to ~55 min, plus an overflow bucket). Total histogram storage is
//!   2 * 8 * 128 * 8 = 16 KiB (+ metadata atomics) and never grows or allocates on the
//!   record path.
//! - **Monotonic clock:** Duration helpers take `std::time::Instant`. Reversed spans
//!   (`end < start`) are counted in `dropped` rather than wrapping or panicking.

use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::time::{Duration, Instant};

/// Closed route classification (no dynamic paths or query strings).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RouteKind {
    Read = 0,
    Write = 1,
}

pub const ROUTE_COUNT: usize = 2;

impl RouteKind {
    pub const ALL: [RouteKind; ROUTE_COUNT] = [RouteKind::Read, RouteKind::Write];

    pub fn index(self) -> usize {
        self as usize
    }

    pub fn as_str(self) -> &'static str {
        match self {
            RouteKind::Read => "read",
            RouteKind::Write => "write",
        }
    }
}

/// Closed pipeline stage classification.
///
/// `ScheduledLateness` measures actual start minus scheduled send time separately from
/// observed service time (`ResponseComplete`) and internal lock/DB waits.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Stage {
    ScheduledLateness = 0,
    AcceptWait = 1,
    DispatchQueue = 2,
    StateLockWait = 3,
    StateLockHold = 4,
    DbTicketWait = 5,
    SqlCommit = 6,
    ResponseComplete = 7,
}

pub const STAGE_COUNT: usize = 8;

impl Stage {
    pub const ALL: [Stage; STAGE_COUNT] = [
        Stage::ScheduledLateness,
        Stage::AcceptWait,
        Stage::DispatchQueue,
        Stage::StateLockWait,
        Stage::StateLockHold,
        Stage::DbTicketWait,
        Stage::SqlCommit,
        Stage::ResponseComplete,
    ];

    pub fn index(self) -> usize {
        self as usize
    }

    pub fn as_str(self) -> &'static str {
        match self {
            Stage::ScheduledLateness => "scheduled_lateness",
            Stage::AcceptWait => "accept_wait",
            Stage::DispatchQueue => "dispatch_queue",
            Stage::StateLockWait => "state_lock_wait",
            Stage::StateLockHold => "state_lock_hold",
            Stage::DbTicketWait => "db_ticket_wait",
            Stage::SqlCommit => "sql_commit",
            Stage::ResponseComplete => "response_complete",
        }
    }
}

/// Fixed number of histogram buckets per `(RouteKind, Stage)`.
///
/// - Bucket `0`: `[0, 1024)` ns
/// - Buckets `1..=126`: 4 linear sub-buckets per power-of-2 octave starting at 1024 ns
///   (relative bucket width <= 25%, upper bound of bucket 126 is ~55 minutes).
/// - Bucket `127`: overflow `[3_298_534_883_328 ns, u64::MAX]`.
pub const NUM_BUCKETS: usize = 128;

const BASE_MSB: u32 = 10; // 2^10 = 1024 ns
const SUB_BITS: u32 = 2; // 4 linear sub-buckets per octave

/// Maps a nanosecond duration to its fixed bucket index in `0..NUM_BUCKETS`.
#[inline]
pub fn bucket_index(ns: u64) -> usize {
    if ns < (1u64 << BASE_MSB) {
        return 0;
    }
    let msb = 63 - ns.leading_zeros();
    let octave = (msb - BASE_MSB) as usize;
    let sub = ((ns >> (msb - SUB_BITS)) & ((1u64 << SUB_BITS) - 1)) as usize;
    let idx = 1 + octave * (1usize << SUB_BITS) + sub;
    if idx >= NUM_BUCKETS - 1 {
        NUM_BUCKETS - 1
    } else {
        idx
    }
}

/// Exclusive upper bound in nanoseconds for `idx` (or `u64::MAX` for the overflow bucket).
#[inline]
pub fn bucket_upper_ns(idx: usize) -> u64 {
    if idx == 0 {
        return 1u64 << BASE_MSB;
    }
    if idx >= NUM_BUCKETS - 1 {
        return u64::MAX;
    }
    let k = (idx - 1) as u32;
    let octave = k >> SUB_BITS;
    let sub = (k & ((1u32 << SUB_BITS) - 1)) as u64;
    let msb = BASE_MSB + octave;
    let shift = msb - SUB_BITS;
    ((1u64 << SUB_BITS) + sub + 1) << shift
}

/// Converts a `Duration` to nanoseconds, saturating at `u64::MAX`.
#[inline]
pub fn duration_to_ns(d: Duration) -> u64 {
    let nanos = d.as_nanos();
    if nanos > u64::MAX as u128 {
        u64::MAX
    } else {
        nanos as u64
    }
}

struct StageHist {
    buckets: [AtomicU64; NUM_BUCKETS],
    count: AtomicU64,
    total_ns: AtomicU64,
    max_ns: AtomicU64,
    dropped: AtomicU64,
}

impl StageHist {
    fn new() -> StageHist {
        let buckets = std::array::from_fn(|_| AtomicU64::new(0));
        StageHist {
            buckets,
            count: AtomicU64::new(0),
            total_ns: AtomicU64::new(0),
            max_ns: AtomicU64::new(0),
            dropped: AtomicU64::new(0),
        }
    }

    #[inline]
    fn record(&self, ns: u64) {
        let idx = bucket_index(ns);
        self.buckets[idx].fetch_add(1, Ordering::Relaxed);
        self.count.fetch_add(1, Ordering::Relaxed);
        let mut cur = self.total_ns.load(Ordering::Relaxed);
        loop {
            let next = cur.saturating_add(ns);
            match self.total_ns.compare_exchange_weak(cur, next, Ordering::Relaxed, Ordering::Relaxed) {
                Ok(_) => {
                    if ns > u64::MAX - cur {
                        self.dropped.fetch_add(1, Ordering::Relaxed);
                    }
                    break;
                }
                Err(seen) => cur = seen,
            }
        }
        let mut cur = self.max_ns.load(Ordering::Relaxed);
        while ns > cur {
            match self.max_ns.compare_exchange_weak(cur, ns, Ordering::Relaxed, Ordering::Relaxed) {
                Ok(_) => break,
                Err(seen) => cur = seen,
            }
        }
    }

    #[inline]
    fn record_dropped(&self) {
        self.dropped.fetch_add(1, Ordering::Relaxed);
    }

    fn reset(&self) {
        for b in self.buckets.iter() {
            b.store(0, Ordering::Relaxed);
        }
        self.count.store(0, Ordering::Relaxed);
        self.total_ns.store(0, Ordering::Relaxed);
        self.max_ns.store(0, Ordering::Relaxed);
        self.dropped.store(0, Ordering::Relaxed);
    }

    fn snapshot(&self, route: RouteKind, stage: Stage) -> StageSnapshot {
        let mut buckets = [0u64; NUM_BUCKETS];
        let mut sum: u64 = 0;
        for i in 0..NUM_BUCKETS {
            let v = self.buckets[i].load(Ordering::Relaxed);
            buckets[i] = v;
            sum = sum.saturating_add(v);
        }
        let count = self.count.load(Ordering::Relaxed);
        let total_ns = self.total_ns.load(Ordering::Relaxed);
        let max_ns = self.max_ns.load(Ordering::Relaxed);
        let dropped = self.dropped.load(Ordering::Relaxed);
        let p50_ns = quantile_upper_ns(&buckets, sum, 50, 100, max_ns);
        let p95_ns = quantile_upper_ns(&buckets, sum, 95, 100, max_ns);
        let p99_ns = quantile_upper_ns(&buckets, sum, 99, 100, max_ns);
        StageSnapshot {
            route,
            stage,
            count,
            bucket_sum: sum,
            total_ns,
            dropped,
            max_ns,
            p50_ns,
            p95_ns,
            p99_ns,
            buckets,
        }
    }
}

fn quantile_upper_ns(buckets: &[u64; NUM_BUCKETS], total: u64, num: u64, den: u64, max_ns: u64) -> u64 {
    if total == 0 {
        return 0;
    }
    let target = total.saturating_mul(num).saturating_add(den - 1) / den;
    let rank = if target == 0 { 1 } else { target };
    let mut cum: u64 = 0;
    for i in 0..NUM_BUCKETS {
        cum = cum.saturating_add(buckets[i]);
        if cum >= rank {
            let upper = bucket_upper_ns(i);
            return if upper < max_ns { upper } else { max_ns };
        }
    }
    max_ns
}

struct RouteCounters {
    offered: AtomicU64,
    completed: AtomicU64,
    missed_starts: AtomicU64,
}

impl RouteCounters {
    fn new() -> RouteCounters {
        RouteCounters {
            offered: AtomicU64::new(0),
            completed: AtomicU64::new(0),
            missed_starts: AtomicU64::new(0),
        }
    }

    fn reset(&self) {
        self.offered.store(0, Ordering::Relaxed);
        self.completed.store(0, Ordering::Relaxed);
        self.missed_starts.store(0, Ordering::Relaxed);
    }

    fn snapshot(&self, route: RouteKind) -> RouteSnapshot {
        RouteSnapshot {
            route,
            offered: self.offered.load(Ordering::Relaxed),
            completed: self.completed.load(Ordering::Relaxed),
            missed_starts: self.missed_starts.load(Ordering::Relaxed),
        }
    }
}

/// Snapshot of request-level counters for one closed `RouteKind`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct RouteSnapshot {
    pub route: RouteKind,
    pub offered: u64,
    pub completed: u64,
    pub missed_starts: u64,
}

/// Snapshot of one `(RouteKind, Stage)` histogram and counters.
#[derive(Clone, Debug)]
pub struct StageSnapshot {
    pub route: RouteKind,
    pub stage: Stage,
    pub count: u64,
    pub bucket_sum: u64,
    pub total_ns: u64,
    pub dropped: u64,
    pub max_ns: u64,
    pub p50_ns: u64,
    pub p95_ns: u64,
    pub p99_ns: u64,
    pub buckets: [u64; NUM_BUCKETS],
}

/// Full point-in-time snapshot across all routes and stages.
#[derive(Clone, Debug)]
pub struct MetricsSnapshot {
    pub enabled: bool,
    pub routes: [RouteSnapshot; ROUTE_COUNT],
    pub stages: Vec<StageSnapshot>,
}

impl MetricsSnapshot {
    pub fn route(&self, route: RouteKind) -> RouteSnapshot {
        self.routes[route.index()]
    }

    pub fn stage(&self, route: RouteKind, stage: Stage) -> &StageSnapshot {
        &self.stages[route.index() * STAGE_COUNT + stage.index()]
    }

    pub fn total_offered(&self) -> u64 {
        self.routes[0].offered.saturating_add(self.routes[1].offered)
    }

    pub fn total_completed(&self) -> u64 {
        self.routes[0].completed.saturating_add(self.routes[1].completed)
    }

    pub fn total_missed_starts(&self) -> u64 {
        self.routes[0].missed_starts.saturating_add(self.routes[1].missed_starts)
    }

    /// Renders closed-enum Prometheus text exposition (zero PII, bounded series).
    pub fn to_prometheus(&self) -> Vec<u8> {
        let mut out = String::new();
        out.push_str("# HELP cascabel_stage_enabled Whether opt-in stage telemetry is currently enabled\n");
        out.push_str("# TYPE cascabel_stage_enabled gauge\n");
        out.push_str(&format!("cascabel_stage_enabled {}\n", if self.enabled { 1 } else { 0 }));

        out.push_str("# HELP cascabel_stage_requests_offered_total Requests offered by closed route kind\n");
        out.push_str("# TYPE cascabel_stage_requests_offered_total counter\n");
        for r in self.routes.iter() {
            out.push_str(&format!("cascabel_stage_requests_offered_total{{route=\"{}\"}} {}\n", r.route.as_str(), r.offered));
        }
        out.push_str("# HELP cascabel_stage_requests_completed_total Requests completed by closed route kind\n");
        out.push_str("# TYPE cascabel_stage_requests_completed_total counter\n");
        for r in self.routes.iter() {
            out.push_str(&format!("cascabel_stage_requests_completed_total{{route=\"{}\"}} {}\n", r.route.as_str(), r.completed));
        }
        out.push_str("# HELP cascabel_stage_missed_starts_total Scheduled starts exceeding lateness threshold\n");
        out.push_str("# TYPE cascabel_stage_missed_starts_total counter\n");
        for r in self.routes.iter() {
            out.push_str(&format!("cascabel_stage_missed_starts_total{{route=\"{}\"}} {}\n", r.route.as_str(), r.missed_starts));
        }

        out.push_str("# HELP cascabel_stage_samples_total Recorded stage samples\n");
        out.push_str("# TYPE cascabel_stage_samples_total counter\n");
        for s in self.stages.iter() {
            out.push_str(&format!(
                "cascabel_stage_samples_total{{route=\"{}\",stage=\"{}\"}} {}\n",
                s.route.as_str(), s.stage.as_str(), s.count
            ));
        }
        out.push_str("# HELP cascabel_stage_duration_ns_total Cumulative stage duration in nanoseconds\n");
        out.push_str("# TYPE cascabel_stage_duration_ns_total counter\n");
        for s in self.stages.iter() {
            out.push_str(&format!(
                "cascabel_stage_duration_ns_total{{route=\"{}\",stage=\"{}\"}} {}\n",
                s.route.as_str(), s.stage.as_str(), s.total_ns
            ));
        }
        out.push_str("# HELP cascabel_stage_dropped_total Dropped or anomalous stage samples\n");
        out.push_str("# TYPE cascabel_stage_dropped_total counter\n");
        for s in self.stages.iter() {
            out.push_str(&format!(
                "cascabel_stage_dropped_total{{route=\"{}\",stage=\"{}\"}} {}\n",
                s.route.as_str(), s.stage.as_str(), s.dropped
            ));
        }
        out.push_str("# HELP cascabel_stage_duration_ns Stage latency quantiles and max (upper-bounded ns)\n");
        out.push_str("# TYPE cascabel_stage_duration_ns gauge\n");
        for s in self.stages.iter() {
            let r = s.route.as_str();
            let st = s.stage.as_str();
            out.push_str(&format!("cascabel_stage_duration_ns{{route=\"{}\",stage=\"{}\",stat=\"p50\"}} {}\n", r, st, s.p50_ns));
            out.push_str(&format!("cascabel_stage_duration_ns{{route=\"{}\",stage=\"{}\",stat=\"p95\"}} {}\n", r, st, s.p95_ns));
            out.push_str(&format!("cascabel_stage_duration_ns{{route=\"{}\",stage=\"{}\",stat=\"p99\"}} {}\n", r, st, s.p99_ns));
            out.push_str(&format!("cascabel_stage_duration_ns{{route=\"{}\",stage=\"{}\",stat=\"max\"}} {}\n", r, st, s.max_ns));
        }
        out.into_bytes()
    }

    /// Compact Markdown table for human inspection.
    pub fn summary_markdown(&self) -> String {
        let mut out = String::new();
        out.push_str("| route | stage | count | dropped | total_ms | p50_ms | p95_ms | p99_ms | max_ms |\n");
        out.push_str("|---|---|---:|---:|---:|---:|---:|---:|---:|\n");
        for s in self.stages.iter() {
            out.push_str(&format!(
                "| {} | {} | {} | {} | {:.3} | {:.3} | {:.3} | {:.3} | {:.3} |\n",
                s.route.as_str(),
                s.stage.as_str(),
                s.count,
                s.dropped,
                s.total_ns as f64 / 1_000_000.0,
                s.p50_ns as f64 / 1_000_000.0,
                s.p95_ns as f64 / 1_000_000.0,
                s.p99_ns as f64 / 1_000_000.0,
                s.max_ns as f64 / 1_000_000.0,
            ));
        }
        out
    }
}

/// Opt-in, fixed-memory, lock-free stage-latency recorder.
///
/// Always starts **disabled** when created with `StageMetrics::new()`.
pub struct StageMetrics {
    enabled: AtomicBool,
    routes: [RouteCounters; ROUTE_COUNT],
    stages: Box<[StageHist]>,
}

impl StageMetrics {
    /// Creates a new recorder in the **disabled** state.
    pub fn new() -> StageMetrics {
        StageMetrics::with_enabled(false)
    }

    /// Creates a new recorder with explicit initial enabled flag.
    pub fn with_enabled(enabled: bool) -> StageMetrics {
        let mut v = Vec::with_capacity(ROUTE_COUNT * STAGE_COUNT);
        for _ in 0..(ROUTE_COUNT * STAGE_COUNT) {
            v.push(StageHist::new());
        }
        StageMetrics {
            enabled: AtomicBool::new(enabled),
            routes: [RouteCounters::new(), RouteCounters::new()],
            stages: v.into_boxed_slice(),
        }
    }

    #[inline]
    pub fn is_enabled(&self) -> bool {
        self.enabled.load(Ordering::Relaxed)
    }

    #[inline]
    pub fn set_enabled(&self, enabled: bool) {
        self.enabled.store(enabled, Ordering::Release);
    }

    #[inline]
    fn slot(&self, route: RouteKind, stage: Stage) -> &StageHist {
        &self.stages[route.index() * STAGE_COUNT + stage.index()]
    }

    /// Returns `Some(Instant::now())` when enabled, or `None` when disabled
    /// (single relaxed atomic load + branch, avoiding clock reads when off).
    #[inline]
    pub fn start_timer(&self) -> Option<Instant> {
        if self.enabled.load(Ordering::Relaxed) {
            Some(Instant::now())
        } else {
            None
        }
    }

    /// Finishes a timer returned by `start_timer()`. No-op when `started` is `None` or disabled.
    #[inline]
    pub fn finish_timer(&self, route: RouteKind, stage: Stage, started: Option<Instant>) {
        if let Some(start) = started {
            if self.enabled.load(Ordering::Relaxed) {
                self.slot(route, stage).record(duration_to_ns(start.elapsed()));
            }
        }
    }

    /// Records a pre-measured duration in nanoseconds.
    /// When disabled, performs only a single relaxed atomic load and returns.
    #[inline]
    pub fn record_ns(&self, route: RouteKind, stage: Stage, ns: u64) {
        if !self.enabled.load(Ordering::Relaxed) {
            return;
        }
        self.slot(route, stage).record(ns);
    }

    /// Records a `Duration` for `(route, stage)`.
    #[inline]
    pub fn record_duration(&self, route: RouteKind, stage: Stage, d: Duration) {
        if !self.enabled.load(Ordering::Relaxed) {
            return;
        }
        self.slot(route, stage).record(duration_to_ns(d));
    }

    /// Records elapsed monotonic time since `start`.
    #[inline]
    pub fn record_since(&self, route: RouteKind, stage: Stage, start: Instant) {
        if !self.enabled.load(Ordering::Relaxed) {
            return;
        }
        self.slot(route, stage).record(duration_to_ns(start.elapsed()));
    }

    /// Records `end - start`. If `end < start` (clock anomaly), increments `dropped`
    /// and returns `false` without panicking or wrapping.
    #[inline]
    pub fn record_span(&self, route: RouteKind, stage: Stage, start: Instant, end: Instant) -> bool {
        if !self.enabled.load(Ordering::Relaxed) {
            return true;
        }
        match end.checked_duration_since(start) {
            Some(d) => {
                self.slot(route, stage).record(duration_to_ns(d));
                true
            }
            None => {
                self.slot(route, stage).record_dropped();
                false
            }
        }
    }

    /// Explicitly counts a dropped sample (e.g. caller saturation/skip while enabled).
    #[inline]
    pub fn record_dropped(&self, route: RouteKind, stage: Stage) {
        if !self.enabled.load(Ordering::Relaxed) {
            return;
        }
        self.slot(route, stage).record_dropped();
    }

    #[inline]
    pub fn record_offered(&self, route: RouteKind) {
        if !self.enabled.load(Ordering::Relaxed) {
            return;
        }
        self.routes[route.index()].offered.fetch_add(1, Ordering::Relaxed);
    }

    #[inline]
    pub fn record_completed(&self, route: RouteKind) {
        if !self.enabled.load(Ordering::Relaxed) {
            return;
        }
        self.routes[route.index()].completed.fetch_add(1, Ordering::Relaxed);
    }

    #[inline]
    pub fn record_missed_start(&self, route: RouteKind) {
        if !self.enabled.load(Ordering::Relaxed) {
            return;
        }
        self.routes[route.index()].missed_starts.fetch_add(1, Ordering::Relaxed);
    }

    /// Records scheduled start lateness (`max(0, actual - scheduled)`) separately from
    /// observed service time, and increments `missed_starts` when lateness > `threshold_ns`.
    #[inline]
    pub fn record_scheduled_start(&self, route: RouteKind, scheduled: Instant, actual: Instant, threshold_ns: u64) {
        if !self.enabled.load(Ordering::Relaxed) {
            return;
        }
        let lateness_ns = match actual.checked_duration_since(scheduled) {
            Some(d) => duration_to_ns(d),
            None => 0,
        };
        self.slot(route, Stage::ScheduledLateness).record(lateness_ns);
        if lateness_ns > threshold_ns {
            self.routes[route.index()].missed_starts.fetch_add(1, Ordering::Relaxed);
        }
    }

    /// Clears all counters and histogram buckets without changing `enabled`.
    pub fn reset(&self) {
        for r in self.routes.iter() {
            r.reset();
        }
        for s in self.stages.iter() {
            s.reset();
        }
    }

    /// Takes a consistent-enough lock-free snapshot of all routes and stages.
    pub fn snapshot(&self) -> MetricsSnapshot {
        let enabled = self.enabled.load(Ordering::Acquire);
        let routes = [
            self.routes[0].snapshot(RouteKind::Read),
            self.routes[1].snapshot(RouteKind::Write),
        ];
        let mut stages = Vec::with_capacity(ROUTE_COUNT * STAGE_COUNT);
        for &route in RouteKind::ALL.iter() {
            for &stage in Stage::ALL.iter() {
                stages.push(self.slot(route, stage).snapshot(route, stage));
            }
        }
        MetricsSnapshot { enabled, routes, stages }
    }
}

impl Default for StageMetrics {
    fn default() -> StageMetrics {
        StageMetrics::new()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn disabled_by_default_records_nothing() {
        let m = StageMetrics::new();
        assert!(!m.is_enabled());
        assert!(m.start_timer().is_none());
        m.record_offered(RouteKind::Read);
        m.record_completed(RouteKind::Read);
        m.record_missed_start(RouteKind::Read);
        m.record_ns(RouteKind::Read, Stage::StateLockWait, 5_000_000);
        m.record_ns(RouteKind::Write, Stage::SqlCommit, 50_000_000);
        m.record_dropped(RouteKind::Write, Stage::DbTicketWait);
        let snap = m.snapshot();
        assert!(!snap.enabled);
        assert_eq!(snap.total_offered(), 0);
        assert_eq!(snap.total_completed(), 0);
        assert_eq!(snap.total_missed_starts(), 0);
        assert_eq!(snap.stage(RouteKind::Read, Stage::StateLockWait).count, 0);
        assert_eq!(snap.stage(RouteKind::Write, Stage::SqlCommit).total_ns, 0);
        assert_eq!(snap.stage(RouteKind::Write, Stage::DbTicketWait).dropped, 0);
    }

    #[test]
    fn bucket_mapping_is_monotonic_and_covers_target_delays() {
        let mut prev = 0;
        let samples = [
            0u64, 1, 500, 1023, 1024, 1279, 1280, 2047, 2048,
            5_000_000, 50_000_000, 250_000_000, 1_000_000_000, 5_600_000_000,
            60_000_000_000, 4_000_000_000_000, u64::MAX,
        ];
        for &ns in samples.iter() {
            let idx = bucket_index(ns);
            assert!(idx < NUM_BUCKETS);
            assert!(idx >= prev);
            assert!(ns <= bucket_upper_ns(idx) || idx == NUM_BUCKETS - 1);
            prev = idx;
        }
        assert_eq!(bucket_index(0), 0);
        assert_eq!(bucket_index(1023), 0);
        assert_eq!(bucket_index(1024), 1);
        assert_eq!(bucket_index(u64::MAX), NUM_BUCKETS - 1);
    }

    #[test]
    fn records_quantiles_counters_and_clock_anomaly() {
        let m = StageMetrics::new();
        m.set_enabled(true);
        assert!(m.is_enabled());
        for i in 1u64..=100 {
            m.record_offered(RouteKind::Read);
            m.record_completed(RouteKind::Read);
            m.record_ns(RouteKind::Read, Stage::StateLockWait, i * 1_000_000);
        }
        let now = Instant::now();
        let later = now + Duration::from_millis(25);
        assert!(!m.record_span(RouteKind::Write, Stage::SqlCommit, later, now));
        assert!(m.record_span(RouteKind::Write, Stage::SqlCommit, now, later));
        m.record_scheduled_start(RouteKind::Write, now, later, 10_000_000);

        let snap = m.snapshot();
        let r = snap.stage(RouteKind::Read, Stage::StateLockWait);
        assert_eq!(r.count, 100);
        assert_eq!(r.bucket_sum, 100);
        assert_eq!(r.total_ns, 5_050_000_000);
        assert_eq!(r.max_ns, 100_000_000);
        assert!(r.p50_ns >= 50_000_000 && r.p50_ns <= 67_108_864);
        assert!(r.p95_ns >= 95_000_000 && r.p95_ns <= 117_440_512);
        assert!(r.p99_ns >= 99_000_000 && r.p99_ns <= 100_000_000);
        assert_eq!(snap.route(RouteKind::Read).offered, 100);
        assert_eq!(snap.route(RouteKind::Read).completed, 100);
        assert_eq!(snap.route(RouteKind::Write).missed_starts, 1);

        let w = snap.stage(RouteKind::Write, Stage::SqlCommit);
        assert_eq!(w.count, 1);
        assert_eq!(w.dropped, 1);
        assert_eq!(w.max_ns, 25_000_000);

        let prom = String::from_utf8(snap.to_prometheus()).unwrap();
        assert!(prom.contains("route=\"read\",stage=\"state_lock_wait\""));
        assert!(prom.contains("route=\"write\",stage=\"sql_commit\""));

        m.reset();
        let after = m.snapshot();
        assert!(after.enabled);
        assert_eq!(after.stage(RouteKind::Read, Stage::StateLockWait).count, 0);
        assert_eq!(after.route(RouteKind::Read).offered, 0);
    }
}
