# Access control and configuration

Status: first building blocks, 2026-12-18. The status of every guarantee is in
[the table at the end](#10-what-holds-and-why); read it before relying on any line above it.

Cascabel's doctrine says to declare the app and derive the rest. For access control
that means an application author (usually an agent) writes three declarations, and a
person reviews them as tables:

- a **policy**: roles, resources with their actions, and who may do each action;
- the **registrations**: every route, procedure and channel names the rule that guards
  it, or says `public`;
- a **configuration**: every setting the app reads at start-up, with its type, default,
  and whether it is required or secret.

Everything else (the check before a handler runs, the tenant filter on a query, the
cookie flags, the refusal to start without a secret) comes from the framework and its
contracts. What the board's author wrote to protect its admin-only delete
(`examples/board/src/main.rs`):

```rust
PolicyDecl::new()
    .roles(&["member", "admin"])
    .resource("card", &["view", "create", "edit", "move", "delete"])
    // … view, create, move: Who::Member; edit: Who::Owner and Who::Role("admin")
    .allow("card", "delete", Who::Role("admin"))

Router::secure(access)
    .procedure_on(&delete_proc(), Guard::new("card", "delete").on(delete_id, locate_card), card_delete)

fn card_delete(_cx: &Cx, app: &mut App, id: i64, allowed: &Allowed, out: &mut Outbox) -> Result<(), ProcError> {
    let gone = app.cards.delete(allowed).map_err(|e| db_error(&app.def, e))?;   // the evidence names the card
    …
    out.publish_to(&cards_channel(), &allowed.tenant(), &CardEvent { id, change: "deleted" })
}
```

## 1. Threat classes and their mechanisms

| Threat class | Mechanism | Kind |
|---|---|---|
| Missing authorisation check on a route, procedure or channel | `Router::secure` returns a builder with no method that takes an unguarded handler. Each registration takes a `Guard` or is spelled `public_*` | does not compile |
| A guard names a rule that does not exist | Names are resolved when the router is built; `build()` returns every unknown name and the app does not start | fails at router build |
| Checking the wrong object (insecure direct object reference) | An object guard locates the object itself, from the argument it names, and the handler receives `Allowed` for exactly that object id. Scoped persistence takes the id *from the evidence*; no single-row method takes an id | type (through the scoped API) |
| Cross-tenant read or write | The decision function refuses unless the subject's account is the target's account, whatever the rules say. Lists go through `TenantTable::list(&Tenant, …)`, which adds the account filter itself. Events on a tenant channel reach only listeners of that account | proved (decision); type (scoped API) |
| Privilege confusion between roles | Roles are a closed, declared list; a rule grants to one role, to the owner, or to every member. There are no deny rules and no rule order, so a rule can only add what it says | proved (decision equals its spec) |
| Session fixation | The server never adopts a session id it did not mint. Login always mints a new random nonce and revokes the presented session | tested |
| Forged cookie | The cookie is `hex(payload ‖ HMAC-SHA-256(key, payload))`, verified with a constant-time comparison before any field is read | structure proved; HMAC tested |
| Replayed cookie | The payload carries its expiry, checked on every request; logout and re-login revoke the nonce in a server-side registry | proved (expiry); tested (revocation) |
| Secrets in source or logs | Secrets come only from the environment at start-up, as `Secret`, which has no `Debug`, `Display`, `Clone` or accessor; its bytes leave only through `Hmac::from_secret` or `Secret::password_hash` | does not compile (render or log) |
| Unsafe default configuration | Cookie flags `HttpOnly; Secure; SameSite=Lax; Path=/`, the `__Host-` name, `HostPolicy::Local` (`421` on spoofed `Host`), and HSTS (`max-age=63072000; includeSubDomains` when secure cookies or TLS are enabled) are on by default; opt-outs require `dangerously_*` methods | type + tested |
| Weak password storage | PBKDF2-HMAC-SHA-256, 600,000 iterations, 16-byte random salt; a stored hash with fewer iterations is refused, not accepted silently | safety proved; algorithm tested |
| Cross-site request forgery | Two independent layers, both on by default on a secure router. (1) Every write, procedure and event stream is origin-checked (`Sec-Fetch-Site`, `Origin`, `Host`) before the session is read. (2) Every unsafe-method request from a live session must carry the session's token, `hex(HMAC-SHA-256(session key, "csrf:" ‖ nonce))`, in `X-Cascabel-Csrf` or a `_csrf` field; the router inserts the field into every POST form of a session page and a `<meta name="cascabel-csrf">` the client runtimes send from; it strips `_csrf` from every urlencoded and multipart body before any handler or library reads it. Opt-out per route only: `dangerously_skip_csrf(path)`, shown in the registration table. `SameSite=Lax` is a third layer in browsers | proved (`cascabel_csrf`: the signed message, the constant-time check ≡ equality, which segments are stripped and that none is left) + tested (insertion, multipart, header, refusals; admin's Chromium check) |
| Internal error detail in a response (a lock state, a database message, a path) | The server's `Error` files any 5xx text as a private `Detail` that only the router's log line reads (`server/src/error.rs`). Every error answer is `Response::for_error`: the declared `cascabel_flash` page or JSON body of the status's `ErrorKind` (fieldless, so it carries no data) for 403, 404, 405, 413, 422, 429 and every 5xx, or the client text of a 4xx with no page. Apps override pages with `SecureBuilder::error_page(kind, html)` | type (private field; `flash/broken/server_error_*.rs` refused) + proved (`cascabel_flash`: the page and status come from the kind) + tested (`server_check`, `flash_router_check`) |
| Request log secret leakage | Server request logs (`format_request_log`) strip query strings and fragments via `cascabel_core::path_part` and never log `Authorization` or `Cookie` values | tested |

## 2. The policy is a declaration

`PolicyDecl` is a plain value, not a new language, because the reviewer must be able to
read it as a table and the framework must be able to check it once at start-up and
evaluate it with one proved function. It compiles to `cascabel_authz::Policy`, a list of
numeric `Rule { resource, action, role, owner_only }`.

**Semantics (allow-only, tenant-closed, deny by default).**
An access `(subject, target)` is allowed exactly when

1. the subject's account equals the target's account, and
2. some rule grants it: same resource, same action, the rule's role is the subject's role
   or `ANY_ROLE`, and if the rule is owner-only the target has an owner and it is the
   subject.

The spec is `specs.allowed` in `authz/specs/Lib.antt`; `decide` and `authorize` are proved
to equal it. We chose this over "some rule grants and none denies" because without deny
rules the policy is monotone and order-free: each row can be reviewed alone, adding a row
never takes access away, and an empty policy allows nothing. A rule cannot grant across
accounts: there is no way to write one. A resource that is not tenant-owned (a public
catalogue) is served by `public_*` registrations rather than a policy exception.

`Who` is `Member` (any role in the account), `Role("admin")`, `Owner` (any role, but only
the owner), or `OwnerWithRole("…")`. Unknown names, duplicate rules, an empty role list
and actions not declared on the resource are reported together by `Access::new`.

## 3. Registration names its rule

`Router::secure(access)` and `Router::public()` both return `SecureBuilder<S>`. It has:

| Method | Handler type | Check run before the handler |
|---|---|---|
| `page_for(route, guard, f)` / `page_wasm_for` / `get_for` | `fn(&Cx, &S, &Allowed)` | session, then `guard` on the subject's own account (`page_wasm_for` sets `WASM_HTML_CSP`) |
| `post_for(route, guard, f)` | `fn(&Cx, &mut S, &Allowed, &mut Outbox)` | same, plus the origin check |
| `procedure_for(&proc, guard, f)` / `procedure_mut_for` | `fn(&Cx, &S, A, &Allowed)` / `fn(&Cx, &mut S, A, &Allowed, &mut Outbox)` | same |
| `procedure_on(&proc, Guard::new(res, act).on(id_of, locate), f)` | `fn(&Cx, &mut S, A, &Allowed, &mut Outbox)` | session, decode `A`, then under the write lock: locate the object, tenant, the rule; the handler runs in the same lock |
| `channel_for(&chan, guard, audience)` | none | session and `guard` at the handshake; with `Audience::Tenant` events are delivered by account |
| `public_page`, `public_page_wasm`, `public_get`, `public_post`, `public_post_read`, `public_post_pub`, `public_procedure`, `public_procedure_mut`, `public_channel`, `public_routes(f)` | the unguarded handler types | nothing but the existing origin check (every POST and procedure) and any `allow` callback on `public_channel` |

So "forgot the check" **does not compile**: there is no unguarded method on the secure
builder, and `Allowed` has a private constructor, so a handler that needs one cannot be
called without the check. A misspelled rule name **fails at router build**: `build()`
returns `Err` with every unknown name and the app exits before listening. A guard on an
action no rule grants is allowed (it refuses everyone) and shows in the review table.

Refusals: no valid session → `401 {"err":"unauthenticated"}` for procedures (before
their arguments are read), `401` for `get_for`/`post_for`, `303` to the declared login
page for pages, and the in-band `denied` event for streams; rule refuses →
`403 {"err":"forbidden"}`;
object missing **or in another account** → `404 {"err":"not_found"}`, the same bytes, so
a probe cannot tell another tenant's id from a free one.

**The default is flipped.** `Router::builder()` and `RouterBuilder` are crate-private (`pub(crate)`), so an unguarded route cannot be registered anywhere outside `server/`. Every application starts from `Router::secure(access)` (for policy-guarded routes plus explicit `public_*` entries) or `Router::public()` (for public-only demos, where every registration must still spell `public_*` and guarded registrations fail `build()`). `client_runtime::routes` and `client_shim::routes` take `SecureBuilder<S>` and register their static routes via `public_get`.

## 4. Evidence types

`cascabel_authz` (plain Rattle, proved) has two evidence types, each with a private
constructor and a ghost invariant stating what was checked:

```rust
pub struct Allowed {
    subject: Subject, target: Target, rule: Rule,
    ghost checked: { specs.grants rule subject target ≡ true
                     × subject.account ≡ target.account },
}
pub struct Tenant { account: u64 }      // only from Allowed::tenant(): the subject's account
```

`authorize(&policy, subject, target) -> Option<Allowed>` is the only constructor of
`Allowed`, and it is proved to return `Some` exactly when `specs.allowed` holds and to put
the very subject and target it was given into the evidence. `Subject` also has private
fields; it comes only from a verified session cookie (`open_session`), so a handler
cannot forge an admin subject and authorise it. `Target` is public data (it describes the
object), but only the router builds the target it checks before a handler.

**Persistence.** `cascabel_scope::TenantTable::new(db, def, entity, "account", Some("owner"))`
takes the entity's `Db` (and checks that the two columns are non-null positive `Int`s).
Its methods are the only access to cards the board has:

| Method | Takes | Effect |
|---|---|---|
| `list(&Tenant, filter, order)` | a tenant | `account = tenant AND filter` |
| `locate(id)` | an id | `(account, owner)` only, for the router's object guard |
| `for_insert(&Allowed)` | collection evidence | a `Changeset` with account and owner already put |
| `insert(&Allowed, ValidRow)` | the same evidence | refuses an update or a row of another account |
| `get(&Allowed)`, `delete(&Allowed)` | object evidence | the row id is `allowed.object()`; another account's row is not there |
| `edit(&Allowed, change)` | object evidence | one transaction: read the row (in the account), `change` builds a changeset, account and owner are written back, validate, update |

**Scoped transactions over several entities** (`cascabel_scope::scoped`). The marker is
`owned_by(entity, "account")`, declared next to the schema and checked by
`Tenancy::new(&schema, &[..])`: the entity exists, the field is a non-null `Int` with `min >= 1`,
no entity is marked twice, and every unique of an owned entity includes the account (else a
"taken" answer reveals another account's row). The marker is not a field of `EntityDef`, as
this section first proposed: adding a field to `EntityDef` changes `db_schema`'s proved type, its
specs and every struct literal of it in the tree, which is not an additive change. `Tenancy`
gives the same information without touching `db/schema`.

`scoped_transaction(&mut db, &tenancy, &TenantKey, |tx| ..)` needs the write capability
(`&mut Db`, docs/concurrency.md §7) and runs `work` in one `Db::transaction_with` transaction,
so it can abort with the app's own error (`E: From<DbError> + TxError`; any `Err` that
`work` returns rolls back).
Each statement of `ScopedTx` on an owned entity goes through the proved rule
`cascabel_scope_rule` (scope/rule/PROOF-STATUS.md):

| Statement | Rule (proved) | Shell (tested) |
|---|---|---|
| `get`, `select`, `count`, `delete`, `delete_where` | `scope_filter`/`scope_select`: `And[Cmp(account, Eq, Int tenant), filter]`; the account is a `Value`, which the drivers bind as a parameter (proved for db_query's `render`, tested for the text that the PostgreSQL driver makes itself); global or unknown entity refused | every method calls it |
| `new_row` | | `Changeset` with the account put |
| `insert`, `update` | `tenant_row`: returns exactly the row it was given when its account column is `Int tenant`, and else refuses it with a fixed reason ([both directions](../scope/USAGE.md#what-is-proved-what-is-tested)) | both send the row that `tenant_row` returned; `update` first finds the stored row with the guarded by-id select (another account's row is `NotFound`) |
| a `Ref` value on insert/update to an owned entity | `ref_probe`: the guarded by-id select on the target | each Ref field is probed; it must find exactly one row, else `NotFound` |
| global entity | refused by every rule function | reachable only through `global_get`/`global_select`/`global_count`/`global_insert`/`global_update`/`global_delete`, which refuse an owned entity; `global_insert`/`global_update` probe Refs to owned entities too |

`TenantKey` has a private field and two constructors: `TenantKey::of(&Tenant)` (authz
evidence) and `TenantKey::for_job(&JobAccount)`, where `JobAccount::from_wire(i64)` is the
checked constructor a job uses on its payload (a positive id; the jobs table is written only by
the server through enqueue, which stores `JobAccount::of(&tenant).to_wire()`). `TenantTable` is
now a thin layer over `scoped_transaction`/`scoped_read`. Tests: scope/tests/scoped.rs,
on the in-memory backend, on real SQLite and, optionally (when a server is configured), on
PostgreSQL, with the cross-tenant attempts that are tried and those that are not in the tables of
[scope/PROOF-STATUS.md](../scope/PROOF-STATUS.md#what-the-self-check-tries-on-another-tenants-rows).
What stays outside: a raw `Db` handle the app keeps (`split()` at start-up) and uses
directly; `locate(id)`; a forged `JobAccount::from_wire` in app code (visible in review).

**Opt-in scoped commands.** [`scope/command/`](../scope/command/README.md) (`cascabel_command`, see also [the command boundary proposal](command-boundary.md)) provides `ScopedDb`: reads take a shared snapshot (`&Allowed`), while commands require `&mut ScopedDb` and run multiple writes across declared tables in one retryable transaction without exposing the raw pool. Existing `TenantTable` applications and Board's HTTP routes remain unchanged and compatible. Raw `Db` handles kept elsewhere in an app, durable notifications, and client retries are outside this boundary and are not covered; GETs cannot write through any of them (they hold the state as `&S`, and writes need `&mut Db`).

**Channels.** `channel_for(&chan, guard, Audience::Tenant)` marks the channel as
tenant-partitioned. Its listeners are tagged with their account at the handshake;
`Outbox::publish_to(&chan, &Tenant, &event)` tags the event; the hub delivers a tagged
event only to listeners of the same account, including on replay. `publish` without a
tenant on a partitioned channel is refused (`Internal`), so an event cannot leak by
omission.

## 5. Sessions and identity

- **Cookie.** `__Host-cascabel=` + hex of `payload ‖ tag`, where payload is 42 bytes
  (version, 16-byte random nonce, principal, account, role, expiry in Unix seconds, all
  big-endian) and tag is HMAC-SHA-256 under the session key. `HttpOnly; Secure;
  SameSite=Lax; Path=/; Max-Age=ttl` are written by the only cookie constructor, which is
  private to the server crate. Hex was chosen over base64 because a decoder that accepts
  only the canonical encoding is short to prove; `hex_decode` is proved to accept exactly
  the strings `hex_encode` produces, so a cookie has one spelling.
- **Verification.** `open_session(&Hmac, cookie, now)`: decode, split, recompute the tag,
  compare in constant time (`ct_eq`: no early exit and no data-dependent branch, a sum of
  `((x+256−y)%256+255)/256` over every byte; lengths are not secret), then check the
  version and that `now < expiry`.
- **Rotation, expiry, revocation.** `start_session` (called by the app's login handler
  after it has verified the password) revokes any presented session and mints a fresh
  nonce from `/dev/urandom`. The registry keeps live nonces with their expiry (bounded;
  expired entries are dropped first). Logout removes the nonce. A restart forgets the
  registry, which logs everyone out: deliberate, since a stolen cookie should not outlive
  the process that issued it.
- **Revocation by user (account epoch).** A router that mounts the account flows
  (`cascabel_accounts_web`, `.account_flows()`) declares `SecureBuilder::session_check`.
  Sessions there start only from `cascabel_accounts::Verified`
  (`Cx::start_session_verified`): the nonce is 8 random bytes followed by the account's
  session epoch, inside the signed payload, so the epoch cannot be changed without the key
  (the cookie format is unchanged). On every request with a live session the router asks
  `Accounts::session_current(user, epoch)` under the state read lock; a session whose epoch
  is not the stored one is served as signed out and its nonce is dropped. A password reset
  moves the epoch in the database, so the refusal holds on every worker process and after a
  restart, because the answer comes from the database and not from process memory. The
  other design, a registry `revoke_principal`, only reaches the process that ran the reset;
  it is kept as the fast path (`Cx::revoke_sessions_of`, the reset's `SessionRevoker`).
  `Cx::start_session` is refused (500, logged) on a router with a session check.
- **Second-factor gate.** `SecureBuilder::second_factor_gate()` returns the builder and a
  `GateKey` bound to that router (it needs a session check). On that router `Cx::mint`, the
  one function every session start goes through, refuses `start_session` and
  `start_session_verified` before it registers anything; only `start_session_gated` with a
  `GatePassed` from this router's key mints. The server knows no second factor: the key is
  given to the app's second-factor step (`cascabel_mfa_web::Gate`, docs/mfa.md). Tested
  (`server_check --self-check`, `mfa_web_check`), not proved.
- **Client address.** `Cx::client_ip` is the TCP peer. `X-Forwarded-For` is read only when
  the peer is a proxy declared with `SecureBuilder::trusted_proxies(&[..])`, from the right,
  skipping the hops those proxies appended; a hop that is not an address stops at the last
  trusted proxy. Rate limits (accounts' throttles) key on it.
- **CSRF: threat model.** The attacker controls a page the victim visits (another site,
  or a sibling subdomain), can make the victim's browser send any request to the app with
  the victim's cookies, and cannot read the app's responses. Not in scope: an attacker who
  can run script on the app's own origin (that is XSS; the CSP and escaping are the defence)
  or who has the session cookie.
  - *Layer 1, origin.* `OriginPolicy::SameOrigin` refuses an unsafe-method request, a
    procedure call or an event stream whose `Sec-Fetch-Site` is `cross-site`/`same-site`,
    or whose `Origin` is not the request's `Host`. It fails when the browser sends neither
    header, when a proxy rewrites `Host`, or when a same-site sibling (subdomain) is
    hostile; so it is not the only layer.
  - *Layer 2, session-bound token.* For a request with a live session the router requires
    `hex(HMAC-SHA-256(session key, "csrf:" ‖ nonce))` in `X-Cascabel-Csrf` or a `_csrf`
    field (urlencoded, or the first multipart part). The attacker cannot read it (it is only
    in the app's own pages), cannot derive it (keyed), and a token from their own session
    does not match the victim's nonce. It is compared in constant time. A request without a
    live session needs no token: it has no authority to abuse, and sign-in is a fresh
    session (login CSRF is bounded by `SameSite=Lax` and layer 1).
  - *Automatic.* The router puts the field into every `<form method="post">` of an HTML page
    it serves in a session (as the form's first child, so a multipart body carries it before
    any file) and a `<meta name="cascabel-csrf">` into `<head>`; `client/runtime` and the
    Wasm shim send the meta's token on every call and fragment post. Core-built markup
    escapes `<` in text and attribute values, so every `<form` in it begins a real tag. A
    POST form without the token therefore cannot be rendered by the framework in a session
    page; a page rendered before sign-in is refused on submit (403) and reloads.
  - *Stripped.* `_csrf` is removed from every unsafe-method urlencoded and multipart body,
    sessions or not, before any handler or library (admin, forms, accounts, files) sees it,
    including percent-encoded spellings of the key (`%5Fcsrf`). Libraries never see, store
    or echo the token.
  - *Opt-out.* Per route only, `SecureBuilder::dangerously_skip_csrf(path)`, for an
    endpoint a third party calls that also receives the app's cookies; a path without a
    write route stops `build()`; the registration table marks it. There is no global switch.
  - GETs cannot mutate state (they receive `&S`), so they need no token.
- **Passwords.** Feasible now in pure Rattle: PBKDF2-HMAC-SHA-256 (RFC 8018) with
  600,000 iterations (the OWASP figure for this function), a 16-byte salt from
  `/dev/urandom`, stored as `hex(version ‖ iterations ‖ salt ‖ key)`. `verify_password`
  refuses any stored hash below 600,000 iterations rather than accept it. Not feasible
  yet: argon2id or scrypt, whose memory-hardness is what resists GPU guessing; they need
  large mutable buffers and a 64-bit mixing function, and should replace PBKDF2 behind the
  same version byte.

## 6. Configuration is a declaration

`cascabel_config::ConfigDecl` lists every setting once:

```rust
let mut decl = ConfigDecl::new();
let port = decl.int("PORT", 1, 65535, Some(4731), "TCP port");
let key  = decl.secret("SESSION_KEY", 32, "HMAC key for session cookies (hex)");
let mut cfg = decl.load_env("board");   // all-or-nothing; exits listing every problem
let hmac = Hmac::from_secret(cfg.take_secret(key));
```

- **Typed handles.** `int`, `text`, `flag` and `secret` return handles (`IntKey`, …), so a
  value is read by handle, never by a string that could be misspelled.
- **All at once, fail closed.** `load` reads every declared name, collects every missing,
  malformed or out-of-range value, and returns them all; `load_env` prints the list (names
  and reasons only, never values) and exits 1 before the server binds.
- **Secrets.** `secret` has no default parameter, so a secret cannot have a default and
  is always required. Its value is hex (so it is binary), at least the declared length.
  It becomes a `Secret`, which has no `Debug`, `Display` or `Clone` (plain Rattle allows
  only the `Drop`, `Clone` and `Copy` derives, and `Secret` takes only `Drop`), and no
  method that returns its bytes. It cannot be formatted, so it cannot reach HTML, JSON, a
  log line or an error. The bytes leave only through a one-way function:
  `Hmac::from_secret` (consumes it) or `Secret::password_hash`.
- **Immutable.** `Config` has no setters; `take_secret` moves each secret out once.
- **Safe defaults.** A safe behaviour is the default, and turning it off is a method with
  `dangerous` in its name (cookie flags; the existing `OriginPolicy::DangerousDisable`).

## 7. What the reviewer reads

`PolicyDecl::table()` (also `Access::policy_table()`), `registration_table(builder.table())`
and `ConfigDecl::table()` render plain Markdown tables, and `board --review` prints all
three. For the board:

```
| resource | action | member | admin |
| card | edit | own | yes |
| card | delete |  | yes |
…
| POST | `/_cascabel/rpc/card_delete` | card.delete (on the object) |
| STREAM | `cards` | card.view, own account's events only |
…
| `SESSION_KEY` | **secret**, hex, at least 32 bytes | none | yes | HMAC-SHA-256 key that signs session cookies |
```

Each value is also self-describing (`Policy::rules()`, `SecureBuilder::table()`,
`ConfigDecl::settings()`), so the contract surface tool being built under
`tools/contracts/` can read them without parsing the Markdown.

## 8. Influences

Public documentation only. **Pundit** (Rails): a policy per resource, and
`verify_authorized` to catch a forgotten check after the fact; here the check is a type,
so the catch is before compiling. **CanCanCan**: abilities declared in one place with
conditions on attributes (`user_id: user.id`); our `Owner` is that one condition.
**Rails**: `has_secure_password`, signed cookies under `secret_key_base`, `reset_session`
on login, encrypted credentials and `filter_parameters`; here secrets never enter source,
and filtering is by type rather than by a list of names. **Phoenix**: `put_secure_browser_headers`,
`configure_session(renew: true)`, and `runtime.exs` raising on a missing variable.
**Django**: `login_required`, `cycle_key` on login, PBKDF2 as the default hasher, and
`check --deploy`, which our fail-closed configuration makes unnecessary for the settings
it covers. **Ur/Web**: cookies are typed and the compiler adds CSRF protection; we follow
its stance that a class of error should be unwritable, not caught by review.

## 9. Open problems

- Raw `db_runtime` transactions can still read a tenant entity without the filter (§4).
- An open event stream is not closed when its session expires or logs out; it stops
  receiving nothing it was not already allowed, but it keeps listening until it reconnects.
- The registry is in memory; several server processes would need a shared one. With the
  account flows mounted, revocation by password reset holds across processes anyway (the
  epoch check, §5); sign-out still ends a session only in the process that served it.
- Keys do not rotate: a second, verify-only key would allow it.
- That `sha256` computes SHA-256 is tested, not proved (§10).
- No rate limit on a hand-written `POST /login` (each attempt costs the server about 0.3 s
  of PBKDF2); the mounted account flows' sign-in is throttled per client address and per
  address.
- The client runtime maps `401` to its generic failure (code 5), not to a sign-in prompt.
- `Response::session` is a public field (so other crates can still move a response's
  fields out); a handler cannot make a `SessionCookie`, but it can copy one it was given.
  `client_shim::allow_wasm` rebuilds a response and drops its cookie.
- `TenantTable::locate` needs no evidence (it returns only account and owner, to the
  router); a handler could call it to learn whether an id exists elsewhere.
- Every user of the board is in memory and shares one demo password; a real app needs a
  user table (a `TenantTable` of its own) and per-user hashes.

## 10. What holds and why

See also [guarantees](guarantees.md). "Type" holds in any build that compiles; "proved"
means `bazel build //authz:cascabel_authz` exits 0 with no axiom and nothing unproved;
"tested" means a check that ran and passed; "trusted" means nothing checks it.

| Guarantee | Kind | Where |
|---|---|---|
| `decide`/`authorize` equal the declared semantics; deny by default; no grant across accounts | **proved and checked** | `authz/`, `bazel build` exit 0; 11 planted bugs refused (`authz/PROOF-STATUS.md`) |
| Every `Allowed` was checked: rule grants and accounts equal (ghost invariant); it holds the checked subject and target | **proved and checked** | same |
| `ct_eq` returns equality; hex is canonical; cookie layout, with the specified MAC of the payload as its tag; `open_session` only returns fresh, real subjects; weak stored hashes refused | **proved and checked** | same |
| SHA-256, HMAC-SHA-256, PBKDF2 are the standard functions; a changed token or cookie byte is refused | tested | `authz_check`: FIPS 180-4, RFC 4231, RFC 7914 vectors; 2,030 + 815 one-byte changes |
| No unguarded router builder is public; a secure builder has no unguarded registration; a guarded handler cannot run without `Allowed`; `Tenant`/`Allowed` cannot be forged; a `Secret` cannot be formatted | type (does not compile) | `authz/broken/*.rs`, refused by `check-with-rattle.sh` with exactly one error each |
| An undeclared rule name (or a guarded registration on `Router::public()`) stops the router build | tested | `board --self-check`, `server_check --self-check`; `PolicyDecl` problems are listed by `Access::new` |
| Board: 303/401/`denied` without a session (both JS and Wasm); 403 for a member's delete; 404 identical to a missing card for another account's card; tampered, forged, expired, not-live, signed-out cookies refused; rotation on sign-in | tested | `board --self-check`, `board --wasm --self-check` (no socket) and `live-with-rattle.sh` (curl, real socket) |
| Tenant events reach only that account's listeners, including replay | tested | board self-check (alice's and carol's streams) |
| A card query or write without the account filter | type, for code that uses `TenantTable` only; raw `Db` still reachable by an app that keeps one | §4 |
| Multi-table scoped command transactions (`ScopedDb`) | type (`&Allowed`, `&mut ScopedDb`) + tested (memory & SQLite isolation, rollback, `Busy` retry, 2 negative compilations) | [`scope/command/README.md`](../scope/command/README.md); raw `Db` access, all GETs, durable notifications and client retries are not covered |
| Missing or invalid configuration stops start-up, listing names and reasons, never values | tested | `config_check`, `check-with-rattle.sh`, `live-with-rattle.sh` |
| Host allow-list (`HostPolicy::Local` default, `.allowed_hosts(...)`, `.dangerously_allow_any_host()`), HSTS (`max-age=63072000; includeSubDomains` when secure cookies or TLS enabled, `.hsts(true)` / `.dangerously_disable_hsts()`), clickjacking/referrer/nosniff headers, session-bound CSRF tokens, and query-string log stripping | tested | `server_check --self-check` |
| No secret in any response, header or log of a live run | tested (grep) | `live-with-rattle.sh` |
| Cookie flags `__Host-`, `HttpOnly; Secure; SameSite=Lax; Path=/` | type (only constructor in `server/src/access.rs`) and tested | self-check, live |
| Nonce and salt randomness (`/dev/urandom`), the compiler and AnTT | trusted | — |
