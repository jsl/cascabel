# Using cascabel_http_stream

For an AI agent building on Cascabel. Two crates:

- `cascabel_http_stream` (`src/`, plain Rattle, proved): `request_framing`, the chunked
  `Decoder` (`feed`), and the encoder (`push_chunk`, `push_chunk_head`, `push_last`,
  `push_trailer`, `encode_body`). No IO.
- `cascabel_http_stream_shell` (`shell/src/lib.rs`, Rust dialect): `ChunkedReader`,
  `ChunkedWriter`, `response_framing`. It reads no request head.

**Not on any request path.** The server does not use these crates; today it answers 501 to any
`Transfer-Encoding`. `request_framing` is a reading of request headers, so it may only be used
at the single call site in docs/streaming.md §8 (`server/src/http.rs` `body_length`), replacing
that function's rule, never beside it. Body limits are `cascabel_http_body::BodyLimit` (one
definition for known-length and chunked bodies; re-exported here).

## What you declare

One value: `Limits`, the route's body limit and the chunked line/trailer bounds.

```rust
use cascabel_http_stream::{BodyLimit, Limits};

let limits = Limits::new(BodyLimit::new(8 * 1024 * 1024))   // max_total: decoded body bytes, required
    .with_max_chunk(1 << 20)                // default 16 MiB; clamped to 1..=1 TiB
    .with_max_line(1024)                    // ext/trailer line; default 4096, clamped 32..=65536
    .with_max_trailers(4)                   // default 16, at most 256
    .refusing_extensions()                  // optional: any ";ext" is 400
    .refusing_trailers();                   // optional: any trailer field is 400
```

## Framing a request

```rust
use cascabel_http_stream::{request_framing, Field, Framing};

match request_framing(head.minor, &fields) {        // fields: Vec<Field { name, value }>
    Ok(Framing::Empty) => { /* no body */ }
    Ok(Framing::Length(n)) => { /* n bytes; 413 if n > limit */ }
    Ok(Framing::Chunked) => { /* decode */ }
    Err(e) => respond(e.status(), e.code()),        // 400, or 501 for "gzip, chunked"
}
```

## Decoding (no IO)

```rust
use cascabel_http_stream::{feed, status, Decoder, Status};

let mut d = Decoder::new(limits);
let mut body = Vec::new();
let used = feed(&mut d, &bytes, &mut body);  // call again with each new slice
match status(&d) {
    Status::NeedMore => { /* read more, feed again */ }
    Status::Done => { /* bytes[used..] is the next request */ }
    Status::Refused(e) => respond(e.status(), e.code()),   // 400, or 413 for size
}
```

`feed` takes every byte unless the body ends or is refused in the slice; it never puts more
than `max_total` bytes into `body`, and how the input is split doesn't change the result.

## Over a socket (the shell)

```rust
use cascabel_http_stream_shell::{ChunkedReader, ChunkedWriter};

// After the server's own head parser and framing rule said "chunked" (docs/streaming.md §8):
let mut r = ChunkedReader::with_prefix(&mut stream, &rest_after_head, Limits::new(limit));
std::io::copy(&mut r, &mut sink)?;                    // InvalidData on refusal; r.refusal()
let mut w = ChunkedWriter::new(&mut stream);          // after writing a head with TE: chunked
w.write_all(&data)?;                                  // chunks of <= 64 KiB, no copy
w.finish()?;                                          // or finish_with_trailers(&[(name, value)])
```

Memory per stream is ~32 KiB whatever the body size (`r.high_water()` reports it).

## Error codes

Decoder (`Error::code`): `chunked.bad_chunk_size`, `.size_too_long` (more than 16 digits),
`.chunk_too_large` (413), `.body_too_large` (413), `.bare_lf`, `.bare_cr`, `.missing_chunk_end`,
`.bad_extension`, `.extension_refused`, `.line_too_long`, `.bad_trailer`, `.forbidden_trailer`,
`.trailer_refused`, `.too_many_trailers`, `.obs_fold`. Framing (`FramingError::code`):
`framing.obs_fold`, `.both_length_and_encoding`, `.encoding_in_http10`, `.bad_encoding`,
`.chunked_twice`, `.chunked_not_final`, `.unsupported_coding` (501), `.bad_content_length`,
`.conflicting_content_length`.

## What the compiler refuses

`broken/`: building a `Decoder` or `Limits` by its fields, rewinding a decoder's byte count,
passing a bare number where `Limits` is wanted, or a bare number where a `BodyLimit` is wanted.
