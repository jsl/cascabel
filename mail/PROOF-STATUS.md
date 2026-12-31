# cascabel_mail: proof status

Date: 2026-12-18. Compiler: `$RATTLE_CHECKOUT` (the checkout the lane module points at),
Bazel 9.3.1. The committed `status.json` beside this file is written by `tools/agent/check mail
--planted --write-status`; `check-with-rattle.sh` writes one of another form.

## Run of 2026-12-31 (commit `033ba6b`)

`tools/agent/check mail --planted --write-status` wrote today's `status.json`: verified build of
`//mail:cascabel_mail` (**proved, 145 of 145** items, the same as on 2026-12-19), **13 of 13** planted
bugs and 11 of 11 must-not-compile demos refused, 68,402 checks, 0 failed: `mail_check` 68,198,
`mail_queue_check` 27, `mail_test_sink_check` 177. `mail_invite` and `mail_test_sink_example` print no
count and are judged by their exit status. The run of 2026-12-19 below counted 68,196 checks and 7
demos. It has none of the test sink (one check, one example, four demos), the in-memory SMTP server
of `mail_check` (19 checks) and the limit on the time to connect (10 checks, commit `f91a40b`).
This command makes no verified build of `cascabel_mailer` and `cascabel_mail_queue`.

## Re-run 2026-12-19 (worktree `lane/seam-mail-fetch-jobs`)

`tools/agent/check mail --planted --write-status`: build, self-checks (68,196 counted checks,
0 failed, in `mail_check`, `mail_queue_check`, `mail_invite`), 7 of 7 must-not-compile demos,
verified build of `//mail:cascabel_mail` (**proved, 145 of 145** contracted items, exit 0),
**13 of 13** planted bugs refused (from `planted.json`, the same 13 as below), contracts lint
clean. `status.json` was that run's output until 2026-12-31. The pure crate `mail/src/` did not change in this
lane. New since 2026-12-18, both Rust dialect, tested only; both passed their `.dev` safety
trial in that lane (`bazel run //mail/mailer:cascabel_mailer.dev`,
`//mail/queue:cascabel_mail_queue.dev`), and neither gate build was run (the `json` block
below). That trial covered the crates as they were then; both changed later in
`lane/mail-test-transport` (next section), which says what was rerun:

- **The logging seam** (`mailer/src/log.rs`, `observe.rs`): `Mailer::logging` records one
  `MailEvent` per attempt; `ToLog` writes `mail_sent`, `mail_already_sent`, `mail_failed`
  through `cascabel_observe`. That no address, subject, header or body reaches the log is a
  **type** fact: every field is a number, a flag or a `&'static str`; `broken/log_address.rs`
  (run-time text in `code`) is refused. Tested in `mail_check` (loopback sink) and
  `mail_queue_check`.
- **`cascabel_mail_queue`**: `Rendered` (envelope + rendered message) as a jobs `Parcel`,
  `mail_outbox`, `send`. Posted-iff-committed is the jobs library's type fact (`WriteTx`);
  never-resent-after-delivery is proved there (`Parcel::settle`, `dispatch`). Tested in
  `mail_queue_check` (27 checks, MemBackend, in-memory SMTP sink): commit and rollback;
  nothing sent inside the transaction; the server receives the message as posted; the same
  key again is deduplicated and never sent twice; 451 retried after the backoff and sent on
  attempt 2; 550 dead at once and not delivered; a CR in a stored recipient refused on
  decode (`bad_payload`, nothing sent); `ToLog` output with no address in any field. The
  crash-and-resend-with-the-same-key case is tested for the outbox in general in `jobs`
  (`outbox_suite`, MemBackend and SQLite), not with mail here; nor is the mail queue run on
  real SQLite.

## The in-memory test sink (2026-12-19, worktree `lane/mail-test-transport`, GAP-25)

New: `mailer/src/testing.rs` (`MemSink`, `MemTransport`, `Captured`, `Failure`, `Verb`,
`ReplyCode`), the route `Mailer::in_memory_test_sink`, `Mailer::connect` / `connect_test_sink`
/ `is_test_sink` / `admits` / `deliver`, `Connection`, `Transport::as_test_sink` (defaulted),
and `Catalog::test_sink`; `send_job` and `cascabel_mail_queue::attempt` now send through
`Mailer::deliver`. All Rust dialect, in the unproved
shell `cascabel_mailer`. **Nothing here is proved**: no verified build was run in this lane
(the mailer shell was never proved; the pure crate `mail/src/` did not change, so its proof
above stands untouched). The `.dev` safety trials were rerun on this lane's code (commit
271a664, a `git archive` of the worktree): `bazel run //mail/mailer:cascabel_mailer.dev --
--threads 8` and `//mail/queue:cascabel_mail_queue.dev` both print "passes its trial". A
trial is not a verdict: no gate build (`bazel build //mail/mailer:cascabel_mailer`) was run,
so nothing in the shell is claimed proved. What holds, labelled:

| Claim | Status |
|---|---|
| The sink is reached only through a mailer declared with `Mailer::in_memory_test_sink` (`MemSink::connect` is crate-private) | Type (`broken/sink_without_mailer.rs`) |
| An injected failure is a refusal, 400..=599; a success cannot be injected | Type (`ReplyCode` private field, `broken/forge_reply_code.rs`) + tested (`ReplyCode::new` bounds) |
| Only the sink makes a `Captured` (a test cannot fake a sent message) and a `MemTransport` | Type (`broken/forge_captured.rs`, `broken/forge_mem_transport.rs`) |
| The test-sink mailer holds no credentials | Type (it uses `Security::LocalRelayPlaintext`, which has no credentials field; `broken/relay_with_credentials.rs`) |
| The sink never claims encryption, so a TLS-requiring (`Mailer::smtp`) session over it fails closed with `mail.tls.unavailable` and sends no MAIL or AUTH | Tested (`mail_test_sink_check`); the session's own rule is the proved `requires` above |
| The test-sink mailer refuses `connect_tcp`; `smtp` and local-relay mailers refuse `connect_test_sink`; `Mailer::connect` opens the sink or the loopback relay and refuses an `smtp` route with `mail.tls.unavailable` (this crate has no TLS transport; an app's production `SendsMail::connect` opens the `tls/` one) | Tested |
| A test-sink mailer's plain-text session runs only over a connection to its own sink: `Mailer::deliver`, `send_job` and `cascabel_mail_queue::attempt` refuse any other transport (another sink's included) with `mail.tls.unavailable`, permanent, before writing a byte; a local-relay or smtp mailer is not restricted | Tested (`mail_test_sink_check`, a recording fake socket). Not covered: the low-level `deliver(transport, mailer.session(..), ..)`, which checks no pairing (nor does it for `local_relay_plaintext`, as on main), and a `Transport` that falsely returns `Some` from `as_test_sink` (trusted, like `is_encrypted`). The closure may already have opened its transport; nothing is written to it |
| `refuse_recipient` and `sent_to` compare addresses with ASCII case ignored | Tested |
| Captured: envelope sender and recipients (Bcc included), stored bytes equal to the rendered message, leading dots unstuffed, subject / text / HTML / attachments / mail name decoded | Tested |
| Every verb (greeting, EHLO, MAIL, RCPT, DATA, end of message) x 421/452/550/554 gives its stable code, its reply code, transient iff 4xx, and nothing captured; `Unreachable` is `mail.io.connect`, transient; scripts are consumed one per connection in order; refused recipients refuse on every attempt (a refused Cc stops the whole message) | Tested |
| `send_job`: a temporary failure, the retry sent, then `AlreadySent` with no connection opened | Tested |
| The jobs worker via `cascabel_mail_queue::send` with `Mailer::connect`: Temporary retried after the backoff and sent on attempt 2, never twice; Permanent dead at once and not delivered; Unreachable retried | Tested (MemBackend, not SQLite) |
| `describe` shows the opt-in (banner, relay and security rows, JSON `test_sink`) and never a password | Tested |
| The self-check detects each of 25 hand-planted mutants of the sink and its routes (including: the pairing check removed, bypassed in `send_job` or the queue, or blind to which sink; case-sensitive matching) | Tested (`scripts/mutate_test_sink.py`, 25 of 25 killed; a curated set, test-level, not `planted.json`, which is for the verified build) |
| Refused when the configuration says production | **Not done**: neither `mail` nor `config` has a notion of production. `Mailer::is_test_sink()` / `Catalog::test_sink` is what an app's deploy check would test |

Run: `OUT=... PROOF=0 mail/check-with-rattle.sh` (self-check `mail_test_sink_check`: 177
checks, 0 failed; `examples/test_sink.rs` built, run and quoted by USAGE.md; 11 of 11 broken
demos refused) and `tools/agent/check mail --fast` (passed). `status.json` was not rewritten
then; the run of 2026-12-31 (above) counts these checks and demos.

## Verdict

**Every contract written in `mail/src/*.rt` is proved, and so is every `#[total]`.**
`bazel build //mail:cascabel_mail` exits 0. That build checks the crate's contracts, its theorem
and its typing: every `requires`, `ensures`, loop invariant, ghost invariant, index, overflow and
cast obligation, and termination and panic-freedom of each `#[total]` function (all of them). No
module is marked `unproved`, `BUILD.bazel` lists no axiom, and `specs/` and `proofs/` hold no hole,
postulate or axiom.

```
$ cd $CASCABEL_SCRATCH/lanes/lib-mail/module     # MODULE.bazel, .bazelrc, .bazelversion (PROVING.md)
$ ls -l mail core json                              # symlinks into this worktree
$ bazel run //mail:cascabel_mail.dev -- --threads 8
cascabel_mail passes its trial, given --threads 8. Only a build checks the rest, and gives a verdict.
$ bazel build //mail:cascabel_mail
INFO: Build completed successfully, 57 total actions          # exit 0, about 4 s warm
```

The crate depends on `//core:cascabel_core` (for `Html`), which is itself proved with no axioms.

## Contracts, one by one (each proved and checked by the build above)

| Where | Contract |
|---|---|
| `text::Text` (ghosts) | `clean`: `no_ctl bytes` (no byte 0..31 or 127, so no CR, LF, tab or NUL); `utf8`: `utf8_ok bytes`; `short`: at most 512 bytes. Only `Text::new` builds one. |
| `text::Domain`, `text::Address` (ghosts) | `all_addr` of the bytes: printable ASCII without space and `"(),:;<>[\]`. |
| `text::ExtName` (ghost) | `all_name`: printable ASCII without `:` (a field name). |
| `text::Folded` (ghost `folded`) | `fold_run 0 bytes ≡ 0`: the value's only line breaks are folds (CR LF then space or tab). Every way to add bytes (`push_clean` requires `no_ctl`, `push_byte` requires `¬ctl`, `fold`, `push_text`, `push_domain`, `push_angle_address`, `push_decimal`, `push_hex`, the date) keeps it. |
| `message::push_field` | `requires all_name name`: each field is `name: value CRLF` with a `Folded` value. |
| `all_clean`, `all_addr_safe`, `all_name_bytes`, `addr_byte`, `utf8_step`, `is_utf8` | each `≡` its spec |
| `Text::new` | `Some t → t.bytes ≡ bytes` |
| `Address::to_bytes`, `Domain::as_bytes`, `Address::local`, `ExtName::as_bytes`, `Folded::as_bytes` | the invariant, exported |
| `wire::base64_char`, `base64_encode` | `≡ specs.base64` (RFC 4648, functional); length `4⌈n/3⌉` |
| `wire::base64_value` | `≡ specs.b64_value` |
| `wire::wrap76` | `≡ specs.wrap 0` (CR LF after every 76 bytes and at the end); `lines`: on input with no CR or LF, every line of the result has at most 76 bytes |
| `wire::base64_lines` | `≡ wrap 0 (base64 input)`; every line at most 76 bytes |
| `wire::dot_stuff` | `≡ specs.stuff true`; `safe`: every dot that starts a line is followed by a dot, and the result does not end just after one, so no line is a lone `.` |
| `wire::dot_unstuff` | `≡ specs.unstuff true`; `inverse`: `data ≡ stuff true body → result ≡ body` |
| `wire::data_block` | its prefix is the stuffed message |
| `reply::parse_reply` | total; `Complete h → 4 < h.size ≤ length buf`, `200 ≤ h.code ≤ 559`, `1 ≤ h.lines ≤ 128` |
| `reply::code_at` | `0` or a code in 200..559 |
| `smtp::auth_command`, `smtp::login_step` | `requires tls ≡ true`: credentials become bytes only when the transport is encrypted |
| `smtp::Session::mail_from` | `requires tls ∨ relay`: no MAIL (so no message) in plain text unless the opt-out was named |
| `smtp::Session` (ghost `relay_is_named`) | `relay ≡ true → security ≡ LocalRelayPlaintext` |
| `read::starts`, `read::next_delimiter` | the bounds the reader's slicing relies on |
| every `#[total]` function | no panic, no overflow, every index and slice in bounds, every cast fits, ends |

Together: no `Text`, address, domain or extension name can carry CR or LF; a header value is
a `Folded` and cannot end its field; the only field names are the writer's literals and checked
`ExtName`s. So no input to the message API can add a header line. The SMTP session cannot put
credentials or a message on an unencrypted wire unless `Security::LocalRelayPlaintext`, which has no
credentials, was chosen.

## What that does not cover

- **Address syntax.** `domain_syntax` and `local_syntax` (dot-atom, LDH labels, lengths) have no
  functional spec. The proved invariant is the byte alphabet; the stated subset is tested
  (`values` section of the self-check).
- **The writer's layout.** That `read(render(m))` returns m's parts, that encoded words are at
  most 75 bytes and whole characters, that header lines are at most 998 bytes and the message is
  7-bit, and that boundaries (`=_m_…`, `=_a_…`, which base64 never writes) do not occur in a part:
  tested (`message round trip`, 696 checks including 300 random subjects and names and a 5 MiB
  attachment). `render` itself is proved total and header-safe, not functionally specified.
- **`base64_decode`, the reader (`read`), `ehlo_caps`**: total and in bounds (proved); what they
  return is tested.
- **The protocol order** beyond the two security gates (EHLO, STARTTLS, EHLO again, AUTH, MAIL,
  RCPT, DATA, QUIT, and the refusals): tested against the sink.
- **The specs are the reference.** `specs.base64`, `specs.stuff`, `specs.wrap` and the fold
  automaton were written from RFC 4648, 5321 §4.5.2, 2045 §6.8 and 5322 §2.2.3; they are checked
  against independent code only by tests (RFC 4648 vectors; a sink that unstuffs as a server does).
- **The shell `cascabel_mailer`** (Rust dialect): tested only. Its own theorem and typing steps
  pass (with `mailer/proofs/Lib.antt`'s default tactic), but `bazel build //mail/mailer:cascabel_mailer`
  fails on its dependency `//json:cascabel_json` (`decode`/`decode_with` still open there).
- **Pipelining** is detected but not used.

## Planted bugs the build refuses

`scripts/mutate.py` copies the crate into a second lane module
(`$CASCABEL_SCRATCH/lanes/lib-mail/broken`), plants one bug, runs `bazel build`, and passes only if
every build fails. Run by `check-with-rattle.sh` on 2026-12-18, 13 of 13 refused (about 55 s):

```
REFUSED  Text::new lets control bytes (CR, LF) through          goal invariant_of-result (Text's ghost)
REFUSED  Folded::fold writes CR LF without the space            goal invariant_of-self (Folded's ghost)
REFUSED  Address::parse skips the byte check of the local part  goal invariant_of-result (Address's ghost)
REFUSED  a header name with a space (Message ID)                goal push_field-2-requires (all_name)
REFUSED  dot_stuff forgets to double a leading dot              goal loop-b-preserved
REFUSED  dot_unstuff keeps the stuffed dot                      goal loop-b-preserved
REFUSED  wrap76 wraps at 77 columns                             goal loop-b-preserved
REFUSED  base64_char maps 62 to '-' (the URL alphabet)          goal returns, returns-clause-alphabet
REFUSED  parse_reply reports a reply that is not all there      goal returns-then-last-clause-size
REFUSED  code_at accepts a first digit of 6                     goal returns-clause-range
REFUSED  plain-text MAIL when the server offers no STARTTLS     goal mail_from-requires
REFUSED  AUTH on a transport that is not encrypted              goal auth_command-c-requires
REFUSED  Session::new marks every session a local relay         goal invariant_of-result (relay_is_named)
```

## Tested only

`tests/self_check.rs` (run as `mail_check`): 68,198 checks, 0 failed. By section: base64 1,223
(RFC 4648 vectors, 400 encode/wrap/decode round trips, bad inputs), dot-stuffing 6,012, reply parser
60,084 (every prefix of good replies is `Incomplete`, each fault code, 60,000 hostile inputs), values
46 (addresses, text, extension names, credentials, every injection string), message round trip 696,
SMTP session 28 (in-memory sink: TLS policy, STARTTLS + AUTH PLAIN/LOGIN, injection after 220,
malformed and refused replies, SIZE, byte-at-a-time), loopback sink 13 (real sockets on a free port
in 4950..5249: delivery, idempotent retry, 2 MiB attachment, TLS-required against a plain server,
451 not recorded), memory transport 19 (`MemoryTransport`), connect limit 10 (a server that does not
answer ends as `mail.io.connect` in time), base64 line wrap 2, EHLO 2, describe 9, error codes 54.

## Trusted

- The Rattle compiler and checker, and AnTT.
- A `Transport` that says `is_encrypted()`: the session believes it. The plain `TcpTransport` never
  says so; the TLS transport (the `tls/` library) must say so only after a verified handshake.
- The kernel's `getrandom` (Message-ID randomness, through `OsEntropy`).
- The relay or server on the other end, and DNS.

## What it took

- Specs: `specs/Lib.antt` (control bytes, address and name bytes, the fold automaton, UTF-8,
  base64, MIME lines, dot-stuffing and the lone-dot automaton). Proofs: `proofs/Lemmas.antt`
  (append and clean-byte lemmas for the fold automaton, base64 lemmas from cascabel_ws, `wrap-lines`,
  `unstuff-stuff`, `stuff-safe`), `proofs/Invariants.antt` (invariants for 51 loops, with measures), `proofs/Answers.antt`
  (base64's loop step and tail, `wrap76`'s line clause), and the default tactic in `proofs/Lib.antt`.
- Code changes for the prover, none changing behaviour (the self-check passed after each):
  digits written by a divisor loop, not a digit array; the year and month loops compute each
  step's length once; the inbox's tail through a helper over a slice; `ensures` on `starts` and
  `next_delimiter` for the reader's slicing; `split_parts`' length test without `to - 2`.
- Public functions whose safety rested on a `requires` (`push_clean`, `push_byte`, `push_padded`,
  `hex_digit`, `base64_char`, `read_fields`, `code_at`, `ehlo_caps`) were made crate-private or made
  to clamp: an unproved caller does not check a `requires`, so such a function would be a hole.

## How to re-check

```sh
OUT=$CASCABEL_SCRATCH/lanes/lib-mail/check ./mail/check-with-rattle.sh   # everything, writes status.json
cd $CASCABEL_SCRATCH/lanes/lib-mail/module && bazel build //mail:cascabel_mail
python3 mail/scripts/mutate.py                                              # planted bugs only
bazel shutdown
```
