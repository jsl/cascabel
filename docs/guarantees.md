# Guarantees

What Cascabel promises and the strongest evidence each promise has today. Every
claim is labelled by what actually backs it: the type system, a verified Rattle
build (`./verify.sh`), a conditional binary verdict, an AnTT spec check, or
tests.

## Kinds of evidence

- **Types**: private fields, closed enums, linear types, or signatures make the
  bad case unwritable. These hold in unproved builds too. Where it says
  **observed**, a negative probe or mutant was refused by the Rattle type
  checker.
- **Proved (plain Rattle `.rt`)**: `requires`, `ensures`, ghost invariants,
  `#[total]`, and bounds/overflow safety accepted by a verified build
  (`bazel build` exit 0) of the crate named.
- **Proved (Rust dialect `.rs`)**: `.rs` files cannot carry contracts. A
  verified build proves memory safety and that every call discharges its
  callee's `requires`, not functional correctness, termination, or absence of
  panics. Behaviour in `.rs` modules rests on types and tests over the proved
  `.rt` functions they call.
- **Conditional verdict**: a verified binary whose MIR keeps `main`'s contract
  *if* each listed foreign assumption (`*.verdict.axioms`) holds. No proof
  checks the foreign C or Rust code itself.
- **Spec only**: a theorem about AnTT specs, checked by `antt`, not yet tied to
  contracts on the implementation.
- **Tested**: self-checks, differential tests, fuzzing, or live runs with no
  failures.
- **Drafted**: a contract or statement written on code or specs that no
  verified build has accepted yet.

## Reproducing the verified build

Verified builds use Bazel and `node` (for JS/Wasm checks) from `PATH`, with:

- `RATTLE_CHECKOUT`: path to a clean Rattle checkout directory containing
  `build/rattle`. For current sources, [MODULE.bazel](../MODULE.bazel) pins
  [Rattle v0.1.0-preview.4](building.md#install-rattle) at
  `9e57822798fe1ee3dd8db771fc9cd88ac631c053`.
- `CASCABEL_SCRATCH`: absolute path to a disk-backed scratch directory
  (default: `~/.cache/cascabel`).

```sh
export RATTLE_CHECKOUT=/path/to/rattle   # directory containing build/rattle
export CASCABEL_SCRATCH="${CASCABEL_SCRATCH:-$HOME/.cache/cascabel}"
db/sqlite/scripts/fetch-sqlite.sh        # fetches hash-checked SQLite 3.55.0 amalgamation
./verify.sh
```

For transitive exceptions (including upstream unproved modules in
`@rattle//library/{core,alloc,std}`), native library rules, contract lock
digests, and selected application baselines, run the local evidence gate
([tools/evidence/README.md](../tools/evidence/README.md#local-release-check))
and see [production-evidence.md](production-evidence.md).

## Verified build snapshot

From `./verify.sh` against Rattle `3237c1496bb7`: **109 of 121 Bazel targets proved**.

That snapshot includes:
- the core framework, selected libraries and their proved shells,
  `//runtime/production:cascabel_production`,
  `//examples/production_evidence:production_evidence` (strict binary verdict),
  and `//examples/production_evidence/store:production_store`;
- the WebAssembly compiler, semantics, and shim crates (`//client/wasm:*`,
  `//client/wasm_spec:*`, `//client/shim:*`);
- `//db/query:db_query` (no excluded modules), `//db/runtime:db_runtime`, and
  `//db/sqlite:db_sqlite`;
- two TLS conditional verdict binaries (`//tls/verdict:tls_verdict`,
  `//examples/hello_tls:hello_tls`) assuming `cascabel_tls_ffi`;
- **two SQLite conditional verdict binaries**
  (`//db/sqlite/verdict:sqlite_verdict` and `//db/sqlite/check:check`) sharing
  the same **26 named foreign assumptions** (`SQLITE_AXIOMS` in
  `db/sqlite/axioms.bzl`, declared in `db/sqlite/src/ffi.rt`, pinned against
  `db/sqlite/verdict/sqlite_verdict.verdict.axioms`) and linking the pinned
  SQLite 3.55.0 amalgamation with the trusted C shim
  `db/sqlite/c/cascabel_sqlite.c`. The production-evidence SQLite helper
  (`examples/production_evidence/sqlite.rs`, linked `--unproved` against the
  system SQLite shared library) remains **tested only** with no binary verdict.

The **12 targets not proved** in full repository discovery are: `client/js` and
three targets blocked by it (JS agreement specs hold holes),
`//crypto/fernet:cascabel_fernet` (drafted contracts without proofs yet),
`//db/schema/check:check` (calls `db_schema`'s excluded `selfcheck` harness),
two contract-tool fixtures, and four targets built unproved by default
(`proved = False`, including `//testkit/shell:cascabel_testkit_shell`).

| Crate(s) | Verdict | Direct axioms | Unproved modules |
|---|---|---|---|
| `//core:cascabel_core`, `//ws:cascabel_ws`, `//authz:cascabel_authz`, `//json:cascabel_json`, `//concurrency:cascabel_concurrency` | proved | none | none |
| `//client/expr:client_expr`, `//client/wasm_spec:*`, `//client/wasm:*`, `//client/shim:*` | proved | none | none |
| `//db/schema:db_schema` | proved | none | `selfcheck` |
| `//db/query:db_query`, `//db/query/check:check`, `//db/runtime:db_runtime` | proved | none | none |
| `//db/sqlite:db_sqlite` | proved (`.rs` safety + foreign `requires`) | none | none |
| `//db/sqlite/verdict:sqlite_verdict`, `//db/sqlite/check:check` | proved (conditional verdict) | 26 named foreign assumptions (`SQLITE_AXIOMS`) | none |
| `//config:cascabel_config`, `//server:cascabel`, `//server/csrf:cascabel_csrf` | proved | none | none |
| `//scope/rule:cascabel_scope_rule`, `//scope:cascabel_scope`, `//scope/command:cascabel_command` | proved | none | none |
| `//link/routes:cascabel_routes`, `//link/routes/web:cascabel_link`, `//link/endpoints:cascabel_endpoints` | proved | none | none |
| `//link/commands:cascabel_delivery`, `//link/commands/jobs:cascabel_delivery_jobs`, `//link/scoped_jobs:cascabel_scoped_jobs` | proved | none | none |
| `//runtime/dispatch:cascabel_dispatch`, `//runtime/supervision:cascabel_worker`, `//runtime/production:cascabel_production` | proved | none | none |
| `//examples/hello:hello`, `//examples/evidence:evidence`, `//examples/production_evidence:production_evidence`, `//examples/production_evidence/store:production_store` | proved | none | none |
| `//tls/pure:cascabel_tls_pure` | proved | none | none |
| `//tls/ffi:cascabel_tls_ffi`, `//tls:cascabel_tls`, `//tls/client:cascabel_tls_client` | proved (FFI declarations / server & client shells) | declares `extern "Rust"` contracts in `tls/AXIOMS.md` | none |
| `//tls/verdict:tls_verdict`, `//examples/hello_tls:hello_tls` | proved (conditional verdict) | `cascabel_tls_ffi` (`*.verdict.axioms`) | none |
| `//crypto:*` (except `fernet`), `//observe:*`, `//civil:*`, `//money:*`, `//jobs:*`, `//mail:*`, `//fetch:*`, `//files:*`, `//ratelimit:*`, `//lists:*`, `//admin:*`, `//flash:cascabel_flash`, `//accounts:*`, `//deploy:*`, `//assets:*`, `//api:*`, `//testkit:cascabel_testkit` | proved | none | none |
| `//forms:cascabel_forms` | proved | none | `glue` |

Details on per-crate contracts and libraries are in [core](../core/PROOF-STATUS.md),
[json](../json/PROOF-STATUS.md), [db/schema](../db/schema/PROOF-STATUS.md),
[db/query](../db/query/PROOF-STATUS.md), [docs/libraries.md](libraries.md),
[docs/tls.md](tls.md), [docs/sqlite-verification.md](sqlite-verification.md),
[docs/deployment.md](deployment.md), [docs/assets.md](assets.md), and
[docs/api-layer.md](api-layer.md).

## Output: HTML, URLs, headers

| Guarantee | Types | Proved | Spec only, tested, or limits |
|---|---|---|---|
| `Html::text` escapes text and `Attrs::set` escapes attribute values | `Html` and `Attrs` have private fields. | In `core`, `push_text_escaped` and `push_attribute_escaped` append the results of `specs.escape_text` and `specs.escape_attribute`, respectively. `escape_text` excludes raw `<` and `>`. `escape_attribute` also excludes `"` and `'`. | `core` has no theorem that every `&` in the output begins an entity. |
| Verified `Html` values follow the `IsMarkup` grammar | Only `Html::dangerous_raw_html` takes markup bytes (`Vec<u8>`). | In `core`, `Html` (including the `Html` in `Node<C>`) maintains `IsMarkup` and `Attrs` maintains `IsAttrs`. Callers of `dangerous_raw_html` must prove `specs.IsMarkup bytes`. | No code in this tree calls `dangerous_raw_html`. Unproved builds skip this precondition. Only the type system checks the context marker `C`. |
| No inline `<script>`, `<style>`, `on*`, or `style` attributes on pages and islands | Tag and attribute enums leave these out. The only script element is `Html::script_src(&Href)`. Island handlers are delegated in the runtime/shim. CSP `script-src 'self'`. | `core`: every name function (`tag_name`, `attr_name`, ...) ensures `valid_name result`. | Spec only (`client/expr`): 144 `refl` checks that spec `render` matches example island bytes. |
| Tables nest validly | Table elements exist only as `Node<C>` values. | | A form inside a form is not prevented (`Tag::Form` exists for islands). |
| URL attributes and redirects cannot hold `javascript:` or another host | `UrlAttr` and `see_other` take an `Href`. | `core`: ghost invariants `href_ok`, `path_builder_ok`, and `query_builder_ok` preserved by every constructor and builder step. | |
| Links reach their routes with encoded parameters | Typed routes (`Route0`..`Route3`) give both pattern and link; client URLs derive from the same routes. | `core`: `percent_encode` and `percent_decode` equal `specs.encode`/`specs.decode`; `decode (encode xs) ≡ xs` and `pushed-segment-clean`. | Not proved: that a route is registered, or its HTTP method. |
| Paths cannot smuggle separators or climb out of a prefix | Unclean paths receive `400` before route matching. | `core`: `is_clean_path ≡ specs.clean_path`; `match_path` returns `Some` only for clean paths with captures in bounds; `split_path` spans match path segments. | `match_path` does not state which literal segments matched. |
| No header injection | `HeaderName` enum; `HeaderValue` has a private field. | `core`: ghost invariant `header_value_ok` (no byte below `0x20` except tab, no `DEL`, so no CR/LF), preserved by `new` and `from_href`. | `parse_header_line` refuses control bytes, but its contract claims bounds only. |
| Secure default headers and `Host` allow-list | `Response::html` sets CSP (`frame-ancestors 'none'`), `Referrer-Policy: strict-origin-when-cross-origin`, and `X-Frame-Options: DENY`. Static files get `default-src 'none'; sandbox`. All responses get `nosniff`. `Router::secure` defaults to `HostPolicy::Local` (`421` on disallowed `Host`, `400` on missing/malformed HTTP/1.1 `Host`), emits HSTS when secure cookies or TLS are enabled, and strips query strings from request logs. | `//server:cascabel` proved memory-safe (`.rs`, no axioms). | Default headers and `Host` policy behaviour tested in `server_check --self-check`. |

## Input: parsing hostile bytes

| Guarantee | Types | Proved | Spec only, tested, or limits |
|---|---|---|---|
| HTTP parsing is memory-safe, total, and bounded | | `core`: parsers (`find_head_end`, `split_lines`, `parse_request_line`, `parse_header_line`, `parse_head`, `parse_decimal`, `parse_u64`, `percent_decode`, `split_urlencoded`, `split_path`, `match_path`, ...) are `#[total]`, in bounds, and overflow-free. `parse_head` returns at most `MAX_HEADERS` headers and only `400`, `431`, or `505` errors. `split_urlencoded` returns at most `MAX_PAIRS`. | Byte limits (16 KiB head, 2 MiB default body with `413`, no chunked bodies, 10 s timeout) live in `.rs` server code: tested. |
| JSON: deep or malformed input cannot exhaust the stack or corrupt parser state | Iterative decoder with explicit linear `Stack` and `Frame` (**observed**: `broken/early_return.rt` refused with 3 linearity errors; 7 mutants refused). `Err` carries only offset and kind. | `json` (whole crate proved, 0 axioms): `decode`/`decode_with` are `#[total]` and proved against the RFC 8259 grammar (`Ok v → Accepts limits input v`, `Err → Rejects`), `StringText`, `unambiguous`, depth/size bounds, `Stack` LIFO laws, `Stack::finish` (`frames ≡ []`), and error offsets `≤ length input`. | Tested: 281,036 self-checks + 200k fuzz inputs. |
| The server's `Json` and `cascabel_json::encode` escape JSON string values and object keys (`"`, `\`, controls, `<`, `>`, `&`, DEL) | The server's `Json` writes strings and keys through `cascabel_core::push_json_string`. The JSON library uses `cascabel_json::push_string`. Both take byte slices. | In `core`, `push_json_string` appends the result of `specs.json_escape` between double quotes. For byte input, the escaped content contains no `<`, `>` or `&`. In `json`, `push_string` appends the result of `encode_string` and `encode` matches its specification. | The server's choice of writer is visible in [the code](../server/src/json.rs). No contract requires that choice. `core` has no separate theorem excluding unescaped `"` in the content. The separate [`db/schema` writer](../db/schema/src/json.rt) used by `row_to_json` escapes only `"`, backslashes and bytes below 0x20. It leaves `<`, `>`, `&` and DEL unchanged. Do not insert its output directly into a page. This guarantee does not cover other hand-written JSON writers. |
| Plain-Rattle parsers elsewhere are memory-safe and total | | `core`, `json`, `ws`, `authz`, `concurrency`, `client/expr`, `client/wasm`, `db/schema` (excl. `selfcheck`), `db/query`, `forms` (excl. `glue`), and pure library crates: proved `#[total]` and bounds/overflow-safe. | `client_js` and `crypto/fernet` are unproved in Bazel. The [default unproved build](building.md) checks bounds and arithmetic overflow at run time outside the standard library. It skips contract proofs. |

## Islands and procedures

| Guarantee | Types | Proved | Spec only, tested, or limits |
|---|---|---|---|
| Islands are well-typed | Typed `Copy` handles (`EInt`, `EBool`, `FStr`, ...) make ill-typed expressions unwritable (**observed**). `finish` returns `Checked`, the only input to `step`, `render`, and `compile`. | `client/expr` (whole crate proved, 0 axioms): `Checked` ghost invariants (`nodes_ok`, `typed`, `lengths`, `view_refs`, `view_ok`), `eval_node`/`eval_all`/`step` specs, and byte-level `render` against `specs.render_checked`. | |
| Compiled JavaScript cannot be injected into | `Js` has private bytes (**observed**: direct construction refused outside the crate). String literals go through `push_js_string`; field names are bare only if valid JS identifiers. | | Drafted: `Printed` invariant. Spec only: `js_escape-safe` and example `refl` check. `client_js` is unproved in Bazel. |
| Server and browser agree | One `Checked` value drives both the server evaluator and the client compiler. | `client/wasm` and `client/wasm_spec` pass verified Bazel builds (0 axioms, 0 unproved modules), checking P0–P7 and scalar P9a lemmas (`Codec`, `NestCodec`, `ModuleCodec`, `Logic`, `Ints`, `IntTriples`, `Nodes`, `Heap`, `Commit`, `BlobRoundTrip`, `Dom`, `View`, `ViewAgrees`). | End-to-end `Correct`/`Compiled` (P8, P9 beyond scalar constructs) is not yet tied to `src/` contracts. `wasm_spec` is a hand-transcribed Wasm 1.0 semantics (trusted, validated against V8, not SpecTec/WasmCert); `shim.js` is trusted JavaScript. JS agreement statements hold holes. Differential runs and browser tests cover live execution. |
| A handler sees only arguments of its declared shape | `Record` has private fields and one constructor (`Record::new(&Shape, ...)`). Dispatch returns `422` before running the handler. | `client/expr`: `wire::is_utf8`, `field_issue`, `conforms`, and `Record::new` proved against shape conformance; `record_blob`/`record_from_blob` safety and totality proved. | Bit-level `record_blob` round-trip tested (279 `client_expr` checks). |
| An island uses only registered procedures and channels with matching signatures | `Linked` comes only from `Islands::link`, comparing signature hashes with the router (**observed**: `stopwatch --unlinked` exits 1). | | Tested: a stale page receives `409` and reloads once. |
| Browser accepts only shaped replies and events | Compiled decoders copy only declared fields after own-property type and bound checks. | | Tested: 158 cases against `Record::new` and prototype-pollution cases. Known gap: `-0` passes JS `dec`. |
| GET handlers cannot mutate app state | `page`/`get` take `fn(&Cx, &S)`; only writes take `&mut S`. | | |
| Cross-site POSTs, calls, and streams are refused | Router checks `Sec-Fetch-Site` and `Origin`/`Host` before `&mut S` handlers, procedures, and `/_cascabel/events`. | | Tested with live requests (`403`). |
| Refused writes publish no event | `Outbox` is dropped on `Err`; events are sequenced only after `Ok` under the write lock. | | Tested in self-checks and live runs. |
| Replay from a page cursor is exact or forces resync | Cursor is `EPOCH.SEQ` with a 256-event ring, emitting `resync` otherwise. | | Tested with multi-thread publishers, `Last-Event-ID` replay, and restarts. |

## Data and forms

| Guarantee | Types | Proved | Spec only, tested, or limits |
|---|---|---|---|
| A `Row` conforms to its entity | `Row` has private fields. | `db/schema`: ghost invariant `conforms def values × id ≥ 1`, established by `row_check` and preserved by `Clone`; typed accessors require `field_has`. | |
| Validated changes conform and CHECKs match the schema | `ValidRow` comes only from `Changeset::validate`. | `db/schema`: `Changeset::validate` ensures `conforms`; `check_eval ≡ check_sem` (terminating by `check_size`); `check_holds`; `value_eq ≡ val_eq`. | |
| A schema is well-formed and canonically encoded | `Schema` has private fields. | `db/schema` (`def.rt` proved; only `selfcheck` excluded): `Schema::new` ensures `schema_wf`; `Schema::encode` ensures `specs.encodes`; `Schema::decode` ensures `schema_wf` and `canonical`. | |
| Queries and migrations | No interface accepts raw SQL text. | `db/query` (whole crate proved, no excluded modules): plain-Rattle modules prove no caller text reaches SQL outside bound parameters (`q2_statement`), `ddl_check`, and live-schema migration planner (`evolve`); `.rs` modules (`backend`, `store`, `selfcheck`) proved for memory safety and callee `requires`. `db/runtime` proved (`.rs` memory safety; baseline in `tools/evidence/db-runtime.json`). `db/sqlite` proved (`.rs` memory safety + foreign `requires`), with conditional verdicts on `//db/sqlite/verdict:sqlite_verdict` and `//db/sqlite/check:check` sharing the 26 named foreign assumptions (`SQLITE_AXIOMS`) over the pinned SQLite 3.55.0 amalgamation and trusted C shim. | SQLite conformance, migrations, and recovery behaviour are tested (`7,540` checks in `//db/sqlite/check:check`), not proved. C shim (`db/sqlite/c/cascabel_sqlite.c`) is tested under ASan/UBSan/TSan, not proved. The production-evidence SQLite helper (`examples/production_evidence/sqlite.rs`, linked `--unproved` against system SQLite) is **tested only** with no binary verdict ([sqlite-verification.md](sqlite-verification.md), [production-evidence.md](production-evidence.md)). |
| Form client checks never accept what the server refuses | Island is derived from the same `EntityDef` the server validates with, and the server always re-validates. | `forms`: `plan`, `check`, and `island` proved in Bazel (`glue` unproved; `CONTRACTS.lock` adopted). | Drafted (`forms/proofs/Sound.antt`): 19 `refl` instances; general `client_sound` remains open. Tested: 53,823 differential cases, 0 unsound. |

## Access control and configuration

| Guarantee | Types | Proved | Spec only, tested, or limits |
|---|---|---|---|
| A secure router has no unguarded handler | `Router::secure` returns `SecureBuilder`, requiring a `Guard` (delivering `&Allowed`) or an explicit `public_*` registration (**observed**: `authz/broken/no_rule.rs`, `unguarded_handler.rs` refused). Undeclared rule names fail `build()`. | | Tested in router and app self-checks; authorization decision is proved below. |
| Access is allowed only by a declared rule within the subject's account | `Allowed` and `Tenant` have private fields (**observed**: `authz/broken/forge_tenant.rs` refused). | `authz` (whole crate proved, 0 axioms): `decide`/`authorize` equal `specs.allowed`; `Allowed` ghost invariant. | Tested in self-checks and live requests; 11 planted bugs refused. |
| Session cookies cannot be forged, tampered with, or replayed after expiry or sign-out | Single cookie constructor (`HttpOnly; Secure; SameSite=Lax; Path=/`, `__Host-`); server-side live-nonce registry; rotation on sign-in. | `authz`: functional SHA-256, HMAC-SHA-256, PBKDF2-HMAC-SHA-256, `unseal`, `open_session`, `verify_password`, `ct_eq`, and `hex_decode` proved against AnTT specs; the tag that `issue_session` writes is the specified MAC of the payload. | Tested: 815 one-byte tamper cases, forged/expired/signed-out cookies refused; RFC 4231 test vectors. Sign-out registry is in-process; cross-process revocation uses session epochs below. |
| Unsafe session requests carry that session's CSRF token and handlers never see `_csrf` | Default-on in `Router::secure`; opt-out only per route via `dangerously_skip_csrf(path)` (listed in registration table). | `server/csrf` (`cascabel_csrf`): signed message is `"csrf:" ++ nonce`; `token_matches` equals byte equality; `strip_segments` removes every `_csrf` segment (any percent-encoding) and preserves all others; epoch nonce round-trip. 15 of 15 planted bugs refused, each by the proof that its entry names. | Tested: header, form field, multipart, `%5Fcsrf`, foreign session, stripping before handlers, form/meta injection, and browser checks. |
| Internal error detail never reaches a client | `Error` detail is private and read only by server logging (**observed**: `flash/broken/server_error_detail.rs` refused); error responses come from typed `cascabel_flash` pages or JSON by route. | `flash` (`cascabel_flash`): status and page derive from the fieldless error kind. | Tested across router internal errors, `503` drain/events, and DB errors; detail appears in logs only. |
| A password reset (or epoch bump) revokes all sessions of that user across restarts and workers | `Cx::start_session` is refused once accounts are mounted; sessions start via `Cx::start_session_verified(&Verified, ...)`. | `accounts`: epoch bump on reset; `cascabel_csrf`: `nonce_epoch`/`epoch_nonce` round-trip. | Tested across multi-worker and restart flows (sign-up, verification, multiple sessions, reset). |
| Configuration secrets are required and never printed | `secret` has no default; `load_env` reports all missing/invalid settings and exits 1; `Secret` has no `Display`/`Debug`/`Clone` (**observed**: `authz/broken/show_secret.rs` refused). | `authz`: `Secret::len`, `password_hash` lengths. | Tested: live responses and logs contain no secret values. |
| A handler sees only its own account's rows and events | `cascabel_scope::TenantTable` requires `&Tenant` or `&Allowed` and injects the account filter; `Outbox::publish_to` requires `&Tenant` on partitioned channels. | | Not enforced for code that holds a raw `Db` ([access-control.md](access-control.md) §4). Tested across tenants. |

## Optional integrations

- [CSS linkage](css.md) consumes a class declaration and checks it against
  the stylesheet and its asset fingerprint. Only the helper requires class
  handles. The local-target grammar is proved. Coverage of all resource
  positions in accepted CSS is tested, including in Chromium.
- [Second-factor sign-in](mfa.md) has proved state transitions. Installing
  the router gate changes which evidence may start a session. The enforcement
  is tested through the router, a socket and SQLite. It depends on the app
  handing the gate key to the factor adapter. Role-dependent requirements
  remain unavailable.

## Not guaranteed and trusted computing base

- **Process aborts on panic**: a panic in an application handler or `.rs` code
  aborts the process (`SIGILL`; `catch_unwind` is a no-op in Rattle). Worker
  supervision (`runtime/supervision`, `runtime/production`) restarts crashed
  workers, more slowly beyond the restart budget, and drains in-flight work cleanly, but does not prevent the failing
  request from aborting its worker.
- **Rust-dialect semantics**: `.rs` modules prove memory safety and callee
  `requires`, not functional correctness, termination, or panic-freedom.
- **Trusted computing base**: no theorem covers the linked executable,
  Rattle's compiler/backend, Bazel, the C/Rust compilers and linkers, libc,
  the OS kernel, upstream unproved modules in `@rattle//library/{core,alloc,std}`,
  foreign libraries (`rustls`/`ring`, SQLite, `db/sqlite/c/cascabel_sqlite.c`),
  browser JS (`shim.js`, `runtime.js`), or timing side-channels.
- **Unproved builds** check types and linearity and skip contract proofs.
  By default, `./build.sh` and `rattle build --unproved` check bounds and
  integer overflow at run time outside the standard library. Narrowing integer
  casts keep the low bits. Flags on the final `rattle build` cannot change
  the checks in a crate supplied as a prebuilt `.rti`.
  Bazel's `proved = False` does not enable these run-time checks in plain Rattle.
