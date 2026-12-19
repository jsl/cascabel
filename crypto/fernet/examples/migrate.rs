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
