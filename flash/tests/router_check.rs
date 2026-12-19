//! The flash library as the server uses it (`flash_router_check`): a router that declares
//! messages and an error page, driven in memory. It shows the wiring from this folder's
//! side; the server's own checks are `server_check --self-check` (server/src/tests_safety.rs).
//! Last line: `flash router check: N checks, M failed`.

use std::sync::RwLock;

use cascabel::cascabel_crypto::HmacKey;
use cascabel::{Catalogue, Cx, Error, ErrorKind, FlashEntry, FlashKey, FlashLevel, Html, Method, Request, Response, Router};

struct App;

fn messages() -> Catalogue {
    Catalogue::new(&[FlashEntry::new("saved", FlashLevel::Success, "Saved.")]).ok().expect("catalogue")
}

fn save(cx: &Cx, _app: &App) -> Result<Response, Error> {
    cx.flash_next(messages().key("saved").ok().expect("key"))?;
    Ok(Response::see_other(&cascabel::view::href("/")))
}

fn home(cx: &Cx, _app: &App) -> Result<Html, Error> {
    Ok(cx.flash_html())
}

fn fail(_cx: &Cx, _app: &App) -> Result<Html, Error> {
    Err(Error::internal("connection refused: postgres://admin:pw@db/app"))
}

fn main() {
    let key = FlashKey::new(HmacKey::new(b"flash router check key, at least 32 bytes long").ok().expect("key"));
    let router = Router::<App>::public()
        .flash_messages(messages(), key)
        .error_page(ErrorKind::Internal, cascabel::view::text("Our fault. Try again."))
        .public_post_read("/save", save)
        .public_page("/", home)
        .public_page("/fail", fail)
        .build()
        .ok()
        .expect("router");
    let state = RwLock::new(App);
    let (mut n, mut failed) = (0, 0);
    let mut check = |ok: bool, what: &str| {
        n += 1;
        if ok {
            println!("ok   {}", what);
        } else {
            failed += 1;
            println!("FAIL {}", what);
        }
    };
    let posted = router.handle(Request::new(Method::Post, "/save").with_header("Host", "localhost"), &state);
    let cookie = posted.flash_cookie().map(|c| String::from_utf8_lossy(c.as_bytes()).split(';').next().unwrap_or("").to_string()).unwrap_or_default();
    check(posted.status == 303 && cookie.starts_with("__Host-flash="), "a write sets the flash cookie on its redirect");
    let page = router.handle(Request::new(Method::Get, "/").with_header("Cookie", &cookie), &state);
    check(String::from_utf8_lossy(&page.body).contains("Saved."), "the next page shows the message");
    check(page.flash_cookie().map(|c| c.as_bytes().starts_with(b"__Host-flash=;")).unwrap_or(false), "and clears the cookie");
    let failed_page = router.handle(Request::new(Method::Get, "/fail"), &state);
    let body = String::from_utf8_lossy(&failed_page.body).to_string();
    check(failed_page.status == 500 && body == "Our fault. Try again.", "an internal error gets the declared page");
    check(!body.contains("postgres") && !body.contains("pw@"), "and none of its detail");
    println!("flash router check: {} checks, {} failed", n, failed);
    if failed > 0 {
        std::process::exit(1);
    }
}
