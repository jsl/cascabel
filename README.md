# Cascabel

[![Shed and Cascabel](site/shed/rattlers.png)](https://rattleshed.dev/)

Cascabel is an experimental web server and framework built with [Rattle](https://github.com/rattle-foundation/rattle), an experimental programming language. Define typed routes, render pages, validate forms and push updates over WebSockets. Compile interactive components to WebAssembly.

**Help build Cascabel.** [Follow one field from a form to SQL, HTML and JSON, then try your first Rattle proof.](docs/input-safety.md)

**New in 0.2.2** · Database workers replace broken PostgreSQL connections, connecting to a mail server has a time limit, and a service that keeps crashing after it was ready restarts more slowly instead of stopping. [Browse Rattle libraries](https://rattleshed.dev/libraries/).

[Rattle Shed](https://rattleshed.dev/libraries/) lists libraries and links to their repositories. Get releases from each project's maintainers. Rattle Shed does not host packages or accept uploads. The Shed CLI works locally.

**[Shed CLI](tools/shed/README.md) · [Hello World with Cascabel](https://cascabel.dev/#start) · [Documentation](https://cascabel.dev/) · [0.2.2 quickstart](https://cascabel.dev/docs/quickstart.html) · [Release notes](https://cascabel.dev/docs/release-notes.html)**

**People review declarations and contracts. Agents help write the code and proofs. The proof checker checks implementations against the stated contracts.**

**Experimental.** See [what is proved](#what-is-proved) for the distinction between type checks, contract proofs, foreign assumptions and tests.

<br clear="right">

## Try Cascabel 0.2.2

[Run the notes example](docs/quickstart.md) on x86-64 Linux, starting from
nothing. The guide downloads a prebuilt Rattle compiler published by a third
party, checks its SHA-256 and serves a page from an unproved build, which
checks no proof. It then covers the verified build, building the compiler
yourself and creating your own application. [Release notes](docs/release-notes.md)
list the tested configurations and open proof obligations.

## What it does

| | |
|---|---|
| **Server pages** | Typed constructors escape text and validate links and headers. |
| **Typed routes** | Declared once; registration and links both derive from the declaration, so links cannot go dead. |
| **Read and write handlers** | Read handlers receive `&S`. Write handlers receive `&mut S`. Secure routes also check request authority. |
| **Procedures and push channels** | Declared once; the server handler, client call and wire codec all come from the declaration. Push runs over WebSockets. |
| **Client islands** | Written as Rattle values and compiled. No hand-written application JavaScript. Two backends: JavaScript, and WebAssembly modules with no imports run by a fixed 200-line shim, so the client can be proved. |
| **Persistence** ([`db/`](db/README.md)) | Entity declarations drive tables, constraints, validation and form codecs. The query layer binds parameters. |
| **JSON** | A hardened decoder: iterative, depth-bounded and total. |
| **Access control and configuration** ([doc](docs/access-control.md)) | A policy, the route registrations and the settings are declarations a reviewer reads as tables. A secure router has no unguarded registration; handlers get proof-carrying `Allowed` evidence; tenant rows, events and signed session cookies follow from it; missing secrets stop start-up. |
| **Stylesheets** | The optional [CSS linker](docs/css.md) checks class names against ordinary CSS files and their asset fingerprints. |
| **Second-factor sign-in** | Install the [MFA extension](docs/mfa.md) and session gate to require a second step for enrolled users. |
| **Libraries** ([list](docs/libraries.md)) | Each one an app declares, not wires: |
| Data | Money with currencies as types and named rounding; dates, instants and zones; lists with filters, keyset paging and CSV; uploads with sniffing and content-addressed storage. |
| Work and messages | Durable background jobs and schedules in the app's database; email with no header injection; outbound HTTP to declared endpoints only; signed webhooks. |
| Operations | Structured logs with declared redaction, bounded metrics, health; rate limits and sign-in lockout; a back office derived from schema and policy; crypto with purpose-typed keys. |
| Testing and agents | An in-process test client and a policy matrix; `tools/agent/check`, one JSON report per folder ([guide for app agents](AGENTS-APP.md)). |

## Doctrine

1. **Declare the app; derive the rest.** An app is its schema, routes, procedures and channels. Tables, validation, forms, links, codecs and client calls are derived from them, so nothing drifts out of step.
2. **The contract drives the app.** Declarations and contracts are the source of truth and the thing people review. Code exists to satisfy them and can be regenerated at any time.
3. **Make invalid states unrepresentable.** If a page, a row or a request exists as a value, it is valid. Values are built only through constructors that check.
4. **Eliminate classes of errors, not instances.** Injection, cross-site scripting, dead links, state-changing GETs and mismatched forms cannot be written: no interface accepts raw SQL, raw markup or a hand-built URL.
5. **One stack, chosen for you.** Typed pages, one persistence layer, push over WebSockets, a WebAssembly client. The opinionated path is the only path, so the right thing is the easy thing.
6. **Say what is proved.** Every guarantee is labelled as enforced by types, proved, tested or only drafted.

More in [docs/philosophy.md](docs/philosophy.md).

## Writing contracts so code can be regenerated

For most apps the reviewed artifact is a set of declarations (schema, routes,
procedures, channels); the framework's own proved contracts give them meaning.
Hand-written contracts are for domain logic. Everything under either may be
thrown away and written again. A contract here is ordinary Rattle: clauses on a function
or trait, plus the specification they refer to in the crate's `specs/` folder.

```rust
// core/src/lib.rt: what a person reviews
#[total]
pub fn escape_text(text: &[u8]) -> Vec<u8>
    ensures { result ≡ specs.escape_text text.now }      // exactly what it returns
    ensures safe { specs.text_safe result ≡ true }       // no raw < or > survives
```

```agda
-- core/specs/Lib.antt: the meaning, in a few lines
escape_text [] = []
escape_text (b ∷ rest) = escape_text_byte b ++ escape_text rest
```

Any body that passes the verified build against these lines is acceptable,
whoever or whatever wrote it.

| Step | Who | What happens |
|---|---|---|
| 1. Declare the seam | agent | Start from a schema field, route, procedure, channel or function signature. Seams stay fixed between rewrites. |
| 2. Draft the contract | agent | `requires` and `ensures` clauses and a short spec, with a plain-language reading and worked examples. |
| 3. Attack it | second agent | Try to satisfy the contract with a wrong body. If the build accepts it, the contract says too little. |
| 4. Review it | **person** | Read the contract, the reading and the examples, and approve. The only human step. |
| 5. Generate | third agent | Write the body and the proof. The gate is a verified build with no new axioms and nothing marked unproved. |
| 6. Regenerate | agent | For speed, a security fix or a new algorithm, replace the body and prove again. The contract does not move. |

Rules of thumb: state observable behaviour, not how it is achieved, so many
bodies stay acceptable. When a proof fails, fix the code or strengthen an
invariant or a callee's `ensures`; never weaken the contract to pass. Keep a
module near a thousand lines so a rewrite re-proves in seconds. What contracts
cannot say (performance, user experience) is covered by tests and budgets.

More in [docs/contracts.md](docs/contracts.md).

## What is proved

The Cascabel v0.2.2 run of `./verify.sh` with Rattle `3237c1496` proved
**109 of 121** Bazel targets. The [verification snapshot](docs/status.md#verification-snapshot)
lists the other twelve and explains how to check this revision.

| Crate | Verified build |
|---|---|
| `core/` (escaping, HTTP parsing, paths) | Whole crate proved, no axioms |
| `ws/` (WebSocket codec) | Whole crate proved, no axioms (including functional SHA-1, `accept_key` and `parse_close`) |
| `authz/` (access decision, evidence, sessions) | Whole crate proved, no axioms (including functional SHA-256, HMAC-SHA-256, PBKDF2, `unseal`, `open_session`, `verify_password`) |
| `json/` | Whole crate proved, no axioms (RFC 8259 grammar `Accepts`/`Rejects`, safety, totality and round-trip uniqueness) |
| `concurrency/` (lock hierarchy, linear tokens, ordering, cursors) | Whole crate proved, no axioms |
| `client/expr/` (widget language) | Whole crate proved, no axioms (evaluator, checker, wire conformance and byte-level `render`) |
| `db/schema/`, `db/query/` | Proved; `db/schema` leaves its self-check out, and `db/query`'s Rust-dialect files are proved for memory safety only. No caller text reaches SQL outside bound parameters |
| `forms/` | Pure modules proved; the `glue` module is not |
| `server/`, `config/`, `scope/`, `link/`, `runtime/` | Proved, no axioms (Rust-dialect crates: memory safety, not behaviour) |
| `css/`, `css/html/` | Proved class and target checks. The complete stylesheet resource policy is tested. |
| `mfa/` | Pure state transitions have proofs. Router enforcement and one-time consumption across SQLite connections are tested. |
| Libraries ([details](docs/libraries.md)) | Pure crates and their IO shells proved, no axioms, with the exceptions `./verify.sh` lists |
| `tls/` | Pure crate proved; the shells and `hello_tls` proved conditional on foreign `rustls` assumptions ([docs/tls.md](docs/tls.md)) |
| `db/sqlite` | Crate proved for memory safety and the foreign `requires`. Two binaries carry conditional verdicts on 26 named foreign assumptions about a trusted C shim and SQLite; behaviour is tested, not proved ([docs/sqlite-verification.md](docs/sqlite-verification.md)) |
| `client/wasm*` (WebAssembly backend) | Encoder, helpers, heap, commit and DOM agreement proved in AnTT models; the remaining phases are open ([docs/wasm.md](docs/wasm.md)) |
| `client/js` | Not proved; tested only |

The SQLite helper used for production evidence links the system library and
has tests but no verdict. `./build.sh` checks types and linearity and skips
contract proofs. By default, it enables run-time checks for out-of-bounds
indices and integer overflow in crates outside the standard library.
Details are in each crate's `PROOF-STATUS.md` and in
[docs/guarantees.md](docs/guarantees.md). `./verify.sh` prints the current
table from the build itself.

## Layout

| Path | What it is |
|---|---|
| `core/`, `json/`, `ws/`, `authz/`, `concurrency/` | Pure crates: escaping, parsing, JSON, WebSocket codec, access control, concurrency/ordering |
| `server/`, `config/`, `scope/`, `link/`, `runtime/dispatch/`, `tls/` | Sockets, router, typed routes & startup route linking, procedures, channels, start-up config, tenant scoping & scoped commands, command delivery receipts, request lifecycle dispatch, TLS (`rustls` via `extern "Rust"`) |
| `client/` | The island language, its compiler and the browser runtime |
| `forms/` | Forms derived from a schema |
| `db/` | Persistence: schema, query, live-schema migrations, SQLite backend, runtime |
| `crypto/`, `observe/`, `civil/`, `money/`, `jobs/`, `mail/`, `fetch/`, `files/`, `ratelimit/`, `lists/`, `admin/`, `flash/`, `accounts/`, `deploy/`, `assets/`, `api/`, `testkit/` | Libraries ([docs/libraries.md](docs/libraries.md), [docs/deployment.md](docs/deployment.md), [docs/assets.md](docs/assets.md), [docs/api-layer.md](docs/api-layer.md)) |
| `tools/cli/`, `tools/agent/`, `tools/contracts/`, `tools/evidence/` | Single `cascabel` CLI (`new`, `build`, `dev`, `test`, `migrate`, `check`), agent kit, contract locks/mutator, transitive proof evidence checker |
| `examples/` | `hello`, `stopwatch`, `stopwatch_wasm`, `board`, `todo` |
| `docs/` | Deeper documentation and background reports |

## Building

To build the current sources on x86-64 Linux, [install Rattle](docs/building.md#install-rattle)
and put `bazel` and `node` on `PATH`. [`MODULE.bazel`](MODULE.bazel) pins
Rattle Foundation's [`v0.1.0-preview.4`](https://github.com/rattle-foundation/rattle/releases/tag/v0.1.0-preview.4)
(`9e578227`). The [Cascabel v0.2.2 quickstart](docs/quickstart.md) uses an older compiler.

```sh
export RATTLE_CHECKOUT=/abs/path/to/rattle/rattle   # contains build/rattle and library/
export CASCABEL_SCRATCH="$HOME/.cache/cascabel"     # disk-backed, outside the checkout
printf 'common --override_module=rattle=%s\n' "$RATTLE_CHECKOUT" > .bazelrc.user  # new checkout
db/sqlite/scripts/fetch-sqlite.sh
./build.sh                                          # default unproved build
./check-with-rattle.sh                              # all self-checks
./verify.sh                                         # verified build of every crate
```

Bazel also needs a `.bazelrc.user` with one line,
`common --override_module=rattle=<your RATTLE_CHECKOUT>`. Fetch SQLite
(`db/sqlite/scripts/fetch-sqlite.sh`) before the SQLite targets or production
evidence. Details in [docs/building.md](docs/building.md).

## Documentation

- [Doctrine](docs/philosophy.md)
- [Building and verifying](docs/building.md)
- [Writing contracts](docs/contracts.md)
- [API overview and a short example](docs/api.md)
- [Guarantees, one by one](docs/guarantees.md)
- [Access control and configuration](docs/access-control.md)
- [Libraries: what each proves, tests and trusts](docs/libraries.md)
- [Client, server calls, push, forms and JSON](docs/features.md)
- [Client on WebAssembly](docs/wasm.md)
- Full designs: [client](client/DESIGN.md), [server calls and push](DESIGN-SERVER-CALLS.md), [persistence](db/DESIGN.md)
- [SQLite: what is verified, and what is trusted](docs/sqlite-verification.md)
- [Release evidence tools](tools/evidence/README.md) and [the ordered architecture work](docs/architecture-roadmap.md)
- [A reference application: RealWorld on Cascabel, with parity and benchmark results](docs/realworld-reference.md)
- [Models](MODELS.md)
- [Influences and differences](docs/influences.md)
- [What we learned about Rattle](RATTLE-FINDINGS.md)
- Background reports: [Rattle](docs/reports/rattle-report.md), ["Rewrite All the Code, All the Time" and Rattle's contracts](docs/reports/rewrite-all-the-code-and-rattle-contracts.md)

## Licence

Licensed under either of the [Apache License, Version 2.0](LICENSE-APACHE) or the
[MIT licence](LICENSE-MIT), at your option.

Unless you state otherwise, any contribution you intentionally submit for
inclusion in this work, as defined in the Apache-2.0 licence, is dual
licensed as above, without any additional terms or conditions.

## Contributing

**AI contributions are welcome.** A small reproduction, a stronger contract
or a clearer example is a good first contribution. See [Contributing](CONTRIBUTING.md)
for what to send directly, when to propose a design and how to show what you verified.
