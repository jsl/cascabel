# Rate limits and sign-in lockout: for an agent building an app

Crate `cascabel_ratelimit` (pure, proved) and `cascabel_ratelimit_shell` (declarations, clock,
lock, responses; tested). You declare limits as values; the framework counts, refuses with a
typed `Retry-After`, and prints the declaration as a table for review.

## What to declare

| Value | Says | Made by |
|---|---|---|
| `LimitRef` | a rate limit: name, what it counts per (`KeyKind::{Ip, Account, Principal, IpAndRoute}`), `Algorithm::sliding_window(n, window)` or `Algorithm::token_bucket(burst, refill_every)`, and `OnRefusal::{TooManyRequests, ServiceUnavailable}` | `decl.limit(..)` |
| `LockoutRef` | sign-in lockout per typed name: `LockoutRule::new(threshold, first_lock, longest_lock, forget_after)` | `decl.lockout(..)` |
| `SignInGate` | a sign-in route's protection: a per-IP limit plus a lockout | `decl.sign_in_gate(per_ip, lockout)` |
| `Window` | a duration: `Window::{millis, seconds, minutes, hours}` | |

`decl.build()` checks everything at once and returns `Err(Vec<LimitIssue>)` with stable codes
(`invalid_name`, `duplicate_name`, `limit_zero`, `limit_too_large`, `period_zero`,
`period_too_long`, `lock_order`, `forget_too_long`, `capacity_zero`, `capacity_too_large`,
`foreign_handle`, `gate_needs_ip`). `limits.describe_markdown()` / `describe_json()` render
the declaration. Each table holds 4096 keys unless `decl.limit_capacity(r, n)` says otherwise.

## A complete example

```rust
// The example in ../USAGE.md, built and run by ../check-with-rattle.sh (which also checks
// that USAGE.md shows exactly this file).
use cascabel_ratelimit_shell::{Algorithm, KeyKind, LimitsDecl, LockoutRule, OnRefusal, Requester, Window};

fn main() {
    // 1. Declare. A reviewer reads `describe_markdown()`, not this code.
    let mut decl = LimitsDecl::new();
    let per_ip = decl.limit("sign_in_ip", KeyKind::IpAndRoute,
        Algorithm::sliding_window(10, Window::minutes(1)), OnRefusal::TooManyRequests);
    let lock = decl.lockout("sign_in_name",
        LockoutRule::new(5, Window::seconds(1), Window::minutes(15), Window::hours(24)));
    let api = decl.limit("api", KeyKind::Principal,
        Algorithm::token_bucket(20, Window::seconds(3)), OnRefusal::TooManyRequests);
    let sign_in = decl.sign_in_gate(per_ip, lock);
    let limits = match decl.build() {
        Ok(limits) => limits,
        Err(issues) => {
            for i in issues {
                eprintln!("{}: {}", i.limit, i.code());
            }
            std::process::exit(1);
        }
    };
    print!("{}", limits.describe_markdown());

    // 2. A sign-in handler. The server fills `Requester` from the socket and the route.
    let who = Requester::ipv4(203, 0, 113, 7).on_route(1);
    for _ in 0..7 {
        match limits.begin_sign_in(sign_in, &who, b"alice") {
            Err(refusal) => println!("{} Retry-After: {}", refusal.status(), refusal.retry_after().seconds()),
            Ok(attempt) => {
                if check_password(b"alice", b"wrong") {
                    // hash even for unknown names
                    let _signed_in = limits.sign_in_succeeded(sign_in, attempt); // start_session needs it
                    println!("303 signed in");
                } else {
                    let _ = limits.sign_in_failed(sign_in, attempt);
                    println!("401 wrong name or password");
                }
            }
        }
    }

    // 3. Any other route: count first, then serve.
    let alice = Requester::ipv4(203, 0, 113, 7).signed_in(1, 1);
    let served = (0..25).filter(|_| limits.admit(api, &alice).is_ok()).count();
    println!("api: {} of 25 served", served);
}

fn check_password(_name: &[u8], _password: &[u8]) -> bool {
    false
}
```

Its review table (from `describe_markdown`):

| limit | kind | counted per | rule | guarantee | on refusal | capacity |
|---|---|---|---|---|---|---|
| `sign_in_ip` | sliding window | IP address and route | 10 per 1 min | at most 10 in any 1 min per key (proved) | 429, Retry-After | 4096 keys |
| `sign_in_name` | lockout | sign-in name | after 5 failures: 1 s, doubling to 15 min; forgotten after 24 h | a lock never lasts longer than 15 min (proved) | 429, Retry-After | 4096 keys |
| `api` | token bucket | signed-in user | burst 20, then 1 per 3 s | at most 20 + (L - 1) / 3 s in any L per key (proved) | 429, Retry-After | 4096 keys |

A refusal (`Refusal`) has `status()`, `retry_after()` (whole seconds, at least 1, never before
the real wait), `retry_after_header()` and `body_json()`: `{"err":"rate_limited","retry_after":N}`
for every cause, so clients cannot tell them apart. `cause().code()` is for logs.

## What the compiler refuses (`broken/`, checked by `check-with-rattle.sh`)

| You write | Error |
|---|---|
| drop the `Attempt` from `begin_sign_in` | `a value that can't be dropped is lost here` |
| `RetryAfter { seconds: 0 }` | `` `RetryAfter` has no visible field `seconds` `` |
| `Decision { allowed: true, .. }` | `` `Decision` has no visible field `allowed` `` |
| `Params { limit: 0, .. }` | `` `Params` has no visible field `kind` `` |
| `limits.admit("sign_in_ip", ..)` | ``expected `LimitRef`, found `&str` `` |
| `limits.begin_sign_in(per_ip_limit, ..)` | ``expected `SignInGate`, found `LimitRef` `` |
| `SignedIn { .. }` (to start a session without the gate) | `` `SignedIn` has no visible field `_gate` `` |

## What is proved, tested, trusted

| Claim | Status |
|---|---|
| Per key, a sliding window admits at most `n` in any window of `w` ms, also when the clock steps back | proved (spec theorem + code equals spec step) |
| Per key, a token bucket admits at most `burst + ⌊(L-1)/T⌋` in any `L` ms | proved (spacing theorem); the count form is arithmetic on it |
| `Retry-After` is never too early; a retry at the wait succeeds | proved |
| A table never holds more than its capacity; it evicts only idle keys, which behave exactly like new ones | proved |
| The limiter's clock never goes backwards | proved |
| A lock never exceeds the longest lock; backoff doubles | proved |
| No overflow, no out-of-bounds index, every function ends | proved |
| `Table::admit` as a whole equals the per-key spec | tested (300 random traces against a reference), not proved |
| No over-admission under 16 threads | tested (the shell holds one mutex per table) |
| Timing: unknown and wrong-password answers take the same time | not provided: the app must hash for unknown names too |
| The clock, `/dev/urandom`, the mutex | trusted |

## Do not

- Do not check a password before `begin_sign_in`; end every `Attempt` with `sign_in_failed` or
  `sign_in_succeeded` (dropping it does not compile).
- Do not key a limit by `Account` or `Principal` on a public route: it refuses every request.
- Do not create `Limits` per request: build once, share it (`Arc<Limits>`).
- Do not answer "locked" or "no such user" differently: send `refusal.body_json()` as is, and
  answer a failed attempt with the same response whether or not the name exists.
- Do not raise a limit to make a test pass; use `ManualClock` and `build_with_clock`.
