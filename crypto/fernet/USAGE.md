# cascabel_fernet: usage for app authors

**For:** reading data another stack stored as [Fernet](https://github.com/fernet/spec) tokens
(encrypted database fields, values in files, links it mailed out), writing that format back
while the data migrates, and round trips in tests. **Not for:** new data. Seal new values
with cascabel_crypto's `XKey` (XChaCha20-Poly1305). The AES in this crate is table-based
and **not constant time**: S-box lookups are indexed by secret bytes, so a process that can
time this one or share its CPU cache may learn the key. That is acceptable for reading and
migrating stored data on your own server, not for the framework's primary cipher.

## What you declare

One `FernetKeyDecl` per key list, beside your `KeyDecl`s:

| Constructor | Loads as | Algorithm | Setting holds |
|---|---|---|---|
| `FernetKeyDecl::read_legacy(name, SETTING)` | `FernetKeys` | Fernet: AES-128-CBC + HMAC-SHA-256 | one or more keys, comma-separated, newest first |

Each key is 32 bytes as **padded** base64url (44 characters ending in `=`), exactly as the
reference implementation's `Fernet.generate_key()` writes it. Any other spelling (no
padding, `+`/`/`, spaces) is refused at start-up with `fernet.bad_key`. The first key
encrypts; reading tries every key in order (the reference `MultiFernet`). To make a new key:
`random::generate_key_text()?`.

Keys are types: `FernetKey` and `FernetKeys` have no `Display`, `Debug`, `Clone` or accessor,
and every reading or writing call takes a `FernetKey`/`FernetKeys`, never key text. Key text
enters at three parsers only, which check it and return the typed key: `FernetKey::from_base64url`,
`load_list` and `FernetKeyDecl::load` (the shell's `load` reads the declared setting through the
last one). That is the same shape as cascabel_crypto's `Key::from_base64url`; an app should
reach keys through a declaration, not by calling the parsers itself. `cascabel_fernet_shell::review(&crypto_rows, &fernet_rows)`
checks that no name or setting is empty (`fernet.empty_declaration`) or used twice across both
kinds of declaration (`fernet.duplicate_declaration`) and returns one review table. A setting
that is unset or empty is `fernet.missing_setting`; one that is set but not UTF-8 is
`fernet.bad_key`.

## Reading and writing

| Call | Does |
|---|---|
| `keys.decrypt(token, Freshness::unchecked())` | plaintext of a stored token, any age (data at rest) |
| `keys.decrypt(token, clock.max_age(ttl))` | refuses a token older than `ttl` s, or more than 60 s in the future |
| `keys.encrypt(plaintext, random::iv()?, clock.now())` | a token under the newest key |
| `keys.rotate(token, freshness, random::iv()?)` | the token re-encrypted under the newest key, timestamp kept |

`decrypt` returns `Opened` (`plaintext()`, `into_plaintext()`, `issued_at()`). There is no
default for the age check: you write `unchecked()` or `max_age(..)`. The clock is injected
(`cascabel_fernet_shell::Clock`: `SystemClock`, `FixedClock` in tests), so a test chooses the time.
That injection is a convention, not a type guarantee: `Freshness::max_age(ttl, now)` and
`UnixTime::from_seconds` are public, so code can pass any `now` it likes without a `Clock`.
The types only force every read to state *some* age policy.

Reading checks, in order: canonical padded base64url, length (at least 73 bytes, whole
blocks), version byte 0x80, **the HMAC in constant time before any decryption**, then the
age, then AES-CBC and PKCS #7. The MAC comes before the age check (the spec puts it after),
so nothing is decided from an unauthenticated timestamp.

Errors: `FernetError::code()` (`fernet.forged`, `fernet.expired`, ...) and `log_message()`
are for logs and code; `public_message()` is **the same sentence for every token failure**
("the token is not valid"), so a response never says which check refused a token.

Differences from the reference implementation, all stricter: tokens with whitespace or
characters outside the alphabet are refused (Python's lenient base64 decoder drops them);
keys must be the canonical 44-character form.

## Complete example

This is `examples/migrate.rs`; `crypto/fernet/check-with-rattle.sh` builds it and runs it
with `--review`, with settings, without `LEGACY_FERNET_KEYS` (exit 1,
`fernet.missing_setting`) and with an unpadded key (exit 1, `fernet.bad_key`).

```rust
// The complete example from USAGE.md, built and run by check-with-rattle.sh: an app that
// inherited a database column encrypted with Fernet reads it, re-seals each value with its
// own at-rest key, and can still write the old format during the switch-over.
//
//   fernet_example --review        the key table a reviewer reads
//   fernet_example                 keys from LEGACY_FERNET_KEYS and FIELD_KEY
//   fernet_example --self-check    the same with keys made in the process (no settings)

use cascabel_crypto::{random as crypto_random, KeyDecl, XKey};
use cascabel_fernet::{random, FernetError, FernetKeyDecl, FernetKeys};
use cascabel_fernet_shell::{Clock, FixedClock, SystemClock};

/// Everything after loading: the migration step for one stored value.
fn migrate(legacy: &FernetKeys, field_key: &XKey, clock: &dyn Clock) -> Result<String, FernetError> {
    // A value as the old stack stored it (made here so the example is self-contained).
    let stored = legacy.encrypt(b"4111-xxxx-xxxx-1111", random::iv()?, clock.now());

    // 1. Read: canonical text, MAC (constant time) before decryption, age not checked
    //    because data at rest has no expiry.
    let opened = legacy.decrypt(&stored, cascabel_fernet::Freshness::unchecked())?;

    // 2. Re-seal with the app's own key (XChaCha20-Poly1305), bound to what the value is.
    let nonce = crypto_random::nonce().map_err(|_| FernetError::RandomUnavailable)?;
    let sealed = field_key.seal_text(nonce, b"customers.card_hint v2", opened.plaintext())
        .map_err(|_| FernetError::RandomUnavailable)?;
    let back = field_key.open_text(b"customers.card_hint v2", &sealed).map_err(|_| FernetError::Forged)?;
    assert!(back == opened.plaintext());

    // 3. Tokens with a lifetime (links the old stack mailed out): check the age.
    let link = legacy.encrypt(b"reset:42", random::iv()?, clock.now());
    assert!(legacy.decrypt(&link, clock.max_age(3600)).is_ok());
    let later = FixedClock(clock.now().seconds() + 7200);
    match legacy.decrypt(&link, later.max_age(3600)) {
        Err(e) => assert!(e.public_message() == "the token is not valid"), // what a caller sees
        Ok(_) => panic!("an expired link was accepted"),
    }

    // 4. Rotation: the old stack's key list, newest first; rotate rewrites under the newest.
    let rewritten = legacy.rotate(&stored, cascabel_fernet::Freshness::unchecked(), random::iv()?)?;
    Ok(format!("migrated 1 value ({} -> {} chars), rewrote 1 token ({} chars)", stored.len(), sealed.len(), rewritten.len()))
}

fn run() -> Result<(), String> {
    // Declare: each key, what for, and the setting it lives in.
    let legacy_decl = FernetKeyDecl::read_legacy("legacy card hints", "LEGACY_FERNET_KEYS");
    let field_decl = KeyDecl::encrypt_at_rest("card hints", "FIELD_KEY");
    let args: Vec<String> = std::env::args().collect();
    if args.iter().any(|a| a == "--review") {
        print!("{}", cascabel_fernet_shell::review(&[field_decl.row()], &[legacy_decl.row()])?);
        return Ok(());
    }
    let fail = |e: FernetError| format!("{}: {}", e.code(), e.log_message());
    let (legacy, field_key) = if args.iter().any(|a| a == "--self-check") {
        let a = random::generate_key_text().map_err(fail)?;
        let b = random::generate_key_text().map_err(fail)?;
        let value = format!("{},{}", String::from_utf8_lossy(&a), String::from_utf8_lossy(&b));
        let k = crypto_random::random_key().map_err(|e| e.code().to_string())?;
        (legacy_decl.load(value.as_bytes()).map_err(fail)?, field_decl.load(&k.to_base64url()).map_err(|e| e.code().to_string())?)
    } else {
        (cascabel_fernet_shell::load(&legacy_decl).map_err(fail)?,
         crypto_random::load_xkey(&field_decl).map_err(|e| format!("{}: {}", e.code(), e.message()))?)
    };
    let report = migrate(&legacy, &field_key, &SystemClock).map_err(fail)?;
    println!("{} with {} legacy key(s)", report, legacy.len());
    if args.iter().any(|a| a == "--self-check") {
        println!("fernet_example: 1 passed, 0 failed");
    }
    Ok(())
}

fn main() {
    if let Err(problem) = run() {
        eprintln!("{}", problem);
        std::process::exit(1);
    }
}
```

## What the compiler refuses (`broken/`, checked by `tools/agent/check`)

| Demo | Refused because |
|---|---|
| `reuse_iv.rs` | an `Iv` is moved into `encrypt`: one IV cannot encrypt twice |
| `fixed_iv.rs`, `iv_new.rs` | `Iv` has no public field or constructor: IVs come only from `random::iv()` |
| `print_key.rs`, `copy_key.rs` | `FernetKey` has no `Display` and no `clone` |
| `string_key.rs` | a rotation is built from `FernetKey`s, not from text |
| `no_freshness.rs` | `decrypt` has no default age check |
| `forge_time.rs` | `Freshness` is made only by `unchecked()` or `max_age(..)` |
| `raw_aes.rs` | the AES block cipher is crate-private: no unauthenticated decryption |

## Proved, tested, drafted

Nothing in this crate is proved yet; see `PROOF-STATUS.md`. Tested: FIPS-197 and
SP 800-38A vectors, the Fernet spec vectors, 460 differential cases from pyca/cryptography in
the self-check, a few thousand fresh random round trips in both directions in
`tests/cross_check.py`, every one-character change and truncation of a token, and 22 planted
bugs that the self-check must catch. Uses cascabel_crypto's proved `HmacKey::verify`
(constant-time compare) and canonical base64url decoder.

## Do not

- Do not use Fernet for new data or as a session or cookie format: use `XKey`.
- Do not show `code()` or `log_message()` to a caller; show `public_message()`.
- Do not strip or "fix" stored tokens before reading; a refused token is evidence to log.
- Do not read a TTL-bearing token with `Freshness::unchecked()`.
