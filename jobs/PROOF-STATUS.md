# cascabel_jobs: proof status

`jobs/src/lib.rt` is plain Rattle with every contract below. Its specs are in
`jobs/specs/Lib.antt` (`later`, `grow`, `delay`, `count`, `key_byte`, `all_key`, `key_ok`,
`local_key_ok`, `is_digit`, `all_digits`, `pow10`, `dec_from`, `encode_decimal`, `eval_dec`,
`parse_dec`, `scoped_key_raw`, `scoped_key_bytes`); its answers in `jobs/proofs/`
(`Invariants.antt`: twelve loop invariants; `Answers.antt`: `step`'s `after`,
`push_account_decimal`'s nonzero divisor and invariant preservation, and the scoped outbox
key validity, injectivity, and non-vacuous witness theorems). There are no axioms, no
postulates, no holes, and nothing is marked unproved. The shell `jobs/worker/` (crate
`cascabel_jobs_worker`, Rust dialect) has no contracts: its verified build checks typing,
linearity and safety, and its behaviour is tested.

## Re-run 2026-12-21 with tenant-scoped outbox keys

Added pure plain-Rattle scoped key helpers to `jobs/src/outbox.rt` (`SCOPED_KEY_PREFIX`,
`SCOPED_KEY_SEP`, `ScopedKeyError`, `valid_local_key`, `push_account_decimal`,
`scoped_key_bytes`, all `#[total]` with zero `requires`), re-exported from
`cascabel_jobs` and `cascabel_jobs_worker`, plus backward-compatible
`cascabel_scoped_jobs::{ScopedPostError, scoped_key, post}`.

- `VERIFY_STRICT=1 ./verify.sh //jobs:cascabel_jobs //link/scoped_jobs:cascabel_scoped_jobs`:
  **2 of 2 crates proved** (`Axioms: none`, `Unproved modules: none`; direct `bazel aquery`
  confirms 0 `--axiom` and 0 `--unproved-module` flags on both targets).
- `jobs/planted.json`: **25 of 25** planted bugs refused by the proof that the entry names:
  12 core, 6 outbox, 3 for `scoped_key_bytes`, 2 for `after_failure`, and 2 that make a
  standalone theorem of `proofs/Answers.antt` false (so that file is known to be checked).
- `jobs_check`: **1,079,063** passed, 0 failed; `jobs_worker_check` (memory): **186** passed,
  0 failed; `jobs_sqlite suite`: **179** passed, 0 failed; `jobs_scoped_check`: **7** passed,
  0 failed; 11 of 11 `broken/` demos refused; SQLite crash/restart passed.
- `link/scoped_jobs/check.sh` (SQLite) and `link/scoped_jobs/check-pg16.sh` (disposable
  `postgres:16-alpine`): all 5 regression groups passed identically on both backends.
- `tools/contracts/lint.py jobs`: 0 warnings (48 info).

| Function or theorem | Proved |
|---|---|
| `valid_local_key` | `≡ specs.local_key_ok`: non-empty and every byte satisfies `key_byte`. |
| `push_account_decimal` | `out.new ≡ out.old ++ specs.encode_decimal account` (most-significant-first, no leading zeros, divisor `10^19..10^0`). |
| `scoped_key_bytes` | `≡ specs.scoped_key_bytes`: fail-closed on `account == 0` (`InvalidAccount`), empty/invalid `local_key` (`InvalidLocalKey`), total `< 8` (`KeyTooShort`), and total `> 64` (`KeyTooLong`); never truncates. |
| `Answers.scoped_key_valid` | For all `account, local_key, out`: `scoped_key_bytes account local_key ≡ Ok out → key_ok out ≡ true`. |
| `Answers.scoped_key_injective` | For all `a1, a2 < 10^20` (all `u64` accounts), `k1, k2, out`: `scoped_key_bytes a1 k1 ≡ Ok out → scoped_key_bytes a2 k2 ≡ Ok out → (a1 ≡ a2) × (k1 ≡ k2)`. |
| `Answers.witness_distinct_accounts` | `scoped_key_bytes 101 "order-42" ≢ scoped_key_bytes 202 "order-42"`. |
| `Answers.witness_separator_disambiguates` | `scoped_key_bytes 1 "0_order42" ≢ scoped_key_bytes 10 "order42"`. |

| Planted (scoped key) | Refused at |
|---|---|
| `scoped_key_bytes` drops `account == 0` check | `outbox-scoped_key_bytes` |
| `scoped_key_bytes` drops `MAX_KEY_BYTES` bound | `outbox-scoped_key_bytes` |
| `scoped_key_bytes` drops separator byte | `outbox-scoped_key_bytes` |

## Re-run 2026-12-19 with the outbox (worktree `lane/seam-mail-fetch-jobs`)

New pure module `jobs/src/outbox.rt` (the outbox's state machine and key rule), with
`specs/Lib.antt` (`key_byte`, `all_key`, `key_ok`) and one more loop invariant in
`proofs/Invariants.antt`. `bazel run //jobs:cascabel_jobs.dev` passed its trial, and
`tools/agent/check jobs --planted --write-status` gave: build, self-checks (86 counted in
`jobs_worker_check`; `jobs_check` and `jobs_example` judged by exit status), 7 of 7
must-not-compile demos, verified build of `//jobs:cascabel_jobs` **proved, 95 of 95**
contracted items (exit 0), **18 of 18** planted bugs refused (`planted.json`: the 12 below
plus 6 outbox mutants), contracts lint clean. `status.json` is that run's output.
`bazel run //jobs/worker:cascabel_jobs_worker.dev` passes its safety trial; the worker's
gate build was not run (it depends on `//json`, see the libraries' notes).

| Function or type | Proved |
|---|---|
| `key_byte`, `valid_key` | `≡` the spec: a key is 8 to 64 bytes of `A-Z a-z 0-9 - _` (fits any HTTP header or Message-ID, no CR/LF/space). |
| `Parcel` (ghost `ok`) | A pending parcel has no delivery time. |
| `Parcel::pending`, `restore` | Pending is (false, 0); `restore` accepts exactly (true, t > 0) and (false, 0). |
| `Parcel::dispatch` | `Send` exactly when not delivered; `Skip` exactly when delivered. |
| `Parcel::settle` | `stays`: a delivered parcel never changes; `delivers`: a pending parcel and a `complete` decision at a real time → delivered at that time; `waits`: a retry or fail decision changes nothing; `only`: the result is delivered only if it was, or the decision was `complete`. |

The shell (`worker/src/outbox.rs`, tested): posts the parcel row and its job in the caller's
`WriteTx`; dedupes by (kind, key); loads the row before each run and asks `dispatch`; and
writes `settle`'s result in the same transaction as the job's decision. Tested by
`worker/tests/outbox_suite.rs` on MemBackend (`jobs_worker_check`) and on SQLite 3.45.1
(`jobs_sqlite suite`, via `check-with-rattle.sh`): keys; opening without the table; commit,
rollback and dedupe; kind mismatch; a parcel over 1 MiB refused; delivery; retries, backoff
and dead; a crash before the decision runs it again with the same key (at least once); a
delivered parcel skipped and logged; a bad body or row failed; a 200 kB parcel; describe.

| Planted (outbox) | Refused at |
|---|---|
| valid_key accepts a space | `outbox-key_byte`: goal returns |
| valid_key accepts a 7-byte key | `outbox-valid_key`: goal loop-b-init (an invariant, not the named clause) |
| dispatch sends a delivered parcel again | `Parcel::dispatch`: goal returns-clause-send |
| settle delivers a parcel on a retry decision | `Parcel::settle`: goal returns-clause-waits |
| settle un-delivers a delivered parcel on a later failure | `Parcel::settle`: goal returns-…-clause-stays |
| restore accepts a pending parcel with a delivery time | `Parcel::restore`: goal returns-clause-same |

New must-not-compile demos: `forge_posted.rs` (`Posted` has no visible field `parcel`: a
post outside a transaction cannot be faked) and `wrong_parcel.rs` (`expected &Note, found
&Vec<u8>`: the item is typed by its kind). Every demo now carries its `// expect:` header.

## Write-capable jobs: lane/writing-jobs compared with main's Wave 10 (reconciled 2026-12-19)

Two designs answered GAP-29. Main (commit 55c21f4) added `WriteRegistry<S, B>`,
`WriteJobCx<B>`, `JobAuthority` and `start_workers` beside the unchanged `Registry<S>`. The
branch `lane/writing-jobs` made `Registry<S, B>` generic over the backend and added
`handle_writing`/`deliver_writing` with a per-job `JobDb<B>` and `JobDb::complete_in`. Main's
architecture is kept; what the branch had and main lacked was added as methods, tests and
demos on main's types (branch `rec/writing-jobs`). No second registration path, no `JobDb`.

Legend: **type** = refused by the compiler (a demo in `broken/`, checked by
`check-with-rattle.sh`); **tested** = a check in the named suite; **argued** = follows from
the code's structure, not checked separately; **proved** = a contract the verified build
checks. The worker crate (Rust dialect) has no contracts: its verified build
(`bazel build //jobs/worker:cascabel_jobs_worker`, exit 0) checks typing, linearity and
safety only.

| Guarantee | Branch | Main (before) | Now (rec/writing-jobs) |
|---|---|---|---|
| A read-only handler cannot write through a `Db` in `&S` | type (`read_only_job_writes.rs`) | type (`worker/broken/readonly_job_writes.rs`, run by `link/scoped_jobs/check.sh` only) | type, also run by `jobs/check-with-rattle.sh` |
| A write-capable handler cannot be registered as read-only | type (`writing_handler_read_only.rs`) | type fact, no demo | type (`write_handler_as_read_only.rs`) |
| The write handle is per job, split from the worker's own (same pool, same writer) | argued + tested | argued + tested | argued + tested |
| The lent context (or its `&mut Db`) cannot be kept past the job: in the state, on a thread | type (`writing_job_stashes_db.rs`, `writing_job_spawns_db.rs`) | type fact, no demo | type (`write_job_stashes_cx.rs`, `write_job_spawns_cx.rs`) |
| No owned write handle can leave the job | **no**: `job.db().split()` compiles | **no**: `cx.db_mut()?.split()` compiles | **no** (unchanged; probe compiles; see Open) |
| Every write transaction checks the lease inside it (state, attempt, expiry) | no: only `complete_in`, through `Job::settle` (state and attempt, not expiry); `db()` writes unchecked | yes: `WriteJobCx::transaction`/`transaction_with` (`ensure_lease`); `db_mut()` unchecked | yes, and `complete_in` checks expiry too |
| Atomic completion: the job's rows, its `done`, an outbox parcel's `delivered`, one transaction | yes, `JobDb::complete_in` | **no**: `register_tx` committed rows, then the worker settled in a second transaction | yes: `WriteJobCx::complete_in` / `complete_in_with`; `register_tx` uses it (tested: `writing_suite.rs`; one transaction: argued) |
| A lost lease rolls the job's rows back | yes (`complete_in`), tested | yes (`transaction`), tested (`suite.rs` case 3) | both, tested |
| A claim that is not this job's is refused, unused | yes, tested | n/a (no method takes a claim) | yes, tested |
| A failed completion hands the claim back unused | yes (type: the linear `Claim` is in the `Err`), tested | n/a | yes, type + tested |
| The worker does not settle a job that `complete_in` already settled | yes, tested (one `Settled` event) | n/a | yes, tested |
| Explicit authority per write-capable job (`CommittedNotification`, `DelegatedUser`, `ScheduledService`) | no | yes | yes |
| `CommittedNotification` cannot write | n/a | run-time refusal in `transaction`, `db_mut`, `verify_lease`; tested | also in `complete_in`; tested |
| Read-only `Registry<S>` unchanged for existing apps | no (`Registry<S, B>` everywhere) | yes (`with_writes`) | yes |
| The review table marks writing kinds | yes, tested | no (`KindInfo.writes` set, not shown) | yes, tested |
| Tenant-scoped writes in a job (`scoped_transaction`) | through `db()`, tested (`scoped.rs`) | through `db_mut()`, untested | through `db_mut()`, tested (`scoped.rs`); not lease-checked, not atomic with completion |
| Router and workers share one `Arc` state (GAP-28) | tested (`scoped.rs`) | untested | tested |
| Verified build of the worker crate | exit 0 (handlers behind a trait object) | exit 0 | exit 0 (each write runner makes its `WriteJobCx` itself) |

Where the branch's design is stronger and was **not** added (proposals, not code): one
registry type generic over the backend removes the duplicated `handle`/`register`/`deliver`/
`schedule`/`open` code of `Registry` and `WriteRegistry`, at the price of a type parameter on
every read-only app. Main's two types are kept.

### Write-capable jobs: tests

`worker/tests/writing_suite.rs` (29 checks, run on MemBackend by `jobs_worker_check` and on
SQLite 3.45.1 by `jobs_sqlite suite`): describe marks writing kinds; `complete_in` stores
`done` with the job's row and is settled once; failing work leaves no row, returns the app's
error and the claim, and the retry writes once; `transaction` then completion; a foreign claim
refused, the real one completes; a lost lease (another worker reaps and completes) rolls the
late attempt's rows back and its settle is refused; `complete_in` refused for
`CommittedNotification`; `register_tx` commits row and `done` together and rolls back a
failing body; `deliver_write` commits row and parcel delivery together; 4 worker threads
over 40 write-capable jobs, each row written once. `worker/tests/suite.rs` keeps main's
GAP-29 cases. `worker/tests/scoped.rs` (`jobs_scoped_check`, 7 checks): a tenant-scoped job
writes only its tenant's rows; router and workers share one `Arc`.

### Write-capable jobs: open

- `cx.db_mut()?.split()` gives an owned write handle that can be moved to a thread or kept in
  the state (a probe compiles). The same held for the branch's `job.db()`. `db_mut()` is kept
  because `scoped_transaction` needs `&mut Db`; closing this needs a scoped view of a
  `WriteTx` in `cascabel_scope` (then `db_mut` can go, and scoped writes can be lease-checked
  and use `complete_in`).
- `Claim::granted` and `Job::restore` are public, so a handler can mint a claim for its own
  job; `complete_in` accepts it once. The job is still settled exactly once (a second
  decision is refused as `LeaseLost`), so this does not break the state machine. Tested only
  for a foreign job id.
- `CommittedNotification` refusal is a run-time check, not a type.

## What the checker accepted

Run from a lane module whose `jobs` entry is a symlink to this folder
(`$CASCABEL_SCRATCH/lanes/lib-jobs/proof/module`, with the shared `MODULE.bazel`,
`.bazelrc` and `.bazelversion` of `docs/building.md`), 2026-12-18:

```
bazel run //jobs:cascabel_jobs.dev -- --threads 6
  cascabel_jobs passes its trial, given --threads 6. Only a build checks the rest, and gives a verdict.
bazel build //jobs:cascabel_jobs
  INFO: Build completed successfully        (exit 0)
```

The committed `status.json` is written by `tools/agent/check jobs --planted --write-status`, which runs
`verify.sh` and builds each bug of `planted.json`. Its `commit` is the commit of that run, the parent of the one that adds
the file. `jobs/check-with-rattle.sh` runs the same `bazel build` and writes a `status.json` of its own, with
the exit status (`"verified_build": "exit 0"`).
It always builds in this repository, and fails if the proof does not run (`"not run"`: no Bazel,
no module, or `PROOF_MODULE` set, which is refused since 0.2.2) or is refused. Until 2026-12-22 it printed `all
passed` in those cases too, so an older log proves nothing without `exit 0`. With `PROVE=0` it
passes and says that the proofs were not checked.

| Function or type | Proved (checked by `bazel build`) |
|---|---|
| `Job` (ghost `ok`) | In every `Job`: state ≤ 3; 1 ≤ max_attempts ≤ 1000; attempts ≤ max_attempts; a ready job has an attempt left; a claimed job has used one; times ≤ 2^62 − 1. |
| `Job::claim` | `Some` exactly when the job is ready, due, the time is representable and the lease positive. The result is claimed, attempts + 1 (the new lease token), same max, lease valid at `now` and equal to `later now lease_ms`. A claimed job is never claimed, valid lease or not. |
| `Job::reap` | A job not (claimed with an expired lease) is returned unchanged, so a valid lease is never taken. An expired one becomes ready (attempt left) or dead (none left). Attempts and max never change. |
| `Job::settle` | `Some` exactly when the job is claimed under the decision's attempt (the stale holder's token never matches). Complete → done, fail → dead, retry → ready at `later now delay` if an attempt is left, else dead. Attempts and max never change. |
| `Job::new`, `Job::restore`, accessors | Fields as given; `restore` accepts exactly the rows that meet the invariant. |
| `transition`, `step` | No event removes a job, lowers attempts or changes the maximum. `step` keeps the length, every job before `at` and every job after it. |
| `census` | The four counts are `count 0..3` of the list and add up to its length. |
| `Backoff::delay` | `≡ specs.delay kind base cap n`, and `base ≤ result ≤ cap`. `Backoff` (ghost): 0 < base ≤ cap ≤ 30 days. |
| `Claim::retry`, `retry_after`, `complete`, `fail` | The decision carries the claim's attempt; `retry` waits exactly the declared delay, `retry_after` at least it. `Settled` (ghost): outcome ≤ 2, delay ≤ 30 days. |
| `after_failure` | `Leave` exactly when the commit was tried and the session was lost. `Retry` only for contention, or for a store error on a session lost before the commit. That it does retry then is tested, not proved; so are the four facts it is given (`judge`, `TxFailure`). |
| `later` | `≡ specs.later`; never earlier than `at` (when `at` fits); never past 2^62 − 1. |
| `JobDecl::new`, accessors (ghost `ok`) | 1 ≤ max_attempts ≤ 1000, 0 < timeout ≤ one day. |
| `Schedule::next_after` | Strictly after `after_ms`; for `every`: always `Some` below the horizon, a multiple of the interval, at most one interval later. |
| `Cron::next_after` | Strictly after `after_ms`, a whole minute, representable. |
| `Cursor::start`, `Cursor::poll` | A poll fires only the cursor's tick, only once it has come, and moves the next tick strictly past both `now` and the tick fired (each tick at most once, monotone); a poll that does not fire changes nothing. |
| Every function of `src/lib.rt` | Every index in bounds and no arithmetic overflow or cast out of range; every `#[total]` function terminates. |

## Planted bugs: the build must refuse each

`jobs/scripts/mutate.py` copies `src/`, `specs/`, `proofs/` and `BUILD.bazel` into a second
lane module (`$CASCABEL_SCRATCH/lanes/lib-jobs/proof/broken`, which must have no `jobs/`), applies one change, runs
`bazel build //jobs:cascabel_jobs`, and removes its copy. The unchanged crate must build before and
after, and a bug counts as refused only if the proof named in its entry of `planted.json`
fails; any other failure fails the check. Part of a run (all 25 are in `planted.json`), by `MUTATE=1 jobs/check-with-rattle.sh`:

```
REFUSED  claim takes over a claimed job (valid lease or not)        Job ghost invariant (attempts + 1 may pass max)
REFUSED  claim does not use up an attempt                            Job ghost invariant, line of `claim`
REFUSED  reap ignores the lease's end                                goal returns-clause-held
REFUSED  settle ignores the lease token                              goal returns-...-clause-token
REFUSED  settle retries a job that has no attempt left               Job ghost invariant (ready needs an attempt left)
REFUSED  exponential backoff doubles past the cap                    loop invariant of `delay` (d ≤ cap)
REFUSED  retry_after may come sooner than the declared backoff       goal returns-clause-declared
REFUSED  cursor fires missed ticks in a burst                        goal returns-clause-moved
REFUSED  an interval schedule lands one interval early (never fires) goal returns-...-clause-every
REFUSED  step drops the jobs after the one it changes                goal returns-clause-size
REFUSED  census counts a dead job as done                            loop invariant of `census` (the per-state counts of `each`)
REFUSED  restore accepts a ready job with no attempt left            Job ghost invariant
```

The exact goals of the last run are in `mutate.out` and `mutants.json` of the folder that the run names (`$OUT/jobs/results.XXXXXX`).
Two mutants (backoff past the cap, census) fail at a loop invariant rather than at a named
clause. In both the clause the invariant serves (`ceiling`, `each`) is exact, so no correct
invariant could carry the broken body through; but by this file's own rule (HANDOFF §8) that
is an argument, not a second refusal.

## Enforced by types (must not compile; `jobs/broken/`, checked by the script)

| File | Refused with |
|---|---|
| `drop_claim.rs` | a value that can't be dropped is lost here (`Claim` is linear) |
| `settle_twice.rs` | this value may have been moved |
| `forge_settled.rs` | `Settled` has no visible field `id` |
| `wrong_payload.rs` | expected `&u64`, found `&(u64, u64)` |
| `enqueue_outside_tx.rs` | `Enqueued` has no visible field `id` |

## Tested, not proved

- `jobs_check` (`tests/self_check.rs`, 1,079,045 checks): `month_day` against the Gregorian
  calendar on every day 1970–2400; `Cron::matches` against a reference written from
  crontab(5) on 600 random days of 300 random schedules; `Cron::next_after` is the *least*
  match, by brute force; the state machine on an 80,000-step random walk against a reference
  model; `step` and `census` on 5,000 random steps; backoff monotone on 20,000 random policies.
- `jobs_worker_check` (MemBackend) and `jobs_sqlite suite` (SQLite 3.45.1), 47 checks each:
  the job commits and rolls back with the business row; unknown kinds and mismatched
  declarations roll back; retries wait exactly the backoff and stop at max attempts; poison
  jobs go dead and never run again; bad payloads are failed unseen; uniqueness while pending;
  a crashed holder's job is left alone until its lease ends, then reaped and run as the next
  attempt, and dead after the last; a stalled holder's late decision is refused; 8 workers
  over 480 jobs (120 on SQLite) run each exactly once with no overlap; 8 workers with leases expiring under
  them never overlap under a valid lease; shutdown leaves no claim behind; two schedulers
  fire each tick once; describe tables and JSON.
- A real crash on SQLite: `jobs_sqlite crash` is killed (exit 9) inside a handler holding a
  claim; a restarted process 1 ms before the lease ends leaves the job alone, and at the end
  reaps it and completes it as attempt 2.
- That the shell writes back exactly the `Job` the pure functions return, and never deletes
  a job row (the census checks after each phase).

## Not stated as contracts (open)

- `Cron::next_after` returns the least matching minute, and `Cron::matches` is cron's rule:
  `matches` has no spec, so only "strictly later, a whole minute" is proved.
- `month_day` is the calendar: no calendar spec here (a later `civil` crate could give one).

## Trusted

- The Rattle compiler and checker, and AnTT.
- The shell (`jobs/worker/`), `db_runtime`, `db_sqlite`, SQLite, and the system clock.

## Reproduce

```
mkdir -p $CASCABEL_SCRATCH/lanes/lib-jobs/proof/module && cd $_   # MODULE.bazel, .bazelrc, .bazelversion as in PROVING.md
ln -sfn $CASCABEL_ROOT/jobs jobs
bazel run //jobs:cascabel_jobs.dev -- --threads 6
bazel build //jobs:cascabel_jobs
OUT=$CASCABEL_SCRATCH/lanes/lib-jobs/out MUTATE=1 $CASCABEL_ROOT/jobs/check-with-rattle.sh
```
