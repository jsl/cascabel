# cascabel_fetch: proof status

Four crates:

| Crate | Source | Dialect | Status |
|---|---|---|---|
| `cascabel_fetch` | `src/lib.rt` (2,170 lines) | plain Rattle, contracts | proved, checked by `bazel build` |
| `cascabel_webhook` | `webhook/src/lib.rt` (584 lines) | plain Rattle, contracts | proved, checked by `bazel build` |
| `cascabel_fetch_shell` | `shell/src/lib.rs`, `log.rs`, `observe.rs` | Rust dialect, no contracts | safety passes its `.dev` trial (re-run 2026-12-19 with the log); gate build open (below) |
| `cascabel_fetch_queue` | `queue/src/lib.rs` | Rust dialect, no contracts | safety passes its `.dev` trial (2026-12-19); gate build not run (same `json` block); behaviour tested (`fetch_queue_check`) |

Specs: `specs/Lib.antt` (108 lines), `webhook/specs/Lib.antt` (14). Answers: `proofs/` (3
files, 183 lines), `webhook/proofs/` (2 files, 42), `shell/proofs/Lib.antt` (default tactic
only). No axioms, no postulates, no holes, nothing marked unproved.

## What the checker accepted

Run from the lane module `$CASCABEL_SCRATCH/lanes/lib-fetch/module` (the shared
`MODULE.bazel`, `.bazelrc`, `.bazelversion`; `user.bazelrc` caps it at 6 CPUs and 6 GiB;
links to `core/`, `authz/`, `json/` and `fetch/`), following `docs/building.md`:

```
bazel run //fetch:cascabel_fetch.dev -- --threads 6
  cascabel_fetch passes its trial, given --threads 6.
bazel run //fetch/webhook:cascabel_webhook.dev -- --threads 6
  cascabel_webhook passes its trial, given --threads 6.
bazel build //fetch:cascabel_fetch //fetch/webhook:cascabel_webhook
  INFO: Build completed successfully, 57 total actions             (exit 0, first full run)
  INFO: Build completed successfully, 9 total actions              (exit 0, after the last source change)
bazel run //fetch/shell:cascabel_fetch_shell.dev -- --threads 6
  cascabel_fetch_shell passes its trial, given --threads 6.
```

Logs: `$CASCABEL_SCRATCH/lanes/lib-fetch/{dev4,wdev2,build2,build5,sdev1}.log`.
A log for `PROOF_LOG` (or `SHELL_LOG`) of `check-with-rattle.sh` comes from `tools/evidence/proved-build.sh`, which also
records the sources and log digest that were built (see the header of `check-with-rattle.sh`).

Re-run on 2026-12-19 in the worktree `lane/seam-mail-fetch-jobs` after adding
`OutboundDecl::find`: `bazel run //fetch:cascabel_fetch.dev` passed its trial, and
`tools/agent/check fetch --planted --write-status` gave `cascabel_fetch` **proved, 121 of
121** contracted items (verified build exit 0); `tools/agent/check fetch/webhook --planted`
gave `cascabel_webhook` **proved, 37 of 37**. Both commands ran again on 2026-12-31, on commit
`033ba6b`, with the same counts: 121 of 121 items and 7 of 7 planted bugs, 37 of 37 and 3 of 3.
`status.json` is the output of the first of these two runs.

### cascabel_fetch

| Function or type | Proved |
|---|---|
| `within`, `v4`, `v6` | `≡` the spec: `base ≤ x < base + size`, and the address arithmetic. |
| `reserved_v4` | `≡ specs.reserved_v4`: 18 blocks (0/8, 10/8, 100.64/10, 127/8, 169.254/16, 172.16/12, 192.0.0/24, 192.0.2/24, 192.31.196/24, 192.52.193/24, 192.88.99/24, 192.168/16, 192.175.48/24, 198.18/15, 198.51.100/24, 203.0.113/24, 224/4, 240/4). |
| `public_v6` | `≡ specs.public_v6`: `::ffff:0:0/96` is judged as the IPv4 inside it; otherwise only 2000::/3, minus 2001::/23, 2001:db8::/32, 2002::/16 and 3fff::/20. So `::1`, `::`, fe80::/10, fc00::/7, ff00::/8, 64:ff9b::/96 and `::a.b.c.d` are all refused. |
| `address_allowed` | `≡ specs.address_allowed`: internal endpoints allow all; otherwise the table. |
| `CheckedAddr` (ghost) | Every value has `address_allowed internal is_v6 bits ≡ true`. Only `OutboundDecl::check_address` makes one; the shell connects to exactly its bits. |
| `Host` (ghost), `is_dns_name`, `parse_dotted_quad` | Every host is `all_host` bytes (lowercase letters, digits, `-`, `.`) and at most 253 bytes. |
| `Endpoint` (ghosts) | The path prefix is `all_prefix`; `0 < max_response ≤ 64 MiB`. |
| `HeaderField` (ghost) | Name is all token bytes; value is `header_value_ok` (no CR, LF, NUL or other controls). |
| `RequestBuilder`, `Request` (ghosts), `push_encoded`, `hex_upper`, `is_safe_path` | The target is non-empty and every byte is unreserved or one of `% / ? = &`: no space, CR, LF or `#` can reach the request line. |
| `ResponseHead` (ghost) | `200 ≤ status ≤ 599`. |
| `BodyReader` (ghost), `feed`, `chunk_step` | `total ≤ max` always; `feed` writes at most as many bytes as it is given; a failed reader stays failed; no arithmetic overflows (chunk sizes ≥ 2^60 are refused at run time). |
| `backoff_ms` | `100 ≤ result ≤ 5000`. |
| `OutboundDecl::find` | `Some id →` `id.index < length endpoints`: a stored call's endpoint name resolves only to a declared endpoint. |
| All 112 `#[total]` functions | Terminate, no index out of bounds, no overflow. |

### cascabel_webhook

| Function or type | Proved |
|---|---|
| `verify` | `Ok v →` `v.timestamp` is within `tolerance` of `now` both ways, `v.received_at ≡ now`, and `hex v.tag ≡` the signature header (constant-time `ct_eq ↔` equality comes from `cascabel_authz`). |
| `Verified` (ghosts) | `fresh` (the window above), `signed` (`hex tag ≡ signature`), `tagged` (32-byte tag). Fields are private; only `verify` constructs one. |
| `canonical` | `≡ specs.canonical`: `[id "."] timestamp "." body`. |
| `WebhookDecl` (ghost) | `0 < tolerance ≤ 900` seconds. |
| `ReplayGuard::admit` (ghost) | `length seen ≤ capacity` after every call: the guard cannot grow without bound. |
| `retry_delay` | `Some d` for attempts 1 to 7 with `10 ≤ d ≤ 43200`; `None` from 8 on. |
| `delivery_key` | 32 bytes. |

### cascabel_fetch_shell

The Rust dialect carries no contracts; the checker still raises safety goals (bounds,
overflow, callee `requires`). With `shell/proofs/Lib.antt` (the default tactic) every goal
is answered in the `.dev` trial. The gate, `bazel build //fetch/shell:cascabel_fetch_shell`,
does not finish because its dependency `//json:cascabel_json` fails its own theorem check
(`decode`: goal `returns-clause-accepted`; `decode_with`: goal
`returns-then-pos-len-clause-rejected`; log `$CASCABEL_SCRATCH/lanes/lib-fetch/build4.log`).
That is in the `json` crate, which this lane does not edit.

## Planted bugs: the build must refuse each

Now in `planted.json` (`cascabel_fetch`, 7) and `webhook/planted.json` (`cascabel_webhook`,
3), run by `tools/agent/check fetch --planted` and `tools/agent/check fetch/webhook --planted`
on 2026-12-19: **7 of 7** and **3 of 3** refused. The seventh fetch mutant is new:

```
REFUSED  find returns an index past the declared endpoints   impl-OutboundDecl-find: goal returns-then-bytes_equal-clause-declared, line 837
```

The earlier run of `scripts/mutate.py`:

`scripts/mutate.py` copies `fetch/` into a second lane module
(`$CASCABEL_SCRATCH/lanes/lib-fetch/broken`), applies one change, runs `bazel build` on
the changed crate, and restores. Run on 2026-12-18 (log `mutants.log`):

```
REFUSED  reserved_v4 forgets 169.254.0.0/16 (cloud metadata)          goal returns, line 253
REFUSED  public_v6 judges ::ffff:a.b.c.d as IPv6                       goal returns, line 278
REFUSED  address_allowed lets every IPv6 address through               goal returns-then-is_v6, line 291
REFUSED  push_encoded passes '#' through into the request target       goal loop-b-preserved, line 1026
REFUSED  close-delimited body drops its size limit                     goals overflow_add-total, invariant_of-self (BodyReader)
REFUSED  header values may contain CR LF                               goal invariant_of (HeaderField), line 1117
REFUSED  verify compares lengths instead of the signature              goals invariant_of-result (Verified), returns-clause-signed
REFUSED  verify accepts timestamps up to twice the tolerance (future)  goals invariant_of-result, returns-clause-fresh
REFUSED  verify records the signer's time as the receive time          goal returns-clause-fresh
mutants: 9 refused of 9
```

## Tested, not proved

`tests/self_check.rs`, run as `fetch_check` by `fetch/check-with-rattle.sh`: **350 checks**,
of which 32 run against a live sink server on 127.0.0.1 (a port in 4900–5299).

- **Behaviour of the HTTP/1.1 core.** The proofs are safety (bytes allowed, limits, no
  overflow), not functional correctness. Tested: a golden serialized request; 3,000 random
  requests whose heads have exactly the expected lines; 33 response heads (obs-fold, bare LF,
  duplicate or conflicting Content-Length/Transfer-Encoding, `Transfer-Encoding: gzip, chunked`,
  chunked in HTTP/1.0, signed or hex lengths, 101 headers, 17 KB heads); 15 bad chunked
  bodies; 3,000 random chunked bodies round-tripped while fed in random pieces; 3,000 random
  inputs never exceed `max`.
- **Address table spellings.** That the spec table is the right table is checked against an
  independently written reference (30 + 20 vectors, 400,000 random addresses). That hosts
  such as `2130706433`, `0x7f000001`, `0177.0.0.1`, `127.1`, `LOCALHOST` and `example.com.` are
  refused is tested (25 spellings); the proof only gives the charset.
- **Redirects.** 25 cases: metadata URL, undeclared host, `//host`, https→http, other port,
  outside prefix, `/v1x`, `..`, `%2e%2e`, CRLF, userinfo, decimal IP; 303 turns POST into GET.
- **HMAC.** That the tag is HMAC-SHA-256 of the canonical string: known answers from Python's
  `hmac` (with and without id), every one-byte change of body, signature and timestamp refused.
- **Replay.** That a tag seen inside the window is refused (`Replayed`), a full guard fails
  closed (`ReplayCacheFull`), and expired entries are dropped.
- **Live.** GET + JSON, chunked with extensions and trailers, oversized (by length, by close,
  by chunk size), slow body and slow head (1 s deadline), no answer (timeout, retried twice),
  conflicting framing, obs-fold, garbage, truncated, trailing bytes, redirect to the metadata
  address, redirect loop, 503/503/200 retried, POST without idempotency key not retried, the
  exact bytes on the wire; SSRF: a public endpoint whose name resolves to 127.0.0.1, a name
  answering one public and one private address, a loopback literal, https over plain TCP, a
  connector that lies about TLS; the sink received nothing from any of them. Outbound
  webhook: 503 then queued (+10 s) with the same idempotency key, then verified by an
  `Inbound` on the sink; a 400 gives up.
- **Must not compile.** 7 demos in `broken/`, each refused with exactly one expected error
  (each carries its `// expect:` header, so `tools/agent/check` runs them): the five above,
  `stored_header.rs` (a `Call` has no header, so no secret is stored) and `log_url.rs` (a
  `FetchEvent` cannot hold run-time text).
- **The log** (`fetch_check`, 3 more checks; 353 in all, 35 live): one `Answered` per
  attempt with endpoint index, method, attempt and status (503, 503, 200); failures by code;
  redirects by endpoint index; `Inbound` logs verified and refused by webhook index and code.
  That no URL, query or host can be logged is by type (every field a number or a
  `&'static str`), tested on the `ToLog` output.
- **The queue** (`fetch_queue_check`, 29 checks, MemBackend, live sink on a
  `CASCABEL_TEST_PORTS` port): `Call`/`HookPost` round trip and refuse trailing or missing
  bytes; commit posts, rollback posts nothing; nothing is sent inside the transaction; the
  worker sends the declared path and query with the outbox key as `Idempotency-Key` and the
  authorization added at send time (the token is not in the stored row); 503 retries after
  the backoff with the same key; 400 and an undeclared endpoint fail at once (nothing sent);
  a webhook 503 waits `retry_delay(1)` = 10 s, then is delivered, signed, and accepted by the
  receiver's `Inbound::verify`; `ToLog` entries have no path, query, key, token or host.
  Not tested here: the queue on real SQLite (the outbox itself is, in `jobs`).

## Trusted

- The Rattle compiler and checker, and AnTT.
- `cascabel_authz`: SHA-256/HMAC compute the standard functions (tested there), `ct_eq` has no
  data-dependent branch in its source (timing on a real CPU is not proved).
- The OS: sockets, `getrandom`, the system resolver, the clock (`unix_now`).
- TLS is not in this lane: `https` is refused until a `Connector` with `provides_tls() == true`
  is given. A TLS connector must check the certificate for the `server_name` it is passed.
