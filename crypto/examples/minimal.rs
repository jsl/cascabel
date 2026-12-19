// The complete minimal example from USAGE.md, built and run by check-with-rattle.sh.
// An app declares its keys once; everything else (algorithms, nonces, encodings,
// comparisons) follows from the declaration.

use cascabel_crypto::{random, CryptoError, KeyDecl, PasswordHash, XKey, HmacKey};

fn run() -> Result<(), CryptoError> {
    // 1. Declare: what each key is for and which setting holds it.
    let cookies = KeyDecl::encrypt_cookies("session cookie", "COOKIE_KEY");
    let webhooks = KeyDecl::verify_webhooks("payment webhooks", "WEBHOOK_SECRET");
    let rows = [cookies.row(), webhooks.row()];
    if std::env::args().any(|a| a == "--review") {
        match cascabel_crypto_shell::review(&rows) {
            Ok(table) => print!("{}", table),
            Err(problem) => { eprintln!("{}", problem); std::process::exit(1); }
        }
        println!("{}", cascabel_crypto_shell::describe(&rows).1);
        return Ok(());
    }

    // 2. Load at start-up: a missing or malformed setting stops the app with a typed error.
    let cookie_key: XKey = random::load_xkey(&cookies)?;
    let webhook_key: HmacKey = random::load_hmac(&webhooks)?;

    // 3. Use. A cookie: sealed (encrypted and authenticated) to base64url, bound to its purpose.
    let cookie = cookie_key.seal_text(random::nonce()?, b"session v1", b"user=42")?;
    let back = cookie_key.open_text(b"session v1", &cookie)?;
    assert!(back == b"user=42");
    assert!(cookie_key.open_text(b"csrf v1", &cookie).is_err()); // another context: refused

    // A webhook: the provider's hex signature, checked in constant time.
    let body = b"{\"event\":\"paid\"}";
    let signature = webhook_key.sign(body).to_hex(); // what the provider would send
    assert!(webhook_key.verify_hex(body, &signature));
    assert!(!webhook_key.verify_hex(b"{\"event\":\"refunded\"}", &signature));

    // A password: hashed with a fresh salt; the stored text is all that is kept.
    let stored = PasswordHash::new(b"correct horse battery staple", random::salt()?);
    let parsed = PasswordHash::parse(stored.as_text())?;
    assert!(parsed.verify(b"correct horse battery staple") && !parsed.verify(b"wrong"));

    println!("cookie {} chars, webhook verified, password verified", cookie.len());
    Ok(())
}

fn main() {
    // A failure is reported by its stable code and message, never with a secret.
    if let Err(e) = run() {
        eprintln!("{}: {}", e.code(), e.message());
        std::process::exit(1);
    }
}
