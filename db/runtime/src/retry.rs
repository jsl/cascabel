//! Retry policy for `Busy`: exponential backoff with a cap. Pure and allocation-free.

use std::thread;
use std::time::Duration;

/// How often and how patiently `Busy` is retried.
#[derive(Clone, Copy)]
pub struct RetryPolicy {
    pub max_attempts: u32,
    pub base_delay_ms: u64,
    pub max_delay_ms: u64,
}

/// The pool's default: 8 attempts, 2 ms base, 200 ms cap.
pub fn default_retry() -> RetryPolicy {
    RetryPolicy { max_attempts: 8, base_delay_ms: 2, max_delay_ms: 200 }
}

/// `min(max_delay, base << attempt)`, saturating instead of overflowing.
pub fn backoff_ms(policy: &RetryPolicy, attempt: u32) -> u64 {
    let base = policy.base_delay_ms;
    let shifted = if base == 0 {
        0
    } else if attempt >= 64 {
        u64::MAX
    } else {
        base.saturating_mul(1u64 << attempt)
    };
    if shifted < policy.max_delay_ms { shifted } else { policy.max_delay_ms }
}

/// At least one attempt is always made.
pub(crate) fn attempts(policy: &RetryPolicy) -> u32 {
    if policy.max_attempts == 0 { 1 } else { policy.max_attempts }
}

pub(crate) fn sleep_backoff(policy: &RetryPolicy, attempt: u32) {
    let ms = backoff_ms(policy, attempt);
    if ms > 0 {
        thread::sleep(Duration::from_millis(ms));
    }
}
