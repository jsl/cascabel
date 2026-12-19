# Account flows: sign-up, email verification, password reset

For an agent building an app. Crates: `cascabel_accounts` (pure, **proved**) and
`cascabel_accounts_shell` (storage, mail, limits, log, adapters; **tested** on memory and real
SQLite). You declare the flows; the tokens, the mails, the answers and the limits come with them.

## What you declare

| Setting (`AccountsDecl::new(user_entity)`…) | Default | Checked by `build()` |
|---|---|---|
| `.flows(Flows { sign_up, verification, reset })` | all on | sign-up needs verification |
| `.verify_within(s)`, `.reset_within(s)` | 24 h, 30 min | 60 s to 30 days (`Lifetime`, proved) |
| `.passwords(min, max)` bytes | 12, 128 | 8 ≤ min ≤ max ≤ 1024 (`PasswordRules`, proved) |
| `.sign_in(SignInPolicy::…)` | `VerifiedOnly` | |
| `.sender(addr)`, `.links(base)`, `.app_name(name)` | sender and links required | address parses; `https://…` (or `http://localhost`), no query |
| `.mails(MailSet)` | `default_mails()` | each renders; names distinct |
| `.limit(kind, Limit::new(per_ip, per_address, window_s))` for `sign_up` `resend` `forgot` `redeem` `sign_in` | 10/3, 10/3, 10/3, 30/30, 20/10 per 15 min | ratelimit's bounds |

`build()` returns every problem at once (`DeclIssue { field, code }`). `plan.describe_markdown()`
and `plan.describe_json()` are what a reviewer reads. Add `entities(user_entity)` (the user
and `<user_entity>_token` entities) plus jobs' `entities()` and `outbox_entities()` to the schema,
register `mail_outbox(MAIL_KIND)` with `deliver::<App>`, then `plan.open(schema, jobs, mail_key,
clock, random, log)`. Your own data about a user goes in your entity, with a `Ref` to the user entity.

## A complete example

This is `examples/minimal.rs` (`accounts_minimal`, run by `tools/agent/check accounts`;
`check-with-rattle.sh` checks this block is that file). `examples/app.rs` drives all three
flows end to end (`accounts_example FILE.sqlite3` on real SQLite).

```rust
use std::sync::Arc;

use cascabel_accounts_shell::flows::MAIL_KIND;
use cascabel_accounts_shell::{
    deliver, entities, mail_outbox, AccountsDecl, NoLog, Requester, SendsAccountMail, SystemClock, SystemRandom,
};
use cascabel_crypto::{random, Key, XKey};
use cascabel_jobs_worker::{entities as job_entities, outbox_entities, NoLog as NoJobLog, Registry, SystemClock as JobClock};
use cascabel_mail_queue::{Attempt, Rendered};
use db_query::MigratePolicy;
use db_runtime::{default_config, Db};
use db_schema::Schema;
use db_sqlite::MemBackend;

struct App {
    key: XKey,
}

impl SendsAccountMail for App {
    fn mail_key(&self) -> &XKey {
        &self.key
    }
    fn send(&self, _rendered: &Rendered) -> Attempt {
        Attempt::Accepted(250) // a real app: cascabel_mail_queue::attempt(self, rendered)
    }
}

fn main() {
    // 1. Declare. A reviewer reads `describe_markdown()`, not this code.
    let plan = AccountsDecl::new("member")
        .sender(b"noreply@example.com")
        .links(b"https://app.example.com")
        .build()
        .unwrap_or_else(|issues| panic!("{}", issues[0].code));
    print!("{}", plan.describe_markdown());

    // 2. The schema holds the accounts' entities and the jobs tables.
    let mut all = entities("member");
    all.extend(job_entities());
    all.extend(outbox_entities());
    let mut db = Db::open(MemBackend::new(), Schema::new(all).ok().unwrap(), Vec::new(), default_config()).ok().unwrap();
    db.migrate(MigratePolicy::Safe).ok().unwrap();

    // 3. Open, with the mail kind registered with the jobs worker and the sealing key (an app
    //    loads it: random::load_xkey(&KeyDecl::encrypt_at_rest("account mail", "ACCOUNTS_MAIL_KEY"))).
    let registry: Registry<App> = Registry::new().deliver(&mail_outbox(MAIL_KIND).ok().unwrap(), deliver::<App>);
    let jobs = registry.open(db.schema(), Arc::new(JobClock), Arc::new(NoJobLog)).ok().unwrap();
    let mut k = [0u8; 32];
    random::fill(&mut k).ok().unwrap();
    let accounts = plan
        .open(db.schema(), jobs.clone(), XKey::new(Key::from_slice(&k).ok().unwrap()), Arc::new(SystemClock), Arc::new(SystemRandom), Arc::new(NoLog))
        .unwrap_or_else(|e| panic!("{}", e.code()));

    // 4. A handler: the reply is the same whether or not the address has an account.
    let reply = accounts.sign_up_request(&mut db, &Requester::ipv4(203, 0, 113, 7), b"ann@example.org", b"correct horse battery");
    println!("{} {}", reply.status, reply.body);

    // 5. The worker sends the mail after the commit.
    let app = App { key: XKey::new(Key::from_slice(&k).ok().unwrap()) };
    while let Ok(Some(_)) = registry.work_one(&mut db, &jobs, &app) {}
    db.shutdown();
}
```

## The flows

| Call (inside your `WriteTx`) | Adapter (own transaction, limits) | Answer |
|---|---|---|
| `sign_up(tx, address, password)` | `sign_up_request(&mut db, &who, a, p)` | `Ack` / 202, whatever the address |
| `resend_verification(tx, address)` | `resend_request` | `Ack` / 202 |
| `forgot_password(tx, address)` | `forgot_request` | `Ack` / 202 |
| `verify_email(tx, token)` | `verify_request` | `Confirmed` / 200, else `InvalidToken` / 400 |
| `reset_password(tx, token, new)` | `reset_request(.., &dyn SessionRevoker)` | `ResetDone` / 200; sessions revoked |
| `sign_in(read_tx, address, password)` | `sign_in_request` → `Result<Verified, Reply>` | `Verified` evidence for the session |

In your own transaction, an `Err(e)` with `e.rolls_back()` must end it with `Err(e.into_db())`.
Codes: `accounts.disabled`, `accounts.invalid_address`, `accounts.password_too_short`,
`accounts.password_too_long`, `accounts.rate_limited`, `accounts.invalid_token`,
`accounts.invalid_credentials`, `accounts.unverified`, `accounts.store`, `accounts.corrupt_row`,
`accounts.mail_*`, `accounts.no_randomness`, `accounts.clock_out_of_range`.

## Mounting

One declaration on the secure router (`cascabel_accounts_web`, accounts/web/src/lib.rs):

```text
impl HasAccounts for App {
    type Store = SqliteBackend;
    fn accounts(&self) -> &Accounts { &self.accounts }
    fn accounts_db(&self) -> &Db<SqliteBackend> { &self.db }
    fn accounts_db_mut(&mut self) -> &mut Db<SqliteBackend> { &mut self.db }   // write routes only
    fn session_for(&self, user: u64) -> (u64, &'static str) { (user, "member") }   // account, role
    fn after_sign_in(&self) -> Href { routes::home().href() }
}

Router::secure(access)
    .account_flows()              // the routes below and the session check
    ...
```

| Method | Path | Form fields | Answer |
|---|---|---|---|
| POST | `/account/sign-up` | `email`, `password` | the library's `Reply` as JSON (same 202 either way) |
| POST | `/account/resend` | `email` | `Reply` |
| POST | `/account/forgot` | `email` | `Reply` |
| GET | `/account/verify?t=` | | the mail link: a page whose form POSTs `t` |
| POST | `/account/verify` | `t` | `Reply` |
| GET | `/account/reset?t=` | | the mail link: a page whose form POSTs `t` and `password` |
| POST | `/account/reset` | `t`, `password` | `Reply`; the epoch moves, sessions end |
| POST | `/account/sign-in` | `email`, `password` | 303 to `after_sign_in` with a session, or `Reply` |
| POST | `/account/sign-out` | | 303 to `/`, session ended |

- Sessions start only from `Verified` (`Cx::start_session_verified`): the account's epoch goes
  into the signed session nonce. The mount declares `SecureBuilder::session_check`, which runs
  `Accounts::session_current` on every request with a live session, so a reset ends every
  older session on every worker process and after a restart; `Cx::start_session` is refused
  on such a router. The reset's `SessionRevoker` also ends this process's sessions at once
  (`Cx::revoke_sessions_of`).
- The throttles are this library's, keyed by `Cx::client_ip` (the TCP peer; behind a proxy,
  declare it with `SecureBuilder::trusted_proxies`). A 429 carries `Retry-After`
  (`Response::json_text`).
- Tested end to end by `accounts_web_check` (accounts/web/tests/e2e_check.rs).

## What the compiler refuses (`broken/`, checked by `tools/agent/check`)

| You write | Error |
|---|---|
| `Verified { user: 1, epoch: 0, confirmed: true }` | `` `Verified` has no visible field `user` `` |
| `if ack.sealed == 0` (tell the requester whether the address exists) | `` `Ack` has no visible field `sealed` `` |
| `t.state = TokenState::Issued` (revive a used token) | `` `Token` has no visible field `state` `` |
| `a.issue(Purpose::Reset, now, u64::MAX)` (a token that never expires) | ``expected `Lifetime`, found `u64` `` |
| `AccountEvent::Failed { flow: &address, .. }` | `a value is dropped while it is borrowed` |
| `jobs.post(tx, &mail_outbox(..)?, &key, &rendered)` (the mail unsealed) | ``expected `&SealedMail`, found `&Rendered` `` |
| `SealedMail(bytes)` | `expected a value` |
| `reset_request(db, &who, t, p)` without a `SessionRevoker` | `this call takes 5 arguments, but has 4` |

## Proved, typed, tested, trusted (details: PROOF-STATUS.md)

| Claim | Status |
|---|---|
| A token redeems exactly when it is issued, current (user, epoch, newest serial), unexpired, of the asked purpose, and its secret matched; then it is `Used`; a `Used` token never redeems again | **proved** (`Account::redeem`) |
| Issuing a token makes every older token of that purpose unusable | **proved** (`Account::issue`, `supersedes`) |
| A completed reset moves the epoch: every older session and every outstanding token of the user is no longer valid | **proved** (`redeem`, `revokes_sessions`, `revokes_tokens`) |
| The secret is compared in constant time; only its SHA-256 is stored | **proved** (`verifier_matches` = `ct_eq`); hash tested |
| Sign-up, resend, forgot: the answer is the same `Ack` for every plan; each plan is one mail | **proved** (`acknowledge`, `plan_*`) + **type** (`Ack` unreadable) + **tested** (replies and mail counts equal) |
| `Verified` (needed for a session) only for verified accounts under `VerifiedOnly` | **proved** (`Account::sign_in`) + **type** |
| Password length rules; lifetimes 60 s to 30 days | **proved** |
| A token row exists iff its mail is enqueued (one transaction); the parcel is sealed | **type** (`WriteTx`, `SealedMail`) + **tested** (commit, rollback, ciphertext) |
| Rows mirror the model; supersede/expire marks; real SQLite | **tested** (81 checks, memory and SQLite 3.45.1) |
| Limits: at most n per window per IP and per address | **proved** in `cascabel_ratelimit`; wiring **tested** |
| Logs carry no address, token or password | **type** (`AccountEvent` fields) + **tested** |
| Unknown address and wrong password take as long (dummy hash) | by construction; not measured |
| PBKDF2 (authz), XChaCha20-Poly1305 (crypto), SQLite, the clock, getrandom | **trusted** / tested by their libraries |

## Do not

- Do not tell a requester whether an address has an account: send `Reply` as it is.
- Do not log an address, a token or a password; there is no field for one.
- Do not serve the verify or reset link as a state-changing GET; POST the `t` from a page.
- Do not start a session without `Verified`; do not keep sessions after `reset_request`.
- Do not post account mails to another outbox kind or unsealed; do not lower the lifetimes' or passwords' bounds.
