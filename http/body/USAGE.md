# Using cascabel_http_body

The decisions of reading a request body of known length (`Content-Length`) as a bounded stream
with backpressure. No IO and no header parsing: the transport gives it the length that
`server/src/http.rs` `body_length` returned and does what it answers. Design and integration
plan: [`docs/streaming.md`](../../docs/streaming.md). Not yet called by the server.

## The building blocks

| Item | What it is |
|---|---|
| `BodyLimit::new(bytes)` | a route's body limit, clamped to `CEILING` (2^50); `.bytes()`, `.tighter(other)` |
| `buffered_limit(route, max_request_bytes, head_len)` | the limit for a body read whole: the route's, and no more than the request-byte budget leaves after the head |
| `stream_capacity(wanted, max_request_bytes, head_len)` | the buffer for a streamed body, within the budget; `Err(TooLarge)` when the head leaves no room |
| `Pipe::open(declared, limit, capacity)` | `Err(TooLarge)` (413) when `declared > limit`; else a pipe with nothing received |
| `pipe.credit()` / `pipe.wants_read()` | how many bytes to read now; `false` = stop reading (buffer full, or body complete) |
| `pipe.accept(n)` | record `n` bytes read; `Err(Overrun)` (pipe unchanged) if `n > credit` |
| `pipe.consume(n)` | hand up to `n` buffered bytes to the handler; returns how many |
| `pipe.is_complete()` / `pipe.is_drained()` | all declared bytes read / handed on |
| `pipe.end_of_input()` | the peer closed or timed out: `Ok` only if complete, else `Err(Truncated)` (400) |
| `pipe.reservation()` | bytes to hold in the aggregate request-byte budget: `min(declared, capacity)` |
| `Error::{code, status}` | `body.too_large` 413, `body.overrun` 500, `body.truncated` 400 |

## The loop a transport runs

```rust
let limit = BodyLimit::new(512 * 1024 * 1024);            // the route's
let declared = cascabel::http::body_length(&head, limit.bytes() as usize)? as u64;  // the one header rule
let cap = stream_capacity(16 * 1024, max_request_bytes, head_len)?;
let mut pipe = Pipe::open(declared, limit, cap)?;         // 413 here, before any body byte
while !pipe.is_drained() {
    if pipe.wants_read() {
        let n = socket.read(&mut buf[..pipe.credit() as usize])?;
        if n == 0 { return Err(pipe.end_of_input().unwrap_err()); }   // Truncated, never a short body
        pipe.accept(n as u64)?;                           // cannot fail when n ≤ credit
    }                                                     // else: backpressure, do not read
    let k = pipe.consume(handler_wants);                  // the handler takes k bytes
}
```

`tests/backpressure.rs` runs exactly this loop over TCP (test only, port 39281).

## What the compiler refuses (`broken/`)

Building a `Pipe` or `BodyLimit` from fields, rewinding `consumed`, or passing a bare number
where a `BodyLimit` is expected: each fails to compile (4 demos).

## What is proved, tested, trusted

| Claim | How |
|---|---|
| Nothing is read past the declared length, the limit, or the buffer's free room | proved (`credit`, `accept`, ghost invariant of `Pipe`) |
| Reading stops exactly when the buffer is full or the body complete | proved (`wants_read`) |
| The handler never gets a byte not received | proved (`consume`, invariant) |
| An early end is `Truncated`, never success | proved (`end_of_input`) |
| The budget reservation bounds the buffer | proved (`reservation`) |
| Behaviour over a socket (32 MiB through 16 KiB, early close, 413, 501) | tested (`tests/backpressure.rs`) |
| The transport calls these functions correctly | not covered here: that is the integration (docs/streaming.md §6) |
