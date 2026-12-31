# Building an app with Cascabel: the guide for agents

Read this before writing an app. Framework work (changing `core`, `server`, the proofs of
a crate) follows [`HANDOFF.md`](HANDOFF.md) instead. Background: [README](README.md),
[doctrine](docs/philosophy.md), [contracts](docs/contracts.md),
[access control](docs/access-control.md). The tools are described in
[`tools/agent/README.md`](tools/agent/README.md).

## 1. The loop

```sh
tools/agent/new app NAME              # once: a minimal app that builds and passes its self-check
tools/agent/check examples/NAME --fast        # while editing: build + self-check, ~1 s warm
tools/agent/check examples/NAME               # before you stop: adds the verified build and contract tools
```

1. **Declare** what you want (section 2).
2. **Run `check`.** It prints one JSON report ([schema](tools/agent/REPORT.md)); its exit
   status is the gate (0 passed, 1 failed, 2 environment).
3. **Read the JSON**: `gate`, then `next_actions` (each has a stable `action` code, `file`,
   `line`), then `diagnostics` (each has `kind`, `message`, `hint`).
4. **Fix the first action**, run again. Do not stop on a red gate, and do not describe a red
   gate as green: a `--fast` pass says nothing about contracts.

Use `--md` for a human-readable copy, `--out FILE` to keep the JSON. Builds go to
`CASCABEL_AGENT_OUT` (never `/tmp`, which is RAM-backed here).

## 2. What you declare, and where

An app is its declarations. Everything else (tables, validation, forms, links, codecs,
client calls, handler types) is derived. Keep the declarations at the top of `src/main.rs`,
as `tools/agent/new app` and `examples/board` do.

| Declaration | Value | Derived from it |
|---|---|---|
| Schema | `EntityDef { fields, uniques, checks }` (`db_schema`) | table, constraints, validation, forms, `Changeset` re-validation |
| Policy | `PolicyDecl::new().roles(..).resource(..).allow(..)` | the access decision (proved), `Allowed` evidence, the review table |
| Configuration | `ConfigDecl` with `text`/`int`/`flag`/`secret` keys | start-up refusal listing every bad setting; the review table |
| Routes | `root().lit("x")` in a `routes` module | links (`href()`) and registrations, so links cannot go dead |
| Registrations | `Router::secure(access).page_for(route, Guard::new(res, act), handler)` ... | which rule guards each URL; `public_*` says so explicitly |
| Procedures | `Procedure::write(name, args codec, result codec)`, or `glue::form_proc(plan, name)` from a schema form | server handler type, client call, wire codec, signature hash |
| Channels | `Channel::new(name, codec)` + `channel_for(.., Audience::Tenant)` | publish in writes, `listen` in islands, tenant-filtered delivery |
| Islands | `client_expr::Builder` values, or `cascabel_forms::island(plan, sig)` | compiled client code; no hand-written JavaScript |

Handlers only connect declarations. A read handler gets `&S` (cannot write); a write gets
`&mut S` and an origin check; a guarded handler gets `&Allowed` and reaches tenant rows only
through `TenantTable` with that evidence.

The database follows the same split: a write needs `&mut Db` (or `&mut` on the table that
owns it). Keep the `Db` (or the `TenantTable`s that own it) as plain fields of the app state;
a GET then can read but not write, and a write handler can. Give a background worker its own
handle at start-up with `db.split()`, and code that only reads a `db.reader()`. Never put a
`Db` behind a `Mutex`, `RwLock`, `RefCell` or `static`: that reopens writes from GETs, and
types do not catch it (docs/concurrency.md §7). Never call `Db::open` outside start-up.
A transaction over several rows or entities of one account is `scoped_transaction(&mut
app.db, &app.tenancy, &TenantKey::of(&allowed.tenant()), |tx| ..)`, with every tenant entity
marked `owned_by(..)`; never hand-write `account = ?` filters on a raw transaction. To abort
with your own error, give it `From<DbError>` and `TxError` and return it: any `Err` that
the closure returns rolls back.

## 3. What a person reviews

Not your code. They read:

- `NAME --review`: the policy, registration and configuration tables;
- `python3 tools/contracts/surface.py DIR`: schema, routes, procedures, channels, and any
  domain contract with its specs;
- `tools/agent/check DIR --md`: what is proved, tested, open, and trusted;
- contract changes (`review-contract-change` actions, from `CONTRACTS.lock`).

Write so those are short and true. A change to a declaration or contract is a product
decision: say so in your summary and wait for approval before re-locking.

## 4. Building blocks: which to use

Each library documents itself for agents in `DIR/USAGE.md`; what each one has proved,
tested and trusts is in [docs/libraries.md](docs/libraries.md) (and `tools/agent/status`).
Status on branch `libs` (2026-12-18): **in tree** means merged here. A library's pure crate
may be proved while its shell is blocked by `json/`: read the Proved column there.

| Need | Block | Where | Status |
|---|---|---|---|
| Who may do what; sessions; passwords | `PolicyDecl`, `Access`, `Allowed`, `Secret` | [docs/access-control.md](docs/access-control.md) | in tree (no USAGE.md yet; read the doc) |
| Sign-up, email verification, password reset, sign-in | `AccountsDecl`, `.account_flows()` | [accounts/USAGE.md](accounts/USAGE.md) | in tree (one declaration on the router; sessions revoked by account epoch) |
| Flash messages; error pages | `flash_messages`, `cx.flash_next`, `cx.flash_html`, `error_page` | [flash/USAGE.md](flash/USAGE.md) | in tree (wired into the router) |
| Rows scoped to the account | `TenantTable` (one entity); `owned_by` + `Tenancy` + `scoped_transaction` (several entities, one transaction) | [scope/USAGE.md](scope/USAGE.md) | in tree; the rule is proved (`scope/rule`) |
| Settings and secrets | `ConfigDecl` | `config/` | in tree (no USAGE.md yet) |
| Tests the proofs do not cover | `TestClient`, `Factory`, `Matrix`, `for_all_ints` | [testkit/USAGE.md](testkit/USAGE.md) | in tree |
| Background work, retries, cron | `JobDecl`, `Registry`, `ScheduleEntry`, `Workers` | [jobs/USAGE.md](jobs/USAGE.md) | in tree |
| Dates, durations, zones | `Date`, `DateTime`, `Instant`, `CivilDecl` | [civil/USAGE.md](civil/USAGE.md) | in tree |
| Money (never floats) | `Money<C>`, `Decimal`, `Rounding`, `MoneyDecl` | [money/USAGE.md](money/USAGE.md) | in tree |
| Hashes, MACs, AEAD, password hashing | `XKey`, `HmacKey`, `PasswordHash`, `KeyDecl` | [crypto/USAGE.md](crypto/USAGE.md) | in tree |
| Logs, request ids, metrics, health | `Observe`, declared `Event`s, `Counter<L>` | [observe/USAGE.md](observe/USAGE.md) | in tree |
| Paged, filtered, sorted lists; CSV | `list(..)` → `ListDecl` | [lists/USAGE.md](lists/USAGE.md) | in tree |
| Back office | `AdminDecl`, `EntityDecl` | [admin/USAGE.md](admin/USAGE.md) | in tree |
| Outbound email | `MailDecl`, `Mailer` | [mail/USAGE.md](mail/USAGE.md) | in tree (TLS transport: `TlsMailTransport` in `tls/client`) |
| Outbound HTTP, webhooks | `OutboundDecl`, `Endpoint`, `WebhookDecl` | [fetch/USAGE.md](fetch/USAGE.md) | in tree (TLS connector: `TlsConnector` in `tls/client`) |
| Uploads and storage | `UploadDecl`, `receive`, `Files` | [files/USAGE.md](files/USAGE.md) | in tree |
| Limits per route; sign-in lockout | `LimitsDecl`, `SignInGate` | [ratelimit/USAGE.md](ratelimit/USAGE.md) | in tree (not yet wired into the router) |
| Pages, escaping, links | `Html`, `Attrs`, `Href`, `view::*` | `core/`, `server/` | in tree (see [core escaping proofs](core/PROOF-STATUS.md#escaping-priority-2)) |
| JSON | decoder/encoder | `json/` | in tree |
| Push | `Channel`, WebSockets | `server/`, `ws/` | in tree (codec proved) |

## 5. Rules that are never broken

1. **Never weaken a contract** to get a pass: no dropped `ensures`, no added `requires`, no
   removed `#[total]`. A contract the checker shows to be false is a finding: fix the code
   or the contract, and say which in your summary.
2. **Never add an axiom, `proved = False`, or an `unproved` module** to get a pass, and never
   delete a test or a `broken/` demo because it fails.
3. **No raw strings for HTML, SQL, headers or URLs.** Use `Html`/`view::*`, the query tree,
   `HeaderValue`, routes' `href()`. Keep `Html::dangerous_raw_html` out of app code. If a
   building block is missing, follow section 9.
4. **Say what is proved.** Label every claim as type, proved (with the command), tested (with
   the check), or trusted. An unproved build checks types and linearity only: it does not
   read contracts, has no bounds or overflow checks in plain Rattle, and ignores `requires`.
5. **Every registration names a rule or says `public`.** The secure router has no other way.
6. **Secrets have no default** and are never logged, formatted or put in a response.
7. Do not edit the framework's crates from an app. Do not touch files outside your task.
8. **Errors carry no internals to the client.** Return `Error::internal(detail)` (or any 5xx)
   for what went wrong inside: the client gets the declared error page or JSON of its kind,
   the detail goes to the log only. Client errors (`Error::bad_request`) are written for the
   client; never put a database message, a path, a token or request data in them.
9. **Do not hand-roll CSRF.** A secure router requires the session's token on every write
   from a session and inserts it into every POST form and the client runtimes' requests;
   it strips `_csrf` before your handler runs. Opt out only per route with
   `dangerously_skip_csrf(path)` (a webhook), never globally. A test client sends it with
   `router.with_csrf(request)`.
10. **Sessions of accounts start from evidence.** With `.account_flows()` mounted, start a
   session only with `cx.start_session_verified(&verified, ..)`; plain `start_session` is
   refused there. Read the client address with `cx.client_ip()`; behind a proxy declare it
   with `trusted_proxies`, never read `X-Forwarded-For` yourself.

## 6. Writing a domain contract

Most apps need none: the declarations are the contracts. Write one only for a domain rule
the declarations cannot say (how hours round, how a total is computed, who approves what),
in a plain-Rattle crate (`tools/agent/new crate NAME` starts one that proves as generated).

A real proved example, `authz`'s access decision. The person reviews these lines:

```rust
// authz/src/lib.rt
/// The decision: the subject's account is the target's, and some rule grants it.
#[total]
pub fn decide(policy: &Policy, subject: &Subject, target: &Target) -> bool
    ensures { result ≡ specs.allowed policy.now.rules subject.now target.now }
```

```agda
-- authz/specs/Lib.antt
abbrev pub any_grants : List Rule → Subject → Target → Bool
any_grants [] s t = false
any_grants (r ∷ rest) s t = grants r s t || any_grants rest s t

abbrev pub allowed : List Rule → Subject → Target → Bool
allowed rules s t = eqb s.account t.account && any_grants rules s t
```

Read aloud: "allowed exactly when the accounts are equal and some rule grants; an empty
policy allows nothing". The body (a loop with an early return) is not reviewed. Its proof is
one loop invariant, in `authz/proofs/Invariants.antt`:

```agda
decide = record {
  loop-r = λ now. any_grants now.rules.now now.subject.now now.target.now
    ≡ any_grants now.r-iterator now.subject.now now.target.now;
}
```

Then **attack it**: put bugs in the body (`planted.json`: allow when no rule matched, skip the
account comparison) and run `tools/agent/check DIR --planted`; each must be refused.
`authz` refuses nine (`authz/PROOF-STATUS.md`). A bug that is accepted means the contract
says too little. Rules of thumb: state what is observable, cover every case of the result
(`Some`/`None`, `Ok`/`Err`), put bounds into types with private fields and a ghost
invariant (`ghost bounded: { value ≤ types.MAX }`), and cite a spec rather than restating
the body.

## 7. Reading proof failures

`check` puts each failing function in `proof[].open_goals` and a `next_actions` entry. Names
follow the theorem step: `MODULE-impl-TYPE-METHOD` for methods (`impl-Level-new`).

| Goal or error | What it means | What to do |
|---|---|---|
| `false-goal` action (`counterexample: true`) | The checker found values where the facts hold and the goal fails | The goal is false: fix the code or the contract. Never weaken it |
| `returns`, `returns-clause-NAME` | An `ensures` (named NAME) is not shown on some path; the path is in the name (`returns-in-None-...`) | Strengthen a callee's `ensures`, add an invariant, or answer it in `proofs/` |
| `loop-X-preserved` | A loop invariant (the loop is named after its `for` variable) is not kept by one turn | Fix the invariant in `proofs/Invariants.antt`; it must state everything the loop keeps |
| `overflow_*`, bounds, `as` casts | Arithmetic or an index may go out of range | Guard it, or carry the bound in a `requires` or invariant |
| `invariant_of-result` | A value is built that breaks its type's ghost invariant | The constructor misses a check |
| `loop-X-smaller`, `loop-X-finite` | A loop in `#[total]` code may not terminate | Give `loop-i-measure` for a `while`/`loop`; a `for` over a slice usually needs none |
| `contract-name` (contracts step) | A clause names something that does not exist | `specs.NAME`; `types.MODULE-NAME` for a submodule's constant; `types.Enum.Variant` |
| `contract-layout` | Multi-line AnTT starts on the `{` line | Start it on the next line |

Iterate on one crate with `bazel run //DIR:CRATE.dev` (open goals, the facts each may use,
and text to paste; no verdict). Done means `check` reports `proved`. The Rattle skill
(`$RATTLE_CHECKOUT/../skills/rattle/SKILL.md`) covers invariants and answers in depth.

## 8. Pitfalls (from `RATTLE-FINDINGS.md`)

- An unproved build passing means types and linearity only. Contract text is only
  layout-checked there: `ensures { specs.no_such }` builds. Run the verified build early.
- Plain Rattle built unproved has **no** bounds or overflow checks: `0usize - 1` wraps and an
  out-of-bounds index reads garbage. `n as T` that does not fit differs between dev and `-O3`.
- **A panic aborts the whole process**, on any thread; `catch_unwind` does nothing. A
  reachable panic in a handler stops the server: return `Error`/`ProcError` instead.
- Linearity is real: a non-`Drop` value lost on an early `return` or `?` is a compile error.
- `data` and `record` are reserved in clauses; `&T` parameters are `x.now`; enum variants
  are `types.Enum.Variant`; a struct cannot be constructed in a clause.
- Plain Rattle allows only the `Drop`, `Clone`, `Copy` derives (no `Debug`); there is no
  `Box::leak`, no `env::set_var`; `include_str!` must name a file inside the crate root's folder.
- A private type in a public signature is a hard error.
- `bazel run ... -- --only PREFIX` can pass while checking nothing you meant; always finish
  with an unfiltered `check`.
- Scratch, worktrees and build output go on a disk-backed directory such as `$CASCABEL_SCRATCH`, never `/tmp`. Stop only processes you
  started, by PID; run `bazel shutdown` (or `check --bazel-shutdown`) when finished.

## 9. When a building block is missing

If a declaration cannot say what you need (a field type, a guard, an embedded format), do
not work around it in the app with raw strings, a second database handle, an unguarded
route or a copied helper. Add the block to the framework: a type with a private constructor
that checks, its contract and spec, a `broken/` demo showing what it refuses, its USAGE.md,
`describe()` output for reviewers, and `status.json` from `check --write-status`. Start with
`tools/agent/new crate NAME`; list in your summary the `crates.txt` lines and any root-file
change the integrator must make. Then use the block from the app.
