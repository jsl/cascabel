# cascabel_accounts: proof status

Two crates. `cascabel_accounts` (`src/lib.rt`, plain Rattle, every public function `#[total]`,
specs in `specs/Lib.antt`, default tactic in `proofs/Lib.antt`) is the model; it is **proved**.
`cascabel_accounts_shell` (`shell/src/`, Rust dialect) stores, mails, throttles and logs; it is
**tested**, and its own verified-build steps pass (see "The shell"). No axioms, no postulates,
no holes, nothing marked unproved, in either crate.

## Commands and results (2026-12-19, branch `lane/accounts`, Rattle 3237c1496)

```
accounts/check-with-rattle.sh        # tools/agent/check accounts --planted --write-status, the USAGE check, real SQLite
./verify.sh //accounts:cascabel_accounts
```

| Step | Result |
|---|---|
| `tools/agent/check accounts --planted --write-status` | PASSED: build, 4 self-check binaries (243 counted checks, 0 failed), 8 of 8 demos refused, verify 1 of 1 proved, 19 of 19 planted bugs refused |
| `./verify.sh //accounts:cascabel_accounts` | proved, 56 of 56 functions and types, no axioms, no unproved modules |
| `./verify.sh //accounts/shell:cascabel_accounts_shell` | blocked by `//json:cascabel_json` (json's 7 open `decode` goals on this branch); the shell's own steps pass |
| the same, in a scratch module where `json/` is `origin/main`'s | **proved**, no axioms, no unproved modules (`$CASCABEL_SCRATCH/accounts/main-json/module`) |
| `accounts_sqlite` (the flow suite on SQLite 3.45.1, the system libsqlite3) | 81 checks, 0 failed |
| `accounts_example FILE.sqlite3` (the three flows on real SQLite) | all steps as stated |
| USAGE.md's example is `examples/minimal.rs` | byte for byte |

### Self-check counts (2026-12-31)

The 2026-12-19 run predates both the fix for the duplicate total and `accounts_web_check`.
The reported total of 243 is consistent with counting 81 model checks twice and 81 in-memory
flow checks once. Together the two suites had 162 checks.

With `accounts_check` printing its total once, the 2026-12-31 agent run counted 188 checks
across five binaries. The model contributed 81, the in-memory flows 81 and
`accounts_web_check` 26. The two examples print no counts. All 188 checks passed,
and the run refused 9 of 9 demos and 19 of 19 planted bugs. SQLite runs separately.

## What the model proves (`src/lib.rt`)

| Item | Contract |
|---|---|
| `Lifetime`, `Moment`, `PasswordRules` (ghost invariants) | 60 s ≤ lifetime ≤ 30 days; a moment ≤ year 9999; 8 ≤ min ≤ max ≤ 1024. Constructors refuse exactly the out-of-range values. |
| `PasswordRules::check` | `TooShort` ⟺ length < min; `TooLong` ⟺ max < length; `Ok` ⟹ min ≤ length ≤ max |
| `hash_verifier` | 32 bytes (crypto's SHA-256) |
| `verifier_matches` | true ⟺ the two hashes are equal (crypto's `ct_eq`: no early exit, no data-dependent branch) |
| `Token` (ghost `bounded`), `Token::restore` | counters and expiry in range; a stored row outside them is refused |
| `Token::superseded` | `Issued` → `Superseded`; any other state unchanged (`settled`) |
| `Account::current`, `usable` | `≡ specs.current`, `≡ specs.usable`: issued, same user, same epoch, newest serial of its purpose, before expiry |
| `Account::session_current` | `≡ specs.session_ok`: the session's epoch is the account's |
| `Account::sign_in` | `Some` ⟺ verified, or the policy is `AllowUnverified`; the evidence names this user and epoch |
| `Account::issue` | the new token is usable now, bound to purpose and user, expires at now + lifetime; the purpose's serial + 1, the other purpose's serial, the epoch and `verified` unchanged; **`supersedes`**: every token usable before, of that purpose, is not usable after, at any time |
| `Account::redeem` | **`accepted`**: Accepted ⟺ usable ∧ purpose matches ∧ secret matched (∧ epoch below the cap); **`used`**: then the token is `Used`; **`spent`**: a `Used` token is never accepted and stays `Used`; **`settled`**: a non-issued token is unchanged; **`no_reuse`**: after acceptance the token is not usable at any time; **`unchanged`**: refused ⟹ the account is unchanged; **`verifies`**; **`revokes`**: an accepted reset moves the epoch by one; **`revokes_sessions`**: a session of the old epoch is no longer valid; **`revokes_tokens`**: every token usable before is not usable after, at any time |
| `plan_sign_up`, `plan_resend`, `plan_forgot` | each case of what the store found maps to exactly one plan (both directions), and each plan is one mail |
| `acknowledge` | the same `Ack` (`sealed ≡ 0`) for every plan |

The two counters (per-purpose serial, epoch) are what let "supersede every older token" and
"revoke every session and token" be stated for *all* tokens without a loop over a table.

## Type facts (`broken/`, each refused with the expected error)

`forge_verified.rs`, `read_ack.rs`, `revive_token.rs`, `endless_token.rs` (pure crate);
`log_address.rs`, `unsealed_mail.rs`, `forge_sealed.rs`, `reset_without_revoker.rs` (shell).
What each refuses is in USAGE.md.

## Planted bugs: the verified build refuses each (19 of 19)

| # | Bug |
|---|---|
| 1 | redeem accepts at the moment of expiry |
| 2 | redeem accepts a wrong secret |
| 3 | a completed reset keeps the epoch (sessions survive) |
| 4 | a spent token is handed back as issued |
| 5 | redeem skips the current-token check (superseded tokens work) |
| 6 | redeem skips the purpose check |
| 7 | issue does not move the serial (older tokens stay usable) |
| 8 | issuing a verify token moves the reset serial |
| 9 | unverified accounts may always sign in |
| 10 | the answer depends on the plan (enumeration) |
| 11 | forgot-password ignores unverified accounts |
| 12 | password minimum off by one |
| 13 | verifier comparison checks only the length |
| 14 | superseded() moves a used token |
| 15 | lifetime ceiling doubled |
| 16 | usable at the expiry second |
| 17 | verification does not mark the address verified |
| 18 | sign-up for a verified address creates an account |
| 19 | the session check accepts any older epoch |

Each was refused by a proof goal (not a compile error): e.g. #1 by `impl-Account-redeem:
returns-clause-accepted`, #3 by `returns-clause-revokes`, #10 by `acknowledge: returns`.

## Tested (not proved)

| What | Where |
|---|---|
| The model over every combination of 3 epochs × 3×3 serials × verified × purpose × 4 states × 3×3 token counters × 2 users × asked purpose × matched × 2 times (62,208 cases) against a reference | `accounts_check` (81 checks) |
| The flows end to end: sign-up (normalized address, one token, one parcel, nothing sent in the transaction), unverified sign-in refused, a second sign-up supersedes the first link and keeps the password, tampered / uppercase / short / wrong-purpose / superseded / expired / used links refused, verification, resend, reset (supersede, rule check first, revoker called, epoch, outstanding tokens superseded, old password refused, single use, expiry), enumeration (same reply and one parcel per request for free, pending, taken and unknown addresses; password rules before lookup), rollback (no account, token or mail), sealed parcel (no address or link in the stored bytes), transient retry, wrong key fails without sending, limits per address across IPs and per IP for redeeming, Retry-After, the log has no address or token | `accounts_flows_check` (memory, 81) and `accounts_sqlite` (SQLite, 81) |
| The three flows through the adapters, as an app wires them | `accounts_example_memory`, `accounts_example` (SQLite), `accounts_minimal` |

## Trusted

authz's PBKDF2-HMAC-SHA-256 and `verify_password`; crypto's SHA-256, XChaCha20-Poly1305 and
getrandom; ratelimit's tables (proved there; the mutex around them here); db_runtime, SQLite;
the system clock; the jobs worker and the mailer. That the rows mirror the model is tested, not
proved (the shell is not proved to call `redeem` before writing).

## Open

- **Server hooks** (server/ is off-limits): the client IP on `Cx`; a session store that can
  revoke by user (or carry the epoch in the cookie and ask `Accounts::session_current`); a
  `start_session` that takes `&Verified`. Until then, sessions started before a reset live
  until their expiry or a restart in the current in-memory registry; the stored epoch already
  refuses them to any code that asks `session_current`.
- **Timing**: an unknown address and a wrong password both run PBKDF2 (a dummy hash), and
  sign-up hashes whether or not it stores; this is by construction, not measured.
- **Sign-in lockout**: sign-in is limited by a sliding window per IP and per address, not by
  ratelimit's escalating `SignInGate` lockout (which needs the server's `SignedIn` hook).
- The limits live in memory, per process.
- No `CONTRACTS.lock`: a person approves the contracts first.
- `tools/agent` finding: a demo with the placeholder `// expect: ?` was counted `refused`
  because the compiler output contained a `?`; the README says it should report `wrong-error`.
