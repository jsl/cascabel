# cascabel (server): exact decimal numbers in JSON responses

Scope: this file covers one building block of the server crate, the response JSON
builder's exact-number variant. The rest of the server is described in
[README.md](README.md) and [docs/](../docs/).

## When to use it

A response needs a number spelled exactly: hours as `24.0`, a rate as `0.10`, an amount as
`2.40`. `Json::Float(f64)` cannot do that (it writes Rust's shortest form, `24`, and a
decimal such as `0.1` is not exact in binary). Use:

| You have | Write | Result |
|---|---|---|
| decimal text (from storage, a form, a computation) | `Json::decimal(text)` | `Some(Json)` if `text` is a plain decimal (`-? (0 \| [1-9][0-9]*) (.[0-9]+)?`) of at most `Json::MAX_DECIMAL_LEN` (100) bytes, else `None` |
| any other RFC 8259 number text (an exponent such as `1.5e3`, longer text) | `Json::number(Number::parse(text.as_bytes())?)` | `Some` for exactly the RFC 8259 number grammar; read section 6 of RFC 8259 first, as clients that read doubles turn `1e400` into Infinity |
| a `cascabel_json::Number` (also `cascabel::json::Number`) | `Json::number(n)` | always a `Json` |
| a `cascabel_money::Decimal` | `Json::number(json_number(d)?)` (`cascabel_money_decl::json_number`) | the decimal's canonical text (`0.10`, `-3.50`) |
| a `Money<C>` | `Json::number(money_json_number(m)?)` | the amount at its currency's scale (`2.40` USD, `5` JPY) |

The text is written byte for byte; it never passes through `f64`. `Json::decimal` refuses
`.5`, `5.`, `01`, `+1`, `NaN`, `Infinity`, surrounding spaces, the empty string, exponent
forms (`1e5`, `-0e0`) and text longer than 100 bytes (so whatever it accepts is below
10^100 in magnitude and finite for a client that reads doubles): decide
what such text means before it reaches a response (the example answers a 500). The
`Number` is also kept by `Json::to_value`, so `Response::json` and `Response::json_value`
write the same bytes.

`json_number` and `money_json_number` return `Option` only because the money crate's
decimal grammar and the JSON number grammar are separate definitions. The canonical
decimal text has been a JSON number on every tested input (the money self-check tries
20,000 random decimals across every scale and sign), but that is not proved.

## Example (compiled and run by `server/check-json-number.sh`)

Output, `examples/json_number.out`:

```text
{"hours":24.0,"rate":0.10,"total":2.40}
error 500 (internal=true)
```

```rust
// A handler that answers hours and a rate as exact decimals: `24.0` stays `24.0`, `0.10`
// stays `0.10`. Built and run by server/check-json-number.sh; its output must equal
// examples/json_number.out, and USAGE.md quotes this file.
use cascabel::{Cx, Error, Json, Response};
use cascabel_money::{Decimal, Money, USD};
use cascabel_money_decl::{json_number, money_json_number};

struct Entry {
    hours: String, // decimal text as stored, e.g. "24.0"
    rate: Decimal,
    total: Money<USD>,
}

fn entry_json(entry: &Entry) -> Result<Json, Error> {
    // Text from storage: refused unless it is RFC 8259 number text.
    let hours = match Json::decimal(&entry.hours) {
        Some(hours) => hours,
        None => return Err(Error::internal("stored hours are not a decimal")),
    };
    // Decimals and money: their canonical text, never a float.
    let rate = match json_number(entry.rate) {
        Some(n) => Json::number(n),
        None => return Err(Error::internal("rate")),
    };
    let total = match money_json_number(entry.total) {
        Some(n) => Json::number(n),
        None => return Err(Error::internal("total")),
    };
    Ok(Json::object().field("hours", hours).field("rate", rate).field("total", total))
}

fn show(_cx: &Cx, entry: &Entry) -> Result<Response, Error> {
    Ok(Response::json(&entry_json(entry)?))
}

fn main() {
    let entry = Entry {
        hours: "24.0".to_string(),
        rate: Decimal::parse(b"0.10").ok().unwrap(),
        total: Money::parse(b"2.4").ok().unwrap(),
    };
    let _handler: fn(&Cx, &Entry) -> Result<Response, Error> = show;
    match entry_json(&entry) {
        Ok(json) => println!("{}", json.to_json_string()),
        Err(e) => println!("error {} (internal={})", e.status(), e.is_internal()),
    }
    let bad = Entry { hours: "24.".to_string(), rate: Decimal::zero(), total: Money::zero() };
    match entry_json(&bad) {
        Ok(json) => println!("{}", json.to_json_string()),
        Err(e) => println!("error {} (internal={})", e.status(), e.is_internal()),
    }
}
```

## What you cannot do (each is in `broken/` and refused by the compiler)

- Build a `Number` from arbitrary text: its field is private (`broken/forge_number.rs`).
- Put `Json::decimal`'s answer into a document without handling `None`
  (`broken/unchecked_decimal.rs`).
- Feed an `f64` to `Json::number` (`broken/float_as_number.rs`).

## Checking

```sh
OUT=$CASCABEL_SCRATCH/<you>/json-number server/check-json-number.sh
```

What is proved, tested and drafted: [PROOF-STATUS.md](PROOF-STATUS.md).

### First-message JSON WebSockets

Register a duplex route with the application router and serve it through the
epoll reactor. See `server/check/duplex.rs` for a runnable example using two
synthetic principals. A terminal slash in a duplex pattern is significant.
The thread-per-connection server and the runtime dispatch listener return 501
for duplex upgrades, including when dispatch handles TLS. For WSS use a TLS
terminator that forwards WebSocket upgrades to the epoll reactor, preserving
the public Host and Origin. Existing event subscriptions retain their wire format.

The route factory creates a fresh `duplex::Session::new(first, admit, message,
dispatch)` for each upgrade. Defer privileged work until admission succeeds.
The first decoder recognizes the application handshake. Admission returns
evidence owned by this peer. Only subsequent decoded messages reach dispatch
with that evidence. Use `Refusal::Public` only with safe public JSON and an
application close code in 4000–4999. Never echo credentials or internal errors.
Use Refusal::Close for a silent application close in the same range.
By default all four callbacks run synchronously on the reactor. Keep them bounded and
free of blocking I/O. The default session replies only to incoming messages.

A pending handshake consumes capacity. Admission has a five-second deadline.
The peer pauses reads while writing one bounded batch. A partial write does
not reset its deadline. For an explicit stop signal see `reactor::serve_until`.
Stopping affects the entire listener, including other protocols. Allow up to
one second for duplex close frames and pending close writes.

After flushing a duplex close frame the reactor half-closes TCP output,
releases the subscription permit and any evidence held by the reactor, and discards late
input without dispatch. This limits TCP resets from unread pipelined bytes.
The drain ends on EOF, error, 64 KiB of discarded input or a one-second
deadline, whichever comes first. Delivery beyond those bounds is best effort.

### Offloading blocking duplex callbacks

Construct one shared duplex::Workers::new(threads, capacity, timeout) at
startup and return session.on_workers(&pool) from the route factory.
The factory still runs on the reactor. Only the four callbacks transfer
to workers. Use 1–64 threads, total capacity from the thread count to
4096 and a positive timeout up to 30 seconds. Configure database and
network timeouts separately. See server/check/duplex.rs for an example.

A peer submits one job at a time. Its handler and evidence move into that
job, returning over a private one-result channel. While pending the reactor
watches for TCP hangup and disables ordinary reads. A completed job wakes
the reactor via eventfd. No two callbacks run concurrently for one peer.
Messages already buffered resume after the previous reply has flushed.
A saturated queue or worker deadline closes the peer with 1011. The
five-second admission deadline and configured idle limit still apply.

Capacity counts queued and executing jobs. Disconnect, deadline or shutdown
abandons the response channel. A worker skips a cancelled or expired job
before starting it. An already running callback can finish after disconnect
and hold evidence until it returns. There is no interruption or rollback.
Ensure callbacks return within an independent time bound, authorize every
mutation and handle ambiguous outcomes. Do not depend on connection liveness
for correctness. For server-initiated work see the notification API below.

### Per-peer notifications

Use Session::notified(first, admit, message, dispatch, notify) to accept
server-initiated signals. The admit callback receives the decoded first
message and a cloneable Notify for this connection. Publish that handle
only after authorizing the peer. Remove it when the evidence drops.
Notify::send(&bytes) accepts an application signal of at most 4096 bytes.
A successful result indicates queue admission only. For a live session
the notify callback receives mutable admission evidence and the owned
signal. It returns the same reply or refusal as a command. The signal
never comes from the wire. Recheck access on delivery and prefer fresh
reads over private payloads rendered in advance.

A pending operation finishes before the next one begins. A peer can queue
16 signals in FIFO order. When both are available the reactor alternates
notifications with client frames. Only inbound frames renew client activity.
The first queued notice wakes the owning reactor, including across threads.
A stale handle returns Closed, and TooLarge leaves the queue unchanged.
Full is terminal and requests a 1011 close after outstanding work or output.
A disconnected peer cannot transfer its handle to a later connection.
Use on_workers for handlers that need blocking I/O. A callback already in
progress may outlive a disconnected peer. Always bound work in destructors.
See server/check/duplex.rs and server/scripts/duplex.py for a loopback example.

### Connection checks and application message errors

Session::before_first registers a one-time check after upgrade and before
the first application message. Checks run in registration order on the
selected executor, even if the client sends nothing. Success provides no
identity. Admission still requires the normal first message.

Session::with_rejections takes the same callbacks as Session::notified
plus an optional function receiving mutable admission evidence and a
RejectedMessage. Use Some(handler) when an established session should
respond to InvalidJson or Binary. The callback receives only the category.
Recheck authorization, bound repeated warnings and close on exhaustion.
The default and None close with 1008. Rejected first messages also close
with 1008. Framing errors, invalid UTF-8 and transport size violations
always follow the transport close policy.

### Error responses and Accept

For ordinary requests, Cascabel prefers HTML on a tie between HTML and
JSON. A JSON request body selects JSON errors. Some unmapped client errors
use plain text as the default. RPC errors default to JSON, and a binary
record request keeps its binary format. Successful RPC calls use the request
format regardless of Accept.

The server combines Accept lines in arrival order and uses the
[media type selector](../media_type/USAGE.md) with a 4,096-byte limit and
at most 64 ranges. A more specific exclusion such as
`application/json;q=0, */*;q=1` rules out JSON during selection.
If the header is empty, malformed, over budget, has unsupported parameters
(such as Chromium's `application/signed-exchange;v=b3`), or excludes every
offer, the error keeps its original status and uses the endpoint default.
Cacheable errors that consult Accept include `Vary: Accept`. These rules
apply to error formatting only.
