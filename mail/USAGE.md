# cascabel_mail: outbound email, for an agent building an app

Declare each mail as a `MailDecl` value; render a `Message` once (injected clock and randomness)
and enqueue it; a worker sends it. TLS is required unless you name the opt-out.
`cascabel_mailer` (Rust dialect) re-exports the pure crate `cascabel_mail`.

## A complete app-side example (examples/invite.rs, built and run by check-with-rattle.sh)

```rust
use cascabel_mailer::{
    describe, stamp, text, Body, Domain, FixedClock, MailArgs, MailDecl, MailJob, MailKey, Mailbox, Mailer,
    MemOutbox, Outbox, Param, ParamKind, PlainBody, SeqEntropy, Text,
};

/// The typed arguments of the invitation mail.
struct Invite {
    team: Text,
    inviter: Text,
}

impl MailArgs for Invite {
    fn params() -> Vec<Param> {
        vec![
            Param { name: "team", kind: ParamKind::Text, note: "the team's name" },
            Param { name: "inviter", kind: ParamKind::Text, note: "who invited" },
        ]
    }
    fn example() -> Invite {
        Invite { team: Text::new(b"Builders").unwrap(), inviter: Text::new(b"Ann").unwrap() }
    }
}

/// The declaration a reviewer reads (with `describe`).
const INVITE: MailDecl<Invite> = MailDecl {
    name: "team_invite",
    purpose: "Invites a person to join a team.",
    subject: |a| text(&[b"Join ", a.team.as_bytes()]),
    body: |a| {
        let words = [a.inviter.as_bytes(), b" invited you to ", a.team.as_bytes(), b"."].concat();
        Some(Body::text(PlainBody::new(&words)?))
    },
};

fn main() {
    let helo = Domain::parse(b"app.example.com").unwrap();
    let from = Mailbox::new(cascabel_mailer::Address::parse(b"noreply@example.com").unwrap());
    // TLS is required unless the opt-out is named: here, a relay on 127.0.0.1:2525.
    let mailer = Mailer::local_relay_plaintext(2525, helo, from.clone());
    print!("{}", describe(&[&INVITE], Some(&mailer)).markdown());

    let to = Mailbox::new(cascabel_mailer::Address::parse(b"ann@example.org").unwrap());
    let args = Invite { team: Text::new("Café crew".as_bytes()).unwrap(), inviter: Text::new(b"Bo").unwrap() };
    let message = match INVITE.compose(&args, from, to) {
        Ok(m) => m,
        Err(e) => panic!("{}", e.code()),
    };
    // Rendered once, with an injected clock and randomness; a retry resends these bytes.
    let job = match MailJob::new(MailKey::new(b"invite:42").unwrap(), &message, &stamp(&FixedClock(1797595200), &mut SeqEntropy(0))) {
        Ok(j) => j,
        Err(e) => panic!("{}", e.code()),
    };
    let mut outbox = MemOutbox::new();
    if let Err(e) = outbox.enqueue(job) {
        panic!("{}", e.code());
    }
    let head = String::from_utf8_lossy(&outbox.jobs[0].message).to_string();
    for line in head.lines().take(7) {
        println!("{}", line);
    }
}
```

## What to declare

- One `MailDecl<A>` per mail: `name` (lowercase, `_`, sent as `X-Cascabel-Mail`), `purpose`,
  `subject: fn(&A) -> Option<Text>`, `body: fn(&A) -> Option<Body>`. `A: MailArgs` lists its
  parameters and an example; `describe(&[&decl, ...], Some(&mailer))` renders every mail (with
  the example's real subject and text) and the transport as `.markdown()` and `.json()`.
- One `Mailer`: `Mailer::smtp(host, port, credentials, helo, from)` (TLS required) or the named
  opt-out `Mailer::local_relay_plaintext(port, helo, from)` (127.0.0.1 only, no credentials).
- Values: `Text::new`, `Address::parse`, `Domain::parse`, `PlainBody::new`, `Body::text` or
  `Body::alternative(plain, Html)`, `Attachment::new(name, Media, bytes)`, `ExtName::parse`.
- Sending: `MailJob::new(key, &message, &stamp(&clock, &mut entropy))` then `outbox.enqueue(job)`
  (the in-memory `Outbox` of `cascabel_mailer`); a worker calls `send_job(&job, &mut log, &mailer, &mut connect)`.
- Testing in memory (`MemoryTransport` / `MemoryInbox`): tests can use `Mailer::smtp` (with
  TLS required and credentials) against `MemoryTransport` without spawning a TCP server or
  falling back to `local_relay_plaintext`. `MemoryInbox::new()` captures every accepted
  `SentMail { from, recipients, message, tls, auth_user }` across deliveries and provides
  failure injection (`fail_starttls()`, `reject_auth()`, `reject_recipient(code)`, etc.):

```text
let inbox = MemoryInbox::new();
let mailer = Mailer::smtp(host, 587, Some(creds), helo, from);
send_job(&job, &mut log, &mailer, &mut |_| Ok(inbox.transport()))?;
let sent = inbox.messages(); // envelope + unstuffed RFC 5322 bytes
```
- Logging: `mailer.logging(Arc::new(ToLog(observe_log)))`. Each attempt is one entry:
  `mail_sent` (reply code, number of recipients, bytes), `mail_already_sent`, or `mail_failed`
  (the error's `code()`, transient or not, the reply code). No address, subject, header or
  body can be logged: every `MailEvent` field is a number, a flag or a `&'static str`
  (`broken/log_address.rs`).

## Durable sending through the jobs library (crate `cascabel_mail_queue`)

For mail that must survive a restart, post it in the transaction that writes the row it is
about; a jobs worker sends it after the commit.

```text
let invites = mail_outbox("invite")?;                        // OutboxDecl<Rendered>: 8 attempts, 30 s..1 h
let registry = Registry::new().deliver(&invites, send::<App>); // App: SendsMail { mailer(), connect() }
db.transaction(|tx| {
    let id = tx.insert(&user)?;
    let rendered = Rendered::new(&message, &stamp(&clock, &mut entropy)).map_err(..)?;
    jobs.post(tx, &invites, &Key::new(b"invite-user-42")?, &rendered).map_err(db_error)?;
    Ok(id)
})
```

- Rendered once, at post time: every retry sends the same bytes and the same Message-ID.
- **Multi-tenant keys & dedupe:** `cascabel_outbox` is keyed by `UNIQUE(kind, key)` with
  no `account` column and does **not** compare bodies on dedupe. In shared multi-tenant
  databases, prefix keys canonically per tenant (e.g., `t<account>_<local_key>` via
  `cascabel_jobs::scoped_key_bytes` or `cascabel_scoped_jobs::post` for `Envelope`s), or
  two tenants posting `invite-user-42` on the same `OutboxDecl` will collide and drop the
  second mail silently. Same-key reposts with a different body return
  `Posted { deduped: true }` with the first parcel's IDs.
- Accepted (2xx) completes; 4xx and IO errors retry on the kind's backoff; 5xx and TLS-policy
  failures fail at once. At least once: a crash after the server's 250 but before the commit
  sends it again, with the same Message-ID.
- Stored: the envelope (addresses re-checked by `Address::parse` when read back) and the
  rendered message. Credentials are the `Mailer`'s and are never stored.

- Connecting to a mail server gives up after `CONNECT_LIMIT` (30 seconds, `mail.io.connect`).
  The limit covers all addresses of the name, each with an equal share of the time left, but
  not the name lookup. A transport of your own can use `connect_within(address, limit)`, or
  `connect_any(addrs, limit)` for addresses that are already known.

## Testing an app's mail: the in-memory test sink (`cascabel_mailer::testing`)

Select it in the app's test `Mailer` declaration, by name, and nowhere else:
`Mailer::in_memory_test_sink(&sink, helo, from)`. Everything else the app does is unchanged:
`send_job`, or `cascabel_mail_queue::send`. `Mailer::connect()` opens the routes this crate
can open: the sink, or TCP to a `local_relay_plaintext` relay. It refuses a `Mailer::smtp`
route with `mail.tls.unavailable` (this crate has no TLS; a relay needs the `tls/` library's
`TlsMailTransport`), so an app whose production mailer is `smtp` branches in its
`SendsMail::connect`: `self.mailer.connect()` when `self.mailer.is_test_sink()`, its TLS
transport otherwise. Changing the `Mailer` declaration alone switches between the sink and a
loopback relay, not to a TLS relay.

<!-- example: examples/test_sink.rs -->
```rust
use cascabel_mailer::{
    send_job, text, Body, Domain, Failure, MailArgs, MailDecl, MailJob, MailKey, Mailbox, Mailer, MemDeliveryLog, MemSink,
    Outcome, Param, ParamKind, PlainBody, ReplyCode, Stamp, Text,
};

struct Reset {
    link: Text,
}

impl MailArgs for Reset {
    fn params() -> Vec<Param> {
        vec![Param { name: "link", kind: ParamKind::Link, note: "the one-time reset link" }]
    }
    fn example() -> Reset {
        Reset { link: Text::new(b"https://app.example.com/reset/abc").unwrap() }
    }
}

const RESET: MailDecl<Reset> = MailDecl {
    name: "password_reset",
    purpose: "Sends a one-time link to choose a new password.",
    subject: |_| text(&[b"Reset your password"]),
    body: |a| Some(Body::text(PlainBody::new(&[b"Open ".as_slice(), a.link.as_bytes()].concat())?)),
};

fn main() {
    // The test's mailer: the named opt-in. `describe` shows it as a TEST SINK.
    let sink = MemSink::new();
    let from = Mailbox::new(cascabel_mailer::Address::parse(b"noreply@example.com").unwrap());
    let mailer = Mailer::in_memory_test_sink(&sink, Domain::parse(b"app.example.com").unwrap(), from.clone());

    let to = Mailbox::new(cascabel_mailer::Address::parse(b"ann@example.org").unwrap());
    let message = RESET.compose(&Reset { link: Text::new(b"https://app.example.com/reset/k3y").unwrap() }, from, to).ok().unwrap();
    let job = MailJob::new(MailKey::new(b"reset:ann:1").unwrap(), &message, &Stamp { unix: 1797595200, random: [7; 16] }).ok().unwrap();
    let mut log = MemDeliveryLog::new();
    let mut connect = |m: &Mailer| m.connect_test_sink();

    // A temporary refusal first (451): the worker's retry path.
    sink.fail_next(Failure::Temporary);
    let first = send_job(&job, &mut log, &mailer, &mut connect);
    assert!(matches!(first, Err(e) if e.transient()));
    assert!(sink.count() == 0);

    // The retry is accepted; the test reads what was sent, decoded.
    assert!(matches!(send_job(&job, &mut log, &mailer, &mut connect), Ok(Outcome::Sent(250))));
    let sent = sink.last().unwrap();
    assert!(sent.recipients() == vec!["ann@example.org"]);
    assert!(sent.subject() == "Reset your password");
    assert!(sent.text().contains("https://app.example.com/reset/k3y"));
    assert!(sent.mail_name() == Some(String::from("password_reset")));

    // A permanent refusal of one address, on every attempt.
    sink.refuse_recipient(&cascabel_mailer::Address::parse(b"gone@example.org").unwrap(), ReplyCode::new(550).unwrap());
    println!("{} sent, {} attempts", sink.count(), sink.attempts());
}
```

- **What the sink is.** `MemTransport` answers the real `Session` (greeting, EHLO, MAIL, RCPT,
  DATA, the dot-stuffed message, QUIT) in memory. Each accepted message is a `Captured`:
  `sender()`, `recipients()` (the envelope, Bcc included), `sent_to(addr)`, `bytes()` (as
  stored, unstuffed), and decoded through the crate's reader: `subject()`, `text()`, `html()`,
  `attachments()`, `mail_name()` (the `MailDecl` name), `header(name)`, `read()`.
  `MemSink`: `captured()`, `take()`, `last()`, `count()`, `attempts()`, `sent_to(addr)`.
  Addresses (`sent_to`, `refuse_recipient`) compare with ASCII case ignored, as most servers
  route them: a refusal of `Ann@Example.ORG` refuses `ann@example.org`.
- **Injected failures.** `sink.fail_next(f)` scripts the next connection (one per
  connection, in order): `Failure::Temporary` (451 after the message, transient: queues
  retry), `Failure::Permanent` (550, the job fails), `Failure::Reply(Verb::Rcpt,
  ReplyCode::new(452)?)` (any verb: `Greeting`, `Ehlo`, `Mail`, `Rcpt`, `Data`, `Message`),
  `Failure::Unreachable` (`mail.io.connect`, transient). `refuse_recipient(&address, code)`
  refuses one address on every attempt; `clear_refusals()` forgets both. `ReplyCode` is
  400..=599 only: a success cannot be injected (`broken/forge_reply_code.rs`).
- **Loud, and only where named.** `describe(.., Some(&mailer))` prints
  `**TEST SINK: this mailer delivers to an in-memory sink; no mail leaves the process.**`,
  the relay row `IN-MEMORY TEST SINK: NOTHING IS DELIVERED`, and `"test_sink": true` in the
  JSON (`Catalog::test_sink`, `Mailer::is_test_sink`). An app's deploy check can refuse to
  start when `is_test_sink()` is true; the mail library has no notion of "production" to
  refuse against by itself.
- **TLS is unchanged.** The sink never encrypts (`is_encrypted()` is false, `start_tls` fails),
  so a `Mailer::smtp` session over it fails closed with `mail.tls.unavailable` and never sends
  AUTH; the test-sink mailer has no credentials and refuses `connect_tcp`; `smtp` and
  `local_relay_plaintext` mailers refuse `connect_test_sink`. The test-sink mailer's session
  is plain text, so `Mailer::deliver` (used by `send_job` and `cascabel_mail_queue`) runs it
  only over a connection to its own sink (`Mailer::admits`): paired with any other transport
  (a `connect` closure or `SendsMail::connect` that opens TCP, say) it is refused with
  `mail.tls.unavailable`, permanent, before a byte is written. The transport may already have
  been opened by the caller's closure; nothing is sent on it. Not covered: the low-level
  `deliver(transport, mailer.session(..), ..)`, which drives a session over whatever it is
  given (as it does for `local_relay_plaintext`), and a `Transport` whose `as_test_sink`
  lies (trusted, like `is_encrypted`).
- **Not for production, not a model of every server.** It offers no STARTTLS or AUTH, and it
  keeps what it accepted in memory while the `MemSink` lives.

## What the compiler refuses (broken/, checked by check-with-rattle.sh)

| You write | Error |
|---|---|
| `Text { bytes: b"Hi\r\nBcc: x".to_vec() }` | `` `Text` has no visible field `bytes` `` |
| `Message::new(from, to, "Hi\r\nBcc: x", body)` | `` expected `Text`, found `&str` `` |
| `Body::alternative(plain, b"<script>".to_vec())` | `` expected `Html`, found `Vec<u8, Global>` `` |
| `Body { text, html: Some(raw) }` | `` `Body` has no visible field `text` `` |
| `folded.push_clean(b"x\r\nBcc: y")` | `` `Folded` has no method `push_clean` in scope `` |
| `Security::LocalRelayPlaintext(creds)` | `this doesn't match how a struct or a variant is declared` |
| `MailEvent::Failed { code: &address_text, .. }` | `a value is dropped while it is borrowed` |
| `ReplyCode { code: 250 }` (inject a "failure" that accepts) | `` `ReplyCode` has no visible field `code` `` |
| `Captured { sender, recipients, bytes }` (fake a sent message) | `` `Captured` has no visible field `sender` `` |
| `MemTransport { sink, .. }` (a sink connection built by hand) | `` `MemTransport` has no visible field `sink` `` |
| `sink.connect()` (the sink under a mailer that is not the test sink) | `` `MemSink` has no method `connect` in scope `` |

At run time a bad value is `None` from its constructor; every failure is a `MailError` with a
stable `code()` (`mail.tls.unavailable`, `mail.tls.injection`, `mail.smtp.recipient_rejected`,
`mail.reply.bare_lf`, `mail.io.timeout`, ...); `transient()` is true for 4xx and IO.

## Proved, tested, trusted (details: PROOF-STATUS.md; numbers: status.json)

| Claim | Status |
|---|---|
| No header value can hold CR or LF except a fold (CR LF space); header names are field-name bytes | Proved (`Folded` invariant, `push_field` requires) |
| `Text` (UTF-8, no control byte, <= 512 bytes), `Address`, `Domain`, `ExtName` hold no CR or LF | Proved (ghost invariants) |
| Credentials are turned into bytes only when the transport is encrypted; no MAIL before TLS unless the relay opt-out was named | Proved (`requires` at every call site, `Session` invariant) |
| Dot-stuffing: `unstuff(stuff(x)) = x`, and no stuffed line is a lone `.` | Proved |
| Base64 is RFC 4648 base64; MIME lines are at most 76 bytes | Proved |
| The SMTP reply parser is total and in bounds; a complete reply has a code 200..559 and fits the buffer | Proved |
| Every function of the pure crate is total (no panic, no overflow, every index in bounds) | Proved |
| `read(render(m))` gives back m's parts; encoded words <= 75 bytes; lines <= 998; 7-bit | Tested |
| The session against a sink: TLS policy, AUTH, STARTTLS injection, malformed replies, SIZE | Tested |
| Idempotent delivery (`send_job` skips an acknowledged key) | Tested |
| `cascabel_mail_queue`: posted iff committed (type, `WriteTx`); a delivered parcel never sent again | Type; proved in `cascabel_jobs` (`Parcel::settle`) |
| `cascabel_mail_queue`: commit/rollback, dedupe by key, 451 retried, 550 permanent, tampered envelope refused, the log has no address | Tested (`mail_queue_check`) |
| The test sink is reached only through a mailer declared with `Mailer::in_memory_test_sink` (`broken/sink_without_mailer.rs`); `Captured`, `ReplyCode` (400..=599), `MemTransport` are made only by the library | Type (private fields; `broken/forge_*.rs`) |
| The test sink: captures envelope and decoded parts; every injected failure has its code and transient/permanent class; `send_job` and the jobs worker retry a temporary failure and fail a permanent one; a `Mailer::smtp` session over it fails closed; `send_job` / `Mailer::deliver` / the queue refuse a test-sink mailer over any transport but its own sink, writing nothing | Tested (`mail_test_sink_check`) |
| The mailer shell (`cascabel_mailer`, Rust dialect); a `Transport` that says it is encrypted is | Tested; trusted |

## Do not

- Do not send inside a request: post to a `mail_outbox` (or enqueue a `MailJob`); a worker sends.
- Do not use `Mailer::local_relay_plaintext` for anything but an MTA on this host.
- Do not implement `Transport::is_encrypted` to return true unless the stream is TLS, nor
  `Transport::as_test_sink` at all (keep the default).
- Do not drive a mailer's session with the low-level `deliver` and a transport you chose; use
  `Mailer::deliver` (or `send_job`), which checks the pairing.
- Do not render a job twice for a retry: resend `job.message` (same Message-ID).
