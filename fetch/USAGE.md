# cascabel_fetch: outbound HTTP and webhooks (for agents)

Crates: `cascabel_fetch` (pure, proved), `cascabel_webhook` (pure, proved),
`cascabel_fetch_shell` (sockets; Rust dialect; import everything from here).
The code below is `examples/minimal.rs`, compiled and run by `fetch/check-with-rattle.sh`.

## 1. Declare every host and every webhook

<!-- usage: declare -->
```rust
// 1. Every host the app may call, declared once. Safe defaults: GET only, 10 s timeout,
//    1 MiB responses, no retries, no redirects, public addresses only.
let mut outbound = OutboundDecl::new();
let payments = outbound
    .add(Endpoint::https(b"payments", b"api.pay.example", b"/v1").ok().unwrap()
        .allow(Method::Post)
        .retries(2).ok().unwrap())
    .ok().unwrap();

// 2. Every webhook the app accepts: header names, signed string, tolerance.
let pay_events = WebhookDecl::new(b"pay_events", b"Pay-Signature", b"Pay-Timestamp", 300).ok().unwrap();
```

Defaults you get by not saying anything: GET only, 10 s timeout, 1 MiB responses, no
retries, no redirects, public addresses only. `.internal()` is the only way to reach
private, loopback or link-local addresses, and `describe()` prints it in bold.

## 2. Call a declared endpoint

<!-- usage: call -->
```rust
let client = Client::new(outbound.clone());
let request = client
    .request(payments, Method::Post).ok().unwrap()   // only a declared EndpointId works
    .segment(b"charges").ok().unwrap()               // percent-encoded; "." and ".." refused
    .idempotency_key(b"order-1234").ok().unwrap()    // makes the POST safe to retry
    .body(cascabel_fetch_shell::ContentType::Json, b"{\"amount\":500}".to_vec()).ok().unwrap()
    .finish();
match client.send(request) {
    Ok(response) => println!("status {}", response.status),
    Err(e) => println!("refused: {}", e.code()), // here: fetch.net.tls_unavailable (no TLS connector given)
}
```

`Client::new` uses plain TCP, so `https` endpoints are refused (`fetch.net.tls_unavailable`)
until you pass a TLS connector: `Client::with(decl, Box::new(tls), Box::new(SystemResolver))`.
`response.json()` decodes the body through `cascabel_json`; `json_body(builder, &value)`
encodes one. Retries happen only for GET/HEAD/PUT/DELETE or a request with an
`idempotency_key`, and only on connect, timeout, I/O or truncation errors and on 408, 425,
429, 500, 502, 503 and 504.

## 3. Accept a webhook

<!-- usage: webhook -->
```rust
let hook = Inbound::new(pay_events, Hmac::new(b"secret from config"));
// In a handler: the raw body goes in as an opaque Body; only a Verified comes out.
let raw = b"{\"event\":\"paid\"}".to_vec();
let now = 1700000000;
let signed = cascabel_fetch_shell::sign(hook.decl(), &Hmac::new(b"secret from config"), b"", now, &raw);
let headers = vec![
    (b"pay-signature".to_vec(), signed.signature().to_vec()),
    (b"pay-timestamp".to_vec(), signed.timestamp().to_vec()),
];
match hook.verify(&headers, Body::new(raw), now) {
    Ok(verified) => println!("verified {} bytes", verified.body().len()), // parse verified.body() now
    Err(e) => println!("answer {} ({})", e.status(), e.code()),
}
```

The handler gets the bytes only from a `Verified`, which only `verify` makes: it checks the
body size, the timestamp window (both directions), the HMAC-SHA-256 hex signature of
`[id.]timestamp.body` in constant time, then the replay guard. Answer `e.status()`
(401, 409, 413 or 503) on error. To send webhooks: `OutboundHook` + `deliver(client, hooks,
queue, new_delivery(i, body)?, now)`; it signs, sends an `Idempotency-Key`, and re-queues
on 408, 425, 429 or 5xx with delays 10 s, 1 min, 5 min, 30 min, 2 h, 6 h, 12 h, then gives up.

## 4. Review what the app may reach

<!-- usage: review -->
```rust
print!("{}", describe_markdown(&outbound, &[hook.decl()], &[]));
```

`describe_json` gives the same as JSON (`outbound`, `webhooks_inbound`, `webhooks_outbound`).

## 5. Log through observe

`Client::with(..).logging(Arc::new(ToLog(log)))` and `Inbound::new(..).logging(index, log)`
log one entry per attempt (`fetch_answered`: endpoint index, method, attempt, status, bytes,
ms; `fetch_failed`: the error's `code()`), per redirect (`fetch_redirected`) and per webhook
(`webhook_verified`, `webhook_refused` with its code). No URL, path, query, header, body,
key or host can be logged: every `FetchEvent` field is a number or a `&'static str`
(`broken/log_url.rs`). A 5xx or 429 is a warning, a failure an error.

## 6. Call or deliver after the commit (crate `cascabel_fetch_queue`, through jobs)

```text
let calls = call_outbox("charge")?;            // OutboxDecl<Call>: 6 attempts, 10 s..10 min
let hooks = hook_outbox("order_hook")?;        // OutboxDecl<HookPost>: 8 attempts on retry_delay
let registry = Registry::new()
    .deliver(&calls, send_call::<App>)         // App: SendsHttp { client(); authorize() }
    .deliver(&hooks, send_hook::<App>);        // App: SendsHooks { hooks() }
db.transaction(|tx| {
    let id = tx.insert(&order)?;
    let call = Call::post(b"payments", ContentType::Json, body).segment(b"charges");
    jobs.post(tx, &calls, &Key::new(b"order-42-charge")?, &call).map_err(db_error)?;
    Ok(id)
})
```

- Posted exactly when the transaction commits (`WriteTx`); sent after it by a worker.
- **Multi-tenant keys & dedupe:** `cascabel_outbox` is keyed by `UNIQUE(kind, key)` with
  no `account` column and does **not** compare bodies on dedupe. In shared multi-tenant
  databases, prefix keys canonically per tenant (e.g., `t<account>_<local_key>` via
  `cascabel_jobs::scoped_key_bytes` or `cascabel_scoped_jobs::post` for `Envelope`s), or
  two tenants posting `order-42-charge` on the same `OutboxDecl` will collide and drop
  the second call silently. Same-key reposts with a different body return
  `Posted { deduped: true }` with the first parcel's IDs.
- The outbox key is the `Idempotency-Key` of every attempt (and a webhook's id), so the
  receiver can drop the repeat at-least-once delivery allows. A delivered call is never
  sent again (proved in `cascabel_jobs`).
- A `Call` names a declared endpoint (`OutboundDecl::find`, proved in range) and is built
  through the same checked builder as any request. A `Call` has no header field
  (`broken/stored_header.rs`) and a `HookPost` no key: credentials come from
  `SendsHttp::authorize` and the app's `OutboundHook`s at send time, never from the database.
- No answer, 408, 425, 429, 5xx retry (webhooks wait the proved `retry_delay`); anything
  else, or an endpoint no longer declared, fails at once.

## What the compiler refuses (`fetch/broken/`)

| You write | Error |
|---|---|
| `client.get("http://169.254.169.254/")` (no URL API) | ``error: `Client` has no method `get` in scope`` |
| `EndpointId { index: 0 }` | ``error: `EndpointId` has no visible field `index` `` |
| `CheckedAddr { is_v6: false, bits: .., .. }` | ``error: `CheckedAddr` has no visible field `is_v6` `` |
| `body.bytes` in a handler before verifying | ``error: `Body` has no visible field `bytes` `` |
| `Verified { body: .. }` | ``error: `Verified` has no visible field `body` `` |
| `Call::new(..).header(b"Authorization", ..)` (a stored secret) | ``error: `Call` has no method `header` in scope`` |
| `FetchEvent::Failed { code: &url, .. }` | ``error: a value is dropped while it is borrowed`` |

## Proved, tested, trusted

| Property | Status |
|---|---|
| Address table: 18 IPv4 blocks refused; IPv6 only from 2000::/3 minus documentation/6to4/special; `::ffff:a.b.c.d` judged as IPv4 | proved (`≡` the spec in `specs/Lib.antt`) |
| Every `CheckedAddr` passed the table for its endpoint | proved (type invariant) |
| Hosts are lowercase DNS names (last label starts with a letter) or canonical dotted quads | proved charset and length; spellings tested |
| Request target has only unreserved/`%/?=&` bytes; header names are tokens; values have no CR/LF/NUL | proved |
| Response body never exceeds `max_response`; a failed decoder stays failed; no overflow | proved |
| Verified: timestamp within tolerance of the receive time; signature header is the hex of the tag | proved |
| Webhook retry delays bounded and stop after 8 attempts | proved |
| `OutboundDecl::find` returns a declared endpoint | proved |
| Serializer output, head parsing, chunked decoding, redirect rules, the log | tested (353 checks, 35 against a live sink) |
| `cascabel_fetch_queue`: commit/rollback, key sent on every attempt, token not stored, retries, permanent failures, signed webhooks verify, log has no URL | tested (`fetch_queue_check`, 29 checks against a live sink) |
| HMAC is HMAC-SHA-256 of the canonical string; replays refused | tested (Python known answers) |
| Sockets, DNS, the shell (`Client`, retries, `deliver`) | tested live, not proved |
| Rattle compiler and checker, std sockets, `cascabel_authz` HMAC | trusted |

## Do not

- Do not build URLs from strings. Add an `Endpoint` to the `OutboundDecl`.
- Do not mark an endpoint `.internal()` to make a test pass. Use `StaticResolver` in tests.
- Do not parse a webhook body before `verify`, and do not share one `ReplayGuard` between
  webhooks with different keys. Keep one `Inbound` per webhook for the process.
- Do not put secrets in `Endpoint` names or paths; `describe()` prints them. Pass them as
  headers (`.header(b"Authorization", ..)`).
- Do not retry a POST without `idempotency_key`. The client will not.
- Do not set `Host`, `Content-Length`, `Transfer-Encoding`, `Connection` or `Content-Type`.
  They are reserved (`fetch.request.reserved_header`) and set for you.
