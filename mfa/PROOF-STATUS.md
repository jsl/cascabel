# cascabel_mfa: proof status

`mfa/src/` is plain Rattle (lib, hmac_sha1, base32, otp, factor, recovery, uri). Every public
function is `#[total]`; `#![total(derives)]`. Specs: `specs/Lib.antt`; proofs: `proofs/`
(Lemmas, loop Invariants, goal Answers). **No axioms, no postulates, no holes, no unproved
module.**

**Enforcement is tested, not proved.** The proofs below are about this library's own flows.
That a session on a router with the server's second-factor gate needs this library's decision
is a run-time refusal in the server's `Cx::mint` (Rust dialect), shown by `server_check`'s gate
checks, `mfa_web_check` and `mfa_web_sqlite` (below; docs/mfa.md, "Server integration"). On a
router without the gate nothing requires the second factor.

Verdicts on 2026-12-19, branch `rec/mfa` on main 4a08936, Rattle 3237c1496:

| Command | Result |
|---|---|
| `./verify.sh //mfa:cascabel_mfa` | **proved**, axioms none, unproved modules none |
| `tools/agent/check mfa --planted --write-status` | passed: 107 of 107 goals, 14 of 14 planted bugs refused, 242 self-check checks (5 binaries), 8 of 8 demos refused |
| `mfa/check-with-rattle.sh` | passed: the above, the USAGE example, `mfa_sqlite` 69 of 69, `mfa_example_sqlite`, `mfa_web_sqlite` 11 of 11 |
| `./verify.sh //mfa/shell:cascabel_mfa_shell` | proved (Rust dialect, no contracts of its own: totality, overflow and index goals) |
| `./verify.sh //mfa/web:cascabel_mfa_web` | proved (same: no contracts of its own) |

`status.json` is the machine-written record of the `tools/agent/check` run.

```
tools/agent/check mfa --planted      # build, self-checks, demos, verified build, planted bugs
./verify.sh //mfa:cascabel_mfa       # the verified build alone
mfa/check-with-rattle.sh             # all of that, the USAGE check, and real SQLite
```

## Proved (functional contracts against specs/Lib.antt)

| Item | Contract |
|---|---|
| `hmac_sha1(key, msg)` (`hmac_sha1.rt`) | `≡ specs.hmac_sha1` (RFC 2104 over ws's proved `sha1`: key block, ipad/opad) |
| `mac(alg, key, msg)` | SHA-1: `≡ specs.hmac_sha1`; every algorithm: length 20/32/64 |
| `truncate(mac)` | `≡ specs.truncate` (RFC 4226 §5.3 dynamic truncation), `< 2^31` |
| `decimal(v, d)` | `≡ specs.dec_from` (d ASCII digits, leading zeros) |
| `hotp(alg, key, c, d)` | SHA-1: `≡ specs.hotp_text key c d`; length `d` |
| `totp(alg, key, period, t, d)` | SHA-1: `≡ specs.totp_text` (`hotp` at `t / period`) |
| `Totp::new` | `Ok` exactly when 6 ≤ digits ≤ 8, 10 ≤ period ≤ 300, skew ≤ 2; ghost invariant |
| `Secret::from_bytes` | `Ok` exactly for 16..=64 bytes (≥ 128 bits; the shell makes 160 or 320) |
| `Factor::verify` | `accepted`: active, step in the window `[c−skew, c+skew]`, step fresh (after the last accepted); `matches` (SHA-1): the code is `hotp_text secret step`; `advances`: `last := step`, `used`; `unchanged` on refusal; `no_replay`: no step ≤ the accepted one is fresh afterwards; `spent_stays`: nothing spent becomes fresh; `monotone`: `last` never decreases |
| `Factor::begin` | `opens` a pending serial `+1`, **keeps `active` as it was**; `guarded`: an active factor needs a step-up that binds (user, generation) and is recent |
| `Factor::verify_pending` / `confirm` | `Possession` only for the pending serial with a matching code in the window; `activates` only from `pending`, generation := that serial (older secrets and evidence stop binding), records the confirming step |
| `Factor::disable` | `guarded`: the evidence binds and is recent (`fresh_within`); `off` |
| `Factor::password_only` | `Some` exactly when not active, the declaration does not ask for a factor, same user; `second_factor ≡ false` |
| `Factor::complete` | `sound`: challenge serial current, unexpired, same user (challenge, verified, factor), same epoch, `issued_at ≤ proof.at ≤ now`, evidence binds; `single_use`: challenge serial `+1`; `grants`: `second_factor ≡ true` |
| `find_slot` | a found slot `< 10` and its 32-byte hash is the presented one (it scans all ten slots with no early exit: by construction, not a clause) |
| `Recovery::redeem` | `accepted` ↔ right generation, slot < 10, not spent, factor active, same user; `spends` exactly that slot (`specs.spend`); `single_use`; `others`: every other slot unchanged; `unchanged` on refusal |
| `Recovery::regenerate` | generation `+1`, none spent (the old set's generation no longer matches) |
| `base32` (`base32.rt`) | `≡ specs.base32` (RFC 4648, whole 5-byte groups), alphabet only |
| `percent_encode` | `≡ specs.pct`; `safe`: the output has only unreserved bytes, `%` and hex digits |
| `provisioning_uri` | `≡ specs.otpauth`; `Some` exactly for secrets of whole base32 groups |
| ghost invariants | `Factor`: `generation ≤ serial ≤ MAX_COUNTER`, `last ≤ MAX_TIME`; `Moment`, `ChallengeLife`, `Freshness`, `Totp`, `Secret` bounds |

Not proved functionally: HMAC-SHA-256/512 (crypto's contracts give the lengths only; the
values are tested by the RFC 6238 vectors). Constant time is not a theorem: codes and recovery
hashes are compared with crypto's `ct_eq`, and `find_slot` scans all ten slots, but the window
search in `factor.rt` stops at the first matching step (its timing can show which step of the
window matched a correct code).

## Planted bugs (`planted.json`): the verified build refuses each

| Bug | Refused |
|---|---|
| verify accepts the last accepted step again (replay) | yes |
| window off by one above / below | yes / yes |
| dynamic truncation offset modulo 15 | yes |
| a spent recovery code is accepted again | yes |
| begin activates without a confirming code | yes |
| confirm activates without a pending enrolment | yes |
| verify forgets the last accepted step (state moves backwards) | yes |
| a challenge stays usable after completing | yes |
| complete accepts an expired challenge | yes |
| `password_only` gives `Authenticated` to a user with an active factor | yes |
| disable accepts a stale second factor | yes |
| redeeming one recovery code spends another | yes |
| percent-encoding lets `&` through (parameter injection) | yes |

## Type facts (the compiler; `broken/`)

`SecondFactor`, `Possession`, `Authenticated`, `Checked`, `Admitted`, `Redeemed` have private
fields and no public constructor; `SecondFactor` and `Possession` are linear (no `Copy`/`Clone`);
`Secret` has no `Debug`/`Display`/`Clone`; the shell's `Provisioning` and `RecoveryCodes` have no
`Debug`; `MfaEvent` fields are `u64` and `&'static str`. The server's `GatePassed` and `GateKey`
have no visible field (only `GateKey::attest` and `SecureBuilder::second_factor_gate` make
them) and `cascabel_mfa_web::Gate` keeps its key private. Eight demos, each refused with the
expected error.

## Tested, not proved

- `mfa_check` (151 checks, of which 56 are RFC vectors): RFC 2202 HMAC-SHA-1 cases 1, 2, 6, 7
  (4); RFC 4226 Appendix D (HMAC, truncation, HOTP for counters 0–9: 30); RFC 6238 Appendix B
  (all 18: SHA-1/256/512 at six times); RFC 4648 base32 (4, one of them the RFC 6238 seed); then
  percent-encoding and an injection attempt in the URI, the declared bounds, the state machine
  and recovery codes (95).
- `mfa_shell_check` (69 checks, memory) and `mfa_sqlite` (the same 69, real SQLite 3.45):
  declarations (`Requirement::Roles` refused with `mfa.roles_unavailable`), sealed secrets (no
  plaintext in the row), hashed recovery codes, challenge tokens (tampered, foreign, expired,
  older epoch, spent), replay across challenges, recovery codes, re-enrolment supersedes,
  regeneration retires, disable, requirement `Always` (enrolment at sign-in) and `Enrolled`,
  throttling per user, identical answers with and without a factor, corrupt rows refused.
- `mfa_web_check` (22 checks): the app of `tests/web_app.rs` on main's secure router with
  `second_factor_gate`, beside main's `.account_flows()` (sign-in handed over through
  `HasAccounts::after_password`), driven through `Router::handle` in memory and then over a
  socket on 127.0.0.1:4818 (`MFA_WEB_PORT`, else the low end of `CASCABEL_TEST_PORTS`). For
  an enrolled user: main's `/account/sign-in` answers a challenge with no Set-Cookie and no
  live session added; a handler calling `Cx::start_session_verified` answers 500 with no
  Set-Cookie and no live session added (the two `GATE CLOSED` checks that replaced the
  `BYPASS OPEN` ones); a wrong code gets nothing; the right code gets a session the router
  serves; the same challenge again gets nothing. A user with no factor gets a session from
  the password, through the gate.
- `mfa_web_sqlite` (13 checks, real SQLite): two threads released together submit the same
  valid code for one challenge, on one router and on two routers with two database pools on
  one SQLite file (nine rounds): exactly one gets a 303 with a session, the other a 401
  without a cookie, and the live sessions grow by one. That the two overlapped in time is not
  measured.
- `server_check --self-check` (server, request-safety group, 11 `gate:` checks): the refusals
  of `Cx::mint` on a gated router, a foreign key, a router without a gate, and `build()`'s
  checks. Six mutants of `cx.rs`, `router.rs` and `secure.rs` were each caught by these checks
  (run by hand with a scratch script; not part of `planted.json`, whose server file belongs to
  the JSON-number check).
- `mfa_example` / `mfa_example_sqlite`, `mfa_minimal`.

## Open

- **Enforcement is not proved.** The gate is a run-time refusal in the server (tested). A
  type-level guarantee would need `Verified` not to be `Copy` and `start_session_verified` to
  be unavailable on a gated router (an accounts/server API change for a person to decide).
- **`Requirement::Roles` is unavailable** until switching the account membership rechecks the
  factor requirement (docs/mfa.md).
- `cascabel_mfa_shell` and `cascabel_mfa_web` have no contracts of their own; what they do is
  tested, not proved (their verified builds pass on totality, overflow and index goals only).
- `Secret` is not zeroized on drop (a custom `Drop` needs an invariant the proof does not yet
  carry); the shell keeps secrets only for the length of a call.
- HMAC-SHA-1 (`src/hmac_sha1.rt`) and base32 (`src/base32.rt`) live here because crypto has
  neither; each module's header lists the contracts, specs and lemmas it would take along if it
  moved to crypto (with ws's SHA-1).
- No `CONTRACTS.lock`: contracts await a person's sign-off (`python3 tools/contracts/lock.py mfa`).
