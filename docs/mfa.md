# Second-factor sign-in (`mfa/`): what is guaranteed

> **Status.** `mfa/` is an optional accounts extension whose own flows (enrolment, the code
> step, recovery codes, the sign-in challenge) are proved or tested as listed below. **When an
> app installs the server's second-factor gate** (`SecureBuilder::second_factor_gate`, with
> `cascabel_mfa_web::Gate` and `HasAccounts::hands_over_sign_in`), every session on that router
> starts from this library's decision: `Cx::mint` refuses the password evidence
> (`start_session_verified`) and the plain start there, before any session is registered. That
> refusal is run-time code in the server's Rust dialect, **tested, not proved** (see
> [Server integration](#server-integration)). An app that does not install the gate gets no
> enforcement, exactly as before. `Requirement::Roles` is unavailable until switching the
> account membership rechecks the factor requirement.

How to use it: [`mfa/USAGE.md`](../mfa/USAGE.md). The proof record:
[`mfa/PROOF-STATUS.md`](../mfa/PROOF-STATUS.md) and `mfa/status.json`.

## Shape

| Crate | Dialect | Status | What |
|---|---|---|---|
| `cascabel_mfa` (`mfa/src`) | plain Rattle | proved (`./verify.sh //mfa:cascabel_mfa`), no axioms, no unproved module | HMAC-SHA-1, HOTP/TOTP, the replay guard, the enrolment state machine, recovery codes, the sign-in challenge, `Authenticated`, base32, the `otpauth://` URI |
| `cascabel_mfa_shell` (`mfa/shell`) | Rust | tested (memory and real SQLite) | the declaration, the `<user>_mfa` row, sealed secrets, hashed recovery codes, signed challenge tokens, limits, log |
| `cascabel_mfa_web` (`mfa/web`) | Rust | tested on the secure router with the gate (`mfa_web_check`: in memory through `Router::handle` and over a socket; `mfa_web_sqlite`: real SQLite, concurrent) | `Gate::new(GateKey)`, `Gate::start_session(cx, Authenticated, account, role)` |

Nothing outside `mfa/` depends on these crates (see [Optional](#optional)); the server's gate
(`server/src/gate.rs`) knows nothing of them. The pure crate
depends on `accounts` (for `Verified`), `crypto` and `ws`; it does no IO.

Kinds of guarantee used below:

- **type**: the compiler refuses the opposite (private fields, no constructor, linear values,
  missing traits); the `broken/` demos are checked to be refused.
- **proved**: a contract of `cascabel_mfa`, checked by the verified build; named as
  `function` / `clause` (the `ensures` label), or a lemma in `mfa/proofs/Lemmas.antt`.
- **tested**: a check in `mfa_check` (pure, 151 checks), `mfa_shell_check` / `mfa_sqlite`
  (the shell, 69 checks on each backend), `mfa_web_check` (the gated router, 22: in memory and
  over a socket), `mfa_web_sqlite` (the gated router on real SQLite, concurrent submissions, 11)
  or `server_check --self-check` (the server's gate checks, 11, in the request-safety group).
- **argued**: true by reading the code, with no proof or test of its own.
- **not guaranteed**: what holds for none of these reasons, or does not hold.

## Enrolment

| Guarantee | Kind | Where |
|---|---|---|
| A factor becomes active only through `Possession`, which only `Factor::verify_pending` makes, and only for a correct code of the pending secret inside the window | type + proved | `Possession` has private fields; `verify_pending` / `some`, `matches` (SHA-1); `confirm` / `activates` |
| `confirm` activates only a pending enrolment, and the new generation is the pending serial (older secrets and older evidence stop binding) | proved | `Factor::confirm` / `activates`, `evidence` |
| Starting an enrolment never deactivates the current factor; while a re-enrolment is pending the old factor stays active | proved | `Factor::begin` / `opens` (`f.active ≡ self.active`) |
| Re-enrolling a user with an active factor needs a step-up `SecondFactor` for the active generation, no older than `fresh_within` | proved | `Factor::begin` / `guarded` (`specs.step_up_ok`) |
| Disabling needs a `SecondFactor` that binds (user, generation) and is recent; afterwards nothing is active or pending | proved | `Factor::disable` / `guarded`, `off` |
| One `SecondFactor` cannot be used for two actions (for example disable, then re-enrol) | type | `SecondFactor` is linear; `broken/reuse_second_factor.rs` |
| A `SecondFactor` cannot be built by hand | type | `broken/forge_second_factor.rs` |
| Declared parameters are in bounds: 6–8 digits, 10–300 s step, skew ≤ 2, secret 16–64 bytes | proved | `Totp::new` / `digits`, `kept` and the ghost bound; `Secret::from_bytes` / `length` |
| The provisioning URI cannot be broken out of: the encoded issuer and account hold only unreserved bytes and `%XX` escapes, so no `&`, `?`, `:` or `#` of theirs survives | proved | `percent_encode` / `safe` (lemma `pct-safe`); `provisioning_uri` / `exact` |
| The secret in the URI is base32 of the stored bytes, alphabet only | proved | `base32` / `alphabet` (lemma `base32-safe`) |
| Secrets cannot be printed or copied | type | `Secret` has no `Debug`, `Display`, `Clone`; `broken/log_secret.rs` |
| Log events cannot carry a typed code | type | `MfaEvent` fields are numbers and `&'static str`; `broken/event_with_code.rs` |
| Secrets are sealed at rest (XChaCha20-Poly1305 under the declared key, bound to the user and the secret's serial); the row holds no plaintext secret | tested | `mfa_shell_check` / `mfa_sqlite` ("the pending secret is sealed", "the active secret is sealed") |
| Secrets come from the OS random source (`cascabel_crypto::random`); 160 bits for SHA-1, 320 for SHA-256/512 | argued | `shell/src/flows.rs`, `new_secret` |
| **Not guaranteed**: `Secret` is not zeroized on drop (the shell holds secrets only for the length of a call). The shell's own code (row mapping, sealing context, token format) has no contracts. | | |

## Recovery

| Guarantee | Kind | Where |
|---|---|---|
| A recovery code is accepted only for the current set, an unspent slot, an active factor of the same user | proved | `Recovery::redeem` / `accepted` |
| A spent code is refused | proved | `Recovery::redeem` / `single_use` |
| Redeeming spends exactly that slot and changes no other | proved | `Recovery::redeem` / `spends`, `others` (lemma `spent_at-set-other`), `keeps` |
| A refused redemption changes nothing | proved | `Recovery::redeem` / `unchanged` |
| A new set retires every older code (the generation moves; the old set's hashes are never consulted) | proved | `Recovery::regenerate` / `fresh` |
| A slot found by `find_slot` is below 10 and its stored hash is the presented one | proved | `find_slot` / `found` |
| Every slot is compared with `ct_eq` and all ten are scanned | argued | `find_slot`'s loop has no early exit |
| Codes are stored only as SHA-256 hashes over (purpose, user, set generation, normalized code); 80 bits each; shown once | tested | `mfa_shell_check` / `mfa_sqlite` ("only hashes stored") |
| Redemption evidence is a `SecondFactor` of method `RecoveryCode` for the active generation | proved | `Recovery::redeem` / `evidence` |
| `RecoveryCodes` cannot be printed | type | no `Debug`/`Display` |
| **Not guaranteed**: the hash is unkeyed SHA-256, so a stolen database lets an attacker test guesses of the 80-bit codes offline, per user and set. Constant time of SHA-256 and `ct_eq` is crypto's, not proved here. | | |

## Replay prevention

| Guarantee | Kind | Where |
|---|---|---|
| A code is accepted only for a time step inside `[c − skew, c + skew]` | proved | `Factor::verify` / `accepted` (`specs.in_window`) |
| …and only for a step after the last accepted one | proved | `Factor::verify` / `accepted` (`specs.fresh`) |
| After acceptance no step at or before the accepted one is fresh: the same code (or an earlier one) never works again | proved | `Factor::verify` / `no_replay` |
| Nothing spent becomes fresh again, and the last accepted step never moves back | proved | `Factor::verify` / `spent_stays`, `monotone` |
| A refused code changes nothing | proved | `Factor::verify` / `unchanged` |
| For SHA-1 the accepted code is exactly RFC 4226's HOTP of that step (RFC 6238's TOTP at the moment) | proved | `Factor::verify` / `matches`; `hotp` / `sha1`; `totp` / `sha1`; `hmac_sha1` (`≡ specs.hmac_sha1`); `truncate` |
| For SHA-256 and SHA-512 the code length and truncation are proved; the HMAC values are checked against RFC 6238 Appendix B | proved (length) + tested (values) | `mac` / `size`; `mfa_check` |
| The confirming code of an enrolment counts as used: it does not work again as a sign-in code | proved | `Factor::confirm` / `activates` (`used ≡ true`, `last ≡ proof.step`) |
| A code is refused when replayed, also with a new challenge after the row was written and read back | tested | `mfa_shell_check` / `mfa_sqlite` ("replayed code refused", "replay across challenges refused") |
| Attempts are limited per user and per address; the answers are the same whether or not the user has a factor | tested | `mfa_shell_check` / `mfa_sqlite` |
| Codes are compared with `ct_eq` | argued | `search` in `factor.rt` |
| Two submissions of the same valid code start together. One returns 303 with a session and one returns 401 without a cookie, on one router and on two routers with two database pools over one SQLite file (nine rounds) | tested | `mfa_web_sqlite` |
| **Not guaranteed**: that the two submissions overlapped in time (the threads are released together; overlap is not measured); the result rests on the database serializing write transactions (db_runtime has one writer per pool; SQLite one writer per file), argued. The window search stops at the first matching step, so its timing can show which step of the window matched (only for a correct code). Constant time is not a theorem. | | |

## Session issuance

| Guarantee | Kind | Where |
|---|---|---|
| `Authenticated` cannot be forged: only `Factor::password_only` and `Factor::complete` make one | type | private fields; no other constructor |
| `password_only` gives `Authenticated` only when the user has no active factor and the declaration does not ask for one, and records `second_factor ≡ false` | proved | `Factor::password_only` / `some`, `what` |
| `complete` gives `Authenticated` only for the user's newest challenge, unexpired, for the same user and password epoch, with a second factor for the active generation shown between the challenge's issue and now, and records `second_factor ≡ true` | proved | `Factor::complete` / `sound`, `grants` |
| A sign-in challenge is single-use: completing it moves the serial | proved | `Factor::complete` / `single_use`; `Factor::next_challenge` / `moved` |
| A challenge token that is tampered, foreign, expired, of an older epoch (a password reset in between) or spent is refused | tested | `mfa_shell_check` / `mfa_sqlite` |
| `Gate::start_session` takes only `Authenticated`; a bare `Verified` does not type-check there | type | `broken/session_without_factor.rs` |
| `GatePassed` (the only evidence a gated router mints from) and `GateKey` cannot be built outside the server; once the key is in a `Gate`, app code cannot reach it | type | `broken/forge_gate_passed.rs`, `broken/forge_gate_key.rs`, `broken/attest_through_gate.rs` |
| On a gated router, `Cx::start_session_verified` and `Cx::start_session` answer 500 and register no session; a `GatePassed` of another router's key is refused; `start_session_gated` on a router without a gate is refused; `build()` refuses a gate without a session check, and a second gate | tested | `server_check --self-check` (request-safety group, `gate:` checks); six mutants of `cx.rs`, `router.rs`, `secure.rs` each make it fail (run by hand, not committed) |
| For an enrolled user with a required factor, the `/account/sign-in` route (handing over to `Mfa::sign_in`) answers a challenge with no Set-Cookie and no session registered; a handler calling `Cx::start_session_verified` answers 500 with no Set-Cookie and no session registered | tested | `mfa_web_check` (`GATE CLOSED` checks: `Router::handle`, and over a socket on 127.0.0.1:4818), counting the router's live sessions |
| Completing the factor succeeds once: the right code gives a session the router serves; the same challenge again (with a later code) gives no cookie and no session | tested | `mfa_web_check` (memory and socket) |
| A user with no factor (`Requirement::Enrolled`) gets a session from the `/account/sign-in` route, through the gate | tested | `mfa_web_check` |
| An app that does not install the gate keeps the flow it had: `/account/sign-in` stays the read route that starts the session from `Verified` | tested | `accounts_web_check` and accounts' other suites, unchanged and passing; `server_check`'s session checks (`no gate:` checks) |
| **Not guaranteed**: that the second factor is required without the gate. `Cx::start_session_verified` stays public and `Verified` stays `Copy`; on a router without `second_factor_gate` both work as before. | | |
| **Not guaranteed**: the gate is a run-time refusal in `Cx::mint` (Rust dialect: the verified build checks totality, overflow and indexing there, no contract). Code that holds the `GateKey` before handing it to `Gate::new` (the app's start-up) can attest a password-only sign-in; a gated router accepts its own key only, but any code that can build the router can call `second_factor_gate()`. | | |
| **Not available**: `Requirement::Roles` (`MfaDecl::build` refuses it with `mfa.roles_unavailable`, tested in `mfa_shell_check` / `mfa_sqlite`). A role decided at sign-in would not follow a session into another account. It returns when switching the account membership rechecks the factor requirement (below). | | |

## Server integration

Done on this branch (main at 4a08936). The server does not depend on `cascabel_mfa`; it gets a
gate key instead, made only by the router builder.

- `server/src/gate.rs`: `GateKey` (no visible field, not `Clone`, bound to one router by a
  random value) and `GatePassed` (no visible field, not `Clone`), made only by
  `GateKey::attest(&Verified)`.
- `SecureBuilder::second_factor_gate(self) -> (SecureBuilder<S>, GateKey)`; `build()` refuses
  it without a `session_check` and when declared twice. The router passes the binding to every
  request's `Cx` beside `verified_sessions`.
- `server/src/cx.rs`: one mint. The entry points name the evidence they hold; `Cx::mint`
  alone decides whether it is enough, before it registers anything:

  ```rust
  enum Evidence { Plain, Password(u64), Gated { gate: u64, epoch: u64 } }

  start_session(p, a, r)            -> mint(p, a, r, Evidence::Plain)
  start_session_verified(&v, a, r)  -> mint(v.user(), a, r, Evidence::Password(v.epoch()))
  start_session_gated(passed, a, r) -> mint(passed.user, a, r, Evidence::Gated { gate, epoch })

  fn mint(..., evidence: Evidence) {
      Plain    on a gated router or with a session check -> 500
      Password on a gated router                       -> 500
      Gated    on a router without a gate, or another router's key -> 500
      otherwise: the epoch (None for Plain) and today's mint (access, role, principal 0)
  }
  ```

  The `verified_sessions` refusal that `start_session` had moved into `mint`. On a router
  without the gate nothing changes.
- `mfa/web`: `Gate::new(key)` takes the key by value; `Gate::start_session(cx, auth, account,
  role)` is `cx.start_session_gated(key.attest(&auth.verified()), account, role)`.
- `accounts/web`: `HasAccounts::hands_over_sign_in() -> bool` (default `false`: the read route
  `/account/sign-in` as before) and `HasAccounts::after_password(&mut self, cx, Verified)`.
  When the app hands over, `/account/sign-in` is a write route (the second factor records a
  challenge) that checks the password with the same refusals and answers with the hook's
  response; it never starts a session itself. An app with the gate that does not hand over
  gets 500 from sign-in (closed, unusable), and one that hands over without a hook gets 500.
  The cost: with hand-over the password hash is computed under the state write lock.

**Multi-account sessions (one mint path).** The membership lane (`origin/lane/multi-account`)
adds `Cx::switch_account`, which re-mints through `Cx::mint`. With this change it passes
rotation evidence: add `Evidence::Rotation(Option<u64>)` and the arm
`Evidence::Rotation(epoch) => epoch` (allowed on every router: the session it rotates passed
whatever the router required when it started; it cannot raise or lower the evidence). Every
later way to start a session (OAuth sign-in, a mailed link, …) must reach `mint` with its own
`Evidence` variant, so the rule stays in one place.

**`Requirement::Roles` and memberships.** `Requirement::Roles` is decided at sign-in for the
role the app passes to `Mfa::sign_in`. With memberships the role is per account and per
request, so a user who signed in as `member` without a factor could act as `admin` in another
account. `MfaDecl::build` therefore refuses `Roles` (`mfa.roles_unavailable`). It returns when
the signed session records whether the second factor was shown (for example a
`second_factor` bit in `GatePassed`, carried into the session by `Evidence::Gated`) and
`switch_account` (and the per-request membership check) refuses a role that requires the
factor for a session without it. That step touches `access.rs` and is not designed in detail
here.

**What is still not true.** The gate is a run-time refusal (tested, not proved), like the
`verified_sessions` refusal before it. A type-level guarantee would need `Verified` to stop
being `Copy` and `start_session_verified` to be unavailable on a gated router: a breaking
accounts/server change for a person to decide.

## Crypto coordination

| Primitive | Where it comes from |
|---|---|
| constant-time compare | `cascabel_crypto::ct_eq` (codes in `factor.rt`, recovery hashes in `recovery.rt`) |
| HMAC-SHA-256 / -512 (TOTP with those hashes) | `cascabel_crypto::{hmac_sha256, hmac_sha512}` |
| SHA-256 (recovery-code hashes, the test random source) | `cascabel_crypto::sha256` |
| challenge-token signature | `cascabel_crypto::HmacKey` (`sign`, `verify`) |
| sealing secrets at rest | `cascabel_crypto::XKey` (XChaCha20-Poly1305), nonces from `cascabel_crypto::random::nonce` |
| random bytes (secrets, recovery codes) | `cascabel_crypto::random::fill` |
| base64url (token encoding) | `cascabel_crypto::{base64url_encode, base64url_decode}` |
| HMAC-SHA-1 | **local**: `mfa/src/hmac_sha1.rt` only, over `cascabel_ws::sha1` |
| base32 (RFC 4648 §6, encoding) | **local**: `mfa/src/base32.rt` only |

No local copy of a primitive that `crypto/` has was found. The two local modules exist because
`crypto/` has no SHA-1, HMAC-SHA-1 or base32; each is a candidate to move to `crypto/` (with
`ws`'s SHA-1), after which `cascabel_mfa` would re-export it. What they carry:

- `hmac_sha1.rt`: `hmac_sha1` ensures `result ≡ specs.hmac_sha1 key message` (RFC 2104,
  B = 64, ipad 0x36, opad 0x5c, a key longer than 64 bytes replaced by its SHA-1); the private
  `byte_at` (`≡ specs.at0`), `block_key` (`≡ specs.key_block`), `padded` (`≡ specs.pad_from 64 0`).
  Specs it needs: `at0`, `key_block`, `pad_from`, `hmac_sha1`, ws's `sha1`; lemmas `at0-some`,
  `at0-past`, `pad-step`. Values also checked against RFC 2202 cases 1, 2, 6, 7.
- `base32.rt`: `base32` requires `length bytes % 5 ≡ 0` and ensures `result ≡ specs.base32 bytes`
  and `alphabet` (`specs.all_b32 result ≡ true`); the private `b32_char` (`≡ specs.b32_char`).
  Specs: `b32_char`, `is_b32_char`, `all_b32`, `base32`; lemmas `base32-drop5`, `base32-safe`,
  `b32_char-safe`. The library has no decoder (an authenticator app decodes); three test and
  example files carry a small decoder for that role.

Not copies: `uri.rt`'s `hex_up` is an upper-case hex digit for percent-encoding (RFC 3986
§2.1), while `crypto`'s `hex_encode` is lower-case by its spec. The shell defines its own
`Requester` (the same shape as `cascabel_accounts_shell::Requester`) because it does not depend
on the accounts shell; an app converts between them (`mfa_web_check` does).

## Optional

Nothing in the default app path depends on mfa. Checked on this branch:

- `grep -rn cascabel_mfa --include=BUILD.bazel .` names only `mfa/BUILD.bazel`,
  `mfa/shell/BUILD.bazel` and `mfa/web/BUILD.bazel`;
- in the root `build.sh` no crate or binary line other than the `mfa` ones lists a
  `cascabel_mfa*` dependency, and `cascabel_mfa_web` is not in `build.sh` at all (it is in
  `mfa/crates.txt`, as `cascabel_accounts_web` is in `accounts/crates.txt`);
- the server's gate (`server/src/gate.rs`) and the accounts hook name no mfa crate; with the
  gate not declared and `hands_over_sign_in` at its default, server and accounts behave as on
  main (their suites pass unchanged);
- `bazel query 'rdeps(//..., //mfa:cascabel_mfa)'` returns only targets under `//mfa`.
