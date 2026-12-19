# cascabel_ratelimit: proof status

`ratelimit/src/lib.rt` is plain Rattle (884 lines). Every function is `#[total]`. The specs are
`ratelimit/specs/Lib.antt`; the answers are `ratelimit/proofs/` (five files: the default tactic,
loop invariants, list lemmas, two hand answers, and the run theorems in `Trace.antt`). There are
no axioms, no postulates, no holes, and no module is marked unproved (`BUILD.bazel`).
The shell (`shell/src/lib.rs`, Rust dialect) is tested, not proved.

## What the checker accepted

Run on 2026-12-18 from the lane module `$CASCABEL_SCRATCH/lanes/lib-ratelimit/module`
(`MODULE.bazel`, `.bazelrc`, `.bazelversion` copied from the authz lane, and a symlink
`ratelimit -> $CASCABEL_ROOT/ratelimit`), following
`docs/building.md`:

```
bazel run //ratelimit:cascabel_ratelimit.dev -- --threads 8
  cascabel_ratelimit passes its trial, given --threads 8. Only a build checks the rest, and gives a verdict.
bazel build //ratelimit:cascabel_ratelimit
  INFO: Build completed successfully          (exit 0; about 3 s warm)
```

`check-with-rattle.sh` runs the same build (unless `VERIFY=0`) and records the result in
`status.json`.

### The guarantees (theorems about whole runs, `proofs/Trace.antt`)

| Theorem | Says |
|---|---|
| `sliding-window-bound` | For any sequence of requests to one key, fed to a fresh state, the admitted times are newest first (`desc`), each was admitted with fewer than `n` others inside its window (`windowed`), and **every window `[s, s + w)` holds at most `n` of them** (`count_in w s ≤ n`). Holds for any clock, including one that steps back (it is read as no time passing). |
| `token-bucket-bound` | For any run, an admission `a` and the one `d` admissions before it, `x`, satisfy `x + d·T ≤ a + τ`. |
| `token-bucket-window-bound` | For any run and any window `[s, s + L)` holding `c ≥ 1` admissions, `(c - 1)·T ≤ L - 1 + τ`; with `τ = (burst - 1)·T` that is `c ≤ burst + ⌊(L - 1)/T⌋`. |
| `sw-idle-fresh`, `gc-idle-fresh`, `lo-idle-fresh` | A state that is idle at `t` decides and steps **exactly** like a fresh one at every `u ≥ t`. With the table's contracts below, evicting an idle key cannot change any key's decisions. |
| `sw-wait-honest`, `gc-wait-honest` | A refused request retried after the computed wait (nothing admitted in between) is admitted. |
| `backoff-bounded`, `backoff-grows` | A lock never exceeds the longest lock; each failure's lock is at least the previous one. |
| `ex-*` | Worked examples by `refl`: the specs compute what the table above claims (2 per 10 ms refuses the third, a clock that steps back is refused not reset, a burst of 2 then one per 10 ms, backoff 1000/2000/…/8000). |

### The code against the specs (`src/lib.rt`, every `ensures` proved)

| Function | Proved |
|---|---|
| `slide` (sliding window step) | new log `≡ specs.sw_next`; result 0 `↔ specs.sw_ok`; the wait `≡ specs.sw_wait`, and `≤ w`; other fields unchanged |
| `bucket` (token bucket step) | new `tat ≡ specs.gc_next`; result 0 `↔ specs.gc_ok`; the wait `≡ specs.gc_wait` |
| `fail` (lockout step) | failures `≡ specs.lo_failures`, lock end `≡ specs.lo_until`, `until ≤ t + longest` |
| `backoff` | `≡ min (base · 2^k) cap`, `≤ cap` (a loop with an invariant, not a power) |
| `live`, `newest`, `element`, `later`, `locked_for`, `same_key` | equal to their specs |
| `until_idle` | 0 exactly when `specs.idle` (per kind) |
| `find` | `Some i` → `i` in bounds and entry `i` has the key; `None` → no entry has it |
| `pick_idle` | `Ok i` → entry `i` is idle at `t`; `Err w` → `w ≥ 1` |
| `Table::slot` | grows by at most one; on `Err` nothing changed; **every old entry is unchanged or was idle** |
| `Table::tick` | the clock never goes back, never passes `MAX_NOW`, and is `min (max now clock) MAX_NOW` |
| `Table::admit`, `check`, `failed`, `begin`, `finished` | clock monotone; `check`/`begin` change no entry; `begin`'s `Err` is a refusal |
| `Decision::retry_after` | `None ↔ allowed`; `wait ≤ seconds · 1000 < wait + 1000` |
| `Params::{sliding_window, token_bucket, lockout}` | `Ok p` carries exactly the given numbers (and `τ = (burst - 1)·T`) |
| Ghost invariants | `Params` in range (`1 ≤ limit ≤ 65536`, `1 ≤ period ≤ cap ≤ 2^32`, `τ ≤ 2^48`, `cap ≤ forget ≤ 2^40`); `State` (log newest first, times `≤ 2^61`, failures `≤ 1024`); `Decision` (allowed ↔ wait 0); `RetryAfter` (`≥ 1`); **`Table`: `length entries ≤ capacity ≤ 2^20`** |
| Every function | no overflow, no underflow, no out-of-bounds index, terminates |

## Planted bugs: the build must refuse each

`scripts/mutate.py` copies the crate into a second lane module, applies one change, runs
`bazel build`, and restores. Run on 2026-12-18 (log `$CASCABEL_SCRATCH/lanes/lib-ratelimit/mutate1.log`):

```
REFUSED  sliding window admits one too many                       goal returns-clause-admitted
REFUSED  sliding window records the raw clock, not the limiter's  goal loop-x-init
REFUSED  an admission leaves the window a millisecond early       goal returns-else-t-w (live)
REFUSED  token bucket tolerates one extra period                  goal returns-clause-admitted
REFUSED  token bucket refills from the old arrival time           goal returns (gc_next)
REFUSED  backoff ignores the longest lock                         goal returns-clause-bounded
REFUSED  lockout forgets a failure one millisecond late           goal returns-clause-failures
REFUSED  the limiter's clock follows a clock that steps back      goal returns-clause-monotone
REFUSED  eviction takes an entry that is still busy for 1 ms      goal returns-then-wait-le1-clause-idle
REFUSED  Retry-After rounds down                                  goal returns-clause-enough
REFUSED  a full table still takes a new key                       goal invariant_of-self (Table)
REFUSED  the spec itself allows n + 1, and the code follows it    grind in Trace.antt; ex-sliding
12 of 12 planted bugs refused
```

The last one matters most: the code was changed to match a wrong spec, so every
code-against-spec goal passed, and the run theorem refused it.

## Open (argued or tested, not proved)

| status | claim | why open, and what covers it |
|---|---|---|
| open | `Table::admit` as a whole equals the per-key spec step on that key's own state | The parts are proved (`find` is exact, `slot` keeps every busy entry, the step equals its spec, idle equals fresh); composing them into one clause about the table needs a spec of the key's entry and a no-duplicate-keys invariant. Tested: 300 random traces (keys, capacities 1–6, clock steps back) against an independent per-key reference, with eviction. |
| open | The theorems hold for the shell's runs | The shell feeds one table per limit under one mutex, with the system clock. Tested: 16 threads × 2000 requests admit exactly the limit. Rust dialect, not proved. |
| open | A lockout's counted failures equal the failures of that name | Names are keyed by 64 bits of HMAC-SHA-256 under a random per-process key; a collision shares a count (it can only refuse more). |
| open | Uniform timing of unknown and wrong-password answers | Not a contract: the app must run the password hash for unknown names too (the board does). |

## Tested, not proved

`check-with-rattle.sh` builds the self-check (`tests/self_check.rs`) unproved and runs it:
972 checks, 0 failed (see `status.json`). It covers: the table against independent references
for both algorithms over 300 seeds (with eviction and a clock that steps back), never more than
`n` in a window, never more keys than capacity, bursts at window edges (999/1000/1999 ms),
Retry-After honesty on 2000 refusals, a full table (refuses a new key, keeps busy keys, takes
an idle slot), the lockout's 1/2/4/8/8 s backoff for known and unknown names alike, forgetting,
reset on success, a clock set back, a full lockout table refusing a new name, 16 threads, the declaration's nine error codes reported at
once, `key_unavailable`, byte-identical refusal bodies, and the review table and JSON. It also
builds and runs the USAGE example and checks the seven must-not-compile demos in `broken/`.

## Trusted

- The Rattle compiler and checker, and AnTT.
- The shell: `std::sync::Mutex`, `SystemTime`, `/dev/urandom`, and `cascabel_authz::Hmac` for
  hashing sign-in names (its own status: SHA-256/HMAC tested against vectors).

## Reproduce

```
cd $CASCABEL_SCRATCH/lanes/lib-ratelimit/module      # MODULE.bazel etc. + symlink ratelimit -> the worktree's ratelimit/
bazel run //ratelimit:cascabel_ratelimit.dev -- --threads 8
bazel build //ratelimit:cascabel_ratelimit
python3 $CASCABEL_ROOT/ratelimit/scripts/mutate.py      # MOD=… for another module
OUT=/some/scratch MUTATE=1 $CASCABEL_ROOT/ratelimit/check-with-rattle.sh
```
