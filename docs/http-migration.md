# HTTP Response Hardening & Incremental Head Scanning Migration Guide

This guide summarizes the stricter HTTP/1.1 response serialization boundary and the
incremental `HeadScanner` API, what changes for callers, and what the plain-Rattle
proofs do and do not cover.

## 1. Reserved response header names & token validation

Every header name added via `Response::extra_header`, `Response::try_extra_header`, or
direct writes to `Response::extra_headers` is classified by
`cascabel_core::classify_response_header_name`:

- **Token syntax (`1*tchar`, RFC 9110 §5.6.2):** a name must be non-empty and contain
  only ASCII letters, digits, or `! # $ % & ' * + - . ^ _ \` | ~`. Empty names (`""`),
  spaces, CTL/DEL bytes, non-ASCII high bytes, and separators
  `()<>@,;:\"/[]?={}` are rejected as `InvalidName`.
- **Six reserved names (ASCII case-insensitive):** serializer-owned and closed-path
  headers are rejected as `Reserved`:
  - `Content-Length`
  - `Transfer-Encoding`
  - `Connection`
  - `Upgrade`
  - `Trailer`
  - `Set-Cookie`

What stays allowed:

- All 10 typed `HeaderName` variants (`ContentType`, `Location`, `CacheControl`,
  `Allow`, `Vary`, `XContentTypeOptions`, `ContentSecurityPolicy`, `ReferrerPolicy`,
  `XFrameOptions`, `CascabelLocation`).
- Typed cookies through the closed `CookieJar` slots (`Session`, `Flash`, `OAuthFlow`):
  set via `Response::with_session`, `Response::set_oauth_cookie`,
  `Response::clear_oauth_cookie` (and internal `with_flash`), and inspect via
  `Response::cookie(slot)` / `Response::cookies()`.
- Legal repeated `extra_headers` such as `Vary`, `Cache-Control`, `Link`,
  `Retry-After`, `Strict-Transport-Security`, and `X-*`.

## 2. `extra_header` vs `try_extra_header` vs direct `extra_headers` writes

Exact signatures in `server/src/http.rs`:

```rust
pub fn extra_header(self, name: &'static str, value: HeaderValue) -> Response
pub fn try_extra_header(mut self, name: &'static str, value: HeaderValue) -> Result<Response, ResponseSerializeError>
```

where `cascabel::http::ResponseSerializeError` is:

```rust
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ResponseSerializeError {
    InvalidStatus(u16),
    InvalidHeaderName(&'static str),
    ReservedHeader(&'static str),
    DuplexOutsideReactor,
}
```

- Use **`extra_header`** for static, programmer-known names: it delegates to
  `try_extra_header` and panics on `InvalidHeaderName` or `ReservedHeader` (fail-fast).
- Use **`try_extra_header`** whenever a header name may be dynamic or untrusted: it is
  non-panicking and returns `Err(ResponseSerializeError::InvalidHeaderName(name))` or
  `Err(ResponseSerializeError::ReservedHeader(name))`.
- **Direct field writes** (`r.extra_headers.push(...)`) do **not** bypass validation.
  The shared `validate_final_response` check re-validates status and every entry of
  `extra_headers` atomically before emitting any wire bytes.

## 3. Invalid final response fallback

Ordinary final responses require a status in `200..=599`. Standalone `1xx`
(`100..=199`), out-of-range statuses (`< 100` or `> 599`), and invalid or reserved
`extra_headers` entries are rejected **before** any wire bytes are emitted:

- `Response::try_to_bytes(&self, head_only: bool)` and
  `Response::try_stream_head(&self)` return `Err(ResponseSerializeError)`.
- `Response::to_bytes(&self, head_only: bool)` fails closed to a canonical empty
  `500 Internal Server Error` with `X-Content-Type-Options: nosniff`,
  `Content-Length: 0`, and `Connection: close` (except `DuplexOutsideReactor`, which
  serializes as `Response::new(501).to_bytes(head_only)`).
- `Response::stream_head(&self)` fails closed to the canonical empty
  `500 Internal Server Error` head with `Content-Length` omitted.
- No caller headers, cookies, or body bytes are leaked on fallback.

Dedicated protocol paths stay separate from ordinary final serialization:

- Interim `100 Continue` (emitted only on valid `Expect: 100-continue` requests).
- WebSocket `101 Switching Protocols` (`ws::switching_head`).
- SSE `200` streams (`server/src/sse.rs`, `server/src/reactor.rs`).
- Pending `duplex` upgrades serialized outside the reactor (`501 Not Implemented` via
  `to_bytes`; `Err(DuplexOutsideReactor)` via `try_to_bytes` / `try_stream_head`).

## 4. `204`, `205`, `304`, and `HEAD` handling

Framing policy is centralized in `cascabel_core::decide_response_framing`:

- **`204 No Content`:** omits `Content-Length` and body even if the caller populated
  `body` or the method is `HEAD`.
- **`304 Not Modified`:** `reason_phrase(304)` is `"Not Modified"`; omits
  `Content-Length` (default framework policy) and body.
- **`205 Reset Content`:** `reason_phrase(205)` is `"Reset Content"`; emits
  `Content-Length: 0` in fixed mode (omitted in stream mode) and no body.
- **`HEAD` on other legal statuses (`200..=599 \ {204, 205, 304}`):** preserves the
  exact `Content-Length` of the corresponding `GET` response in fixed mode while
  emitting zero wire body bytes.
- **SSE streams (`server/src/sse.rs`, `server/src/reactor.rs`):** both `sse::run` and
  the reactor gate preamble and event bytes on `Response::stream_allows_body()`,
  suppressing payload bytes on `204`, `205`, `304`, invalid statuses, or smuggled
  `extra_headers`.

## 5. Limits of the proved response model

Plain-Rattle `cascabel_core` proves:

- `decide_response_framing` (status validity, `Content-Length` emission/value, and
  body emission).
- `classify_response_header_name` (RFC 9110 token syntax and reserved-name rejection).
- `serialize_fixed_response` and `FixedResponseWireStructure`
  (`core/proofs/Responses.antt`): head/body boundary, split header lines, absence of
  CR/LF smuggling, exact body slice, `Content-Length` multiplicity, and single
  `Connection: close` for **non-cookie fixed-mode** responses.

Explicitly outside the plain-Rattle response model (Rust-dialect, safety-checked and
tested-only):

- `CookieJar` `Set-Cookie` wire formatting.
- SSE streaming loops.
- WebSocket `101` upgrades.
- UTF-8 decoding in `server/src/http.rs`.
- OS socket I/O.

## Parse a request head without starting a server

Add `//core:cascabel_core` and `@rattle//library/std` to your Rattle target's
dependencies in this workspace. If Cascabel is an external Bazel module, use
your repository name for the core target, for example `@cascabel//core:cascabel_core`.
The parser works on bytes and does no socket I/O.

This test splits the final blank line across two reads. The second call gets
the **entire accumulated buffer**. The returned offset separates the head from
any body bytes already received.

```rust
use cascabel_core::{fixed_body_length, parse_head, HeadScanStatus, HeadScanner};

fn main() {
    let packet = b"POST /demo HTTP/1.1\r\nHost: demo\r\nContent-Length: 3\r\n\r\nabc";
    let mut scanner = HeadScanner::new(4096);
    assert!(matches!(
        scanner.advance(&packet[..packet.len() - 4]),
        HeadScanStatus::Pending
    ));
    let HeadScanStatus::Found(n) = scanner.advance(packet) else {
        panic!("missing head")
    };
    let head = &packet[..n];
    let parsed = parse_head(head).unwrap();
    assert_eq!(fixed_body_length(head, &parsed.headers, 3), Ok(3));
    assert_eq!(fixed_body_length(head, &parsed.headers, 2), Err(413));
    assert_eq!(&packet[n..], b"abc");
    println!("standalone head, suffix, body length and limit OK");
}
```

For live input, handle `Pending` by reading more within your buffer limit,
reject `TooLarge`, and propagate parse and framing errors before consuming
the body. The test uses known input. A successful length check only establishes
the declared size. Read exactly that many bytes, treating early EOF as truncation.
Apply your own Host, routing and application policy.

Use `fixed_body_length` for Cascabel's fixed-length request policy. It rejects
transfer coding. For a separate chunked consumer, see the
[streaming codec](../http/stream/USAGE.md). Choose one framing policy for
each request.

## 6. `core::HeadScanner` append-only buffer contract & microbenchmark caveat

`cascabel_core::HeadScanner` incrementally scans for `\r\n\r\n` by re-examining at
most the trailing 3-byte overlap from the previous `Pending` prefix:

- **Append-only prefix contract:** while `scanner.status()` is
  `HeadScanStatus::Pending`, callers must only grow the byte buffer by appending new
  bytes (`extend_from_slice`) and must never mutate or truncate the previously scanned
  prefix.
- **Reset on reuse:** whenever a buffer is cleared, replaced, or reused for a new
  request, construct a fresh `HeadScanner::new(MAX_HEAD_BYTES)`.
- **Terminal absorption:** once `HeadScanStatus::Found(end)` or
  `HeadScanStatus::TooLarge` is reached, `advance` is absorbing and performs `0`
  window scans.
- **Microbenchmark caveat:** the isolated scanner speedup (for example, `>100×` fewer
  4-byte window checks on 64 B chunks over a 16 KiB head than rescanning from byte 0)
  is a **microbenchmark** of head scanning alone. Do not infer end-to-end live server
  throughput from isolated scanner timings: kernel TCP syscalls, scheduling, and
  downstream request parsing/handling dominate live sockets.

## 7. Runnable example

See [server/examples/http_migration.rs](../server/examples/http_migration.rs) for a
compiled, self-contained demonstration covering:

1. `try_extra_header` accepting `Retry-After` and rejecting `Content-Length`,
   `Set-Cookie`, and `Bad:Name`.
2. Direct `extra_headers.push(...)` smuggling caught by `try_to_bytes` and failing
   closed to canonical empty `500` in `to_bytes`.
3. Standalone `100` failing closed to canonical empty `500`.
4. `204`, `205`, `304`, and `HEAD` on `200` wire framing.
5. `HeadScanner` scanning a split request across 3 append-only chunks (`\r|\n\r\n`),
   extracting `end` and coalesced body bytes, then resetting after `buf.clear()`.

Run it with:

```sh
OUT=/some/scratch/dir ./server/check-http-migration.sh
```
