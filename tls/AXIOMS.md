# cascabel_tls: the axioms

Every foreign function that Cascabel calls for TLS is declared in one file,
[`ffi/src/lib.rt`](ffi/src/lib.rt) (crate `cascabel_tls_ffi`). A proved program above it lists
`cascabel_tls_ffi` in `axioms` (Bazel) or `--axiom cascabel_tls_ffi` (by hand). Then its verdict
is conditional on everything below. No proof checks any of it.
On 2026-12-18, `bazel build //tls/verdict:tls_verdict` printed the assumptions.
The [current inventory](verdict/tls_verdict.verdict.axioms) also includes an
executable header. The [release check](../tools/evidence/README.md#local-release-check)
covers that header in the digest of the generated file.

## What every import assumes, by being declared at all

Rattle states these for every `safe` import with no clauses (ffi/README.md, "What is proved";
docs/THREAT_MODEL_DETAILS.md, "With foreign code"):

| Assumption | Why we believe it |
|---|---|
| Safe at any arguments (no `requires`) | Each function in `rust/src/lib.rs` takes byte slices, `&str` and references to its own types. It is safe Rust (`#![forbid(unsafe_code)]`) and handles every input, including empty ones and non-PEM text. The shims that `rattle shims` writes are type-checked by rustc against these exact signatures. |
| Returns a valid value of its type | The results are `usize`, `u32`, `u16`, `bool`, `&str` (UTF-8, borrowed from the handle) and boxed handles. rustc enforces this in safe Rust. |
| Does not exit the process | We never call `exit`. A panic is caught with `catch_unwind` in every function that calls rustls. **Exception, not covered:** an allocation failure in Rust aborts the process, and so would a panic while panicking. The axiom is then false, and so is the verdict for that run. |
| Holds on any thread at once | `ServerConfig` and `ClientConfig` are immutable after construction (`Arc` inside rustls), so they are `Send + Sync`. `Session` is `Send` only, so Rattle never shares one between threads. No function keeps state in statics. |
| Drop frees the handle and does nothing else | Each `type` is declared `Drop`. The Rust `Drop` of the wrapper's structs frees memory and sends nothing. (rustls zeroizes key material on drop.) |

`#[total]` and `#[never_panics]` are **not** claimed. Termination is believed, because every loop in
the wrapper is bounded by the input or output length. But the abort cases above mean that
"always returns" would overstate it.

## The stated clauses

Four functions carry one clause each. Each says only that a returned length fits the buffer it
describes. Each holds **by our wrapper's own code**, whatever rustls does, because the wrapper
computes or clamps the value itself:

| Import | Clause | Why it holds |
|---|---|---|
| `session_feed(session, input) -> usize` | `result ≤ length input.now` | It returns `input.len() - rest.len()`, where `rest` is a suffix of `input` (a `&[u8]` reader only shrinks). |
| `session_take_tls(session, out) -> usize` | `result ≤ length out.old` | It returns `written.min(out.len())`. A slice's length cannot change, so `old` and `new` agree. |
| `session_write_plain(session, data) -> usize` | `result ≤ length data.now` | It returns `n.min(data.len())`, or 0. |
| `session_read_plain(session, out) -> usize` | `result ≤ length out.old` | It returns `n.min(out.len())`, or 0. |

They are written in the form that the FFI README recommends: no clause about state that foreign
code keeps (the error code, handshaking, wants-write are asked for by a call each time), and no
`.new` of a borrow that outlives the call.

**The shell does not need them.** `tls/src/lib.rs` passes every returned length through
`cascabel_tls_pure::clamp`, which is proved (`result ≤ limit`). So the shell's slicing is in bounds
even if a clause were false. The clauses exist for proved callers, and one uses them:
`verdict/src/main.rt` computes `8 - took` with no clamp, and that subtraction is proved only from
`session_feed`'s clause. Remove the clause and the build fails with
`goal overflow_sub-left, line 21 : session_feed-took.result ≤ 8` (checked 2026-12-18).

## Complete `extern "Rust"` symbol inventory (`ffi/src/lib.rt`)

Every foreign type and function exposed by `cascabel_tls_rs` and declared in
[`ffi/src/lib.rt`](ffi/src/lib.rt) is listed below along with its trust boundary.

### Opaque types

| Type | Traits | Trust boundary |
|---|---|---|
| `ServerConfig` | `Drop + Send + Sync` | Immutable `Arc<rustls::ServerConfig>` (or error state) after construction. `Drop` frees memory only. |
| `ClientConfig` | `Drop + Send + Sync` | Immutable `Arc<rustls::ClientConfig>` (or error state) after construction. Always requires non-empty `RootCertStore`; no skip-verification knob exists. `Drop` frees memory only. |
| `Session` | `Drop + Send` | Single-connection `rustls::Connection` (client or server) sans-IO state machine. Never shared across threads (`!Sync`). `Drop` frees memory and zeroizes keys via rustls. |

### Server and client configuration functions

| Symbol | Role & trust boundary |
|---|---|
| `server_config_new(cert_chain_pem, key_pem) -> ServerConfig` | Parses PEM chain + private key (`ring` provider, TLS 1.2 + 1.3); catches panics; records `BAD_CERTIFICATE_PEM` / `BAD_KEY_PEM` / `BAD_CONFIG` / `PANICKED` in handle. |
| `server_config_error(config) -> u32` | Returns sticky `u32` error code (`OK` = 0). |
| `server_config_error_text(config) -> &str` | Returns borrowed UTF-8 error text stored inside `ServerConfig`. |
| `client_config_new(roots_pem) -> ClientConfig` | Parses PEM root CAs into `RootCertStore` (`ring` provider, TLS 1.2 + 1.3, certificate verification always on); refuses empty/malformed PEM (`BAD_ROOTS`); catches panics. |
| `client_config_error(config) -> u32` | Returns sticky `u32` error code (`OK` = 0). |
| `client_config_error_text(config) -> &str` | Returns borrowed UTF-8 error text stored inside `ClientConfig`. |

### Session creation and sans-IO driving functions

| Symbol | Role & trust boundary |
|---|---|
| `session_new_server(config) -> Session` | Creates a `rustls::ServerConnection` from `ServerConfig`; fails with `CONFIG_FAILED` if config had an error. |
| `session_new_client(config, server_name) -> Session` | Parses `server_name` as `ServerName` (DNS or IP, else `BAD_SERVER_NAME`), creates `rustls::ClientConnection` verifying peer cert against `config` roots and `server_name`. |
| `session_feed(session, input) -> usize` | Feeds socket ciphertext into `read_tls` + `process_new_packets`. Wrapper computes `input.len() - rest.len()` so `result ≤ length input.now`. |
| `session_take_tls(session, out) -> usize` | Drains pending TLS records/alerts via `write_tls` into `out`. Wrapper returns `written.min(out.len())` so `result ≤ length out.old`. |
| `session_wants_write(session) -> bool` | Queries `connection.wants_write()` (including alerts queued on error). |
| `session_is_handshaking(session) -> bool` | Returns `false` if failed or handshake completed; otherwise `connection.is_handshaking()`. |
| `session_write_plain(session, data) -> usize` | Encrypts plaintext into `connection.writer()`. Returns `0` while handshaking, after `session_close`, or on error; clamps to `n.min(data.len())` so `result ≤ length data.now`. |
| `session_read_plain(session, out) -> usize` | Reads decrypted plaintext from `connection.reader()`; sets `closed` on clean EOF; clamps to `n.min(out.len())` so `result ≤ length out.old`. |
| `session_peer_closed(session) -> bool` | Returns whether peer sent `close_notify` and all prior plaintext was read. |
| `session_close(session)` | Marks session closing and queues `close_notify` alert. |
| `session_error(session) -> u32` | Returns sticky error code (`OK` = 0, else error or `PANICKED`). |
| `session_error_text(session) -> &str` | Returns borrowed UTF-8 error text stored inside `Session`. |
| `session_protocol_version(session) -> u16` | Returns negotiated wire version (`0x0304` for TLS 1.3, `0x0303` for TLS 1.2, `0` before negotiation/on failure). |

## What the verdict does not cover at all

- rustls, ring (C and assembly from BoringSSL, and Fiat-generated field arithmetic), webpki,
  Rust's std and the other crates in `rust/Cargo.lock`. They are linked into the image and
  trusted wholesale. Nothing in any theorem is about TLS being *correct*: that the handshake
  authenticates the peer, that records are confidential, or that certificate checks are right.
- The image link (rustc and the system linker), libc, and the shims and adapters.
  See THREAT_MODEL_DETAILS.md, "With foreign code".
- The socket shell (`tls/src/lib.rs`) and the server. They are Rust dialect: the
  recorded verified build proves them memory safe only ([docs/guarantees.md](../docs/guarantees.md)),
  the shell given the axioms above.
  Their behaviour is tested, not proved.
