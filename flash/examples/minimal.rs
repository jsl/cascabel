// The USAGE.md example: what an app declares for flash messages and error pages, and the two
// requests of a post-redirect-get. Built and run by tools/agent/check flash (`--demo`).
//
//   flash_example --review   the review tables (Markdown, then JSON)
//   flash_example --demo     a POST that sets "Saved.", then the GET that shows and clears it,
//                            with a random key made for this run
//   flash_example            the same with the key from the setting FLASH_KEY (32 bytes, base64url)
use cascabel_crypto::{random, HmacKey, KeyDecl};
use cascabel_flash::{
    describe_json, describe_markdown, set_cookie, take, Binding, Catalogue, Entry, ErrorKind, ErrorPages,
    FlashError, FlashKey, InternalError, Level,
};

// ---- Declarations -------------------------------------------------------------------------

/// Every message the app can flash. A message's index is its position: append, never reorder,
/// or a flash sealed just before a deploy shows the wrong text just after it.
fn messages() -> Result<Catalogue, FlashError> {
    Catalogue::new(&[
        Entry::new("saved", Level::Success, "Saved."),
        Entry::new("link_expired", Level::Error, "That link has expired. Ask for a new one."),
        Entry::new("signed_out", Level::Info, "You are signed out."),
    ])
}

/// The error pages: the shipped defaults, every one of them, with no override here.
fn error_pages() -> ErrorPages {
    ErrorPages::defaults()
}

/// The flash key's declaration (crypto's `sign_tokens`: HMAC-SHA-256, 32 bytes, base64url).
fn flash_key_decl() -> KeyDecl<HmacKey> {
    KeyDecl::sign_tokens("flash messages", "FLASH_KEY")
}

// ---- The two requests ---------------------------------------------------------------------

fn run(key: FlashKey, catalogue: Catalogue) -> Result<(), FlashError> {
    let saved = catalogue.key("saved")?; // resolved once, at start-up: a typo fails here
    let now = 1766000000;
    let session = Binding::session(b"the session nonce Access::identify gave");

    // POST /notes: the write succeeded; redirect with "Saved." for the next request.
    let flash = catalogue.one(now, saved)?;
    let cookie = set_cookie(&key, &flash, &session);
    println!("POST /notes -> 303, Set-Cookie: {}", String::from_utf8_lossy(cookie.as_bytes()));

    // GET /notes: the browser sends the cookie back. Read it, show it, clear it.
    let header = format!("theme=dark; {}", String::from_utf8_lossy(cookie.as_bytes()).split(';').next().unwrap_or(""));
    let taken = take(&key, &catalogue, Some(header.as_bytes()), &session, now + 1);
    let html = catalogue.render(taken.flash().as_ref());
    println!("GET /notes -> 200, shows: {}", String::from_utf8_lossy(html.as_bytes()));
    match taken.clearing() {
        Some(clear) => println!("GET /notes -> Set-Cookie: {}", String::from_utf8_lossy(clear.as_bytes())),
        None => println!("GET /notes -> nothing to clear"),
    }

    // The same cookie in another session shows nothing (and is still cleared).
    let elsewhere = take(&key, &catalogue, Some(header.as_bytes()), &Binding::session(b"someone else"), now + 1);
    println!("same cookie, other session -> shows {} message(s)", elsewhere.flash().map(|f| f.len()).unwrap_or(0));
    let _ = elsewhere.clearing();

    // An error: the server passes only the kind.
    let pages = error_pages();
    let failure = InternalError::new("db.down", b"connection refused (stays in the log)");
    let response = failure.respond(&pages);
    println!("internal error -> {} {} bytes, detail on the page: {}", response.status(), response.body().len(),
        String::from_utf8_lossy(response.body()).contains("connection refused"));
    let missing = pages.respond(ErrorKind::NotFound);
    println!("no route -> {}", missing.status());
    println!("flash example: ok");
    Ok(())
}

fn main() {
    let args: Vec<String> = std::env::args().collect();
    let catalogue = match messages() {
        Ok(c) => c,
        Err(e) => {
            eprintln!("{}: {}", e.code(), e.message());
            std::process::exit(1);
        }
    };
    if args.iter().any(|a| a == "--review") {
        println!("{}", String::from_utf8_lossy(&describe_markdown(&catalogue, &error_pages())));
        println!("{}", String::from_utf8_lossy(&describe_json(&catalogue, &error_pages())));
        return;
    }
    let mac = if args.iter().any(|a| a == "--demo") {
        match random::random_key() {
            Ok(k) => HmacKey::from_key(&k),
            Err(e) => {
                eprintln!("{}: {}", e.code(), e.message());
                std::process::exit(1);
            }
        }
    } else {
        match random::load_hmac(&flash_key_decl()) {
            Ok(k) => k,
            Err(e) => {
                eprintln!("{}: {}", e.code(), e.message());
                std::process::exit(1);
            }
        }
    };
    if let Err(e) = run(FlashKey::new(mac), catalogue) {
        eprintln!("{}: {}", e.code(), e.message());
        std::process::exit(1);
    }
}
