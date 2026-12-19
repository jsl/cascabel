# cascabel_crypto: usage for app authors

**For:** encrypting cookies and data at rest, signing tokens and links, verifying webhook
signatures, deriving keys from one master key, hashing passwords, random tokens. **Not for:**
TLS (terminate it in a reverse proxy; see `docs/crypto.md`), public-key signatures, or
choosing algorithms. Each purpose has exactly one algorithm.

## What you declare

One `KeyDecl` per key: its name, its purpose, and the setting (environment variable) holding it.

| Constructor | Loads as | Algorithm | Setting holds |
|---|---|---|---|
| `KeyDecl::encrypt_cookies(name, SETTING)` | `XKey` | XChaCha20-Poly1305 | 32 bytes, base64url |
| `KeyDecl::encrypt_at_rest(name, SETTING)` | `XKey` | XChaCha20-Poly1305 | 32 bytes, base64url |
| `KeyDecl::sign_tokens(name, SETTING)` | `HmacKey` | HMAC-SHA-256 | 32 bytes, base64url |
| `KeyDecl::verify_webhooks(name, SETTING)` | `HmacKey` | HMAC-SHA-256 | provider's secret, ≥ 16 bytes |
| `KeyDecl::derive_keys(name, SETTING)` | `Prk` | HKDF-SHA-256 | 32 bytes, base64url |
| `KeyDecl::encrypt_ephemeral(name)` | `FreshKey` → `SealingKey` | ChaCha20-Poly1305, counter nonce | nothing: random at start-up |

Make a key value once with `random::random_key()?.to_base64url()` and put it in the setting.

## Complete minimal example

This is `examples/minimal.rs`; `crypto/check-with-rattle.sh` builds and runs it.

```rust
use cascabel_crypto::{random, CryptoError, KeyDecl, PasswordHash, XKey, HmacKey};

fn run() -> Result<(), CryptoError> {
    let cookies = KeyDecl::encrypt_cookies("session cookie", "COOKIE_KEY");
    let webhooks = KeyDecl::verify_webhooks("payment webhooks", "WEBHOOK_SECRET");
    // `--review`: cascabel_crypto_shell::review(&[cookies.row(), webhooks.row()]) prints the table,
    // cascabel_crypto_shell::describe(..).1 the JSON.
    let cookie_key: XKey = random::load_xkey(&cookies)?;          // missing/malformed: typed error
    let webhook_key: HmacKey = random::load_hmac(&webhooks)?;

    let cookie = cookie_key.seal_text(random::nonce()?, b"session v1", b"user=42")?;
    let back = cookie_key.open_text(b"session v1", &cookie)?;    // Err(Forged) if changed
    assert!(back == b"user=42");

    let body = b"{\"event\":\"paid\"}";
    let signature = webhook_key.sign(body).to_hex();             // what the provider sends
    assert!(webhook_key.verify_hex(body, &signature));           // constant-time

    let stored = PasswordHash::new(b"correct horse battery staple", random::salt()?);
    assert!(PasswordHash::parse(stored.as_text())?.verify(b"correct horse battery staple"));
    Ok(())
}

fn main() {
    if let Err(e) = run() { eprintln!("{}: {}", e.code(), e.message()); std::process::exit(1); }
}
```

The review table it prints (`--review`):

```
| key | purpose | algorithm | source | key form |
|---|---|---|---|---|
| session cookie | encrypt cookies | XChaCha20-Poly1305 | setting `COOKIE_KEY` | 32 bytes, base64url |
| payment webhooks | verify webhooks | HMAC-SHA-256 | setting `WEBHOOK_SECRET` | the provider's secret, at least 16 bytes, as given |
```

Errors are `CryptoError` with stable codes: `crypto.bad_length`, `crypto.key_too_short`,
`crypto.not_canonical`, `crypto.forged`, `crypto.nonce_exhausted`, `crypto.too_long`,
`crypto.random_unavailable`, `crypto.weak_hash`, `crypto.missing_setting`,
`crypto.duplicate_declaration`. Match on the variant; log `code()`; never log a key.

## What the compiler refuses (`broken/`, checked by `check-with-rattle.sh`)

| You write | Rattle says |
|---|---|
| `tag_a == tag_b` | `` `Tag` doesn't implement `LoosePartialEq<Tag>` `` |
| `println!("{}", key)` | `` `Key<32>` doesn't implement `Display` `` |
| `key.clone()` | `` `Key<32>` has no method `clone` in scope `` |
| the same `nonce` passed to two `seal`s | `this value may have been moved` |
| `Nonce { bytes: [0; 24] }` | `` `Nonce` has no visible field `bytes` `` |
| `SealingKey::new(configured_key)` | ``expected `FreshKey`, found `Key<32>` `` |
| `let k: HmacKey = cookies.load(..)` | ``expected `HmacKey`, found `XKey` `` |

## Proved, tested, trusted

| Claim | Status |
|---|---|
| No out-of-bounds read, no overflow, every loop ends, in every plain module | proved (`bazel build //crypto:cascabel_crypto`, no axioms) |
| hex/base64/base64url encoders equal their specs; decoders accept only the encoder's output | proved |
| `ct_eq` is true exactly for equal bytes; it has no data-dependent branch | proved / by review |
| `SealingKey` nonce is `0000 ‖ counter`, counter +1 per seal, never wraps | proved |
| `XKey::seal` puts its nonce in front; sealed sizes | proved |
| SHA-2, HMAC, HKDF, PBKDF2, ChaCha20, Poly1305, AEADs compute the standard functions | tested: published vectors + 763 differential cases |
| `open(seal(m)) = m`; any changed byte, nonce, tag or context is refused | tested (every bit of every sealed value in the self-check), not proved |
| Timing: no secret-dependent branch or index in ChaCha20, Poly1305, `ct_eq` | by construction and review only |
| OS randomness (`getrandom`), reading settings | trusted (`src/random.rt`, Rust dialect) |

Details: `PROOF-STATUS.md`. Machine-readable: `status.json`.

## Do not

- Do not pick an algorithm: pick a purpose. Do not add a second key for one purpose "just in case".
- Do not compare tags, hashes or tokens with `==`; use `HmacKey::verify`/`verify_hex` or `ct_eq`.
- Do not use `SealingKey` for anything stored or sent beyond this process run; use `XKey`.
- Do not use one context string for two kinds of value: `b"session v1"` ≠ `b"csrf v1"`.
- Do not store a password, only `PasswordHash::as_text()`; do not lower the iteration count.
- Do not log `to_base64url()` of a key, or any setting value; log `CryptoError::code()`.
- Do not hand-roll TLS, RSA or ECDSA on top of this crate.
