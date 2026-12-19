# Second-factor sign-in (TOTP): declare it, mount it

For an agent building an app. Crates: `cascabel_mfa` (pure, **proved**: RFC 4226/6238 codes,
replay, the enrolment state machine, recovery codes, sign-in evidence), `cascabel_mfa_shell`
(storage, secrets, recovery codes, challenge tokens, limits, log; **tested** on memory and real
SQLite) and `cascabel_mfa_web` (the session adapter for the server's second-factor gate,
**tested** on main's router). You declare
whom the sign-in flow asks for a second factor; the codes, the replay guard, the recovery codes,
the answers and the limits come with it.

**Status: optional; enforced when you install the gate.** The library's own flows are proved or
tested (docs/mfa.md lists each guarantee). On a router built with
`SecureBuilder::second_factor_gate` (see "Mounting"), the server refuses every session start
except the gate's: `Cx::start_session_verified` and `Cx::start_session` answer 500 and register
no session (tested, not proved). Without the gate the server does not require the second factor.

## What you declare

| Setting (`MfaDecl::new(user_entity)`…) | Default | Checked by `build()` |
|---|---|---|
| `.issuer(name)` | required | 1 to 64 bytes, no control byte (percent-encoded in the URI, proved) |
| `.totp(Algorithm::Sha1, digits, period_s, skew_steps)` | SHA-1, 6, 30 s, 1 | 6 to 8 digits, 10 to 300 s, skew ≤ 2 (`Totp::new`, proved) |
| `.require(Requirement::…)` | `Enrolled` | whom `sign_in` asks for a code: `Enrolled` or `Always`. `Roles(…)` is refused (`mfa.roles_unavailable`) until switching the account membership rechecks the requirement (docs/mfa.md) |
| `.challenge_within(s)` | 300 | 30 to 900 s (`ChallengeLife`, proved) |
| `.fresh_within(s)` | 300 | 30 to 3600 s (`Freshness`, proved): how old a code may be for re-enrolment, disabling, a new recovery set |
| `.limit(Limit::new(per_user, per_ip, window_s))` | 5, 20, 900 | ratelimit's bounds |

`build()` returns every problem at once (`DeclIssue { field, code }`); `plan.describe()`,
`plan.describe_markdown()` and `plan.describe_json()` are what a reviewer reads. Add
`entities(user_entity)` (one `<user_entity>_mfa` entity, a row per user who ever enrolled) to
the schema beside accounts' `entities(user_entity)`, then
`plan.open(schema, secret_key, challenge_key, clock, random, log)`:

- `secret_key: XKey` seals each secret at rest (declare it with `KeyDecl::encrypt_at_rest`);
- `challenge_key: HmacKey` signs sign-in challenge tokens: a key for this purpose only;
- `random`: `SystemRandom` (the OS). `SeqRandom` is for tests only.

## A complete example

This is `examples/minimal.rs` (`mfa_minimal`, run by `tools/agent/check mfa`;
`check-with-rattle.sh` checks this block is that file). `examples/life.rs` is the whole life of
one user with a manual clock: enrol, confirm, sign in with a code, the same code refused, a
recovery code, disable (`mfa_example` on memory, `mfa_example_sqlite FILE` on real SQLite).

```rust
//! The smallest app that uses cascabel_mfa_shell: declare, open, enrol, confirm, sign in.
use std::sync::Arc;

use cascabel_accounts::{Account, SignInPolicy};
use cascabel_crypto::{random, HmacKey, XKey};
use cascabel_mfa::{totp, Algorithm};
use cascabel_mfa_shell::{entities, Clock, MfaDecl, NoLog, Proof, Requester, Requirement, Step, SystemClock, SystemRandom};
use db_query::{DbError, MigratePolicy};
use db_runtime::{default_config, Db};
use db_schema::{Changeset, EntityDef, FieldDef, FieldType, Schema, Value};
use db_sqlite::MemBackend;

fn main() {
    // The app's schema: its user entity (accounts' `entities("member")` in a real app) and mfa's.
    let member = EntityDef {
        name: String::from("member"),
        fields: vec![FieldDef { name: String::from("name"), ty: FieldType::Text { min_len: 1, max_len: 40 }, nullable: false, default: None }],
        uniques: Vec::new(),
        checks: Vec::new(),
    };
    let mut all = vec![member];
    all.extend(entities("member"));
    let mut db = Db::open(MemBackend::new(), Schema::new(all).ok().unwrap(), Vec::new(), default_config()).ok().unwrap();
    db.migrate(MigratePolicy::Safe).ok().unwrap();
    db.transaction(|tx| {
        let mut cs = Changeset::for_insert(tx.schema().entity(0).unwrap());
        cs.put(0, Value::Text(String::from("ann")));
        tx.insert(&cs.validate().map_err(DbError::Invalid)?)
    })
    .ok()
    .unwrap();

    // The declaration: who needs a second factor, and the name authenticators show.
    let plan = MfaDecl::new("member").issuer(b"Acme").require(Requirement::Enrolled).build().ok().unwrap();
    let secret_key = XKey::new(random::random_key().ok().unwrap()); // KeyDecl::encrypt_at_rest in an app
    let challenge_key = HmacKey::from_key(&random::random_key().ok().unwrap());
    let mfa = plan.open(db.schema(), secret_key, challenge_key, Arc::new(SystemClock), Arc::new(SystemRandom), Arc::new(NoLog)).ok().unwrap();
    let who = Requester::ipv4(203, 0, 113, 7);

    // Enrol user 1, then confirm with the first code from the authenticator.
    let m = mfa.clone();
    let key = db.transaction(move |tx| Ok(m.enrol(tx, &who, 1, b"ann@example.org", Proof::Nothing).ok().unwrap().manual_key().to_vec())).ok().unwrap();
    let secret = base32_decode(&key);
    let m = mfa.clone();
    let code = totp(Algorithm::Sha1, &secret, 30, SystemClock.now_seconds(), 6);
    db.transaction(move |tx| Ok(m.confirm(tx, &who, 1, &code).ok().unwrap().recovery.codes().len())).ok().unwrap();

    // Sign in: after the password (`Accounts::sign_in` gives the `Verified`), ask for a code.
    let m = mfa.clone();
    let step = db.transaction(move |tx| {
        let verified = Account::restore(1, true, 0, 0, 0).unwrap().sign_in(SignInPolicy::VerifiedOnly).unwrap();
        Ok(m.sign_in(tx, &verified, "member").ok().unwrap())
    });
    match step.ok().unwrap() {
        Step::Done(_) => println!("signed in with the password alone"),
        Step::Challenge(_) => println!("asks for a code"),
        Step::Enrol(_) => println!("must enrol"),
    }
}

/// What the authenticator app does with the manual key (RFC 4648 base32).
fn base32_decode(text: &[u8]) -> Vec<u8> {
    let (mut out, mut acc, mut bits) = (Vec::new(), 0u64, 0);
    for c in text.iter() {
        acc = (acc << 5) | if *c >= b'A' { *c - b'A' } else { *c - b'2' + 26 } as u64;
        bits += 5;
        if bits >= 8 {
            bits -= 8;
            out.push(((acc >> bits) & 0xff) as u8);
        }
    }
    out
}
```

## The flows (`Mfa`, each inside the caller's write transaction)

| Call | When | Answer |
|---|---|---|
| `enrol(tx, who, user, label, proof)` | settings page | `Provisioning` (`uri()` for a QR code, `manual_key()`); a user with an active factor must give `Proof::Code` or `Proof::RecoveryCode` (fresh) |
| `confirm(tx, who, user, code)` | first code from the new secret | `Enrolled { recovery }`: the factor is active, older secrets and recovery sets stop working |
| `sign_in(tx, &verified, role)` | after `Accounts::sign_in` | `Step::Done(Authenticated)`, `Step::Challenge(token)` or `Step::Enrol(token)` |
| `challenge_user(token)` | the code page | the user to load the account of, to take `Verified` again |
| `complete_sign_in(tx, who, token, &verified, proof)` | the code page's POST | `Authenticated` with the second factor; the token is spent either way |
| `enrol_at_sign_in`, `confirm_at_sign_in` | `Step::Enrol` (asked by the declaration, none enrolled) | enrolment that completes the sign-in |
| `regenerate_recovery(tx, who, user, proof)` | settings page | ten new codes; the old set stops working |
| `disable(tx, who, user, proof)` | settings page | the factor is off, the sealed secret erased |
| `enabled(tx, user)` | settings page (signed in) | whether a factor is active |

Inside your own `db.transaction`, an `Err(e)` with `e.rolls_back()` must end the transaction with
`Err(e.into_db())`; any other `Err` is an answer: `e.reply()` gives the status and JSON body.
Every code endpoint answers `401 {"err":"invalid_code"}` for a wrong code, a used code, a code
outside the window and a user with no factor alike, and `429 {"err":"rate_limited",…}` with
`Retry-After` whatever the user's state: nothing tells an attacker whether MFA is on.

Put the challenge token in an `HttpOnly; Secure; SameSite=Strict` cookie scoped to the code
page's path: it is bound to that browser, it is single-use (proved), it expires
(`challenge_within`), it names the password epoch (a reset in between kills it) and it grants
nothing but the code step.

## Mounting

Install the gate on the secure router, give its key to the adapter, and hand main's sign-in
over to this library:

```text
let (builder, key) = Router::secure(access).account_flows().second_factor_gate();
let router = builder.public_post("/mfa/code", code_step).build()?;
let state = App { accounts, db, mfa, gate: cascabel_mfa_web::Gate::new(key) };

impl HasAccounts for App {
    // … accounts(), accounts_db(), session_for(), after_sign_in() as usual, and:
    fn hands_over_sign_in() -> bool { true }
    fn after_password(&mut self, cx: &Cx, verified: Verified) -> Result<Response, Error> {
        match mfa.sign_in(tx, &verified, role)? {             // inside your write transaction
            Step::Done(auth) => self.gate.start_session(cx, auth, account, role),   // then 303
            Step::Challenge(token) => /* the code page, with the token */,
            Step::Enrol(token) => /* enrolment at sign-in */,
        }
    }
}

// the code step (a write route):
let auth = mfa.complete_sign_in(tx, &who, token, &verified, Proof::Code(code))?;
let cookie = self.gate.start_session(cx, auth, account, role)?;
```

`tests/web_app.rs` is that app in full (main's `/account/sign-in` handing over, a code route,
and a handler that tries `Cx::start_session_verified`); `tests/web_check.rs` (`mfa_web_check`)
drives it in memory and over a socket, `tests/web_sqlite.rs` (`mfa_web_sqlite`) on real SQLite
with two simultaneous submissions of one code.

What the gate does (server, `Cx::mint`): on the gated router `Cx::start_session_verified` and
`Cx::start_session` answer 500 and register no session; `Cx::start_session_gated` accepts only
the `GatePassed` that this router's key makes, and `Gate` keeps the key private. `build()`
refuses the gate without a session check (`.account_flows()` declares one).

What it does not do:

- Without `second_factor_gate` nothing is enforced: `Cx::start_session_verified` starts a
  session from the password alone, as before.
- With the gate and without `hands_over_sign_in`, `/account/sign-in` answers 500 (closed, not
  usable).
- Your start-up code holds the `GateKey` before `Gate::new` takes it: do not attest with it.
- With hand-over, `/account/sign-in` is a write route: the password hash is computed under the
  state's write lock.

## What the compiler refuses (`broken/`, checked by `tools/agent/check`)

| Demo | Error |
|---|---|
| `forge_second_factor.rs`: build a `SecondFactor` by hand | `SecondFactor` has no visible field |
| `reuse_second_factor.rs`: disable and re-enrol with one `SecondFactor` | this value may have been moved |
| `log_secret.rs`: `{:?}` of a `Secret` | `Secret` doesn't implement `Debug` |
| `event_with_code.rs`: a typed code in an `MfaEvent` field | expected `&str`, found `Vec<u8>` |
| `session_without_factor.rs`: the adapter with a password-only `Verified` | expected `Authenticated`, found `Verified` |
| `forge_gate_passed.rs`: build the gate's evidence by hand | `GatePassed` has no visible field `gate` |
| `forge_gate_key.rs`: build a gate key by hand | `GateKey` has no visible field `gate` |
| `attest_through_gate.rs`: reach the key inside a `Gate` to attest a password-only sign-in | `&Gate` has no visible field `key` |

## Proved, typed, tested, trusted (details: PROOF-STATUS.md)

- **Enforced only with the gate** (see "Mounting"); the gate is a run-time refusal in the
  server (tested, not proved).
- **Proved** (`//mfa:cascabel_mfa`, 0 axioms): HMAC-SHA-1, truncation, HOTP and TOTP equal the
  RFC definitions; a code is accepted only within the window, only for a step after the last
  accepted one, and the last accepted step never moves back; enrolment activates only through a
  correct code for the pending secret; re-enrolment and disabling need a fresh second factor for
  the active generation; a recovery code works once and spending it changes no other; a new set
  retires the old; a sign-in challenge is single-use, expiring and bound to the user and epoch;
  the `Authenticated` this library makes has the second factor whenever the user enrolled or
  the declaration asks for one; the URI percent-encoding lets no delimiter through.
- **Typed**: `SecondFactor`, `Possession`, `Authenticated` cannot be forged; `SecondFactor` is
  linear; `Secret`, `Provisioning`, `RecoveryCodes` have no `Debug`; log events hold only
  numbers and literals.
- **Tested**: RFC 2202/4226/6238/4648 vectors; the shell's storage, sealing, tokens, limits and
  answers on memory and real SQLite (69 checks each); the gated router (`mfa_web_check`, 22
  checks, in memory and over a socket on 127.0.0.1:4818; `mfa_web_sqlite`, 13 checks, real
  SQLite, concurrent submissions); the server's gate checks (`server_check --self-check`); the
  examples.
- **Trusted**: crypto's SHA-256/512 HMAC (lengths proved, values tested by the RFC 6238 vectors),
  XChaCha20-Poly1305 sealing, `ct_eq`, the OS random source; ws's SHA-1 (proved in ws).

## Do not

- Do not log `Provisioning`, `RecoveryCodes`, the code a user typed, or the challenge token.
- Do not use `SeqRandom` outside tests; do not share `challenge_key` with another purpose.
- Do not leave out `second_factor_gate` in an app that wants the second factor: without it the
  server starts sessions from the password alone.
- Do not keep the `GateKey` anywhere but in `Gate::new`.
