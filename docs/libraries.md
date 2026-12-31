# Libraries

[Cascabel Unicode](../unicode/) provides normalization, caseless comparison, decimal digits and grapheme and word boundaries. Unicode 15.0.0 is the default and 18.0.0 is opt-in.

The table covers the original library set. Other optional packages include
[PDF](../pdf/), [XLSX](../xlsx/), [rich text](richtext.md), [API](api-layer.md),
[assets](assets.md), [CSS linkage](css.md), [second-factor sign-in](mfa.md), [OAuth](../oauth/) and [PostgreSQL](../db/postgres/).
For HTTP request parsing alone, see the [standalone parser example](http-migration.md#parse-a-request-head-without-starting-a-server).
Check each package's usage notes before adding a dependency.

The proof column records individual Bazel results. Most checks and must-not-compile demos
were counted on 2026-12-29 by `tools/agent/check DIR --fast`, an unproved build. The `civil`, `jobs`,
`accounts` and `testkit` rows also use counts from each folder's `check-with-rattle.sh` that day.
The [accounts rerun](../accounts/PROOF-STATUS.md#self-check-counts-2026-12-31) on 2026-12-31
corrected a double count in the model checks and covered the in-memory flows, web routes
and demos. The separate SQLite count is from 2026-12-29.
The planted bugs are those of the last recorded run, in the folder's `status.json` or
`PROOF-STATUS.md`. Reruns include `observe` (2026-12-29) and `money`, `civil`, `fetch`, `files`,
`lists`, `mail` and `accounts` (2026-12-31).
`python3 tools/libraries/table.py VERIFY_OUTPUT.md` prints the proof column from captured
`./verify.sh` output. It reads test counts from each library's `status.json`. Some counts
differ because this table also uses results recorded elsewhere. The script omits the
rows for `deploy`, `assets`, `api` and `tools/cli`. Do not paste its whole output here.
For a crate written in the Rust dialect (`.rs`), which includes the shells, "proved" means memory safety
and that each call meets its callee's `requires`. It does not cover behaviour, termination or panics.
See [project status](status.md) for the complete target count and
[guarantees](guarantees.md) for exceptions and trust assumptions.

| Library | Purpose | An app declares | Proved (`verify.sh`) | Tested | Trusted | Use |
|---|---|---|---|---|---|---|
| [`crypto/`](../crypto/) | Hashes, MACs, KDFs, AEAD (XChaCha20-Poly1305), constant-time compare, typed keys | a `KeyDecl` per key and its setting | `cascabel_crypto` proved; `cascabel_crypto_shell` proved | 2,524 checks (530 of them for `crypto/fernet`, which is not proved); 7 must-not-compile refused; 22 planted bugs refused | SHA-2, HMAC, HKDF, PBKDF2, Poly1305 (test vectors); getrandom | [USAGE](../crypto/USAGE.md) |
| [`observe/`](../observe/) | Structured logs with declared redaction, bounded metrics, health | events (fields and their redaction), metrics and their label enums, health checks | `cascabel_observe` proved; `cascabel_observe_shell` proved | 266,372 checks; 5 must-not-compile refused; 13 planted bugs refused | the shell (sinks, clock, registry) | [USAGE](../observe/USAGE.md) |
| [`civil/`](../civil/) | Dates, times, instants, zones, ISO 8601 / RFC 3339 | a `CivilDecl`: default zone, allowed zones, the policy for skipped and repeated local times | `cascabel_civil` proved; `cascabel_civil_tz` proved; `cascabel_civil_shell` proved | 451,424 checks (150, and 451,274 reference lines); 4 must-not-compile refused; 14 planted bugs refused | the generated zone table; the system clock | [USAGE](../civil/USAGE.md) |
| [`money/`](../money/) | Decimals, currencies as types, named rounding, tax lines, allocation | a `MoneyDecl`: money fields, tax rules, conversions | `cascabel_money` proved; `cascabel_money_decl` proved | 1,327,283 checks; 9 must-not-compile refused; 26 planted bugs refused | the hand-copied ISO 4217 table | [USAGE](../money/USAGE.md) |
| [`jobs/`](../jobs/) | Durable background jobs, retries, leases, cron and interval schedules | a `JobDecl` per kind (attempts, backoff, timeout, uniqueness), handlers, schedule entries | `cascabel_jobs` proved; `cascabel_jobs_worker` proved | 1,079,063 checks, and 186 for the worker in memory; 11 must-not-compile refused; 25 planted bugs refused | db_runtime, SQLite, the system clock | [USAGE](../jobs/USAGE.md) |
| [`mail/`](../mail/) | Email messages (no header injection) and SMTP that requires TLS for credentials | a `MailDecl` per message (typed arguments, subject, body); the mailer | `cascabel_mail` proved; `cascabel_mailer` proved | 68,402 checks; 11 must-not-compile refused; 13 planted bugs refused | the transport's `is_encrypted()`; the relay | [USAGE](../mail/USAGE.md) |
| [`fetch/`](../fetch/) | Outbound HTTP to declared endpoints only (SSRF refused); signed webhooks in and out | an `OutboundDecl` of endpoints; a `WebhookDecl` per inbound hook | `cascabel_fetch` proved; `cascabel_webhook` proved; `cascabel_fetch_shell` proved | 382 checks; 7 must-not-compile refused; 10 planted bugs refused | authz's SHA-256/HMAC; resolver, sockets | [USAGE](../fetch/USAGE.md) |
| [`files/`](../files/) | Multipart uploads, content sniffing, content-addressed storage, safe downloads | an `UploadDecl` per field (kinds, size) | `cascabel_files` proved; `cascabel_files_store` proved | 86,331 checks; 6 must-not-compile refused; 10 planted bugs refused | rename/fsync atomicity; authz's SHA-256 | [USAGE](../files/USAGE.md) |
| [`ratelimit/`](../ratelimit/) | Sliding window, token bucket and sign-in lockout limits | a `LimitsDecl`: limits, lockouts, sign-in gates | `cascabel_ratelimit` proved; `cascabel_ratelimit_shell` proved | 972 checks; 7 must-not-compile refused; 11 planted bugs refused | the shell's mutex and clock; authz's HMAC | [USAGE](../ratelimit/USAGE.md) |
| [`lists/`](../lists/) | Filtered, sorted, keyset-paged lists and CSV export, tenant first | a `list(name, ENTITY)` per list: filters, sorts, search, hidden fields, page size | `cascabel_lists` proved; `cascabel_lists_web` proved | 127,147 checks; 9 must-not-compile refused; 26 planted bugs refused | db_query's SQL rendering; the web shell | [USAGE](../lists/USAGE.md) |
| [`admin/`](../admin/) | A back office derived from the schema and the policy | an `AdminDecl`: per entity the field kinds and the operations | `cascabel_admin` proved; `cascabel_admin_web` proved | 290 checks; 6 must-not-compile refused; 20 planted bugs refused | the shell; db_runtime transactions | [USAGE](../admin/USAGE.md) |
| [`flash/`](../flash/) | Signed one-shot flash cookies after redirects and typed error pages (403–503) | a `Catalogue` of named messages, a `FlashKey`, and `ErrorPages` | `cascabel_flash` proved | 1,179 checks; 9 must-not-compile refused; 23 planted bugs refused | crypto's HMAC-SHA-256 and hex unforgeability | [USAGE](../flash/USAGE.md) |
| [`accounts/`](../accounts/) | Account sign-up, verification, password reset, resend, and session epoch revocation | an `AccountsDecl` (policies, token lifetimes, throttles, mail queue) | `cascabel_accounts` proved; `cascabel_accounts_shell` proved | 188 in-memory checks + 81 SQLite checks; 9 must-not-compile refused; 19 planted bugs refused | the shell (SQLite store, throttles, sealed mail outbox, authz PBKDF2) | [USAGE](../accounts/USAGE.md) |
| [`deploy/`](../deploy/) | Trusted proxy header extraction, monotone graceful-drain lifecycle, `/livez`/`/readyz`, SQLite online backup retention | `TrustedProxies`, `Lifecycle`, `BackupPolicy` | `cascabel_deploy` proved; `cascabel_deploy_shell` proved | 229 checks; 5 must-not-compile refused; 15 planted bugs refused | the shell (atomic backup/rename, `sqlite3`) | [USAGE](../deploy/USAGE.md) |
| [`assets/`](../assets/) | SHA-256 fingerprinted static assets, ETag/304, gzip content negotiation, RFC 9110 byte ranges (206/416) | `AssetManifest` / `AssetBundle::from_dir` | `cascabel_assets` proved; `cascabel_assets_shell` proved | 156 checks; 5 must-not-compile refused; 15 planted bugs refused | the shell (filesystem scan & `.gz` sidecars) | [USAGE](../assets/USAGE.md) |
| [`api/`](../api/) | Public JSON API: fail-closed CORS, scoped Bearer API tokens, derived OpenAPI 3.1 JSON | `CorsPolicy`, `ApiDecl`, `TokenStore` | `cascabel_api` proved; `cascabel_api_shell` proved | 121 checks; 5 must-not-compile refused; 17 planted bugs refused | crypto SHA-256; the shell token store | [USAGE](../api/USAGE.md) |
| [`testkit/`](../testkit/) | In-process test client, factories, the policy matrix, seeded properties | nothing; tests use it | `cascabel_testkit` proved; `cascabel_testkit_shell` not proved (proved = False) | 74 checks, and 98 on the board example; 4 must-not-compile refused; 10 planted bugs refused | that `Router::handle` matches the socket path | [USAGE](../testkit/USAGE.md) |
| [`tools/agent/`](../tools/agent/) | One-command check reports, status, scaffolds for agents | `crates.txt`, `// expect:` lines in `broken/`, `planted.json` | (Python tools; nothing to prove) | 61 unit tests (1 skipped) | text-level parsing of tool output | [README](../tools/agent/README.md) |
| [`tools/cli/`](../tools/cli/) | Single `cascabel` CLI over `tools/agent` (`new`, `build`, `dev`, `test`, `verify`, `check`, `migrate`, `status`, `doctor`) | `crates.txt` (with `#! run`, `#! port`, `#! dev-env`, `#! migrate` extensions) | (Python tools; nothing to prove) | 46 tests (1 skipped) | process/socket checks and tool output parsing | [README](../tools/cli/README.md) |

## Standalone libraries

These crates do no IO and work without the framework. `pdf` uses `civil`, and `xlsx` uses `civil` and
`money`; the others need only the standard library. They are plain Rattle, so "proved" covers the
contracts in the source. Each status file says what is proved and what is only tested.

| Library | Purpose | Recorded result | Contracts |
|---|---|---|---|
| [`core/`](../core/) | HTML escaping, links, percent-encoding, HTTP/1 request heads, route paths | `cascabel_core` proved ([status](../core/PROOF-STATUS.md)) | locked |
| [`json/`](../json/) | JSON decoder with limits, and encoder | `cascabel_json` proved ([status](../json/PROOF-STATUS.md)) | locked |
| [`ws/`](../ws/) | WebSocket frames, handshake key and message assembly | `cascabel_ws` proved ([status](../ws/PROOF-STATUS.md)) | locked |
| [`csv/`](../csv/) | CSV writer | `cascabel_csv` proved ([status](../csv/PROOF-STATUS.md)) | locked |
| [`pdf/`](../pdf/) | PDF writer for invoices and similar documents | `cascabel_pdf` proved; whole-file layout is tested only ([status](../pdf/PROOF-STATUS.md)) | locked |
| [`xlsx/`](../xlsx/) | Spreadsheet writer | `cascabel_xlsx` proved; the ZIP container and workbook are tested only ([status](../xlsx/PROOF-STATUS.md)) | locked |
| [`uuid/`](../uuid/) | UUID values: read, write, compare | `shed_uuid` proved; that `parse` and `format` agree is tested only ([status](../uuid/PROOF-STATUS.md)) | not reviewed yet |
| [`media_type/`](../media_type/) | `Content-Type` and `Accept` headers, content negotiation | `shed_media_type` proved; the parsers' full grammar is tested only ([status](../media_type/PROOF-STATUS.md)) | not reviewed yet |

## The libraries, one paragraph each

**crypto.** Hashing (SHA-256/512), HMAC, HKDF, PBKDF2, Poly1305 and ChaCha20/XChaCha20-Poly1305, hex and base64 with one accepted spelling per value, constant-time comparison, and purpose-typed keys (`KeyDecl<K>`) loaded from settings. No public function takes a nonce: `XKey::seal` consumes a linear `Nonce` only getrandom makes, and `SealingKey`'s counter is proved never to wrap. ChaCha20, HChaCha20 and the key-stream xor are proved equal to an RFC 8439 transcription; SHA-2, HMAC, HKDF, PBKDF2, Poly1305 and `open(seal(m)) = m` rest on published vectors and differential tests. `authz` still has its own SHA-256/HMAC/PBKDF2 (see the open seams).

**observe.** Declared events whose fields carry their redaction (`personal`, `secret`); every log line is proved printable ASCII with no newline, and a secret reaches a line only as `[redacted]` or a fingerprint. Metrics are generic over a closed label enum (at most 64 series), histograms keep exact counts, health answers 503 exactly when a critical check is down. Both `cascabel_observe` and `cascabel_observe_shell` pass `./verify.sh` (`proved`, no axioms). `jobs` now logs through it (`ToLog`).

**civil.** `Date` (valid by construction, years 1 to 9999), `Time`, `DateTime`, `Instant`, `Duration`, `Offset`, ISO 8601 and RFC 3339, and 14 IANA zones generated from the host's tzdata with a stated policy for skipped and repeated local times. Day arithmetic, month clamping, ISO weeks, formatters, parser completeness, zone lookup and the policy clauses are proved; parser soundness and the POSIX rule after the table are tested against Python over 451,274 reference lines.

**money.** `Decimal` (18 digits, scale up to 18), `Money<C>` with currencies as types (`USD + EUR` does not compile), rounding that must be named, tax lines with gross = net + tax exactly, allocation that conserves the total, and conversion through a typed `Rate<From, To>`. Every arithmetic and text function is proved against its definition; a 483,581-case sweep against Python's `decimal` found no mismatch.

**jobs.** Durable jobs stored in the app's own database and enqueued only inside a write transaction, with retries, backoff, leases, uniqueness, and cron or interval schedules. The state machine, backoff, schedules and the at-most-once tick cursor are proved; a `Claim` is linear and must be settled. The worker is tested on memory and real SQLite, including a process killed while holding a claim, and both `cascabel_jobs` and `cascabel_jobs_worker` pass `./verify.sh` (`proved`, no axioms).

**mail.** Message building where header injection cannot be written (`Text`, `Address` and `Folded` carry byte-class invariants), RFC 2047 words, MIME multipart, base64 and dot-stuffing proved against their specs, and a sans-IO SMTP session in which credentials can become bytes only on an encrypted transport. The TLS transport is `TlsMailTransport` in the separate crate [`tls/client`](tls.md). Without it, only the named local relay (`Mailer::local_relay_plaintext`, 127.0.0.1, no credentials) can send.

**fetch.** Outbound HTTP only to declared endpoints, with safe defaults (GET, 10 s, 1 MiB, no redirects); every resolved address is checked against a proved table of private and reserved ranges, and the client connects to exactly the checked address. Inbound webhooks: `verify` is the only way to a `Verified` body (size, time window both ways, HMAC in constant time, replay guard). Without a TLS connector, such as `TlsConnector` in [`tls/client`](tls.md), `https` endpoints are refused.

**files.** A multipart parser proved never to find a delimiter inside a part, magic-byte sniffing over a closed set of kinds, display names sanitised to a proved safe alphabet, content-addressed paths proved to stay under the root, and download headers that never serve a non-image inline. The disk store writes with create, fsync, rename and directory fsync and re-hashes on read.

**ratelimit.** Sliding window, token bucket (GCRA) and sign-in lockout with exponential backoff, over a fixed-capacity table. Proved: a window never admits more than `n`, the bucket bound, honest `Retry-After`, and that eviction changes no decision. A sign-in attempt is linear and only `sign_in_succeeded` yields `SignedIn`. It is not yet wired into the secure router (follow-ups).

**lists.** A declared list per entity: filters, sorts, search, hidden fields and page size, a typed query codec that refuses unknown or repeated parameters, keyset paging with sealed cursors (offset paging as the alternative), and CSV export with formula neutralisation. Proved: the tenant comparison is always the first conjunct of the filter, CSV and LIKE escaping, and that consecutive keyset pages neither overlap nor skip a row.

**admin.** A back office from an `AdminDecl`: per entity the field kinds (plain, personal, derived, secret, tenant) and the operations. The planning core proves that no secret, derived or tenant field is ever editable, and no secret or tenant field is shown, and that every route carries a declared rule. Each change and its audit row are one transaction; another account's row and a missing one give the same 404.

**testkit.** `TestClient` drives `Router::handle` in process with sessions from the app's own sign-in route; an HTML tree with typed selectors; factories that produce valid, boundary and invalid rows proved against db_schema's own spec; a policy matrix that runs every guarded registration for every principal and compares with `authz::decide`; seeded properties with shrinking.

**flash.** Signed one-shot flash cookies (`__Host-flash=`, `Secure; HttpOnly; SameSite=Lax`, session-bound HMAC-SHA-256) with linear `Taken` discharge so a read flash cannot be forgotten or cleared twice, a validated `Catalogue` of fixed message keys (no request data or HTML injection), and typed `ErrorPages` for 403–503 whose 500 `InternalError` cannot leak details into the response body. `cascabel_flash` passes `./verify.sh` (`proved`, no axioms, no unproved modules). The secure router uses it for flashes and error pages ([USAGE](../flash/USAGE.md)).

**accounts.** Account sign-up, email verification, password reset, resend, and session epoch revocation. The pure state model (`cascabel_accounts`) proves token expiry/supersession, constant-time verifier matching, single-use redemption, and epoch-wide revocation of both sessions and prior tokens (`56` functions/types proved, `19` planted bugs refused). The shell (`cascabel_accounts_shell`) wires storage, per-IP/address throttles, sealed outbox mail through `mail/queue` and `jobs/worker`, and `authz` PBKDF2. The in-memory suite passed `188` checks and the separate SQLite suite passed `81`. All `9` must-not-compile demos were refused. Both crates pass `./verify.sh` (`proved`, no axioms, no unproved modules).

**tools/agent.** `tools/agent/check DIR` runs the unproved build, self-checks, must-not-compile demos, `verify.sh` and the contract tools and prints one JSON report whose exit status is the gate; `tools/agent/status` collects every `status.json`; `tools/agent/new crate|app` scaffolds the house layout. The guide for app authors is [AGENTS-APP.md](../AGENTS-APP.md).

## Seams between libraries

| Seam | State |
|---|---|
| jobs → observe | **Connected**: `cascabel_jobs_worker::ToLog(log)` sends every `JobEvent` to any observe `Log` (7 checks in `jobs_worker_check`). |
| files → server | **Connected**: `Router::secure(access).body_limit(uploads.limits().max_total())` (new `SecureBuilder::body_limit`). |
| fetch, files → SHA-256/HMAC | Both use `authz`'s proved-safe, vector-tested functions. Moving `authz` onto `crypto` (one implementation) means re-proving `authz`; see docs/crypto.md. Open. |
| admin → lists | **Connected**: `admin` delegates filtering, sorting, paging and CSV export to `lists` (`list_shape` proved; declaration check tested). |
| mail, fetch → observe | **Connected**: `mail` and `fetch` log through `observe` with numeric, flag, and `&'static str` fields only. |
| mail `Outbox`, fetch `Queue` → jobs | **Connected** (in-memory tested): `cascabel_mail_queue` (`mail/queue/`) and `cascabel_fetch_queue` (`fetch/queue/`) enqueue through `Jobs::post(&mut WriteTx, ..)`; SQLite and crash-and-resend tests remain open. |
| mail `Transport`, fetch `Connector` → TLS | **Connected** in a separate crate: `cascabel_tls_client` ([`tls/client/`](../tls/client/)) has `TlsMailTransport` and `TlsConnector`, over rustls. See [TLS](tls.md) for what is trusted. |
| ratelimit, observe, fetch, testkit, admin → server | Open: router-level limits and `SignedIn` evidence for `start_session`, a request log replacing the raw `eprintln!`, an inbound-webhook route, typed guard fields on `Registration`, and a read accessor on `PolicyDecl`. Each lane's USAGE.md or docs page spells out its part. |

## Checking them

```sh
OUT=/scratch/dir ./check-with-rattle.sh      # every library's own check, unproved (LIBRARIES="crypto money" picks some)
./verify.sh //money:cascabel_money           # a verdict for one crate
tools/agent/check money                      # one JSON report for one folder
tools/agent/status                           # every status.json in one table
```

Each folder's `check-with-rattle.sh` also takes the knobs for its verified build and its
planted bugs (`PROVE=1`, `VERIFY=1`, `MUTATE=1`, a lane module); see its header.
