# Rate limits and sign-in lockout

The access-control work left `POST /login` without a limit (each attempt costs about 0.3 s
of PBKDF2). This library adds rate limits and a sign-in lockout as declarations, decided by a
proved pure crate. For the API an app author uses, read [ratelimit/USAGE.md](../ratelimit/USAGE.md);
for what is proved, [ratelimit/PROOF-STATUS.md](../ratelimit/PROOF-STATUS.md).

## 1. The declaration

A limit is a plain value: a name, what it is counted per (a closed `KeyKind`: IP, account,
principal, IP and route), an algorithm with integer parameters, and the response on refusal.
A lockout is a threshold, a first lock, a longest lock and a forget window. A `SignInGate` pairs
an IP-keyed limit with a lockout. `LimitsDecl::build` reports every problem at once with a
stable code, and `Limits::describe_markdown` / `describe_json` render the declaration for a
reviewer and for tooling. Declarations hand back typed handles (`LimitRef`, `LockoutRef`,
`SignInGate`); no API takes a limit's name as a string.

## 2. Semantics

**Sliding window** (`n` per `w` ms): a request at time `t` is admitted exactly when fewer than
`n` earlier admissions of the same key are in `(t - w, t]`. The state is the log of admissions
still inside the window, at most `n` times. Proved for every run: no window of `w` ms holds more
than `n` admissions of one key.

**Token bucket** (burst `b`, one every `T` ms), as the generic cell rate algorithm: one number
per key, the theoretical arrival time `tat`; admit at `t` when `tat ≤ t + (b - 1)T`, then
`tat := max(tat, t) + T`. Proved: any window of `L` ms holds at most `b + ⌊(L - 1)/T⌋`
admissions of one key.

**Lockout.** Failures for a sign-in name are counted; a failure older than `forget` (counted
from the latest failure) resets the count. From the `threshold`-th failure the name is locked
for `min(first · 2^(failures - threshold), longest)`. A success forgets the failures. Names are
keyed by 64 bits of HMAC-SHA-256 under a random per-process key, so unknown names are counted
and locked exactly like known ones, and the table never holds a name in clear.

**Time.** The clock is injected (`Clock`; `SystemClock`, `ManualClock`). Each table keeps its
own clock, `min(max(now, clock), 2^61 ms)`, proved never to go backwards: a clock that steps
back is read as "no time has passed", which can only refuse more. A refusal carries the exact
wait in milliseconds; `RetryAfter` rounds it up to whole seconds (at least 1), proved never
earlier than the wait, and a retry at the wait is proved to be admitted (if nothing else was
admitted meanwhile).

## 3. Bounded memory and the eviction policy

A table holds at most `capacity` keys (default 4096, at most 2^20); this is a ghost invariant
of `Table`, proved. When a key not in the table arrives and the table is full:

1. If some entry is **idle** at the table's clock, the new key takes the first idle slot.
   Idle means: sliding window, its newest admission is at least `w` old; token bucket,
   `tat ≤ now` (the bucket is full); lockout, no lock in force and the last failure is
   at least `forget` old. Proved: an idle state decides and steps exactly like a fresh one at
   every later time, and the clock never goes back, so forgetting an idle key changes no
   decision for anyone.
2. Otherwise the request is **refused** (`table_full`), with the wait until the first entry
   becomes idle. No busy entry is ever forgotten (proved: `slot` changes no old entry except an
   idle one).

So the only error the table can make is to refuse a key it is not yet tracking, and only
while all `capacity` tracked keys have been active within their window. A lockout table does
the same at `begin`: a name it is not tracking is refused while every slot is busy, because a
failure could not be counted (the per-IP limit bounds how fast an attacker can fill it). If
the table fills between `begin` and `sign_in_failed` (another thread), that one failure is not
counted; the attempt was still answered as failed.

The cost is a linear scan of the table per request (about 4096 key comparisons by default).

## 4. Uniform responses

Every refusal has the same body, `{"err":"rate_limited","retry_after":N}`, and the declared
status (429 or 503) with `Retry-After`. A locked name, a busy table, an unknown name and a
request whose key cannot be made are indistinguishable to the client; the cause is for logs.
A failed sign-in must be answered the same way whether or not the name exists. The timing part
is a documented limitation: the library cannot make it constant-time; the app must run the
password hash for unknown names too (the board hashes against a fixed stored hash).

## 5. Seams: changes needed outside `ratelimit/`

None of these were made; the integration agent applies them.

1. **The client's address.** `server/src/server.rs`: record `stream.peer_addr()` for each
   connection and pass it into `Cx` (new private field `peer: Option<std::net::SocketAddr>`,
   accessor `Cx::requester(&self) -> cascabel_ratelimit_shell::Requester`, which also fills
   the matched route's index and, after `identify`, the subject's principal and account).
   Behind a proxy the address must come from a declared trusted-proxy setting, not from
   `X-Forwarded-For` by default.
2. **Limits on registrations.** `server/src/secure.rs`: `Router::secure(access)` gains the
   limits, `Router::secure(access, Arc<Limits>)`, and each registration method gains a limited
   form, e.g. `post_for_limited(route, guard, limit: LimitRef, f)` (or a `limited(limit, |b|
   b.post_for(..))` wrapper), which calls `limits.admit(limit, &cx.requester())` before the
   guard's work and answers a refusal with `refusal.status()`, `Retry-After`
   (`HeaderName::RetryAfter` is needed in `core`'s header names) and `refusal.body_json()`.
   `registration_table` gets a `limit` column.
3. **A sign-in route cannot be registered without a limit.** Add
   `SecureBuilder::sign_in(route, gate: SignInGate, f: SignInFn<S>)` where
   `SignInFn<S> = fn(&Cx, &S, &SignInStart) -> Result<Response, Error>`, and
   `SignInStart::begin(name) -> Result<Attempt, Refusal>` calls
   `limits.begin_sign_in(gate, &cx.requester(), name)`. Then change
   `Cx::start_session(principal, account, role)` to
   `Cx::start_session(principal, account, role, evidence: SignedIn)`. `SignedIn` has a private
   constructor and comes only from `Limits::sign_in_succeeded(gate, attempt)`, and an `Attempt`
   comes only from a declared gate and cannot be dropped. So no handler can mint a session
   without passing a declared per-IP limit and lockout: a sign-in registered through
   `public_post` cannot sign anyone in. (`broken/session_without_gate.rs` and
   `broken/forget_attempt.rs` show the two refusals.)
4. **The board.** `examples/board/src/main.rs`: declare `sign_in_ip` and `sign_in_name`,
   register `/login` with `sign_in`, call `begin` before `verify_password` and
   `sign_in_failed`/`sign_in_succeeded` after, and add the limits table to `--review`.
5. **Build.** Add the two crates and two binaries listed in `ratelimit/crates.txt` to
   `build.sh` (`CRATES`, `binary_line`, `ALL_BINARIES`); in `check-with-rattle.sh` run
   `"$out/ratelimit_check"` and the seven `ratelimit/broken/` refusals (or call
   `ratelimit/check-with-rattle.sh` with `VERIFY=0`); in `verify.sh` add
   `//ratelimit:cascabel_ratelimit`. The root `MODULE.bazel` needs nothing new.
6. **Docs.** `README.md` "What is proved" row; `docs/access-control.md` §9: remove "No rate
   limit on `POST /login`"; `docs/guarantees.md` rows from `ratelimit/PROOF-STATUS.md`.

## 6. Not here

- A SQLite-backed store for limits that survive a restart or are shared between processes.
  The pure step functions take and return a `State`, so a store would load the key's state,
  call the same proved step, and write it back in one transaction; not built.
- Limits per guard declared inside the policy (`PolicyDecl`): the seam above attaches a
  limit at registration instead.
