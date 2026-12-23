//! Self-checks for request safety (`server_check --self-check`): typed error pages and the
//! internal detail kept out of responses, flash messages through the router, sessions revoked
//! by account epoch, the client address and trusted proxies, and automatic CSRF protection.
//! No socket; each check names what it shows.

use std::sync::RwLock;

use cascabel_authz::{Allowed, Hmac};
use cascabel_flash::{Catalogue, Entry, ErrorKind, FlashKey, Level, MessageKey};

use crate::access::{Access, Guard, PolicyDecl, SessionConfig, Who};
use crate::cx::Cx;
use crate::error::Error;
use crate::http::{Method, Request, Response};
use crate::pure::{HeaderName, Html};
use crate::push::Outbox;
use crate::router::Router;
use crate::view::{href, post_form, submit, text};

struct Checks {
    failures: Vec<String>,
    run: u32,
}

impl Checks {
    fn ok(&mut self, name: &str, ok: bool) {
        self.run += 1;
        if !ok {
            self.failures.push(name.to_string());
        }
    }
}

fn s(bytes: &[u8]) -> String {
    String::from_utf8_lossy(bytes).to_string()
}

pub struct App {
    pub count: u64,
}

pub const SECRET_DETAIL: &str = "state lock poisoned: password=hunter2 at /var/lib/app.db";

fn boom(_cx: &Cx, _s: &App) -> Result<Response, Error> {
    Err(Error::internal(SECRET_DETAIL))
}

fn boom_page(_cx: &Cx, _s: &App) -> Result<Html, Error> {
    Err(Error::new(502, SECRET_DETAIL))
}

fn busy(_cx: &Cx, _s: &App) -> Result<Response, Error> {
    Err(Error::unavailable(SECRET_DETAIL))
}

fn bad(_cx: &Cx, _s: &App) -> Result<Response, Error> {
    Err(Error::bad_request("title is empty"))
}

fn ok_page(_cx: &Cx, _s: &App) -> Result<Html, Error> {
    Ok(text("ok"))
}

fn flash_key() -> FlashKey {
    match cascabel_crypto::HmacKey::new(b"flash key for the request-safety self-check, 32+ bytes") {
        Ok(k) => FlashKey::new(k),
        Err(_) => panic!("flash key"),
    }
}

fn catalogue() -> Catalogue {
    match Catalogue::new(&[Entry::new("saved", Level::Success, "Saved."), Entry::new("welcome", Level::Info, "Welcome back.")]) {
        Ok(c) => c,
        Err(_) => panic!("catalogue"),
    }
}

fn saved() -> MessageKey {
    match catalogue().key("saved") {
        Ok(k) => k,
        Err(_) => panic!("saved"),
    }
}

fn welcome() -> MessageKey {
    match catalogue().key("welcome") {
        Ok(k) => k,
        Err(_) => panic!("welcome"),
    }
}

/// The `Set-Cookie` value of the flash cookie, as `name=value` (what a browser sends back).
fn flash_pair(response: &Response) -> Option<String> {
    response.flash_cookie().map(|c| s(c.as_bytes()).split(';').next().unwrap_or("").to_string())
}

fn session_pair(response: &Response) -> String {
    response.set_cookie().and_then(|v| v.split(';').next().map(|x| x.to_string())).unwrap_or_default()
}

pub fn self_check() -> Vec<String> {
    let mut c = Checks { failures: Vec::new(), run: 0 };
    error_pages(&mut c);
    flash_messages(&mut c);
    sessions_and_clients(&mut c);
    second_factor_gate(&mut c);
    csrf(&mut c);
    accept_and_vary(&mut c);
    singleton_content_type(&mut c);
    multipart_boundary_sharing(&mut c);
    multipart_part_names(&mut c);
    content_type_d2_d3(&mut c);
    response_framing(&mut c);
    response_header_ownership(&mut c);
    request_body_length(&mut c);
    fixed_response_wire_crosscheck(&mut c);
    http_error_formatter(&mut c);
    log_paths_and_route_pattern(&mut c);
    let mut out = c.failures;
    out.push(format!("#count {}", c.run));
    out
}

// ---------------------------------------------------------------- 1. typed error pages

fn error_pages(c: &mut Checks) {
    let state = RwLock::new(App { count: 0 });
    let router = Router::<App>::public()
        .public_get("/boom", boom)
        .public_page("/boom-page", boom_page)
        .public_get("/busy", busy)
        .public_get("/bad", bad)
        .public_page("/", ok_page)
        .build()
        .expect("error router");
    let get = |target: &str| router.handle(Request::new(Method::Get, target), &state);

    let r = get("/boom");
    let body = s(&r.body);
    c.ok("internal error: status 500", r.status == 500);
    c.ok("internal error: the declared Internal page", body.contains("Something went wrong") && body.starts_with("<!DOCTYPE html>"));
    c.ok("internal error: no detail in the body", !body.contains("poisoned") && !body.contains("hunter2") && !body.contains("app.db"));
    c.ok("internal error: page headers (CSP, no-store)", r.header_value(HeaderName::ContentSecurityPolicy).is_some() && r.header_value(HeaderName::CacheControl).as_deref() == Some("no-store"));

    let r = router.handle(Request::new(Method::Get, "/boom").with_header("Accept", "application/json"), &state);
    let body = s(&r.body);
    c.ok("internal error, JSON: {\"error\":{\"status\":500,\"code\":\"internal\"…}}", r.status == 500 && body.starts_with("{\"error\":{\"status\":500,\"code\":\"internal\""));
    c.ok("internal error, JSON: no detail", !body.contains("poisoned") && !body.contains("hunter2"));
    c.ok("internal error, JSON: application/json", r.header_value(HeaderName::ContentType).as_deref() == Some("application/json"));

    let r = get("/boom-page");
    c.ok("502 from a page: status kept, Internal page, no detail", r.status == 502 && s(&r.body).contains("Something went wrong") && !s(&r.body).contains("hunter2"));
    let r = get("/busy");
    c.ok("503: the Unavailable page, no detail", r.status == 503 && s(&r.body).contains("Temporarily unavailable") && !s(&r.body).contains("hunter2"));
    let r = get("/bad");
    c.ok("400: the client text, as written for the client", r.status == 400 && s(&r.body) == "title is empty");
    let r = get("/nowhere");
    c.ok("404: the NotFound page with the HTML CSP", r.status == 404 && s(&r.body).contains("Page not found") && r.header_value(HeaderName::ContentSecurityPolicy).is_some());
    let r = router.handle(Request::new(Method::Post, "/boom").with_header("Host", "localhost"), &state);
    c.ok("405: the MethodNotAllowed page and Allow", r.status == 405 && s(&r.body).contains("Method not allowed") && r.header_value(HeaderName::Allow).as_deref() == Some("GET, HEAD"));

    // The detail reaches the log only, cleaned: no CR/LF, cut, and the line has no query.
    let e = Error::internal("line one\r\nforged: line two");
    let line = e.log_line("GET /boom");
    c.ok("log line: the detail, with CR/LF replaced", line == "error 500 GET /boom: line one??forged: line two");
    let long = "x".repeat(1000);
    c.ok("log line: the detail is cut", Error::internal(&long).log_line("GET /").len() < 360);
    let mut q = Request::new(Method::Get, "/boom?token=abc123");
    q.headers.push(("Cookie".to_string(), "s=1".to_string()));
    c.ok("log line: the request part has no query string", !crate::server::format_request_log(&q).contains("abc123"));
    let quiet = Router::<App>::public().omit_log_paths().build().expect("quiet router");
    let ordinary = Router::<App>::public().build().expect("ordinary router");
    let sample = Request::new(Method::Post, "/private/sample?extra=1");
    c.ok("path logging defaults to query-free summaries", ordinary.request_log(&sample) == "POST /private/sample");
    c.ok("path omission covers unmatched targets", quiet.request_log(&sample) == "POST [redacted]");
    c.ok("internal error summary follows path omission", e.log_line(&quiet.request_log(&sample)).starts_with("error 500 POST [redacted]:"));
    c.ok("Error Debug: no internal detail", !format!("{:?}", Error::internal(SECRET_DETAIL)).contains("hunter2"));
    c.ok("Error::client_text of an internal error is empty", Error::internal(SECRET_DETAIL).client_text().is_empty() && Error::internal("x").is_internal());
    c.ok("Error::new(400, ..) keeps its client text", Error::new(400, "bad id").client_text() == "bad id" && !Error::new(400, "x").is_internal());

    // Response::from_error (requests that did not parse) uses the default pages too.
    let r = Response::from_error(&Error::new(500, SECRET_DETAIL));
    c.ok("Response::from_error: Internal page, no detail", r.status == 500 && !s(&r.body).contains("hunter2"));

    // An app overrides a page on the builder.
    let custom = Router::<App>::public()
        .error_page(ErrorKind::NotFound, text("<custom 404>"))
        .public_page("/", ok_page)
        .build()
        .expect("custom pages");
    let r = custom.handle(Request::new(Method::Get, "/missing"), &state);
    c.ok("error_page(NotFound, ..): the app's page, status 404", r.status == 404 && s(&r.body) == "&lt;custom 404&gt;");
}

// ---------------------------------------------------------------- 1b. flash messages

fn policy() -> PolicyDecl {
    PolicyDecl::new().roles(&["member"]).resource("note", &["view", "create"]).allow("note", "view", Who::Member).allow("note", "create", Who::Member)
}

pub fn test_access() -> Access {
    Access::new(policy(), SessionConfig::new(Hmac::new(b"session key for request-safety self-check!"), 3600)).expect("access")
}

fn sign_in(cx: &Cx, _s: &App) -> Result<Response, Error> {
    cx.flash_next(welcome())?;
    let cookie = cx.start_session(7, 1, "member")?;
    Ok(Response::see_other(&href("/")).with_session(cookie))
}

fn notes(cx: &Cx, _s: &App, _a: &Allowed) -> Result<Html, Error> {
    let mut page = cx.flash_html();
    page.push(post_form(&href("/notes"), vec![submit("Add")]));
    Ok(page)
}

fn quiet(_cx: &Cx, _s: &App, _a: &Allowed) -> Result<Response, Error> {
    Ok(Response::plain_text("no flash read here"))
}

fn add_note(cx: &Cx, s: &mut App, _a: &Allowed, _o: &mut Outbox) -> Result<Response, Error> {
    s.count += 1;
    cx.flash_next(saved())?;
    Ok(Response::see_other(&href("/")))
}

fn no_catalogue(cx: &Cx, _s: &App) -> Result<Response, Error> {
    cx.flash_next(saved())?;
    Ok(Response::plain_text("unreachable"))
}

/// The flash router: sign-in sets "Welcome back." bound to the NEW session; POST /notes sets
/// "Saved."; GET / reads and renders; GET /quiet reads nothing.
pub fn flash_router() -> Router<App> {
    Router::<App>::secure(test_access())
        .flash_messages(catalogue(), flash_key())
        .public_post_read("/login", sign_in)
        .page_for("/", Guard::new("note", "view"), notes)
        .get_for("/quiet", Guard::new("note", "view"), quiet)
        .post_for("/notes", Guard::new("note", "create"), add_note)
        .build()
        .expect("flash router")
}

fn flash_messages(c: &mut Checks) {
    let state = RwLock::new(App { count: 0 });
    let router = flash_router();
    let login = router.handle(Request::new(Method::Post, "/login").with_header("Host", "localhost"), &state);
    let session = session_pair(&login);
    let welcome_cookie = flash_pair(&login);
    c.ok("sign-in: 303 with a session and a flash cookie", login.status == 303 && !session.is_empty() && welcome_cookie.is_some());
    c.ok("flash cookie: __Host-flash, fixed attributes", login.flash_cookie().map(|f| s(f.as_bytes()).starts_with("__Host-flash=") && s(f.as_bytes()).ends_with("Secure; HttpOnly; SameSite=Lax")).unwrap_or(false));
    c.ok("flash response: Cache-Control no-store", login.header_value(HeaderName::CacheControl).as_deref() == Some("no-store"));
    let welcome_cookie = welcome_cookie.unwrap_or_default();
    let both = format!("{}; {}", session, welcome_cookie);

    // The flash set at sign-in is bound to the new session: it shows with that session.
    let page = router.handle(Request::new(Method::Get, "/").with_header("Cookie", &both), &state);
    c.ok("next page shows the flash once (bound to the session started with it)", s(&page.body).contains("Welcome back.") && s(&page.body).contains("role=\"status\""));
    c.ok("next page clears the flash cookie", page.flash_cookie().map(|f| s(f.as_bytes()).starts_with("__Host-flash=;")).unwrap_or(false));

    // The same cookie without the session (another browser, anonymous) opens to nothing.
    let anon = Router::<App>::secure(test_access()).flash_messages(catalogue(), flash_key()).public_page("/", |cx, _| Ok(cx.flash_html())).build().expect("anon router");
    let r = anon.handle(Request::new(Method::Get, "/").with_header("Cookie", &welcome_cookie), &state);
    c.ok("a session's flash cookie shows nothing without that session", !s(&r.body).contains("Welcome back."));

    // A handler that does not read the flash does not clear it (a script or asset GET).
    let r = router.handle(Request::new(Method::Get, "/quiet").with_header("Cookie", &both), &state);
    c.ok("a handler that reads no flash leaves the cookie alone", r.status == 200 && r.flash_cookie().is_none());

    // A write sets the next flash; the page after shows it.
    let token = router.access().and_then(|a| a.identify(&Request::new(Method::Get, "/").with_header("Cookie", &session), crate::access::now_seconds()).map(|i| a.csrf_token(&i))).unwrap_or_default();
    let post = router.handle(
        Request::new(Method::Post, "/notes")
            .with_header("Host", "localhost")
            .with_header("Cookie", &session)
            .with_header("X-Cascabel-Csrf", &token),
        &state,
    );
    let saved_cookie = flash_pair(&post).unwrap_or_default();
    c.ok("POST: 303 with a flash cookie", post.status == 303 && saved_cookie.starts_with("__Host-flash="));
    let page = router.handle(Request::new(Method::Get, "/").with_header("Cookie", &format!("{}; {}", session, saved_cookie)), &state);
    c.ok("the page after the write shows Saved.", s(&page.body).contains("Saved."));
    let tampered = format!("{}; {}0", session, saved_cookie);
    let page = router.handle(Request::new(Method::Get, "/").with_header("Cookie", &tampered), &state);
    c.ok("a changed flash cookie shows nothing", !s(&page.body).contains("Saved."));

    // flash_next on a router without a catalogue: a 500 page, the detail logged only.
    let bare = Router::<App>::public().public_get("/x", no_catalogue).build().expect("bare");
    let r = bare.handle(Request::new(Method::Get, "/x"), &state);
    c.ok("flash_next without flash_messages: 500 Internal page", r.status == 500 && !s(&r.body).contains("flash_messages"));
}

// ---------------------------------------------------------------- 2. sessions, client IP

/// The app state of the session checks: the account epoch a real app keeps in its database.
pub struct Epochs {
    pub epoch: RwLock<u64>,
}

fn epoch_current(state: &Epochs, principal: u64, epoch: u64) -> bool {
    principal == 7 && state.epoch.read().map(|e| *e == epoch).unwrap_or(false)
}

fn verified(epoch: u64) -> cascabel_accounts::Verified {
    match cascabel_accounts::Account::restore(7, true, epoch, 0, 0).and_then(|a| a.sign_in(cascabel_accounts::SignInPolicy::VerifiedOnly)) {
        Some(v) => v,
        None => panic!("verified"),
    }
}

fn sign_in_verified(cx: &Cx, s: &Epochs) -> Result<Response, Error> {
    let epoch = s.epoch.read().map(|e| *e).unwrap_or(0);
    let cookie = cx.start_session_verified(&verified(epoch), 1, "member")?;
    Ok(Response::see_other(&href("/")).with_session(cookie))
}

fn sign_in_plain(cx: &Cx, _s: &Epochs) -> Result<Response, Error> {
    let cookie = cx.start_session(7, 1, "member")?;
    Ok(Response::see_other(&href("/")).with_session(cookie))
}

fn whoami(cx: &Cx, _s: &Epochs, _a: &Allowed) -> Result<Response, Error> {
    Ok(Response::plain_text(&format!("principal {}", cx.subject().map(|x| x.principal()).unwrap_or(0))))
}

fn ip_of(cx: &Cx, _s: &Epochs) -> Result<Response, Error> {
    Ok(Response::plain_text(&cx.client_ip().map(|i| i.to_string()).unwrap_or_default()))
}

fn epoch_router(access: Access, checked: bool) -> Router<Epochs> {
    let b = Router::<Epochs>::secure(access)
        .public_post_read("/login", sign_in_verified)
        .public_post_read("/login-plain", sign_in_plain)
        .get_for("/me", Guard::new("note", "view"), whoami);
    let b = if checked { b.session_check(epoch_current) } else { b };
    b.build().expect("epoch router")
}

/// State of the gated router: the stored epoch and the router's gate key (an app gives the
/// key to its second-factor adapter; here a handler attests directly to drive the server).
pub struct GatedApp {
    pub epoch: RwLock<u64>,
    pub key: Option<crate::gate::GateKey>,
    /// A key handed out by another router's builder.
    pub foreign: Option<crate::gate::GateKey>,
}

fn gated_current(state: &GatedApp, principal: u64, epoch: u64) -> bool {
    principal == 7 && state.epoch.read().map(|e| *e == epoch).unwrap_or(false)
}

fn gated_epoch(s: &GatedApp) -> u64 {
    s.epoch.read().map(|e| *e).unwrap_or(0)
}

fn gated_password(cx: &Cx, s: &GatedApp) -> Result<Response, Error> {
    let cookie = cx.start_session_verified(&verified(gated_epoch(s)), 1, "member")?;
    Ok(Response::see_other(&href("/")).with_session(cookie))
}

fn gated_plain(cx: &Cx, _s: &GatedApp) -> Result<Response, Error> {
    let cookie = cx.start_session(7, 1, "member")?;
    Ok(Response::see_other(&href("/")).with_session(cookie))
}

fn gated_attested(cx: &Cx, s: &GatedApp) -> Result<Response, Error> {
    let key = match &s.key {
        Some(k) => k,
        None => return Err(Error::internal("no key")),
    };
    let cookie = cx.start_session_gated(key.attest(&verified(gated_epoch(s))), 1, "member")?;
    Ok(Response::see_other(&href("/")).with_session(cookie))
}

fn gated_foreign(cx: &Cx, s: &GatedApp) -> Result<Response, Error> {
    let key = match &s.foreign {
        Some(k) => k,
        None => return Err(Error::internal("no key")),
    };
    let cookie = cx.start_session_gated(key.attest(&verified(gated_epoch(s))), 1, "member")?;
    Ok(Response::see_other(&href("/")).with_session(cookie))
}

fn gated_whoami(cx: &Cx, _s: &GatedApp, _a: &Allowed) -> Result<Response, Error> {
    Ok(Response::plain_text(&format!("principal {}", cx.subject().map(|x| x.principal()).unwrap_or(0))))
}

fn gated_builder(access: Access) -> crate::secure::SecureBuilder<GatedApp> {
    Router::<GatedApp>::secure(access)
        .public_post_read("/login", gated_password)
        .public_post_read("/login-plain", gated_plain)
        .public_post_read("/login-gated", gated_attested)
        .public_post_read("/login-foreign", gated_foreign)
        .get_for("/me", Guard::new("note", "view"), gated_whoami)
}

/// The second-factor gate (`SecureBuilder::second_factor_gate`, `Cx::mint`): on a gated router
/// the password evidence and the plain start mint nothing (no cookie, no live session), the
/// gate's attestation does, a key of another router does not; without a gate the attestation
/// is refused; `build()` refuses a gate without a session check, and a second gate.
fn second_factor_gate(c: &mut Checks) {
    let (b, key) = gated_builder(test_access()).session_check(gated_current).second_factor_gate();
    let router = b.build().expect("gated router");
    let (other, foreign) = gated_builder(test_access()).session_check(gated_current).second_factor_gate();
    let _other = other.build().expect("other gated router");
    let state = RwLock::new(GatedApp { epoch: RwLock::new(3), key: Some(key), foreign: Some(foreign) });
    let live = |r: &Router<GatedApp>| r.access().map(|a| a.live_sessions()).unwrap_or(usize::MAX);
    let post = |r: &Router<GatedApp>, path: &str| r.handle(Request::new(Method::Post, path).with_header("Host", "localhost"), &state);
    let me = |r: &Router<GatedApp>, cookie: &str| r.handle(Request::new(Method::Get, "/me").with_header("Cookie", cookie), &state);

    let before = live(&router);
    let r = post(&router, "/login");
    c.ok("gate: start_session_verified on a gated router is 500 with no Set-Cookie", r.status == 500 && r.set_cookie().is_none());
    c.ok("gate: ...and registers no session", live(&router) == before && before == 0);
    let r = post(&router, "/login-plain");
    c.ok("gate: start_session on a gated router is 500 with no Set-Cookie, no session", r.status == 500 && r.set_cookie().is_none() && live(&router) == 0);
    let r = post(&router, "/login-foreign");
    c.ok("gate: a GatePassed made with another router's key is 500, no Set-Cookie, no session", r.status == 500 && r.set_cookie().is_none() && live(&router) == 0);
    let r = post(&router, "/login-gated");
    let cookie = session_pair(&r);
    c.ok("gate: the gate's attestation starts a session (303, cookie, one live session)", r.status == 303 && !cookie.is_empty() && live(&router) == 1);
    c.ok("gate: the router serves that session", s(&me(&router, &cookie).body) == "principal 7");
    if let Ok(state) = state.read() {
        if let Ok(mut e) = state.epoch.write() {
            *e = 4;
        }
    }
    c.ok("gate: a gated session carries the epoch (a reset ends it through the session check)", !s(&me(&router, &cookie).body).contains("principal 7"));

    // Without a gate: the attestation is refused; the password evidence works as before.
    let ungated = gated_builder(test_access()).session_check(gated_current).build().expect("ungated router");
    let r = post(&ungated, "/login-gated");
    c.ok("no gate: start_session_gated is 500, no Set-Cookie, no session", r.status == 500 && r.set_cookie().is_none() && live(&ungated) == 0);
    let r = post(&ungated, "/login");
    c.ok("no gate: start_session_verified starts a session as before", r.status == 303 && !session_pair(&r).is_empty() && live(&ungated) == 1);

    // The builder's checks.
    let (b, _k) = gated_builder(test_access()).second_factor_gate();
    let issues = b.build().err().unwrap_or_default();
    c.ok("gate: build() refuses a gate without a session check", issues.iter().any(|i| i == "second_factor_gate needs session_check"));
    let (b, _k1) = gated_builder(test_access()).session_check(gated_current).second_factor_gate();
    let (b, _k2) = b.second_factor_gate();
    let issues = b.build().err().unwrap_or_default();
    c.ok("gate: build() refuses a second gate declaration", issues.iter().any(|i| i == "second_factor_gate declared twice"));
}

fn sessions_and_clients(c: &mut Checks) {
    use crate::access::{epoch_nonce, nonce_epoch};
    c.ok("epoch nonce: 8 random bytes then the epoch, read back", nonce_epoch(&epoch_nonce(&[9u8; 8], 0x0102_0304_0506_0708)) == 0x0102_0304_0506_0708 && epoch_nonce(&[0u8; 8], 5).len() == 16);
    c.ok("epoch nonce: u64::MAX and 0 round-trip", nonce_epoch(&epoch_nonce(&[1u8; 8], u64::MAX)) == u64::MAX && nonce_epoch(&epoch_nonce(&[1u8; 8], 0)) == 0);

    let state = RwLock::new(Epochs { epoch: RwLock::new(3) });
    let router = epoch_router(test_access(), true);
    let login = |r: &Router<Epochs>, path: &str| r.handle(Request::new(Method::Post, path).with_header("Host", "localhost"), &state);
    let me = |r: &Router<Epochs>, cookie: &str| r.handle(Request::new(Method::Get, "/me").with_header("Cookie", cookie), &state);

    let first = session_pair(&login(&router, "/login"));
    let second = session_pair(&login(&router, "/login"));
    c.ok("start_session_verified: two sessions of one user", !first.is_empty() && !second.is_empty() && first != second);
    c.ok("both sessions are current", s(&me(&router, &first).body) == "principal 7" && s(&me(&router, &second).body) == "principal 7");
    let plain = login(&router, "/login-plain");
    c.ok("with a session check, plain start_session is refused (500, logged)", plain.status == 500 && plain.set_cookie().is_none());

    // A reset moves the stored epoch: both sessions are refused on their next request.
    if let Ok(state) = state.read() {
        if let Ok(mut e) = state.epoch.write() {
            *e = 4;
        }
    }
    let r1 = me(&router, &first);
    let r2 = me(&router, &second);
    c.ok("after the epoch moves, the first session is refused", r1.status == 403 || r1.status == 401 || r1.status == 303);
    c.ok("after the epoch moves, the second session is refused", r2.status == 403 || r2.status == 401 || r2.status == 303);
    c.ok("a refused session stays refused (no principal)", !s(&me(&router, &first).body).contains("principal 7"));

    // Another worker (its own live registry, the same key) that never saw the reset: the
    // session it started before is refused by the check alone.
    let worker = epoch_router(test_access(), true);
    if let Ok(state) = state.read() {
        if let Ok(mut e) = state.epoch.write() {
            *e = 10;
        }
    }
    let on_worker = session_pair(&login(&worker, "/login"));
    c.ok("worker B: a session at epoch 10 is current", s(&me(&worker, &on_worker).body) == "principal 7");
    if let Ok(state) = state.read() {
        if let Ok(mut e) = state.epoch.write() {
            *e = 11;
        }
    }
    c.ok("worker B: the reset happened elsewhere; its session is refused", !s(&me(&worker, &on_worker).body).contains("principal 7"));
    // Control: the same sequence without a session check keeps the session (what the check adds).
    let unchecked = epoch_router(test_access(), false);
    let kept = session_pair(&login(&unchecked, "/login"));
    if let Ok(state) = state.read() {
        if let Ok(mut e) = state.epoch.write() {
            *e = 12;
        }
    }
    c.ok("control: without session_check the old session would still be served", s(&me(&unchecked, &kept).body) == "principal 7");

    // revoke_principal ends this process's sessions of one user older than an epoch.
    let access = std::sync::Arc::new(test_access());
    let a = access.start(None, 7, 1, 0, crate::access::now_seconds(), Some(1));
    let b = access.start(None, 8, 1, 0, crate::access::now_seconds(), Some(1));
    let n = access.revoke_principal(7, Some(2));
    let alive = |cookie: &crate::access::SessionCookie| {
        let pair = s(cookie.value().as_bytes()).split(';').next().unwrap_or("").to_string();
        access.identify(&Request::new(Method::Get, "/").with_header("Cookie", &pair), crate::access::now_seconds()).is_some()
    };
    c.ok("revoke_principal(7): user 7's session ended, user 8's kept", n == 1 && !alive(&a) && alive(&b));

    // The client address: the TCP peer, unless the peer is a declared proxy.
    use std::net::IpAddr;
    let peer: IpAddr = "10.0.0.2".parse().expect("ip");
    let client: IpAddr = "203.0.113.9".parse().expect("ip");
    let plain_router = Router::<Epochs>::public().public_get("/ip", ip_of).build().expect("ip router");
    let r = plain_router.handle(Request::new(Method::Get, "/ip").with_peer(peer).with_header("X-Forwarded-For", "198.51.100.1"), &state);
    c.ok("no trusted proxy: X-Forwarded-For is ignored, the peer is the client", s(&r.body) == "10.0.0.2");
    let proxied = Router::<Epochs>::public().trusted_proxies(&["10.0.0.2", "10.0.0.3"]).public_get("/ip", ip_of).build().expect("proxied");
    let r = proxied.handle(Request::new(Method::Get, "/ip").with_peer(peer).with_header("X-Forwarded-For", "198.51.100.1, 203.0.113.9, 10.0.0.3"), &state);
    c.ok("trusted proxies: the rightmost hop they did not add (a client-set left part is ignored)", s(&r.body) == "203.0.113.9");
    let r = proxied.handle(Request::new(Method::Get, "/ip").with_peer(client).with_header("X-Forwarded-For", "198.51.100.1"), &state);
    c.ok("a peer that is not a declared proxy: its header is ignored", s(&r.body) == "203.0.113.9");
    let r = proxied.handle(Request::new(Method::Get, "/ip").with_peer(peer).with_header("X-Forwarded-For", "nonsense"), &state);
    c.ok("a hop that is not an address: the proxy itself", s(&r.body) == "10.0.0.2");
    let r = proxied.handle(Request::new(Method::Get, "/ip").with_peer(peer).with_header("X-Forwarded-For", "[2001:db8::1]:443"), &state);
    c.ok("an IPv6 hop with a port", s(&r.body) == "2001:db8::1");
    c.ok("ip_halves: IPv4 as ::ffff:a.b.c.d", crate::http::ip_halves(Some(client)) == (0, 0x0000_ffff_cb00_7109));
    c.ok("trusted_proxies with a non-address stops build()", Router::<Epochs>::public().trusted_proxies(&["proxy.local"]).public_get("/ip", ip_of).build().is_err());

    // json_text: a library's JSON reply, with Retry-After on a refusal.
    match Response::json_text(429, "{\"ok\":false,\"error\":\"slow_down\"}", Some(60)) {
        Ok(r) => c.ok("json_text: 429, application/json, Retry-After: 60, no-store", r.status == 429 && r.header_value(HeaderName::ContentType).as_deref() == Some("application/json") && r.header_named("Retry-After").as_deref() == Some("60") && r.header_value(HeaderName::CacheControl).as_deref() == Some("no-store")),
        Err(_) => c.ok("json_text: 429", false),
    }
    c.ok("json_text: a body that is not JSON is refused", Response::json_text(200, "<b>hi</b>", None).is_err());
}

// ---------------------------------------------------------------- 3. CSRF

fn csrf_page(_cx: &Cx, _s: &App, _a: &Allowed) -> Result<Html, Error> {
    Ok(crate::view::document(
        "notes",
        vec![],
        vec![
            post_form(&href("/notes"), vec![submit("Add")]),
            crate::view::get_form(&href("/search"), vec![submit("Search")]),
            text("<form method=\"post\"> in text is escaped"),
        ],
    ))
}

fn echo_body(cx: &Cx, _s: &mut App, _a: &Allowed, _o: &mut Outbox) -> Result<Response, Error> {
    Ok(Response::plain_text(&s(&cx.request().body)))
}

fn echo_public(cx: &Cx, _s: &App) -> Result<Response, Error> {
    Ok(Response::plain_text(&s(&cx.request().body)))
}

fn csrf_router() -> crate::secure::SecureBuilder<App> {
    Router::<App>::secure(test_access())
        .public_post_read("/login", sign_in_page)
        .page_for("/", Guard::new("note", "view"), csrf_page)
        .post_for("/notes", Guard::new("note", "create"), echo_body)
        .post_for("/hook", Guard::new("note", "create"), echo_body)
        .public_post_read("/public", echo_public)
}

/// Signs in and renders a form in the same response (the token of the NEW session).
fn sign_in_page(cx: &Cx, _s: &App) -> Result<Response, Error> {
    let cookie = cx.start_session(7, 1, "member")?;
    Ok(Response::html(post_form(&href("/notes"), vec![submit("Add")])).with_session(cookie))
}

fn csrf(c: &mut Checks) {
    let state = RwLock::new(App { count: 0 });
    let router = csrf_router().build().expect("csrf router");
    let login = router.handle(Request::new(Method::Post, "/login").with_header("Host", "localhost"), &state);
    let session = session_pair(&login);
    let token = router
        .access()
        .and_then(|a| a.identify(&Request::new(Method::Get, "/").with_header("Cookie", &session), crate::access::now_seconds()).map(|i| a.csrf_token(&i)))
        .unwrap_or_default();
    c.ok("a sign-in response's form carries the new session's token", s(&login.body).contains(&format!("<input type=\"hidden\" name=\"_csrf\" value=\"{}\">", token)) && token.len() == 64);

    let page = router.handle(Request::new(Method::Get, "/").with_header("Cookie", &session), &state);
    let html = s(&page.body);
    let field = format!("<input type=\"hidden\" name=\"_csrf\" value=\"{}\">", token);
    c.ok("session page: the POST form gets the hidden field as its first child", html.contains(&format!("action=\"/notes\">{}", field)) || html.contains(&format!("method=\"post\">{}", field)));
    c.ok("session page: exactly one field (the GET form gets none, escaped text is not a form)", html.matches("name=\"_csrf\"").count() == 1);
    c.ok("session page: <meta name=\"cascabel-csrf\"> in <head>", html.contains(&format!("<head><meta name=\"cascabel-csrf\" content=\"{}\">", token)));
    let anon = Router::<App>::secure(test_access()).public_page("/", |_, _| Ok(post_form(&href("/x"), vec![submit("Go")]))).build().expect("anon");
    let r = anon.handle(Request::new(Method::Get, "/"), &state);
    c.ok("an anonymous page gets no token", !s(&r.body).contains("_csrf"));

    let post = |body: &str, content_type: &str, header: Option<&str>, path: &str, cookie: &str| {
        let mut r = Request::new(Method::Post, path).with_header("Host", "localhost").with_header("Content-Type", content_type).with_body(body.as_bytes());
        if !cookie.is_empty() {
            r = r.with_header("Cookie", cookie);
        }
        if let Some(h) = header {
            r = r.with_header("X-Cascabel-Csrf", h);
        }
        router.handle(r, &state)
    };
    let form = "application/x-www-form-urlencoded";
    let r = post("title=hi", form, None, "/notes", &session);
    c.ok("a session POST without the token: 403", r.status == 403);
    let r = post(&format!("title=hi&_csrf={}", "0".repeat(64)), form, None, "/notes", &session);
    c.ok("a session POST with a wrong token: 403", r.status == 403);
    let r = post(&format!("title=hi&_csrf={}&b=2", token), form, None, "/notes", &session);
    c.ok("the form field: accepted, and the handler's body has no _csrf", r.status == 200 && s(&r.body) == "title=hi&b=2");
    let r = post(&format!("%5Fcsrf={}&title=hi&_csrf=x", token), form, None, "/notes", &session);
    c.ok("an encoded %5Fcsrf key is the field too, and every copy is stripped", r.status == 200 && s(&r.body) == "title=hi");
    let r = post("title=hi", form, Some(&token), "/notes", &session);
    c.ok("the X-Cascabel-Csrf header: accepted", r.status == 200 && s(&r.body) == "title=hi");
    let r = post(&format!("_csrf={}&x=1", token), form, None, "/public", "");
    c.ok("anonymous POST: no token needed, but the field is stripped all the same", r.status == 200 && s(&r.body) == "x=1");

    let boundary = "XyZ";
    let multipart = format!(
        "--{b}\r\nContent-Disposition: form-data; name=\"_csrf\"\r\n\r\n{t}\r\n--{b}\r\nContent-Disposition: form-data; name=\"file\"; filename=\"a.txt\"\r\nContent-Type: text/plain\r\n\r\nhello\r\n--{b}--\r\n",
        b = boundary,
        t = token
    );
    let r = post(&multipart, &format!("multipart/form-data; boundary={}", boundary), None, "/notes", &session);
    let body = s(&r.body);
    c.ok("multipart: the _csrf part is accepted", r.status == 200);
    c.ok("multipart: the handler's body has no _csrf part, the file part intact", !body.contains("_csrf") && !body.contains(&token) && body.contains("filename=\"a.txt\"") && body.contains("hello") && body.starts_with("--XyZ\r\n") && body.ends_with("--XyZ--\r\n"));

    // The opt-out is per route, loud, and shown in the registration table.
    let b = csrf_router().dangerously_skip_csrf("/hook");
    let table = crate::secure::registration_table(b.table());
    c.ok("dangerously_skip_csrf is in the registration table", table.contains("`/hook` | note.create (dangerously_skip_csrf)") || table.contains("/hook` | ") && table.contains("(dangerously_skip_csrf)"));
    let hooked = b.build().expect("hook router");
    let login = hooked.handle(Request::new(Method::Post, "/login").with_header("Host", "localhost"), &state);
    let sess = session_pair(&login);
    let r = hooked.handle(Request::new(Method::Post, "/hook").with_header("Host", "localhost").with_header("Cookie", &sess).with_header("Content-Type", form).with_body(b"x=1"), &state);
    c.ok("dangerously_skip_csrf: that route takes a session POST without a token", r.status == 200);
    let r = hooked.handle(Request::new(Method::Post, "/notes").with_header("Host", "localhost").with_header("Cookie", &sess).with_header("Content-Type", form).with_body(b"x=1"), &state);
    c.ok("dangerously_skip_csrf: other routes still need it", r.status == 403);
    c.ok("dangerously_skip_csrf on a path with no write route stops build()", csrf_router().dangerously_skip_csrf("/nowhere").build().is_err());

    // The insertion on its own.
    let out = s(&crate::csrf::insert_token(b"<html><head><title>t</title></head><body><form method=\"post\" action=\"/a\"><button>x</button></form><form action=\"/s\"></form></body></html>", "T"));
    c.ok("insert_token: meta after <head>, field in the POST form only", out == "<html><head><meta name=\"cascabel-csrf\" content=\"T\"><title>t</title></head><body><form method=\"post\" action=\"/a\"><input type=\"hidden\" name=\"_csrf\" value=\"T\"><button>x</button></form><form action=\"/s\"></form></body></html>");
    c.ok("strip_body: another content type is left alone", crate::csrf::strip_body("application/json", b"{\"_csrf\":1}".to_vec()) == b"{\"_csrf\":1}".to_vec());
}

// ---------------------------------------------------------------- 6. Accept negotiation & Vary merging

fn count_vary(r: &Response) -> usize {
    let wanted = crate::pure::header_name(HeaderName::Vary);
    r.headers.iter().filter(|(k, _)| crate::pure::header_name(*k) == wanted).count()
}

fn accept_and_vary(c: &mut Checks) {
    let state = RwLock::new(App { count: 0 });
    let router = Router::<App>::public()
        .public_get("/boom", boom)
        .public_get("/bad", bad)
        .public_page("/", ok_page)
        .build()
        .expect("accept router");

    let is_json = |r: &Response| r.header_value(HeaderName::ContentType).as_deref() == Some("application/json");
    let is_plain = |r: &Response| r.header_value(HeaderName::ContentType).as_deref() == Some("text/plain; charset=utf-8");
    let is_html = |r: &Response| r.header_value(HeaderName::ContentType).as_deref() == Some("text/html; charset=utf-8");

    let req_with = |path: &str, accepts: &[&str]| {
        let mut req = Request::new(Method::Get, path).with_header("Host", "localhost");
        for a in accepts.iter() {
            req.headers.push(("Accept".to_string(), a.to_string()));
        }
        req
    };

    // Unmapped 400: text/plain fallback when non-JSON, emits Vary: Accept because not no-store.
    let r = router.handle(req_with("/bad", &[]), &state);
    c.ok("400 absent Accept: text/plain + Vary: Accept", r.status == 400 && is_plain(&r) && s(&r.body) == "title is empty" && r.header_value(HeaderName::Vary).as_deref() == Some("Accept") && count_vary(&r) == 1);

    let r = router.handle(req_with("/bad", &[""]), &state);
    c.ok("400 empty Accept: text/plain + Vary: Accept", r.status == 400 && is_plain(&r) && r.header_value(HeaderName::Vary).as_deref() == Some("Accept"));

    let r = router.handle(req_with("/bad", &[", ,"]), &state);
    c.ok("400 comma-only Accept: text/plain + Vary: Accept", r.status == 400 && is_plain(&r) && r.header_value(HeaderName::Vary).as_deref() == Some("Accept"));

    let r = router.handle(req_with("/bad", &["application/json"]), &state);
    c.ok("400 Accept json: JSON + Vary: Accept", r.status == 400 && is_json(&r) && s(&r.body) == "{\"error\":{\"status\":400,\"code\":\"bad_request\",\"message\":\"title is empty\"}}" && r.header_value(HeaderName::Vary).as_deref() == Some("Accept"));

    // Unmapped 421 bad Host: text/plain fallback + Vary: Accept.
    let r = router.handle(Request::new(Method::Get, "/").with_header("Host", "evil.example"), &state);
    c.ok("421 bad Host absent Accept: text/plain + Vary: Accept", r.status == 421 && is_plain(&r) && r.header_value(HeaderName::Vary).as_deref() == Some("Accept"));

    // Content-Type: application/json forces JSON without consulting Accept (no Vary: Accept).
    let r = router.handle(
        Request::new(Method::Get, "/bad")
            .with_header("Host", "localhost")
            .with_header("Content-Type", "application/json")
            .with_header("Accept", "text/html"),
        &state,
    );
    c.ok("400 Content-Type json forces JSON, no Vary: Accept", r.status == 400 && is_json(&r) && r.header_value(HeaderName::Vary).is_none());

    let r = router.handle(
        Request::new(Method::Get, "/bad")
            .with_header("Host", "localhost")
            .with_header("Content-Type", "application/json; charset=utf-8")
            .with_header("Accept", "text/html"),
        &state,
    );
    c.ok("400 Content-Type json+charset forces JSON, no Vary: Accept", r.status == 400 && is_json(&r) && r.header_value(HeaderName::Vary).is_none());

    // Mapped error pages (404, 403, 500) send Cache-Control: no-store -> no Vary: Accept.
    let r = router.handle(req_with("/nowhere", &[]), &state);
    c.ok("404 HTML no-store -> no Vary: Accept", r.status == 404 && is_html(&r) && r.header_value(HeaderName::CacheControl).as_deref() == Some("no-store") && r.header_value(HeaderName::Vary).is_none());
    let r = router.handle(req_with("/nowhere", &["application/json"]), &state);
    c.ok("404 JSON no-store -> no Vary: Accept", r.status == 404 && is_json(&r) && r.header_value(HeaderName::CacheControl).as_deref() == Some("no-store") && r.header_value(HeaderName::Vary).is_none());
    let r = router.handle(req_with("/boom", &["application/json"]), &state);
    c.ok("500 JSON no-store -> no Vary: Accept", r.status == 500 && is_json(&r) && r.header_value(HeaderName::Vary).is_none());
    let r = router.handle(
        Request::new(Method::Post, "/boom")
            .with_header("Host", "localhost")
            .with_header("Accept", "text/html;q=0, */*;q=1"),
        &state,
    );
    c.ok("405 with html excluded -> JSON 405 + Allow, no Vary: Accept", r.status == 405 && is_json(&r) && r.header_value(HeaderName::Allow).as_deref() == Some("GET, HEAD") && r.header_value(HeaderName::Vary).is_none());

    // q=0 exclusions in both orders.
    for hdr in ["application/json;q=0, */*;q=1", "*/*;q=1, application/json;q=0"] {
        let r = router.handle(req_with("/boom", &[hdr]), &state);
        c.ok(&format!("500 q=0 json excluded ({}): HTML", hdr), r.status == 500 && is_html(&r));
        let r = router.handle(req_with("/bad", &[hdr]), &state);
        c.ok(&format!("400 q=0 json excluded ({}): plain + Vary", hdr), r.status == 400 && is_plain(&r) && r.header_value(HeaderName::Vary).as_deref() == Some("Accept"));
    }
    for hdr in ["text/html;q=0, */*;q=1", "*/*;q=1, text/html;q=0"] {
        let r = router.handle(req_with("/boom", &[hdr]), &state);
        c.ok(&format!("500 q=0 html excluded ({}): JSON", hdr), r.status == 500 && is_json(&r));
        let r = router.handle(req_with("/bad", &[hdr]), &state);
        c.ok(&format!("400 q=0 html excluded ({}): JSON + Vary", hdr), r.status == 400 && is_json(&r) && r.header_value(HeaderName::Vary).as_deref() == Some("Accept"));
    }

    // Unequal weights & deterministic ties / specificity.
    let r = router.handle(req_with("/boom", &["text/html;q=0.5, application/json;q=0.9"]), &state);
    c.ok("500 unequal q: json 0.9 > html 0.5", r.status == 500 && is_json(&r));
    let r = router.handle(req_with("/boom", &["text/html;q=0.9, application/json;q=0.5"]), &state);
    c.ok("500 unequal q: html 0.9 > json 0.5", r.status == 500 && is_html(&r));
    let r = router.handle(req_with("/boom", &["application/json;q=0.8, text/html;q=0.8"]), &state);
    c.ok("500 tie q=0.8: html wins (index 0)", r.status == 500 && is_html(&r));
    let r = router.handle(req_with("/boom", &["application/json, */*"]), &state);
    c.ok("500 specificity: json beats */*", r.status == 500 && is_json(&r));

    // Multiple Accept headers combined in wire order.
    let r = router.handle(req_with("/boom", &["text/plain", "application/json"]), &state);
    c.ok("500 multi-Accept lines: text/plain + json -> JSON", r.status == 500 && is_json(&r));
    let r = router.handle(req_with("/bad", &["text/plain", "application/json"]), &state);
    c.ok("400 multi-Accept lines: text/plain + json -> JSON + Vary", r.status == 400 && is_json(&r) && r.header_value(HeaderName::Vary).as_deref() == Some("Accept"));
    let r = router.handle(req_with("/boom", &["application/json;q=0", "*/*;q=1"]), &state);
    c.ok("500 multi-Accept lines: json q=0 + */* -> HTML", r.status == 500 && is_html(&r));
    let r = router.handle(req_with("/boom", &["text/html;q=0", "*/*;q=1"]), &state);
    c.ok("500 multi-Accept lines: html q=0 + */* -> JSON", r.status == 500 && is_json(&r));

    // Exact byte-budget boundaries (MAX_HEADER_BYTES = 4096): 4096 accepted, 4097 rejected.
    let exact_4096 = format!("{}{}", " ".repeat(4096 - 16), "application/json");
    let over_4097 = format!("{}{}", " ".repeat(4097 - 16), "application/json");
    let r = router.handle(req_with("/boom", &[&exact_4096]), &state);
    c.ok("500 single Accept exact 4096 bytes -> selects JSON", r.status == 500 && is_json(&r));
    let r = router.handle(req_with("/boom", &[&over_4097]), &state);
    c.ok("500 single Accept 4097 bytes -> safe fallback (500 HTML)", r.status == 500 && is_html(&r));

    let ml_p1 = " ".repeat(2047);
    let ml_p2_4096 = format!("{}{}", " ".repeat(2047 - 16), "application/json");
    let ml_p2_4097 = format!("{}{}", " ".repeat(2048 - 16), "application/json");
    let r = router.handle(req_with("/boom", &[&ml_p1, &ml_p2_4096]), &state);
    c.ok("500 multi-Accept exact 4096 bytes -> selects JSON", r.status == 500 && is_json(&r));
    let r = router.handle(req_with("/boom", &[&ml_p1, &ml_p2_4097]), &state);
    c.ok("500 multi-Accept 4097 bytes -> safe fallback (500 HTML)", r.status == 500 && is_html(&r));

    // Multi-line empty Accept handling.
    let r = router.handle(req_with("/bad", &["", ""]), &state);
    c.ok("400 multi-Accept empty lines -> text/plain + Vary: Accept", r.status == 400 && is_plain(&r) && r.header_value(HeaderName::Vary).as_deref() == Some("Accept"));
    let r = router.handle(req_with("/boom", &["application/json", ""]), &state);
    c.ok("500 multi-Accept json + empty line -> JSON", r.status == 500 && is_json(&r));

    // Exact range-budget boundaries (MAX_RANGES = 64): 64 accepted, 65 rejected.
    let mut exact_64 = Vec::new();
    for i in 0..63 {
        exact_64.push(format!("a/x{}", i));
    }
    exact_64.push("application/json".to_string());
    let s_64 = exact_64.join(", ");
    let mut over_65 = Vec::new();
    for i in 0..64 {
        over_65.push(format!("a/x{}", i));
    }
    over_65.push("application/json".to_string());
    let s_65 = over_65.join(", ");
    let r = router.handle(req_with("/boom", &[&s_64]), &state);
    c.ok("500 Accept exact 64 ranges -> selects JSON", r.status == 500 && is_json(&r));
    let r = router.handle(req_with("/boom", &[&s_65]), &state);
    c.ok("500 Accept 65 ranges -> safe fallback (500 HTML)", r.status == 500 && is_html(&r));

    // Aggregate byte cap (> MAX_HEADER_BYTES = 4096) across multiple lines -> safe fallback.
    let mut part1 = String::new();
    while part1.len() < 2048 {
        if !part1.is_empty() { part1.push_str(", "); }
        part1.push_str("a/b");
    }
    let part2 = format!("{}, application/json", "c/d, ".repeat(410));
    let r = router.handle(req_with("/boom", &[&part1, &part2]), &state);
    c.ok("500 multi-Accept > 4096 bytes -> safe fallback (500 HTML)", r.status == 500 && is_html(&r));

    // Single header > 4096 bytes -> safe fallback.
    let too_long = format!("{}, application/json", "a/b, ".repeat(820));
    let r = router.handle(req_with("/boom", &[&too_long]), &state);
    c.ok("500 single Accept > 4096 bytes -> safe fallback (500 HTML)", r.status == 500 && is_html(&r));

    // Aggregate range cap (> MAX_RANGES = 64) across multiple lines -> safe fallback.
    let mut r1 = Vec::new();
    let mut r2 = Vec::new();
    for i in 0..35 {
        r1.push(format!("a/x{}", i));
        r2.push(format!("b/y{}", i));
    }
    r2.push("application/json".to_string());
    let s1 = r1.join(", ");
    let s2 = r2.join(", ");
    let r = router.handle(req_with("/boom", &[&s1, &s2]), &state);
    c.ok("500 multi-Accept > 64 ranges -> safe fallback (500 HTML)", r.status == 500 && is_html(&r));

    // Malformed & unsupported parameters -> safe fallback (no 406/400 masking original error).
    for hdr in ["text / html", "application/json;q=1.5", "*/html", "application/json; profile=v2"] {
        let r = router.handle(req_with("/boom", &[hdr]), &state);
        c.ok(&format!("500 malformed/unsupported Accept ({}): 500 HTML", hdr), r.status == 500 && is_html(&r));
    }

    // Common browser Accept headers (Firefox/Safari, Chrome, fetch */*).
    // NOTE: Chrome's `application/signed-exchange;v=b3;q=0.7` hits `Err(UnsupportedParameter)`
    // in strict `shed_media_type::Accept::parse` (non-`q` accept-ext parameter), so Chrome's
    // header passes via safe fallback (`false` / default), NOT by matching `text/html`.
    for hdr in [
        "text/html,application/xhtml+xml,application/xml;q=0.9,*/*;q=0.8",
        "text/html,application/xhtml+xml,application/xml;q=0.9,image/avif,image/webp,image/apng,*/*;q=0.8,application/signed-exchange;v=b3;q=0.7",
        "*/*",
    ] {
        let r = router.handle(req_with("/boom", &[hdr]), &state);
        c.ok(&format!("500 browser Accept ({}): HTML", hdr), r.status == 500 && is_html(&r));
        let r = router.handle(req_with("/bad", &[hdr]), &state);
        c.ok(&format!("400 browser Accept ({}): plain + Vary", hdr), r.status == 400 && is_plain(&r) && r.header_value(HeaderName::Vary).as_deref() == Some("Accept"));
    }
    // Explicitly demonstrate strict UnsupportedParameter fallback on Chrome's `v=b3` even alongside `application/json`.
    let r = router.handle(req_with("/boom", &["application/json, application/signed-exchange;v=b3;q=0.7"]), &state);
    c.ok("500 json + Chrome v=b3 -> UnsupportedParameter safe fallback (500 HTML)", r.status == 500 && is_html(&r));

    // Response::add_vary & is_cacheable_for_vary unit checks.
    let hv = |t: &str| crate::pure::HeaderValue::new(t.as_bytes()).expect("hv");
    let r = Response::plain_text("x").add_vary("Accept");
    c.ok("add_vary on empty -> Accept", r.header_value(HeaderName::Vary).as_deref() == Some("Accept") && count_vary(&r) == 1);
    let r = Response::plain_text("x").header(HeaderName::Vary, hv("X-Cascabel-Fragment")).add_vary("Accept");
    c.ok("add_vary appends after existing", r.header_value(HeaderName::Vary).as_deref() == Some("X-Cascabel-Fragment, Accept") && count_vary(&r) == 1);
    let r = Response::plain_text("x").header(HeaderName::Vary, hv("accept")).add_vary("Accept");
    c.ok("add_vary dedupes case-insensitively", r.header_value(HeaderName::Vary).as_deref() == Some("accept") && count_vary(&r) == 1);
    let r = Response::plain_text("x").header(HeaderName::Vary, hv("X-Cascabel-Fragment, ACCEPT")).add_vary("Accept");
    c.ok("add_vary dedupes in list", r.header_value(HeaderName::Vary).as_deref() == Some("X-Cascabel-Fragment, ACCEPT") && count_vary(&r) == 1);
    let r = Response::plain_text("x").header(HeaderName::Vary, hv("*")).add_vary("Accept");
    c.ok("add_vary preserves wildcard *", r.header_value(HeaderName::Vary).as_deref() == Some("*") && count_vary(&r) == 1);
    let r = Response::plain_text("x").header(HeaderName::Vary, hv("Accept")).add_vary("*");
    c.ok("add_vary(*) collapses to *", r.header_value(HeaderName::Vary).as_deref() == Some("*") && count_vary(&r) == 1);
    let r = Response::plain_text("x")
        .header(HeaderName::Vary, hv("Origin"))
        .header(HeaderName::Vary, hv("X-Cascabel-Fragment, accept"))
        .add_vary("Accept");
    c.ok("add_vary merges multiple Vary headers", r.header_value(HeaderName::Vary).as_deref() == Some("Origin, X-Cascabel-Fragment, accept") && count_vary(&r) == 1);
    let r = Response::plain_text("x").header(HeaderName::Vary, hv("Origin, origin, Accept-Encoding")).add_vary("Accept");
    c.ok("add_vary dedupes pre-existing duplicates", r.header_value(HeaderName::Vary).as_deref() == Some("Origin, Accept-Encoding, Accept") && count_vary(&r) == 1);
    let r = Response::plain_text("x").header(HeaderName::Vary, hv("Origin")).add_vary(" \t ");
    c.ok("add_vary ignores empty/OWS token", r.header_value(HeaderName::Vary).as_deref() == Some("Origin") && count_vary(&r) == 1);
    let r = Response::plain_text("x").header(HeaderName::Vary, hv("Origin")).add_vary("Accept\r\nX: 1");
    c.ok("add_vary rejects control byte without dropping existing Vary", r.header_value(HeaderName::Vary).as_deref() == Some("Origin") && count_vary(&r) == 1);

    c.ok("is_cacheable_for_vary: absent -> true", Response::plain_text("x").is_cacheable_for_vary());
    c.ok("is_cacheable_for_vary: public -> true", Response::plain_text("x").cache_control("public, max-age=60").is_cacheable_for_vary());
    c.ok("is_cacheable_for_vary: no-cache -> true", Response::plain_text("x").cache_control("no-cache").is_cacheable_for_vary());
    c.ok("is_cacheable_for_vary: no-store -> false", !Response::plain_text("x").cache_control("no-store").is_cacheable_for_vary());
    c.ok("is_cacheable_for_vary: mixed No-Store -> false", !Response::plain_text("x").cache_control("private, No-Store, max-age=0").is_cacheable_for_vary());
    c.ok("is_cacheable_for_vary: no-store=foo -> false", !Response::plain_text("x").cache_control("private, no-store=foo").is_cacheable_for_vary());
    c.ok("is_cacheable_for_vary: extra_header Cache-Control no-store -> false", !Response::plain_text("x").extra_header("Cache-Control", hv("no-store")).is_cacheable_for_vary());
    let multi_cc = Response::plain_text("x")
        .header(HeaderName::CacheControl, hv("public, max-age=60"))
        .header(HeaderName::CacheControl, hv("no-store"));
    c.ok("is_cacheable_for_vary: second CC no-store -> false", !multi_cc.is_cacheable_for_vary());
}

// ---------------------------------------------------------------- 7. D1 singleton Content-Type

struct SliceTransport<'a> {
    data: &'a [u8],
    pos: usize,
}

impl<'a> std::io::Read for SliceTransport<'a> {
    fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
        let left = &self.data[self.pos..];
        let n = left.len().min(buf.len());
        buf[..n].copy_from_slice(&left[..n]);
        self.pos += n;
        Ok(n)
    }
}

impl<'a> std::io::Write for SliceTransport<'a> {
    fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
        Ok(buf.len())
    }
    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

impl<'a> crate::server::Transport for SliceTransport<'a> {
    fn set_read_timeout(&self, _timeout: Option<std::time::Duration>) -> std::io::Result<()> {
        Ok(())
    }
    fn set_write_timeout(&self, _timeout: Option<std::time::Duration>) -> std::io::Result<()> {
        Ok(())
    }
}

fn count_and_echo(cx: &Cx, state: &mut App, _a: &Allowed, _o: &mut Outbox) -> Result<Response, Error> {
    state.count += 1;
    Ok(Response::plain_text(&s(&cx.request().body)))
}

fn count_and_ok(_cx: &Cx, state: &App) -> Result<Response, Error> {
    Ok(Response::plain_text(&format!("count={}", state.count)))
}

fn singleton_content_type(c: &mut Checks) {
    // 1. Wire HTTP parser (http::parse_request + server::read_request).
    let wire_cases: Vec<(&str, &[u8], Option<u16>, &str)> = vec![
        (
            "wire dup differing CT",
            b"POST /x HTTP/1.1\r\nHost: localhost\r\nContent-Type: application/json\r\nContent-Type: text/plain\r\nContent-Length: 2\r\n\r\n{}",
            Some(400),
            "duplicate Content-Type",
        ),
        (
            "wire dup identical json CT",
            b"POST /x HTTP/1.1\r\nHost: localhost\r\nContent-Type: application/json\r\nContent-Type: application/json\r\nContent-Length: 2\r\n\r\n{}",
            Some(400),
            "duplicate Content-Type",
        ),
        (
            "wire dup identical text CT",
            b"POST /x HTTP/1.1\r\nHost: localhost\r\nContent-Type: text/plain\r\nContent-Type: text/plain\r\nContent-Length: 1\r\n\r\nx",
            Some(400),
            "duplicate Content-Type",
        ),
        (
            "wire dup case-variant CT",
            b"POST /x HTTP/1.1\r\nHost: localhost\r\nContent-Type: application/json\r\ncontent-type: text/plain\r\nContent-Length: 2\r\n\r\n{}",
            Some(400),
            "duplicate Content-Type",
        ),
        (
            "wire single CT accepted",
            b"POST /x HTTP/1.1\r\nHost: localhost\r\nContent-Type: application/json\r\nContent-Length: 2\r\n\r\n{}",
            None,
            "",
        ),
        (
            "wire dup Host beats dup CT",
            b"POST /x HTTP/1.1\r\nHost: localhost\r\nHost: localhost\r\nContent-Type: application/json\r\nContent-Type: text/plain\r\nContent-Length: 2\r\n\r\n{}",
            Some(400),
            "duplicate Host",
        ),
    ];
    for (name, raw, want_status, want_msg) in wire_cases {
        let pr = crate::http::parse_request(raw, 1024);
        let mut tr = SliceTransport { data: raw, pos: 0 };
        let rr = crate::server::read_request(&mut tr, 1024);
        match want_status {
            None => {
                c.ok(&format!("{name} (parse_request)"), pr.is_ok());
                c.ok(&format!("{name} (read_request)"), rr.is_ok());
            }
            Some(st) => {
                let p_ok = match pr {
                    Err(e) => e.status() == st && e.client_text().contains(want_msg),
                    Ok(_) => false,
                };
                let r_ok = match rr {
                    Err(e) => e.status() == st && e.client_text().contains(want_msg),
                    Ok(_) => false,
                };
                c.ok(&format!("{name} (parse_request)"), p_ok);
                c.ok(&format!("{name} (read_request)"), r_ok);
            }
        }
    }

    // 2. Router::handle checks.
    let state = RwLock::new(App { count: 0 });
    let router = Router::<App>::secure(test_access())
        .public_post_read("/login", sign_in_page)
        .public_get("/get", count_and_ok)
        .post_for("/notes", Guard::new("note", "create"), count_and_echo)
        .public_post_read("/_cascabel/rpc/fake", echo_public)
        .duplex("/ws", |_, _| Err(Error::forbidden()))
        .build()
        .expect("d1 router");
    let login = router.handle(Request::new(Method::Post, "/login").with_header("Host", "localhost"), &state);
    let session = session_pair(&login);

    let is_json = |r: &Response| r.header_value(HeaderName::ContentType).as_deref() == Some("application/json");
    let is_plain = |r: &Response| r.header_value(HeaderName::ContentType).as_deref() == Some("text/plain; charset=utf-8");

    // Duplicate differing & identical Content-Type on CSRF-protected POST (no CSRF token):
    // must return 400 BEFORE CSRF (not 403) and WITHOUT invoking handler.
    let dup_pairs = [
        ("differing", "application/json", "text/plain"),
        ("identical json", "application/json", "application/json"),
        ("identical form", "application/x-www-form-urlencoded", "application/x-www-form-urlencoded"),
    ];
    for (label, ct1, ct2) in dup_pairs {
        let req = Request::new(Method::Post, "/notes")
            .with_header("Host", "localhost")
            .with_header("Cookie", &session)
            .with_header("Content-Type", ct1)
            .with_header("content-type", ct2)
            .with_body(b"a=1");
        let r = router.handle(req, &state);
        c.ok(
            &format!("router POST CSRF dup CT ({label}) -> 400 before CSRF"),
            r.status == 400 && s(&r.body).contains("duplicate Content-Type"),
        );
    }
    // GET and RPC path with duplicate Content-Type -> 400.
    let r = router.handle(
        Request::new(Method::Get, "/get")
            .with_header("Host", "localhost")
            .with_header("Content-Type", "text/plain")
            .with_header("Content-Type", "text/plain"),
        &state,
    );
    c.ok("router GET dup CT -> 400", r.status == 400 && s(&r.body).contains("duplicate Content-Type"));

    let r = router.handle(
        Request::new(Method::Post, "/_cascabel/rpc/fake")
            .with_header("Host", "localhost")
            .with_header("Content-Type", crate::proc::RECORD_CONTENT_TYPE)
            .with_header("Content-Type", "application/json")
            .with_body(b"x"),
        &state,
    );
    c.ok("router RPC dup CT -> 400 JSON", r.status == 400 && is_json(&r));

    // Verify handler was never invoked on any duplicate Content-Type request.
    let invoked = state.read().map(|st| st.count).unwrap_or(99);
    c.ok("router dup CT never invokes handler", invoked == 0);

    // Error format negotiation on duplicate Content-Type: json + text/plain.
    let r = router.handle(
        Request::new(Method::Post, "/notes")
            .with_header("Host", "localhost")
            .with_header("Cookie", &session)
            .with_header("Content-Type", "application/json")
            .with_header("Content-Type", "text/plain")
            .with_body(b"{}"),
        &state,
    );
    c.ok(
        "router dup CT (json + text/plain), absent Accept -> 400 text/plain + Vary: Accept",
        r.status == 400 && is_plain(&r) && r.header_value(HeaderName::Vary).as_deref() == Some("Accept"),
    );

    let r = router.handle(
        Request::new(Method::Post, "/notes")
            .with_header("Host", "localhost")
            .with_header("Cookie", &session)
            .with_header("Content-Type", "application/json")
            .with_header("Content-Type", "text/plain")
            .with_header("Accept", "application/json")
            .with_body(b"{}"),
        &state,
    );
    c.ok(
        "router dup CT (json + text/plain), Accept: application/json -> 400 JSON + Vary: Accept",
        r.status == 400 && is_json(&r) && r.header_value(HeaderName::Vary).as_deref() == Some("Accept"),
    );

    // Host checks take precedence over duplicate Content-Type.
    let r = router.handle(
        Request::new(Method::Get, "/get")
            .with_header("Host", "localhost")
            .with_header("Host", "localhost")
            .with_header("Content-Type", "application/json")
            .with_header("Content-Type", "text/plain"),
        &state,
    );
    c.ok("router dup Host + dup CT -> 400 duplicate Host", r.status == 400 && s(&r.body).contains("duplicate Host"));

    let r = router.handle(
        Request::new(Method::Get, "/get")
            .with_header("Host", "evil.example")
            .with_header("Content-Type", "application/json")
            .with_header("Content-Type", "text/plain"),
        &state,
    );
    c.ok("router disallowed Host + dup CT -> 421 Host error", r.status == 421);

    // Endpoint::Duplex stricter rules preserved on single Content-Type requests,
    // while duplicate Content-Type is rejected with 400 before Duplex 403.
    let r = router.handle(
        Request::new(Method::Get, "/ws")
            .with_header("Host", "localhost")
            .with_header("Origin", "http://evil.example")
            .with_header("Content-Type", "application/json")
            .with_header("Content-Type", "text/plain")
            .with_body(b"hi"),
        &state,
    );
    c.ok("duplex dup CT -> 400 before Duplex 403", r.status == 400 && s(&r.body).contains("duplicate Content-Type"));

    // HEAD with duplicate Content-Type -> 400.
    let r = router.handle(
        Request::new(Method::Head, "/get")
            .with_header("Host", "localhost")
            .with_header("Content-Type", "text/plain")
            .with_header("content-type", "text/plain"),
        &state,
    );
    c.ok("router HEAD dup CT -> 400", r.status == 400 && s(&r.body).contains("duplicate Content-Type"));

    // Reactor step_http_read wire test: duplicate Content-Type + Expect: 100-continue + Content-Length: 10
    // transitions directly to WritingClose 400 without reading body or sending 100 Continue.
    c.ok("reactor step_http_read dup CT -> 400 close without body read", crate::reactor::self_check_dup_content_type());

    let r = router.handle(
        Request::new(Method::Get, "/ws")
            .with_header("Host", "localhost")
            .with_header("Origin", "http://localhost")
            .with_header("Content-Type", "text/plain")
            .with_body(b"hi"),
        &state,
    );
    c.ok("duplex single CT + non-empty body -> 403", r.status == 403);

    let r = router.handle(
        Request::new(Method::Get, "/ws?a=1")
            .with_header("Host", "localhost")
            .with_header("Origin", "http://localhost")
            .with_header("Content-Type", "text/plain"),
        &state,
    );
    c.ok("duplex single CT + query -> 403", r.status == 403);

    let r = router.handle(
        Request::new(Method::Get, "/ws")
            .with_header("Host", "localhost")
            .with_header("Origin", "http://evil.example")
            .with_header("Content-Type", "text/plain"),
        &state,
    );
    c.ok("duplex single CT + bad origin -> 403", r.status == 403);
}

// ---------------------------------------------------------------- 8. D4 shared multipart boundary parsing

fn report_boundary_and_body(cx: &Cx, _s: &mut App, _a: &Allowed, _o: &mut Outbox) -> Result<Response, Error> {
    let b = cx
        .multipart_boundary()
        .map(|bytes| s(bytes))
        .unwrap_or_else(|| "<none>".to_string());
    Ok(Response::plain_text(&format!("boundary=[{}]\n{}", b, s(&cx.request().body))))
}

fn report_boundary_public(cx: &Cx, _s: &App) -> Result<Response, Error> {
    let b = cx
        .multipart_boundary()
        .map(|bytes| s(bytes))
        .unwrap_or_else(|| "<none>".to_string());
    Ok(Response::plain_text(&format!("boundary=[{}]\n{}", b, s(&cx.request().body))))
}

fn multipart_body_for(boundary: &str, token: &str) -> Vec<u8> {
    format!(
        "--{b}\r\nContent-Disposition: form-data; name=\"_csrf\"\r\n\r\n{t}\r\n--{b}\r\nContent-Disposition: form-data; name=\"file\"; filename=\"a.txt\"\r\nContent-Type: text/plain\r\n\r\nhello\r\n--{b}--\r\n",
        b = boundary,
        t = token
    )
    .into_bytes()
}

/// Part headers with non-ASCII and non-UTF-8 parameters: the other parameters and parts are still read.
fn multipart_part_names(c: &mut Checks) {
    let ct = "multipart/form-data; boundary=B";
    let part = |params: &[u8], value: &[u8]| {
        let mut out = b"--B\r\nContent-Disposition: form-data; ".to_vec();
        out.extend_from_slice(params);
        out.extend_from_slice(b"\r\n\r\n");
        out.extend_from_slice(value);
        out.extend_from_slice(b"\r\n");
        out
    };
    let end: &[u8] = b"--B--\r\n";

    // Every place a character of 2, 3 or 4 bytes, or an invalid byte, can have around byte 5.
    let state = RwLock::new(App { count: 0 });
    let router = Router::<App>::public().public_post_read("/x", report_boundary_public).build().expect("part name router");
    let characters: [&[u8]; 4] = ["\u{e9}".as_bytes(), "\u{20ac}".as_bytes(), "\u{1f600}".as_bytes(), b"\xff"];
    for character in characters {
        for before in 0..=6usize {
            for after in [&b""[..], &b"=1"[..], &b"name=_csrf"[..]] {
                let mut params = b"name=x"[..before].to_vec();
                params.extend_from_slice(character);
                params.extend_from_slice(after);
                let label = format!("{:?} after {} bytes, then {:?}", s(character), before, s(after));

                // Alone: not the token, and left as it is.
                let mut alone = part(&params, b"v");
                alone.extend_from_slice(end);
                c.ok(&format!("part name: {label}: not the token"), crate::csrf::token_from_body(ct, &alone).is_none());
                c.ok(&format!("part name: {label}: kept"), crate::csrf::strip_body(ct, alone.clone()) == alone);
                let r = router.handle(Request::new(Method::Post, "/x").with_header("Host", "localhost").with_header("Content-Type", ct).with_body(&alone), &state);
                c.ok(&format!("part name: {label}: the handler answers"), r.status == 200);

                // In front of the token, in another part or in the same one: the token is found and stripped.
                let mut two = part(&params, b"v");
                let rest = two.clone();
                two.extend_from_slice(&part(b"name=\"_csrf\"", b"T"));
                two.extend_from_slice(end);
                let mut kept = rest;
                kept.extend_from_slice(end);
                c.ok(&format!("part name: {label}: the token in the next part"), crate::csrf::token_from_body(ct, &two).as_deref() == Some("T"));
                c.ok(&format!("part name: {label}: only the token's part is stripped"), crate::csrf::strip_body(ct, two) == kept);
                if before < 5 {
                    let mut same = params.clone();
                    same.extend_from_slice(b"; NaMe=\"_csrf\"");
                    let mut one = part(&same, b"T");
                    one.extend_from_slice(end);
                    c.ok(&format!("part name: {label}: a later name in the same part"), crate::csrf::token_from_body(ct, &one).as_deref() == Some("T"));
                    c.ok(&format!("part name: {label}: that part is stripped"), crate::csrf::strip_body(ct, one) == end);
                }
            }
        }
    }

    // What counts as the name has not changed.
    let cases: [(&[u8], bool); 12] = [
        (b"name=\"_csrf\"", true),
        (b"NAME=_csrf", true),
        (b"filename=\"a\"; name=\"_csrf\"", true),
        (b"name=", false),
        (b"name", false),
        (b"name =_csrf", false),
        (b"filename=\"_csrf\"", false),
        (b"name=\"a\"; name=\"_csrf\"", false),
        (b"name=a; name=_csrf", false),
        (b"name=\"\xc3\xa9\"; name=\"_csrf\"", false),
        (b"name=; name=_csrf", true),
        (b"name=_csrf ; x=1", true),
    ];
    for (params, token) in cases {
        let mut body = part(params, b"T");
        body.extend_from_slice(end);
        c.ok(&format!("part name: {:?}: the token is {}", s(params), token), crate::csrf::token_from_body(ct, &body).is_some() == token);
        c.ok(&format!("part name: {:?}: stripped is {}", s(params), token), (crate::csrf::strip_body(ct, body.clone()) == end) == token);
    }
    let lower: &[u8] = b"--B\r\ncontent-disposition: form-data; name=_csrf\r\n\r\nT\r\n--B--\r\n";
    c.ok("part name: a lowercase header name", crate::csrf::token_from_body(ct, lower).as_deref() == Some("T") && crate::csrf::strip_body(ct, lower.to_vec()) == end);
    let mut twice = part(b"name=_csrf", b"T");
    twice.extend_from_slice(&part(b"name=a", b"v"));
    twice.extend_from_slice(&part(b"name=_csrf", b"U"));
    twice.extend_from_slice(end);
    let mut once = part(b"name=a", b"v");
    once.extend_from_slice(end);
    c.ok("part name: every token part is stripped", crate::csrf::strip_body(ct, twice) == once);
}

fn multipart_boundary_sharing(c: &mut Checks) {
    let state = RwLock::new(App { count: 0 });
    let router = Router::<App>::secure(test_access())
        .public_post_read("/login", sign_in_page)
        .post_for("/upload", Guard::new("note", "create"), report_boundary_and_body)
        .post_for("/upload-skip-csrf", Guard::new("note", "create"), report_boundary_and_body)
        .dangerously_skip_csrf("/upload-skip-csrf")
        .public_post_read("/upload-anon", report_boundary_public)
        .public_get("/upload-get", report_boundary_public)
        .build()
        .expect("d4 router");
    let login = router.handle(Request::new(Method::Post, "/login").with_header("Host", "localhost"), &state);
    let session = session_pair(&login);
    let token = router
        .access()
        .and_then(|a| {
            a.identify(
                &Request::new(Method::Get, "/").with_header("Cookie", &session),
                crate::access::now_seconds(),
            )
            .map(|i| a.csrf_token(&i))
        })
        .unwrap_or_default();

    let b70 = "B".repeat(70);
    let b71 = "B".repeat(71);

    // Valid RFC 2046 §5.1.1 boundaries: accepted, `_csrf` stripped, `cx.multipart_boundary()` matches.
    let valid_cases: Vec<(&str, String, &str)> = vec![
        ("basic token", "multipart/form-data; boundary=abc123".to_string(), "abc123"),
        ("case-preserved param/essence", "Multipart/Form-Data; BOUNDARY=AbC-123".to_string(), "AbC-123"),
        ("quoted internal space", "multipart/form-data; boundary=\"a b\"".to_string(), "a b"),
        ("quoted leading space", "multipart/form-data; boundary=\" abc\"".to_string(), " abc"),
        ("quoted-pair decoded", "multipart/form-data; boundary=\"a\\-b\"".to_string(), "a-b"),
        ("valid extra charset param", "multipart/form-data; charset=utf-8; boundary=x".to_string(), "x"),
        ("quoted RFC 2046 separators", "multipart/form-data; boundary=\"a'()+_,-./:=?b\"".to_string(), "a'()+_,-./:=?b"),
        ("exact 70-byte boundary", format!("multipart/form-data; boundary={}", b70), b70.as_str()),
    ];
    for (label, ct, expected_boundary) in valid_cases {
        let body = multipart_body_for(expected_boundary, &token);
        let req = Request::new(Method::Post, "/upload")
            .with_header("Host", "localhost")
            .with_header("Cookie", &session)
            .with_header("Content-Type", &ct)
            .with_body(&body);
        let r = router.handle(req, &state);
        let text = s(&r.body);
        let want_prefix = format!("boundary=[{}]\n", expected_boundary);
        c.ok(
            &format!("multipart valid ({label}): 200, shared boundary, _csrf stripped"),
            r.status == 200
                && text.starts_with(&want_prefix)
                && !text.contains("_csrf")
                && !text.contains(&token)
                && text.contains("hello"),
        );
    }

    // Rejected boundaries: CSRF `_csrf` part NOT accepted (403 on session route),
    // and on anonymous route `cx.multipart_boundary()` is None and body is NOT stripped.
    let dup_71 = format!("multipart/form-data; boundary={}; boundary=ok", b71);
    let rejected_cases: Vec<(&str, &str, &str)> = vec![
        ("missing boundary", "multipart/form-data", "ok"),
        ("duplicate boundary", "multipart/form-data; boundary=a; boundary=b", "b"),
        ("identical duplicate boundary", "multipart/form-data; boundary=abc; boundary=abc", "abc"),
        ("duplicate empty first", "multipart/form-data; boundary=\"\"; boundary=ok", "ok"),
        ("duplicate 71-byte first", dup_71.as_str(), "ok"),
        ("unsupported extra param", "multipart/form-data; foo=bar; boundary=x", "x"),
        ("quoted semicolon", "multipart/form-data; boundary=\"a;b\"", "a;b"),
        ("trailing space", "multipart/form-data; boundary=\"abc \"", "abc "),
        ("71-byte boundary", "multipart/form-data; boundary=BBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBB", b71.as_str()),
        ("unterminated quote", "multipart/form-data; boundary=\"unterminated", "unterminated"),
        ("empty quote", "multipart/form-data; boundary=\"\"", "ok"),
        ("quoted embedded quote", "multipart/form-data; boundary=\"a\\\"b\"", "a\"b"),
        ("wrong subtype", "multipart/mixed; boundary=abc", "abc"),
    ];
    for (label, ct, body_boundary) in rejected_cases {
        let body = multipart_body_for(body_boundary, &token);
        let r_sess = router.handle(
            Request::new(Method::Post, "/upload")
                .with_header("Host", "localhost")
                .with_header("Cookie", &session)
                .with_header("Content-Type", ct)
                .with_body(&body),
            &state,
        );
        c.ok(&format!("multipart rejected ({label}): session POST -> 403"), r_sess.status == 403);

        let r_anon = router.handle(
            Request::new(Method::Post, "/upload-anon")
                .with_header("Host", "localhost")
                .with_header("Content-Type", ct)
                .with_body(&body),
            &state,
        );
        let text = s(&r_anon.body);
        let expected_body = format!("boundary=[<none>]\n{}", s(&body));
        c.ok(
            &format!("multipart rejected ({label}): anon POST has None boundary and unstripped body"),
            r_anon.status == 200 && text == expected_body,
        );
    }

    // POST multipart on dangerously_skip_csrf route: boundary is set and _csrf is still stripped.
    let skip_body = multipart_body_for("skipB", &token);
    let r = router.handle(
        Request::new(Method::Post, "/upload-skip-csrf")
            .with_header("Host", "localhost")
            .with_header("Cookie", &session)
            .with_header("Content-Type", "multipart/form-data; boundary=skipB")
            .with_body(&skip_body),
        &state,
    );
    let text = s(&r.body);
    c.ok(
        "multipart skip_csrf: boundary set and _csrf stripped",
        r.status == 200 && text.starts_with("boundary=[skipB]\n") && !text.contains("_csrf") && !text.contains(&token) && text.contains("hello"),
    );

    // Valid POST multipart on unauthenticated route: boundary is set and _csrf is stripped.
    let anon_body = multipart_body_for("anonB", "tok");
    let r = router.handle(
        Request::new(Method::Post, "/upload-anon")
            .with_header("Host", "localhost")
            .with_header("Content-Type", "multipart/form-data; boundary=anonB")
            .with_body(&anon_body),
        &state,
    );
    let text = s(&r.body);
    c.ok(
        "multipart anon valid: boundary set and _csrf stripped",
        r.status == 200 && text.starts_with("boundary=[anonB]\n") && !text.contains("_csrf") && text.contains("hello"),
    );

    // Safe method (GET) with multipart Content-Type: cx.multipart_boundary() is None.
    let r = router.handle(
        Request::new(Method::Get, "/upload-get")
            .with_header("Host", "localhost")
            .with_header("Content-Type", "multipart/form-data; boundary=abc"),
        &state,
    );
    c.ok(
        "multipart safe GET: boundary is None",
        r.status == 200 && s(&r.body).starts_with("boundary=[<none>]\n"),
    );

    // Direct unit checks for public API & RFC 2046 validator.
    c.ok("is_rfc2046_boundary: 70 bytes ok", crate::csrf::is_rfc2046_boundary(b70.as_bytes()));
    c.ok("is_rfc2046_boundary: 71 bytes rejected", !crate::csrf::is_rfc2046_boundary(b71.as_bytes()));
    c.ok("is_rfc2046_boundary: trailing space rejected", !crate::csrf::is_rfc2046_boundary(b"a "));
    c.ok("is_rfc2046_boundary: internal space ok", crate::csrf::is_rfc2046_boundary(b"a b"));
    c.ok("is_rfc2046_boundary: semicolon rejected", !crate::csrf::is_rfc2046_boundary(b"a;b"));
    c.ok(
        "token_from_body rejects quoted semicolon",
        crate::csrf::token_from_body("multipart/form-data; boundary=\"a;b\"", &multipart_body_for("a;b", "tok")).is_none(),
    );
    c.ok(
        "token_from_body accepts quoted internal space",
        crate::csrf::token_from_body("multipart/form-data; boundary=\"a b\"", &multipart_body_for("a b", "tok")).as_deref()
            == Some("tok"),
    );
}

// ---------------------------------------------------------------- 9. D2 (400 vs 415) & D3 (charset / UTF-8 JSON)

fn form_echo(cx: &Cx, _s: &App) -> Result<Response, Error> {
    let form = cx.form()?;
    let name = form.get_named("name").unwrap_or("");
    Ok(Response::plain_text(&format!("name={}", name)))
}

fn json_name_field(val: &cascabel_json::Json) -> String {
    if let cascabel_json::Json::Object(members) = val {
        for member in members.iter() {
            if member.key.as_slice() == b"name" {
                if let cascabel_json::Json::Str(bytes) = &member.value {
                    return s(bytes);
                }
            }
        }
    }
    String::new()
}

fn json_name_echo(cx: &Cx, _s: &App) -> Result<Response, Error> {
    let val = cx.json()?;
    Ok(Response::plain_text(&format!("name={}", json_name_field(&val))))
}

fn json_limited_echo(cx: &Cx, _s: &App) -> Result<Response, Error> {
    let limits = cascabel_json::Limits::new().with_max_depth(8).with_max_input(1024);
    let val = cx.json_with(limits)?;
    Ok(Response::plain_text(&format!("name={}", json_name_field(&val))))
}

fn content_type_d2_d3(c: &mut Checks) {
    let state = RwLock::new(App { count: 0 });
    let router = Router::<App>::public()
        .public_post_read("/form", form_echo)
        .public_post_read("/json", json_name_echo)
        .public_post_read("/json-with", json_limited_echo)
        .build()
        .expect("d2/d3 router");

    let over_4096 = format!("application/json; note={}", "a".repeat(4096));
    let params_32 = (0..32).map(|i| format!("p{}=1", i)).collect::<Vec<_>>().join("; ");
    let params_33 = (0..33).map(|i| format!("p{}=1", i)).collect::<Vec<_>>().join("; ");
    let ct_32 = format!("application/json; {}", params_32);
    let ct_33 = format!("application/json; {}", params_33);

    // Malformed syntax -> 400 on Cx::form, Cx::json, and Cx::json_with.
    let malformed_cases: Vec<(&str, &str)> = vec![
        ("trailing semicolon json", "application/json;"),
        ("trailing semicolon after charset", "application/json; charset=utf-8;"),
        ("ows around equals", "application/json; charset = utf-8"),
        ("ows around slash", "text / plain"),
        ("missing slash", "not-a-type"),
        ("empty header", ""),
        ("unterminated quote", "application/json; charset=\"unterminated"),
        ("empty charset quote", "application/json; charset=\"\""),
        ("empty boundary quote", "application/json; boundary=\"\""),
        ("empty charset after unconsumed", "application/json; version=2; charset=\"\""),
        ("empty charset after note", "application/json; note=\"\"; charset=\"\""),
        ("empty boundary after note", "application/json; note=\"\"; boundary=\"\""),
        ("invalid wildcard */json", "*/json"),
        ("trailing semicolon form", "application/x-www-form-urlencoded;"),
        ("trailing semicolon record", "application/vnd.cascabel.record;"),
        ("trailing semicolon text", "text/plain;"),
        ("trailing semicolon wildcard", "*/*;"),
        ("empty parameter segment", "application/json; ; version=2"),
        ("bare parameter without equals", "application/json; version"),
        ("over 4096 bytes", over_4096.as_str()),
        ("33 parameters (>32)", ct_33.as_str()),
        // Duplicate parameters -> 400.
        ("dup charset", "application/json; charset=utf-8; charset=latin1"),
        ("dup case-insensitive unconsumed", "application/json; version=1; VERSION=2"),
        ("dup unconsumed around charset", "application/json; foo=1; charset=utf-8; foo=2"),
        ("dup unconsumed form", "application/x-www-form-urlencoded; a=1; a=2"),
        ("dup charset record", "application/vnd.cascabel.record; charset=binary; charset=utf-8"),
        ("dup unconsumed wildcard", "*/*; a=1; a=2"),
    ];
    for (label, ct) in malformed_cases.iter() {
        for (path, body) in [
            ("/form", b"name=alice".as_slice()),
            ("/json", b"{\"name\":\"alice\"}".as_slice()),
            ("/json-with", b"{\"name\":\"alice\"}".as_slice()),
        ] {
            let r = router.handle(
                Request::new(Method::Post, path)
                    .with_header("Host", "localhost")
                    .with_header("Content-Type", ct)
                    .with_body(body),
                &state,
            );
            c.ok(
                &format!("d2 malformed {} on {} -> 400 (got {})", label, path, r.status),
                r.status == 400 && s(&r.body).contains("malformed Content-Type"),
            );
        }
    }

    // Legal unconsumed parameters -> 200 (NOT 400 or 415), including order-independent note="".
    for (label, ct) in [
        ("json version=2", "application/json; version=2"),
        ("json profile+charset", "application/json; profile=\"https://example.com/v1\"; charset=utf-8"),
        ("json profile semicolon", "application/json; profile=\"a;b\""),
        ("json note empty alone", "application/json; note=\"\""),
        ("json note empty before version", "application/json; note=\"\"; version=2"),
        ("json note empty after charset", "application/json; charset=utf-8; note=\"\""),
        ("json version + empty note", "application/json; version=2; note=\"\""),
        ("json exact 32 params", ct_32.as_str()),
    ] {
        let r = router.handle(
            Request::new(Method::Post, "/json-with")
                .with_header("Host", "localhost")
                .with_header("Content-Type", ct)
                .with_body(b"{\"name\":\"ok\"}"),
            &state,
        );
        c.ok(
            &format!("d2 valid unconsumed {} -> 200 (got {})", label, r.status),
            r.status == 200 && s(&r.body) == "name=ok",
        );
    }

    let r = router.handle(
        Request::new(Method::Post, "/form")
            .with_header("Host", "localhost")
            .with_header("Content-Type", "application/x-www-form-urlencoded; version=2")
            .with_body(b"name=ok"),
        &state,
    );
    c.ok("d2 form version=2 -> 200", r.status == 200 && s(&r.body) == "name=ok");

    let r = router.handle(
        Request::new(Method::Post, "/form")
            .with_header("Host", "localhost")
            .with_header("Content-Type", "application/x-www-form-urlencoded; note=\"\"")
            .with_body(b"name=ok"),
        &state,
    );
    c.ok("d2 form note=\"\" -> 200", r.status == 200 && s(&r.body) == "name=ok");

    // Well-formed unsupported representation (including wildcards & missing) -> 415.
    let unsupported_cases: &[(&str, Option<&str>)] = &[
        ("text/plain", Some("text/plain")),
        ("application/xml", Some("application/xml")),
        ("*/*", Some("*/*")),
        ("application/*", Some("application/*")),
        ("missing", None),
    ];
    for (label, ct) in unsupported_cases.iter() {
        for (path, body) in [
            ("/form", b"name=alice".as_slice()),
            ("/json", b"{\"name\":\"alice\"}".as_slice()),
            ("/json-with", b"{\"name\":\"alice\"}".as_slice()),
        ] {
            let mut req = Request::new(Method::Post, path)
                .with_header("Host", "localhost")
                .with_body(body);
            if let Some(val) = ct {
                req = req.with_header("Content-Type", val);
            }
            let r = router.handle(req, &state);
            c.ok(
                &format!("d2 unsupported {} on {} -> 415 (got {})", label, path, r.status),
                r.status == 415,
            );
        }
    }

    // Error format on malformed `application/json;` falls through to `Accept` negotiation.
    let r_plain = router.handle(
        Request::new(Method::Post, "/json")
            .with_header("Host", "localhost")
            .with_header("Content-Type", "application/json;")
            .with_body(b"{\"name\":\"alice\"}"),
        &state,
    );
    c.ok(
        "d2 malformed application/json; without Accept -> 400 text/plain + Vary: Accept",
        r_plain.status == 400
            && r_plain.header_value(HeaderName::ContentType).as_deref() == Some("text/plain; charset=utf-8")
            && r_plain.header_value(HeaderName::Vary).as_deref() == Some("Accept"),
    );

    let r_json = router.handle(
        Request::new(Method::Post, "/json")
            .with_header("Host", "localhost")
            .with_header("Content-Type", "application/json;")
            .with_header("Accept", "application/json")
            .with_body(b"{\"name\":\"alice\"}"),
        &state,
    );
    c.ok(
        "d2 malformed application/json; with Accept: application/json -> 400 JSON + Vary: Accept",
        r_json.status == 400
            && r_json.header_value(HeaderName::ContentType).as_deref() == Some("application/json")
            && r_json.header_value(HeaderName::Vary).as_deref() == Some("Accept")
            && s(&r_json.body).contains("\"code\":\"bad_request\""),
    );

    // csrf.rs agrees with Cx::form on malformed/duplicate/valid-unconsumed urlencoded Content-Type.
    c.ok(
        "csrf agrees: malformed urlencoded -> Other",
        matches!(crate::csrf::parse_body_kind("application/x-www-form-urlencoded;"), crate::csrf::BodyKind::Other),
    );
    c.ok(
        "csrf agrees: duplicate param urlencoded -> Other",
        matches!(crate::csrf::parse_body_kind("application/x-www-form-urlencoded; a=1; a=2"), crate::csrf::BodyKind::Other),
    );
    c.ok(
        "csrf agrees: version=2 urlencoded -> Urlencoded",
        matches!(crate::csrf::parse_body_kind("application/x-www-form-urlencoded; version=2"), crate::csrf::BodyKind::Urlencoded),
    );

    // D3: form charset compatibility (utf-8 and iso-8859-1 on valid UTF-8 body).
    for cs in ["utf-8", "iso-8859-1"] {
        let ct = format!("application/x-www-form-urlencoded; charset={}", cs);
        let r = router.handle(
            Request::new(Method::Post, "/form")
                .with_header("Host", "localhost")
                .with_header("Content-Type", &ct)
                .with_body("name=café".as_bytes()),
            &state,
        );
        c.ok(
            &format!("d3 form charset={} valid UTF-8 -> 200", cs),
            r.status == 200 && s(&r.body) == "name=café",
        );
    }

    // D3: Cx::json decodes strictly as UTF-8 regardless of charset label.
    let r = router.handle(
        Request::new(Method::Post, "/json")
            .with_header("Host", "localhost")
            .with_header("Content-Type", "application/json; charset=iso-8859-1")
            .with_body("{\"name\":\"café\"}".as_bytes()),
        &state,
    );
    c.ok(
        "d3 Cx::json iso-8859-1 label on UTF-8 body -> 200 preserving café",
        r.status == 200 && s(&r.body) == "name=café",
    );

    let r = router.handle(
        Request::new(Method::Post, "/json")
            .with_header("Host", "localhost")
            .with_header("Content-Type", "application/json; charset=iso-8859-1")
            .with_body(b"{\"name\":\"caf\xe9\"}"),
        &state,
    );
    c.ok(
        "d3 Cx::json iso-8859-1 label on Latin-1 non-UTF-8 bytes -> 400",
        r.status == 400 && s(&r.body).contains("invalid JSON"),
    );

    let r = router.handle(
        Request::new(Method::Post, "/json")
            .with_header("Host", "localhost")
            .with_header("Content-Type", "application/json; charset=utf-8")
            .with_body(b"{\"name\":\"\xff\"}"),
        &state,
    );
    c.ok(
        "d3 Cx::json utf-8 label on invalid UTF-8 bytes -> 400",
        r.status == 400 && s(&r.body).contains("invalid JSON"),
    );

    // D3: charset=binary compatibility on form and UTF-8-only JSON.
    let r = router.handle(
        Request::new(Method::Post, "/form")
            .with_header("Host", "localhost")
            .with_header("Content-Type", "application/x-www-form-urlencoded; charset=binary")
            .with_body(b"name=ok"),
        &state,
    );
    c.ok("d3 form charset=binary -> 200", r.status == 200 && s(&r.body) == "name=ok");

    let r = router.handle(
        Request::new(Method::Post, "/json")
            .with_header("Host", "localhost")
            .with_header("Content-Type", "application/json; charset=binary")
            .with_body("{\"name\":\"café\"}".as_bytes()),
        &state,
    );
    c.ok("d3 Cx::json charset=binary on valid UTF-8 -> 200", r.status == 200 && s(&r.body) == "name=café");

    let r = router.handle(
        Request::new(Method::Post, "/json")
            .with_header("Host", "localhost")
            .with_header("Content-Type", "application/json; charset=binary")
            .with_body(b"{\"name\":\"caf\xe9\"}"),
        &state,
    );
    c.ok("d3 Cx::json charset=binary on non-UTF-8 -> 400", r.status == 400 && s(&r.body).contains("invalid JSON"));

    // 415 error format check for wildcards (*/* and application/*): text/plain vs JSON + Vary: Accept.
    for wild in ["*/*", "application/*"] {
        let r_plain = router.handle(
            Request::new(Method::Post, "/json")
                .with_header("Host", "localhost")
                .with_header("Content-Type", wild)
                .with_body(b"{}"),
            &state,
        );
        c.ok(
            &format!("d2 wildcard {} without Accept -> 415 text/plain + Vary: Accept", wild),
            r_plain.status == 415
                && r_plain.header_value(HeaderName::ContentType).as_deref() == Some("text/plain; charset=utf-8")
                && r_plain.header_value(HeaderName::Vary).as_deref() == Some("Accept"),
        );
        let r_json = router.handle(
            Request::new(Method::Post, "/json")
                .with_header("Host", "localhost")
                .with_header("Content-Type", wild)
                .with_header("Accept", "application/json")
                .with_body(b"{}"),
            &state,
        );
        c.ok(
            &format!("d2 wildcard {} with Accept: application/json -> 415 JSON + Vary: Accept", wild),
            r_json.status == 415
                && r_json.header_value(HeaderName::ContentType).as_deref() == Some("application/json")
                && r_json.header_value(HeaderName::Vary).as_deref() == Some("Accept")
                && s(&r_json.body).contains("\"code\":\"unsupported_media_type\""),
        );
    }

    // Direct parse_request_content_type unit checks: charset metadata, quoted-pair, qdtext, exact bounds.
    use crate::http::{parse_request_content_type, RequestContentType};
    let charset_of = |raw: &str| match parse_request_content_type(Some(raw)) {
        RequestContentType::Valid(ct) => ct.charset().map(|b| b.to_vec()),
        _ => None,
    };
    c.ok("parse_ct charset=utf-8", charset_of("application/json; charset=utf-8").as_deref() == Some(b"utf-8"));
    c.ok("parse_ct charset=iso-8859-1", charset_of("application/json; charset=iso-8859-1").as_deref() == Some(b"iso-8859-1"));
    c.ok("parse_ct charset=binary", charset_of("application/vnd.cascabel.record; charset=binary").as_deref() == Some(b"binary"));
    c.ok("parse_ct charset preserved with note=\"\"", charset_of("application/json; note=\"\"; charset=iso-8859-1").as_deref() == Some(b"iso-8859-1"));
    c.ok("parse_ct */json is Malformed", matches!(parse_request_content_type(Some("*/json")), RequestContentType::Malformed));
    c.ok("parse_ct */* is Wildcard", matches!(parse_request_content_type(Some("*/*")), RequestContentType::Wildcard));
    c.ok("parse_ct application/* is Wildcard", matches!(parse_request_content_type(Some("application/*")), RequestContentType::Wildcard));

    // quoted-pair & qdtext checks on fallback path.
    c.ok("parse_ct quoted-pair \\\"", matches!(parse_request_content_type(Some("application/json; note=\"a\\\"b\"")), RequestContentType::Valid(_)));
    c.ok("parse_ct quoted-pair \\\\", matches!(parse_request_content_type(Some("application/json; note=\"a\\\\b\"")), RequestContentType::Valid(_)));
    c.ok("parse_ct quoted-pair \\t", matches!(parse_request_content_type(Some("application/json; note=\"a\\\tb\"")), RequestContentType::Valid(_)));
    c.ok("parse_ct quoted-pair invalid CTL \\x01", matches!(parse_request_content_type(Some("application/json; note=\"a\\\x01b\"")), RequestContentType::Malformed));
    c.ok("parse_ct quoted-pair trailing backslash", matches!(parse_request_content_type(Some("application/json; note=\"abc\\")), RequestContentType::Malformed));
    c.ok("parse_ct qdtext CTL 0x01 rejected", matches!(parse_request_content_type(Some("application/json; note=\"a\x01b\"")), RequestContentType::Malformed));
    c.ok("parse_ct qdtext DEL 0x7f rejected", matches!(parse_request_content_type(Some("application/json; note=\"a\x7fb\"")), RequestContentType::Malformed));
    c.ok("parse_ct qdtext obs-text 0x80 rejected", matches!(parse_request_content_type(Some("application/json; note=\"a\u{0080}b\"")), RequestContentType::Malformed));

    // Exact bounds: token 127 vs 128, param value 256 vs 257, header 4096 vs 4097.
    let tok_127 = "a".repeat(127);
    let tok_128 = "a".repeat(128);
    c.ok("parse_ct token 127 ok", matches!(parse_request_content_type(Some(&format!("application/json; {}=1", tok_127))), RequestContentType::Valid(_)));
    c.ok("parse_ct token 128 malformed", matches!(parse_request_content_type(Some(&format!("application/json; {}=1", tok_128))), RequestContentType::Malformed));
    let val_256 = "v".repeat(256);
    let val_257 = "v".repeat(257);
    c.ok("parse_ct param value 256 ok", matches!(parse_request_content_type(Some(&format!("application/json; note={}", val_256))), RequestContentType::Valid(_)));
    c.ok("parse_ct param value 257 malformed", matches!(parse_request_content_type(Some(&format!("application/json; note={}", val_257))), RequestContentType::Malformed));
    c.ok("parse_ct quoted param value 256 ok", matches!(parse_request_content_type(Some(&format!("application/json; note=\"{}\"", val_256))), RequestContentType::Valid(_)));
    c.ok("parse_ct quoted param value 257 malformed", matches!(parse_request_content_type(Some(&format!("application/json; note=\"{}\"", val_257))), RequestContentType::Malformed));
    let prefix = "application/json; note=ok";
    let hdr_4096 = format!("{}{}", prefix, " ".repeat(4096 - prefix.len()));
    let hdr_4097 = format!("{}{}", prefix, " ".repeat(4097 - prefix.len()));
    c.ok("parse_ct header 4096 ok", matches!(parse_request_content_type(Some(&hdr_4096)), RequestContentType::Valid(_)));
    c.ok("parse_ct header 4097 malformed", matches!(parse_request_content_type(Some(&hdr_4097)), RequestContentType::Malformed));

    // End-to-end secure-router CSRF test with urlencoded Content-Type.
    fn form_csrf_echo(cx: &Cx, _s: &mut App, _a: &Allowed, _o: &mut Outbox) -> Result<Response, Error> {
        let form = cx.form()?;
        let name = form.get_named("name").unwrap_or("");
        Ok(Response::plain_text(&format!("name={}|body={}", name, s(&cx.request().body))))
    }
    let sec_router = Router::<App>::secure(test_access())
        .public_post_read("/login", sign_in_page)
        .post_for("/csrf-form", Guard::new("note", "create"), form_csrf_echo)
        .build()
        .expect("d2 csrf router");
    let login = sec_router.handle(Request::new(Method::Post, "/login").with_header("Host", "localhost"), &state);
    let session = session_pair(&login);
    let token = sec_router
        .access()
        .and_then(|a| {
            a.identify(
                &Request::new(Method::Get, "/").with_header("Cookie", &session),
                crate::access::now_seconds(),
            )
            .map(|i| a.csrf_token(&i))
        })
        .unwrap_or_default();
    let form_body = format!("_csrf={}&name=ok", token);

    let r_v2 = sec_router.handle(
        Request::new(Method::Post, "/csrf-form")
            .with_header("Host", "localhost")
            .with_header("Cookie", &session)
            .with_header("Content-Type", "application/x-www-form-urlencoded; version=2")
            .with_body(form_body.as_bytes()),
        &state,
    );
    c.ok(
        "d2 secure CSRF urlencoded version=2 -> 200 and _csrf stripped",
        r_v2.status == 200 && s(&r_v2.body) == "name=ok|body=name=ok",
    );

    let r_mal_no_hdr = sec_router.handle(
        Request::new(Method::Post, "/csrf-form")
            .with_header("Host", "localhost")
            .with_header("Cookie", &session)
            .with_header("Content-Type", "application/x-www-form-urlencoded;")
            .with_body(form_body.as_bytes()),
        &state,
    );
    c.ok(
        "d2 secure CSRF malformed urlencoded; without X-Cascabel-Csrf -> 403",
        r_mal_no_hdr.status == 403,
    );

    let r_mal_with_hdr = sec_router.handle(
        Request::new(Method::Post, "/csrf-form")
            .with_header("Host", "localhost")
            .with_header("Cookie", &session)
            .with_header("X-Cascabel-Csrf", &token)
            .with_header("Content-Type", "application/x-www-form-urlencoded;")
            .with_body(form_body.as_bytes()),
        &state,
    );
    c.ok(
        "d2 secure CSRF malformed urlencoded; with X-Cascabel-Csrf -> 400",
        r_mal_with_hdr.status == 400 && s(&r_mal_with_hdr.body).contains("malformed Content-Type"),
    );
}

// ---------------------------------------------------------------- 9. response framing (Slice 2)

fn response_framing(c: &mut Checks) {
    use crate::http::reason_phrase;
    use crate::pure::HeaderValue;

    let canonical_fixed_500 = "HTTP/1.1 500 Internal Server Error\r\nX-Content-Type-Options: nosniff\r\nContent-Length: 0\r\nConnection: close\r\n\r\n";
    let canonical_stream_500 = "HTTP/1.1 500 Internal Server Error\r\nX-Content-Type-Options: nosniff\r\nConnection: close\r\n\r\n";

    // Reason phrases added in Slice 2.
    c.ok("rf reason 101", reason_phrase(101) == "Switching Protocols");
    c.ok("rf reason 205", reason_phrase(205) == "Reset Content");
    c.ok("rf reason 304", reason_phrase(304) == "Not Modified");
    // Existing reason phrases preserved.
    c.ok("rf reason 100", reason_phrase(100) == "Continue");
    c.ok("rf reason 200", reason_phrase(200) == "OK");
    c.ok("rf reason 204", reason_phrase(204) == "No Content");
    c.ok("rf reason 500", reason_phrase(500) == "Internal Server Error");

    // 200 GET & HEAD.
    let r200 = Response::plain_text("hello");
    c.ok(
        "rf wire 200 GET",
        s(&r200.to_bytes(false))
            == "HTTP/1.1 200 OK\r\nContent-Type: text/plain; charset=utf-8\r\nX-Content-Type-Options: nosniff\r\nContent-Length: 5\r\nConnection: close\r\n\r\nhello",
    );
    c.ok(
        "rf wire 200 HEAD",
        s(&r200.to_bytes(true))
            == "HTTP/1.1 200 OK\r\nContent-Type: text/plain; charset=utf-8\r\nX-Content-Type-Options: nosniff\r\nContent-Length: 5\r\nConnection: close\r\n\r\n",
    );

    // 204 empty & non-empty (GET & HEAD): no Content-Length, no body.
    let r204_empty = Response::new(204);
    let mut r204_body = Response::new(204);
    r204_body.body = b"secret-204-body".to_vec();
    let want_204 = "HTTP/1.1 204 No Content\r\nX-Content-Type-Options: nosniff\r\nConnection: close\r\n\r\n";
    c.ok("rf wire 204 empty GET", s(&r204_empty.to_bytes(false)) == want_204);
    c.ok("rf wire 204 empty HEAD", s(&r204_empty.to_bytes(true)) == want_204);
    c.ok("rf wire 204 nonempty GET", s(&r204_body.to_bytes(false)) == want_204);
    c.ok("rf wire 204 nonempty HEAD", s(&r204_body.to_bytes(true)) == want_204);
    c.ok("rf stream_head 204", s(&r204_body.stream_head()) == want_204);

    // 205 empty & non-empty (GET & HEAD): Content-Length: 0 on fixed, no body.
    let r205_empty = Response::new(205);
    let mut r205_body = Response::new(205);
    r205_body.body = b"secret-205-body".to_vec();
    let want_205_fixed = "HTTP/1.1 205 Reset Content\r\nX-Content-Type-Options: nosniff\r\nContent-Length: 0\r\nConnection: close\r\n\r\n";
    let want_205_stream = "HTTP/1.1 205 Reset Content\r\nX-Content-Type-Options: nosniff\r\nConnection: close\r\n\r\n";
    c.ok("rf wire 205 empty GET", s(&r205_empty.to_bytes(false)) == want_205_fixed);
    c.ok("rf wire 205 empty HEAD", s(&r205_empty.to_bytes(true)) == want_205_fixed);
    c.ok("rf wire 205 nonempty GET", s(&r205_body.to_bytes(false)) == want_205_fixed);
    c.ok("rf wire 205 nonempty HEAD", s(&r205_body.to_bytes(true)) == want_205_fixed);
    c.ok("rf stream_head 205", s(&r205_body.stream_head()) == want_205_stream);

    // 304 empty & non-empty (GET & HEAD): no Content-Length, no body.
    let r304_empty = Response::new(304);
    let mut r304_body = Response::new(304);
    r304_body.body = b"secret-304-body".to_vec();
    let want_304 = "HTTP/1.1 304 Not Modified\r\nX-Content-Type-Options: nosniff\r\nConnection: close\r\n\r\n";
    c.ok("rf wire 304 empty GET", s(&r304_empty.to_bytes(false)) == want_304);
    c.ok("rf wire 304 empty HEAD", s(&r304_empty.to_bytes(true)) == want_304);
    c.ok("rf wire 304 nonempty GET", s(&r304_body.to_bytes(false)) == want_304);
    c.ok("rf wire 304 nonempty HEAD", s(&r304_body.to_bytes(true)) == want_304);
    c.ok("rf stream_head 304", s(&r304_body.stream_head()) == want_304);

    // Standalone 100/101 and out-of-range 0/99/600/1000 fail closed to canonical empty 500
    // with zero caller headers, extra_headers, cookies, or body leaked.
    for st in [0u16, 99, 100, 101, 600, 1000] {
        let mut r = Response::new(st);
        r.body = b"leaked-body".to_vec();
        if let Some(hv) = HeaderValue::new(b"leaked-val") {
            r.headers.push((HeaderName::Location, hv));
        }
        r.extra_headers.push(("X-Leak", HeaderValue::new(b"secret").expect("hv")));
        r = r.set_oauth_cookie("leaked", 60).expect("oauth cookie");
        c.ok(&format!("rf wire invalid {} GET -> canonical 500", st), s(&r.to_bytes(false)) == canonical_fixed_500);
        c.ok(&format!("rf wire invalid {} HEAD -> canonical 500", st), s(&r.to_bytes(true)) == canonical_fixed_500);
        c.ok(&format!("rf stream_head invalid {} -> canonical 500", st), s(&r.stream_head()) == canonical_stream_500);
    }

    // SSE stream_head 200 has no Content-Length and preserves headers.
    let mut sse = Response::new(200);
    sse.headers.push((HeaderName::ContentType, HeaderValue::new(b"text/event-stream").expect("hv")));
    c.ok(
        "rf stream_head 200",
        s(&sse.stream_head())
            == "HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nX-Content-Type-Options: nosniff\r\nConnection: close\r\n\r\n",
    );

    // Core HeaderName + push_header + split_lines + parse_header_line roundtrip (all 10 variants).
    let all_names: [(HeaderName, &[u8]); 10] = [
        (HeaderName::ContentType, b"Content-Type"),
        (HeaderName::Location, b"Location"),
        (HeaderName::CacheControl, b"Cache-Control"),
        (HeaderName::Allow, b"Allow"),
        (HeaderName::Vary, b"Vary"),
        (HeaderName::XContentTypeOptions, b"X-Content-Type-Options"),
        (HeaderName::ContentSecurityPolicy, b"Content-Security-Policy"),
        (HeaderName::ReferrerPolicy, b"Referrer-Policy"),
        (HeaderName::XFrameOptions, b"X-Frame-Options"),
        (HeaderName::CascabelLocation, b"X-Cascabel-Location"),
    ];
    let mut all_buf = Vec::new();
    let val_hv = HeaderValue::new(b"val").expect("valid HeaderValue");
    for (hn, expected) in all_names.iter() {
        c.ok("rf core header_name", crate::pure::header_name(*hn) == *expected);
        crate::pure::push_header(&mut all_buf, *hn, &val_hv);
    }
    let lines = crate::pure::split_lines(&all_buf);
    c.ok("rf core 10 serialized lines", lines.len() == 10);
    for (i, sp) in lines.iter().enumerate() {
        let line_slice = &all_buf[sp.start..sp.end];
        let mut want = Vec::new();
        want.extend_from_slice(all_names[i].1);
        want.extend_from_slice(b": val");
        c.ok("rf core line order", line_slice == want.as_slice());
        let parsed = crate::pure::parse_header_line(line_slice, crate::pure::Span { start: 0, end: line_slice.len() });
        c.ok("rf core line roundtrip", parsed.is_some());
        if let Some(p) = parsed {
            c.ok("rf core roundtrip key", &line_slice[p.key.start..p.key.end] == all_names[i].1);
            c.ok("rf core roundtrip val", &line_slice[p.value.start..p.value.end] == b"val");
        }
    }

    // Multi-header ordering (to_bytes and stream_head).
    let ordered = Response::new(200)
        .header(HeaderName::Allow, HeaderValue::new(b"GET").expect("hv"))
        .header(HeaderName::Vary, HeaderValue::new(b"Accept").expect("hv"))
        .extra_header("X-Cascabel-Stale", HeaderValue::new(b"1").expect("hv"))
        .clear_oauth_cookie()
        .body(b"ok".to_vec());
    c.ok(
        "rf multi-header ordering to_bytes",
        s(&ordered.to_bytes(false))
            == "HTTP/1.1 200 OK\r\nAllow: GET\r\nVary: Accept\r\nCache-Control: no-store\r\nX-Cascabel-Stale: 1\r\nSet-Cookie: __Host-oauth=; Path=/; Max-Age=0; HttpOnly; Secure; SameSite=Lax\r\nX-Content-Type-Options: nosniff\r\nContent-Length: 2\r\nConnection: close\r\n\r\nok",
    );
    c.ok(
        "rf multi-header ordering stream_head",
        s(&ordered.stream_head())
            == "HTTP/1.1 200 OK\r\nAllow: GET\r\nVary: Accept\r\nCache-Control: no-store\r\nX-Cascabel-Stale: 1\r\nSet-Cookie: __Host-oauth=; Path=/; Max-Age=0; HttpOnly; Secure; SameSite=Lax\r\nX-Content-Type-Options: nosniff\r\nConnection: close\r\n\r\n",
    );

    // Duplex pending upgrade falls back to 501 Not Implemented outside reactor.
    let duplex_router = Router::<()>::public()
        .duplex("/ws", |_cx, _s| {
            Ok(crate::duplex::Session::new(
                |_j: cascabel_json::Json| Ok(()),
                |_first| Ok(((), b"ok".to_vec())),
                |_j: cascabel_json::Json| Ok(()),
                |_ev, _cmd| Ok(crate::duplex::Reply::Send(b"ok".to_vec())),
            ))
        })
        .build()
        .expect("duplex router");
    let duplex_state = RwLock::new(());
    let duplex_req = Request::new(Method::Get, "/ws")
        .with_header("Host", "127.0.0.1:8080")
        .with_header("Origin", "http://127.0.0.1:8080")
        .with_header("Connection", "Upgrade")
        .with_header("Upgrade", "websocket")
        .with_header("Sec-WebSocket-Key", "dGhlIHNhbXBsZSBub25jZQ==")
        .with_header("Sec-WebSocket-Version", "13")
        .with_header("Sec-Fetch-Site", "same-origin");
    let duplex_resp = duplex_router.handle(duplex_req, &duplex_state);
    c.ok("rf duplex pending status == 101", duplex_resp.status == 101);
    c.ok("rf duplex to_bytes(false) == 501", duplex_resp.to_bytes(false) == Response::new(501).to_bytes(false));
    c.ok("rf duplex to_bytes(true) == 501", duplex_resp.to_bytes(true) == Response::new(501).to_bytes(true));
    c.ok(
        "rf duplex to_bytes exact wire",
        s(&duplex_resp.to_bytes(false))
            == "HTTP/1.1 501 Not Implemented\r\nX-Content-Type-Options: nosniff\r\nContent-Length: 0\r\nConnection: close\r\n\r\n",
    );

    // HEAD on SSE 200 emits stream_head only (no Content-Length, no preamble/body).
    let mut sse_head = Response::new(200);
    sse_head.headers.push((HeaderName::ContentType, HeaderValue::new(b"text/event-stream").expect("hv")));
    sse_head.stream = Some(std::sync::Arc::new(crate::sse::EventStream {
        preamble: b"retry: 2000\n\ndata: secret-event\n\n".to_vec(),
        subscription: None,
        heartbeat_ms: 1000,
        write_timeout_ms: 1000,
        ws_idle_ms: 1000,
        max_client_frame: 0,
        websocket: None,
    }));
    let sse_head_wire = s(&sse_head.stream_head());
    c.ok(
        "rf sse 200 HEAD wire exact",
        sse_head_wire == "HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nX-Content-Type-Options: nosniff\r\nConnection: close\r\n\r\n",
    );
    c.ok("rf sse 200 HEAD omits Content-Length", !sse_head_wire.contains("Content-Length"));
    c.ok("rf sse 200 HEAD omits preamble", !sse_head_wire.contains("secret-event"));
}

// ---------------------------------------------------------------- 10. response header ownership (Slice 3)

fn response_header_ownership(c: &mut Checks) {
    use std::io::{self, Read, Write};
    use std::sync::Arc;
    use std::time::Duration;
    use crate::http::ResponseSerializeError;
    use crate::pure::HeaderValue;
    use crate::server::Transport;
    use crate::sse::EventStream;

    struct SinkTransport {
        written: Vec<u8>,
    }

    impl Read for SinkTransport {
        fn read(&mut self, _buf: &mut [u8]) -> io::Result<usize> {
            Ok(0)
        }
    }

    impl Write for SinkTransport {
        fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
            self.written.extend_from_slice(buf);
            Ok(buf.len())
        }
        fn flush(&mut self) -> io::Result<()> {
            Ok(())
        }
    }

    impl Transport for SinkTransport {
        fn set_read_timeout(&self, _timeout: Option<Duration>) -> io::Result<()> {
            Ok(())
        }
        fn set_write_timeout(&self, _timeout: Option<Duration>) -> io::Result<()> {
            Ok(())
        }
    }

    let hv = |text: &str| HeaderValue::new(text.as_bytes()).expect("valid HeaderValue");
    let canonical_fixed_500 = "HTTP/1.1 500 Internal Server Error\r\nX-Content-Type-Options: nosniff\r\nContent-Length: 0\r\nConnection: close\r\n\r\n";
    let canonical_stream_500 = "HTTP/1.1 500 Internal Server Error\r\nX-Content-Type-Options: nosniff\r\nConnection: close\r\n\r\n";

    // Invalid names rejected by try_extra_header, try_to_bytes, try_stream_head, and fail closed.
    let invalid_names = ["", "X Bad", "X(Bad)", "X:Y"];
    for bad in invalid_names {
        c.ok(
            &format!("hdr try_extra_header invalid {:?}", bad),
            matches!(Response::new(200).try_extra_header(bad, hv("v")), Err(ResponseSerializeError::InvalidHeaderName(n)) if n == bad),
        );
        let mut r = Response::new(200).body(b"secret-body".to_vec());
        r.headers.push((HeaderName::Location, hv("/leaked")));
        r = r.extra_header("X-Valid-Before", hv("before-val"));
        r = r.set_oauth_cookie("leaked-cookie", 60).expect("oauth cookie");
        r.extra_headers.push((bad, hv("smuggled")));
        r.extra_headers.push(("X-Valid-After", hv("after-val")));
        c.ok(
            &format!("hdr try_to_bytes invalid {:?}", bad),
            matches!(r.try_to_bytes(false), Err(ResponseSerializeError::InvalidHeaderName(n)) if n == bad),
        );
        c.ok(
            &format!("hdr try_stream_head invalid {:?}", bad),
            matches!(r.try_stream_head(), Err(ResponseSerializeError::InvalidHeaderName(n)) if n == bad),
        );
        c.ok(&format!("hdr to_bytes GET invalid {:?} -> canonical 500", bad), s(&r.to_bytes(false)) == canonical_fixed_500);
        c.ok(&format!("hdr to_bytes HEAD invalid {:?} -> canonical 500", bad), s(&r.to_bytes(true)) == canonical_fixed_500);
        c.ok(&format!("hdr stream_head invalid {:?} -> canonical 500", bad), s(&r.stream_head()) == canonical_stream_500);
        c.ok(&format!("hdr stream_allows_body invalid {:?} -> false", bad), !r.stream_allows_body());
    }

    // Reserved serializer-owned / closed-path names rejected case-insensitively.
    let reserved_names = [
        "Content-Length",
        "cOnTeNt-LeNgTh",
        "Transfer-Encoding",
        "Connection",
        "Upgrade",
        "Trailer",
        "Set-Cookie",
        "sEt-CoOkIe",
    ];
    for res in reserved_names {
        c.ok(
            &format!("hdr try_extra_header reserved {:?}", res),
            matches!(Response::new(200).try_extra_header(res, hv("0")), Err(ResponseSerializeError::ReservedHeader(n)) if n == res),
        );
        let mut r = Response::new(200).body(b"secret-body".to_vec());
        r.headers.push((HeaderName::Location, hv("/leaked")));
        r = r.extra_header("X-Valid-Before", hv("before-val"));
        r = r.set_oauth_cookie("leaked-cookie", 60).expect("oauth cookie");
        r.extra_headers.push((res, hv("smuggled")));
        r.extra_headers.push(("X-Valid-After", hv("after-val")));
        c.ok(
            &format!("hdr try_to_bytes reserved {:?}", res),
            matches!(r.try_to_bytes(false), Err(ResponseSerializeError::ReservedHeader(n)) if n == res),
        );
        c.ok(
            &format!("hdr try_stream_head reserved {:?}", res),
            matches!(r.try_stream_head(), Err(ResponseSerializeError::ReservedHeader(n)) if n == res),
        );
        c.ok(&format!("hdr to_bytes GET reserved {:?} -> canonical 500", res), s(&r.to_bytes(false)) == canonical_fixed_500);
        c.ok(&format!("hdr to_bytes HEAD reserved {:?} -> canonical 500", res), s(&r.to_bytes(true)) == canonical_fixed_500);
        c.ok(&format!("hdr stream_head reserved {:?} -> canonical 500", res), s(&r.stream_head()) == canonical_stream_500);
        c.ok(&format!("hdr stream_allows_body reserved {:?} -> false", res), !r.stream_allows_body());
    }

    // Invalid status returns explicit Err(InvalidStatus) before emitting bytes.
    let r_bad_status = Response::new(100).body(b"nope".to_vec());
    c.ok(
        "hdr try_to_bytes invalid status",
        matches!(r_bad_status.try_to_bytes(false), Err(ResponseSerializeError::InvalidStatus(100))),
    );
    c.ok(
        "hdr try_stream_head invalid status",
        matches!(r_bad_status.try_stream_head(), Err(ResponseSerializeError::InvalidStatus(100))),
    );
    c.ok("hdr stream_allows_body 100 -> false", !r_bad_status.stream_allows_body());

    // Preserved legal repeated headers, Vary merging, typed CookieJar, error headers, HeaderName::XContentTypeOptions.
    let mut legal = Response::new(200)
        .body(b"ok".to_vec())
        .try_extra_header("Vary", hv("Accept"))
        .expect("Vary 1")
        .try_extra_header("Vary", hv("Origin"))
        .expect("Vary 2")
        .try_extra_header("Cache-Control", hv("no-cache"))
        .expect("CC 1")
        .try_extra_header("Cache-Control", hv("private"))
        .expect("CC 2")
        .try_extra_header("Link", hv("</a.css>; rel=preload"))
        .expect("Link 1")
        .try_extra_header("Link", hv("</b.js>; rel=preload"))
        .expect("Link 2")
        .try_extra_header("WWW-Authenticate", hv("Bearer"))
        .expect("WWW-Auth")
        .try_extra_header("Strict-Transport-Security", hv("max-age=63072000"))
        .expect("HSTS")
        .try_extra_header("Retry-After", hv("30"))
        .expect("Retry-After")
        .try_extra_header("X-Custom", hv("v1"))
        .expect("X-Custom 1")
        .try_extra_header("X-Custom", hv("v2"))
        .expect("X-Custom 2")
        .set_oauth_cookie("flow-tok", 120)
        .expect("oauth cookie");
    legal.headers.push((HeaderName::XContentTypeOptions, hv("nosniff")));
    legal = legal.add_vary("Accept-Encoding");
    let legal_wire = s(&legal.try_to_bytes(false).expect("legal try_to_bytes"));
    c.ok("hdr legal Vary: Accept", legal_wire.contains("Vary: Accept\r\n"));
    c.ok("hdr legal Vary: Origin", legal_wire.contains("Vary: Origin\r\n"));
    c.ok("hdr legal Vary merged Accept-Encoding", legal_wire.contains("Vary: Accept-Encoding\r\n"));
    c.ok("hdr legal repeated Cache-Control", legal_wire.contains("Cache-Control: no-cache\r\nCache-Control: private\r\n"));
    c.ok("hdr legal repeated Link", legal_wire.contains("Link: </a.css>; rel=preload\r\nLink: </b.js>; rel=preload\r\n"));
    c.ok("hdr legal WWW-Authenticate", legal_wire.contains("WWW-Authenticate: Bearer\r\n"));
    c.ok("hdr legal HSTS", legal_wire.contains("Strict-Transport-Security: max-age=63072000\r\n"));
    c.ok("hdr legal Retry-After", legal_wire.contains("Retry-After: 30\r\n"));
    c.ok("hdr legal repeated X-Custom", legal_wire.contains("X-Custom: v1\r\nX-Custom: v2\r\n"));
    c.ok("hdr legal typed Set-Cookie preserved", legal_wire.contains("Set-Cookie: __Host-oauth=flow-tok;"));
    c.ok("hdr legal HeaderName::XContentTypeOptions preserved", legal_wire.contains("X-Content-Type-Options: nosniff\r\n"));
    c.ok("hdr legal ends with body", legal_wire.ends_with("\r\n\r\nok"));

    // Error response Retry-After header preserved.
    let err_429 = Response::json_text(429, r#"{"error":"rate_limited"}"#, Some(42)).expect("429 json_text");
    let err_wire = s(&err_429.try_to_bytes(false).expect("429 try_to_bytes"));
    c.ok("hdr error 429 Retry-After preserved", err_wire.contains("Retry-After: 42\r\n"));

    // WebSocket 101 switching_head stays untouched on its dedicated path.
    let ws_head = s(&crate::ws::switching_head(b"s3pPLMBiTxaQ9kYGzzhZRbK+xOo="));
    c.ok("hdr ws 101 switching_head preserved", ws_head.starts_with("HTTP/1.1 101 Switching Protocols\r\nUpgrade: websocket\r\nConnection: Upgrade\r\n"));

    // SSE stream_allows_body & sse::run guard on invalid/bodyless/smuggled streams.
    let make_events = || {
        Arc::new(EventStream {
            preamble: b"data: preamble\n\n".to_vec(),
            subscription: None,
            heartbeat_ms: 1000,
            write_timeout_ms: 1000,
            ws_idle_ms: 1000,
            max_client_frame: 0,
            websocket: None,
        })
    };

    let mut sse_ok = Response::new(200);
    sse_ok.headers.push((HeaderName::ContentType, hv("text/event-stream")));
    sse_ok.stream = Some(make_events());
    c.ok("sse stream_allows_body 200 -> true", sse_ok.stream_allows_body());
    let mut t_ok = SinkTransport { written: Vec::new() };
    crate::sse::run(&mut t_ok, &sse_ok);
    c.ok("sse::run 200 emits preamble", s(&t_ok.written).ends_with("\r\n\r\ndata: preamble\n\n"));

    for st in [204u16, 205, 304] {
        let mut sse_bl = Response::new(st);
        sse_bl.stream = Some(make_events());
        c.ok(&format!("sse stream_allows_body {} -> false", st), !sse_bl.stream_allows_body());
        let mut t = SinkTransport { written: Vec::new() };
        crate::sse::run(&mut t, &sse_bl);
        let out = s(&t.written);
        c.ok(&format!("sse::run {} omits preamble", st), !out.contains("data: preamble"));
        c.ok(&format!("sse::run {} exact head", st), out.ends_with("\r\n\r\n"));
    }

    let mut sse_100 = Response::new(100);
    sse_100.stream = Some(make_events());
    c.ok("sse stream_allows_body 100 -> false", !sse_100.stream_allows_body());
    let mut t_100 = SinkTransport { written: Vec::new() };
    crate::sse::run(&mut t_100, &sse_100);
    c.ok("sse::run 100 -> canonical 500 with zero preamble", s(&t_100.written) == canonical_stream_500);

    let mut sse_smug = Response::new(200);
    sse_smug.extra_headers.push(("Content-Length", hv("0")));
    sse_smug.stream = Some(make_events());
    c.ok("sse stream_allows_body smuggled -> false", !sse_smug.stream_allows_body());
    let mut t_smug = SinkTransport { written: Vec::new() };
    crate::sse::run(&mut t_smug, &sse_smug);
    c.ok("sse::run smuggled -> canonical 500 with zero preamble", s(&t_smug.written) == canonical_stream_500);
}

// ---------------------------------------------------------------- request body_length (Slice 4)

fn request_body_length(c: &mut Checks) {
    let head_with = |pairs: &[(&str, &str)]| crate::http::ParsedHead {
        method: Method::Post,
        path: "/upload".to_string(),
        query: String::new(),
        headers: pairs.iter().map(|(k, v)| (k.to_string(), v.to_string())).collect(),
    };
    let expect_err = |c: &mut Checks, name: &str, pairs: &[(&str, &str)], limit: usize, want_status: u16, want_text: &str| {
        match crate::http::body_length(&head_with(pairs), limit) {
            Ok(n) => c.ok(&format!("{} (unexpected Ok({}))", name, n), false),
            Err(e) => {
                let text_ok = if want_status >= 500 {
                    e.client_text().is_empty() && e.log_line("POST /upload") == format!("error {} POST /upload: {}", want_status, want_text)
                } else {
                    e.client_text() == want_text
                };
                c.ok(name, e.status() == want_status && text_ok);
            }
        }
    };

    c.ok("bl absent -> 0 (limit 0)", crate::http::body_length(&head_with(&[("Host", "example.com")]), 0).ok() == Some(0));
    c.ok("bl single valid -> 5", crate::http::body_length(&head_with(&[("Content-Length", "5")]), 10).ok() == Some(5));
    c.ok("bl numeric dup 05+5 -> 5", crate::http::body_length(&head_with(&[("Content-Length", "05"), ("content-length", "5")]), 5).ok() == Some(5));
    expect_err(c, "bl conflicting 5+6 -> 400", &[("Content-Length", "5"), ("content-length", "6")], 100, 400, "conflicting content-length");
    expect_err(c, "bl malformed abc -> 400", &[("Content-Length", "abc")], 100, 400, "malformed content-length");
    expect_err(c, "bl malformed empty -> 400", &[("Content-Length", "")], 100, 400, "malformed content-length");
    expect_err(c, "bl malformed +5 -> 400", &[("Content-Length", "+5")], 100, 400, "malformed content-length");
    expect_err(c, "bl malformed comma -> 400", &[("Content-Length", "5, 5")], 100, 400, "malformed content-length");
    expect_err(c, "bl malformed 16 digits -> 400", &[("Content-Length", "1234567890123456")], usize::MAX, 400, "malformed content-length");
    c.ok("bl 15-digit exact -> ok", crate::http::body_length(&head_with(&[("Content-Length", "999999999999999")]), 999999999999999).ok() == Some(999999999999999));
    expect_err(c, "bl 15-digit over -> 413", &[("Content-Length", "999999999999999")], 999999999999998, 413, "request body too large");
    c.ok("bl exact limit -> 5", crate::http::body_length(&head_with(&[("Content-Length", "5")]), 5).ok() == Some(5));
    expect_err(c, "bl limit+1 -> 413", &[("Content-Length", "6")], 5, 413, "request body too large");
    expect_err(c, "bl transfer-encoding -> 501", &[("Transfer-Encoding", "chunked")], 100, 501, "transfer-encoding is not supported");
    expect_err(c, "bl bad cl before te -> 400", &[("Content-Length", "abc"), ("Transfer-Encoding", "chunked")], 100, 400, "malformed content-length");
    expect_err(c, "bl conflict cl before te -> 400", &[("Content-Length", "5"), ("Content-Length", "6"), ("Transfer-Encoding", "chunked")], 100, 400, "conflicting content-length");
    expect_err(c, "bl te before bad cl -> 501", &[("Transfer-Encoding", "chunked"), ("Content-Length", "abc")], 100, 501, "transfer-encoding is not supported");
    expect_err(c, "bl oversize cl before te -> 501", &[("Content-Length", "50"), ("Transfer-Encoding", "chunked")], 10, 501, "transfer-encoding is not supported");

    // Expect: 100-continue on rejected request framing must NOT emit 100 Continue.
    struct ExpectMem {
        chunks: Vec<Vec<u8>>,
        written: Vec<u8>,
    }
    impl std::io::Read for ExpectMem {
        fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
            if self.chunks.is_empty() {
                return Ok(0);
            }
            let n = if buf.len() < self.chunks[0].len() { buf.len() } else { self.chunks[0].len() };
            buf[..n].copy_from_slice(&self.chunks[0][..n]);
            self.chunks[0].drain(..n);
            if self.chunks[0].is_empty() {
                self.chunks.remove(0);
            }
            Ok(n)
        }
    }
    impl std::io::Write for ExpectMem {
        fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
            self.written.extend_from_slice(buf);
            Ok(buf.len())
        }
        fn flush(&mut self) -> std::io::Result<()> {
            Ok(())
        }
    }
    impl crate::server::Transport for ExpectMem {
        fn set_read_timeout(&self, _timeout: Option<std::time::Duration>) -> std::io::Result<()> {
            Ok(())
        }
        fn set_write_timeout(&self, _timeout: Option<std::time::Duration>) -> std::io::Result<()> {
            Ok(())
        }
    }

    let expect_reject_cases: [(&str, &[u8], u16, &str); 6] = [
        (
            "bl expect-100 rejected 413 over limit",
            b"POST /upload HTTP/1.1\r\nHost: localhost\r\nExpect: 100-continue\r\nContent-Length: 65\r\n\r\n",
            413,
            "request body too large",
        ),
        (
            "bl expect-100 rejected 501 transfer-encoding",
            b"POST /upload HTTP/1.1\r\nHost: localhost\r\nExpect: 100-continue\r\nTransfer-Encoding: chunked\r\n\r\n",
            501,
            "transfer-encoding is not supported",
        ),
        (
            "bl expect-100 rejected 501 te before bad cl",
            b"POST /upload HTTP/1.1\r\nHost: localhost\r\nExpect: 100-continue\r\nTransfer-Encoding: chunked\r\nContent-Length: abc\r\n\r\n",
            501,
            "transfer-encoding is not supported",
        ),
        (
            "bl expect-100 rejected 400 malformed cl",
            b"POST /upload HTTP/1.1\r\nHost: localhost\r\nExpect: 100-continue\r\nContent-Length: abc\r\n\r\n",
            400,
            "malformed content-length",
        ),
        (
            "bl expect-100 rejected 400 conflicting cl",
            b"POST /upload HTTP/1.1\r\nHost: localhost\r\nExpect: 100-continue\r\nContent-Length: 5\r\nContent-Length: 6\r\n\r\n",
            400,
            "conflicting content-length",
        ),
        (
            "bl expect-100 rejected 400 bad cl before te",
            b"POST /upload HTTP/1.1\r\nHost: localhost\r\nExpect: 100-continue\r\nContent-Length: abc\r\nTransfer-Encoding: chunked\r\n\r\n",
            400,
            "malformed content-length",
        ),
    ];
    for (label, wire, want_status, want_text) in expect_reject_cases.iter() {
        let mut t = ExpectMem { chunks: vec![wire.to_vec()], written: Vec::new() };
        match crate::server::read_request(&mut t, 64) {
            Ok(_) => c.ok(&format!("{} (unexpected Ok)", label), false),
            Err(e) => {
                let text_ok = if *want_status >= 500 {
                    e.client_text().is_empty()
                        && e.log_line("POST /upload") == format!("error {} POST /upload: {}", want_status, want_text)
                } else {
                    e.client_text() == *want_text
                };
                c.ok(label, e.status() == *want_status && text_ok && t.written.is_empty());
            }
        }
    }

    // Valid Expect: 100-continue emits exactly HTTP/1.1 100 Continue once before reading body.
    let mut t_ok = ExpectMem {
        chunks: vec![
            b"POST /upload HTTP/1.1\r\nHost: localhost\r\nExpect: 100-continue\r\nContent-Length: 5\r\n\r\n".to_vec(),
            b"hello".to_vec(),
        ],
        written: Vec::new(),
    };
    match crate::server::read_request(&mut t_ok, 64) {
        Ok(req) => c.ok(
            "bl expect-100 valid emits preface and reads body",
            t_ok.written == b"HTTP/1.1 100 Continue\r\n\r\n" && req.body == b"hello",
        ),
        Err(e) => c.ok(&format!("bl expect-100 valid failed: {}", e.status()), false),
    }

    // Mixed-case & numeric dup parity with client_text()/log_line().
    c.ok(
        "bl mixed-case numeric dup 005+5 -> 5",
        crate::http::body_length(&head_with(&[("cOnTeNt-LeNgTh", "005"), ("CONTENT-LENGTH", "5")]), 5).ok() == Some(5),
    );
    expect_err(
        c,
        "bl mixed-case te -> 501",
        &[("tRaNsFeR-eNcOdInG", "chunked")],
        100,
        501,
        "transfer-encoding is not supported",
    );
}

// ---------------------------------------------------------------- 12. Reserve Slice 10: whole fixed-response byte-for-byte cross-check

fn pack_response_headers(resp: &Response) -> (Vec<u8>, Vec<crate::pure::Pair>) {
    let mut buf = Vec::new();
    let mut pairs = Vec::new();
    for (name, val) in resp.headers.iter() {
        let ks = buf.len();
        buf.extend_from_slice(crate::pure::header_name(*name));
        let ke = buf.len();
        let vs = buf.len();
        buf.extend_from_slice(val.as_bytes());
        let ve = buf.len();
        pairs.push(crate::pure::Pair {
            key: crate::pure::Span { start: ks, end: ke },
            value: crate::pure::Span { start: vs, end: ve },
        });
    }
    for (name, val) in resp.extra_headers.iter() {
        let ks = buf.len();
        buf.extend_from_slice(name.as_bytes());
        let ke = buf.len();
        let vs = buf.len();
        buf.extend_from_slice(val.as_bytes());
        let ve = buf.len();
        pairs.push(crate::pure::Pair {
            key: crate::pure::Span { start: ks, end: ke },
            value: crate::pure::Span { start: vs, end: ve },
        });
    }
    (buf, pairs)
}

fn check_core_wire_parity(c: &mut Checks, label: &str, resp: &Response, head_only: bool) {
    let live = resp.to_bytes(head_only);
    let (hbuf, hpairs) = pack_response_headers(resp);
    let reason = crate::http::reason_phrase(resp.status).as_bytes();
    let core_wire = crate::pure::serialize_fixed_response(
        resp.status,
        reason,
        hbuf.as_slice(),
        hpairs.as_slice(),
        head_only,
        resp.body.as_slice(),
    );
    match core_wire {
        Some(expected) => {
            c.ok(&format!("s10 parity {label}"), live == expected);
            let boundary = crate::pure::find_head_end(live.as_slice());
            c.ok(&format!("s10 boundary {label}"), boundary.is_some());
            if let Some(end) = boundary {
                c.ok(&format!("s10 boundary inside {label}"), end >= 4 && end <= live.len());
                let framing = crate::pure::decide_response_framing(
                    resp.status,
                    resp.body.len(),
                    head_only,
                    crate::pure::ResponseMode::Fixed,
                );
                let want_body = if framing.emit_body { resp.body.as_slice() } else { b"".as_slice() };
                c.ok(&format!("s10 body slice {label}"), &live[end..] == want_body);
                let lines = crate::pure::split_lines(&live[..end - 2]);
                c.ok(&format!("s10 line count {label}"), lines.len() >= 2);
                let last = &live[lines[lines.len() - 1].start..lines[lines.len() - 1].end];
                c.ok(&format!("s10 last line Connection: close {label}"), last == b"Connection: close");
            }
        }
        None => c.ok(&format!("s10 parity {label} (core returned None)"), false),
    }
}

fn fixed_response_wire_crosscheck(c: &mut Checks) {
    use crate::pure::HeaderValue;
    let hv = |b: &[u8]| HeaderValue::new(b).expect("valid HeaderValue");

    // 200 OK GET & HEAD: empty, normal, and body containing `\r\n\r\n`
    check_core_wire_parity(c, "200 empty GET", &Response::plain_text(""), false);
    check_core_wire_parity(c, "200 empty HEAD", &Response::plain_text(""), true);
    check_core_wire_parity(c, "200 normal GET", &Response::plain_text("hello"), false);
    check_core_wire_parity(c, "200 normal HEAD", &Response::plain_text("hello"), true);
    check_core_wire_parity(c, "200 crlfcrlf body GET", &Response::plain_text("a\r\n\r\nb"), false);
    check_core_wire_parity(c, "200 crlfcrlf body HEAD", &Response::plain_text("a\r\n\r\nb"), true);

    // 201 Created, 204 No Content, 205 Reset Content, 304 Not Modified
    check_core_wire_parity(c, "201 GET", &Response::new(201).body(b"created".to_vec()), false);
    check_core_wire_parity(c, "201 HEAD", &Response::new(201).body(b"created".to_vec()), true);
    check_core_wire_parity(c, "204 empty GET", &Response::new(204), false);
    check_core_wire_parity(c, "204 nonempty GET", &Response::new(204).body(b"ignored-204".to_vec()), false);
    check_core_wire_parity(c, "204 nonempty HEAD", &Response::new(204).body(b"ignored-204".to_vec()), true);
    check_core_wire_parity(c, "205 empty GET", &Response::new(205), false);
    check_core_wire_parity(c, "205 nonempty GET", &Response::new(205).body(b"ignored-205".to_vec()), false);
    check_core_wire_parity(c, "205 nonempty HEAD", &Response::new(205).body(b"ignored-205".to_vec()), true);
    check_core_wire_parity(c, "304 empty GET", &Response::new(304), false);
    check_core_wire_parity(c, "304 nonempty GET", &Response::new(304).body(b"ignored-304".to_vec()), false);
    check_core_wire_parity(c, "304 nonempty HEAD", &Response::new(304).body(b"ignored-304".to_vec()), true);

    // 400 Bad Request, 404 Not Found, 500 Internal Server Error
    check_core_wire_parity(c, "400 GET", &Response::new(400).body(b"bad request".to_vec()), false);
    check_core_wire_parity(c, "404 GET", &Response::new(404).body(b"not found".to_vec()), false);
    check_core_wire_parity(c, "500 GET", &Response::new(500).body(b"error".to_vec()), false);
    check_core_wire_parity(c, "500 HEAD", &Response::new(500).body(b"error".to_vec()), true);

    // Multi-header combining typed HeaderName variants + legal extra_headers
    let multi = Response::new(200)
        .header(HeaderName::ContentType, hv(b"text/plain; charset=utf-8"))
        .header(HeaderName::CacheControl, hv(b"max-age=60"))
        .header(HeaderName::Location, hv(b"/next"))
        .header(HeaderName::Vary, hv(b"Accept"))
        .header(HeaderName::XContentTypeOptions, hv(b"nosniff"))
        .extra_header("Retry-After", hv(b"30"))
        .extra_header("X-Request-Id", hv(b"req-42"))
        .body(b"head\r\n\r\ntail".to_vec());
    check_core_wire_parity(c, "multi-header GET", &multi, false);
    check_core_wire_parity(c, "multi-header HEAD", &multi, true);
}

// ---------------------------------------------------------------- 8. D5 opt-in HTTP error formatter

fn fmt_err_415(_cx: &Cx, _s: &App) -> Result<Response, Error> {
    Err(Error::new(415, "unsupported media type"))
}

fn fmt_err_422(_cx: &Cx, _s: &App) -> Result<Response, Error> {
    Err(Error::new(422, "invalid field"))
}

fn fmt_err_401(_cx: &Cx, _s: &App) -> Result<Response, Error> {
    Err(Error::new(401, "missing credentials"))
}

fn fmt_err_403(_cx: &Cx, _s: &App) -> Result<Response, Error> {
    Err(Error::forbidden())
}

fn fmt_guarded_get(_cx: &Cx, _s: &App, _a: &Allowed) -> Result<Response, Error> {
    Ok(Response::plain_text("secret"))
}

fn fmt_guarded_post(_cx: &Cx, _s: &mut App, _a: &Allowed, _o: &mut Outbox) -> Result<Response, Error> {
    Ok(Response::plain_text("posted"))
}

fn fmt_guarded_page(_cx: &Cx, _s: &App, _a: &Allowed) -> Result<Html, Error> {
    Ok(text("dashboard"))
}

fn fmt_admin_login(cx: &Cx, _s: &App) -> Result<Response, Error> {
    let role = cx.param("role").unwrap_or("viewer");
    let cookie = cx.start_session(1, 1, role)?;
    Ok(Response::see_other(&href("/")).with_session(cookie))
}

fn fmt_rpc_fail(_cx: &Cx, _s: &App, _args: ()) -> Result<i64, crate::proc::ProcError> {
    Err(crate::proc::ProcError::Forbidden)
}

fn fmt_allow_none(_cx: &Cx, _s: &App) -> Result<(), crate::proc::ProcError> {
    Err(crate::proc::ProcError::Forbidden)
}

fn test_json_error_formatter(ctx: &crate::router::ErrorContext<'_>) -> Option<crate::router::FormattedError> {
    // Only customize when JSON was selected (or on explicit plain-text opt-in via path),
    // returning None otherwise so Cascabel's HTML/default responses remain untouched.
    if ctx.media != crate::router::ErrorMedia::Json && ctx.path != "/bad" && ctx.path != "/auth-err" && ctx.path != "/umt" {
        return None;
    }
    let kind_label = match ctx.kind {
        crate::router::HttpErrorKind::NotFound => "not_found",
        crate::router::HttpErrorKind::MethodNotAllowed => "method_not_allowed",
        crate::router::HttpErrorKind::InvalidInput => "invalid_input",
        crate::router::HttpErrorKind::UnsupportedMediaType => "unsupported_media_type",
        crate::router::HttpErrorKind::NotAcceptable => "not_acceptable",
        crate::router::HttpErrorKind::MisdirectedRequest => "misdirected_request",
        crate::router::HttpErrorKind::PayloadTooLarge => "payload_too_large",
        crate::router::HttpErrorKind::TooManyRequests => "too_many_requests",
        crate::router::HttpErrorKind::Conflict => "conflict",
        crate::router::HttpErrorKind::Unauthorized => "unauthorized",
        crate::router::HttpErrorKind::Forbidden => "forbidden",
        crate::router::HttpErrorKind::Internal => "internal",
        crate::router::HttpErrorKind::Unavailable => "unavailable",
        crate::router::HttpErrorKind::Other => "other",
    };
    let doc = crate::json::Json::object()
        .field("status", crate::json::Json::Int(ctx.status as i64))
        .field("kind", crate::json::Json::str(kind_label))
        .field("message", crate::json::Json::str(ctx.message))
        .field("method", crate::json::Json::str(ctx.method.as_str()))
        .field("path", crate::json::Json::str(ctx.path))
        .field("negotiated", crate::json::Json::Bool(ctx.negotiated_accept));
    if ctx.media == crate::router::ErrorMedia::Json {
        crate::router::FormattedError::new("application/problem+json", doc.to_bytes())
    } else {
        Some(crate::router::FormattedError::plain_text(&format!(
            "custom:{}:{}:{}",
            ctx.status, kind_label, ctx.message
        )))
    }
}

fn test_noop_error_formatter(_ctx: &crate::router::ErrorContext<'_>) -> Option<crate::router::FormattedError> {
    None
}

fn http_error_formatter(c: &mut Checks) {
    let make_access = |with_login: bool| {
        let policy = PolicyDecl::new()
            .roles(&["viewer", "admin"])
            .resource("item", &["view", "write"])
            .allow("item", "view", Who::Member)
            .allow("item", "write", Who::Role("admin"));
        let mut cfg = SessionConfig::new(Hmac::new(b"error formatter test key 1234567890!"), 3600);
        if with_login {
            cfg = cfg.login_page(href("/login/form"));
        }
        Access::new(policy, cfg).expect("fmt access")
    };

    let rpc_proc = crate::proc::Procedure::read("fmt_denied", crate::proc::codec::unit(), crate::proc::codec::int("n", 0, 10));
    let ch = crate::push::Channel::new("fmt_ch", crate::proc::codec::int("n", 0, 10));

    let make_router = |access: Access, fmt: Option<crate::router::ErrorFormatter>, hsts: bool| {
        let mut b = Router::<App>::secure(access)
            .public_post_read("/login/{role}", fmt_admin_login)
            .public_page("/", ok_page)
            .public_get("/bad", bad)
            .public_get("/boom", boom)
            .public_get("/busy", busy)
            .public_get("/umt", fmt_err_415)
            .public_get("/invalid", fmt_err_422)
            .public_get("/auth-err", fmt_err_401)
            .public_get("/deny", fmt_err_403)
            .get_for("/api/item", Guard::new("item", "view"), fmt_guarded_get)
            .post_for("/api/item", Guard::new("item", "write"), fmt_guarded_post)
            .page_for("/dashboard", Guard::new("item", "view"), fmt_guarded_page)
            .public_procedure(&rpc_proc, fmt_rpc_fail)
            .public_channel(&ch, fmt_allow_none)
            .hsts(hsts);
        if let Some(f) = fmt {
            b = b.error_formatter(f);
        }
        b.build().expect("fmt router")
    };

    let default_router = make_router(make_access(false), None, true);
    let noop_router = make_router(make_access(false), Some(test_noop_error_formatter), true);
    let custom_router = make_router(make_access(false), Some(test_json_error_formatter), true);
    let login_router = make_router(make_access(true), Some(test_json_error_formatter), false);
    let state = RwLock::new(App { count: 0 });

    // 1. Default & None-returning formatter produce byte-exact identical responses.
    let baseline_cases = vec![
        Request::new(Method::Get, "/missing").with_header("Host", "localhost"),
        Request::new(Method::Get, "/missing").with_header("Host", "localhost").with_header("Accept", "application/json"),
        Request::new(Method::Get, "/bad").with_header("Host", "localhost"),
        Request::new(Method::Get, "/bad").with_header("Host", "localhost").with_header("Accept", "application/json"),
        Request::new(Method::Get, "/api/item").with_header("Host", "localhost"),
        Request::new(Method::Get, "/deny").with_header("Host", "localhost"),
        Request::new(Method::Post, "/bad").with_header("Host", "localhost"),
        Request::new(Method::Get, "/umt").with_header("Host", "localhost"),
        Request::new(Method::Get, "/invalid").with_header("Host", "localhost"),
        Request::new(Method::Get, "/boom").with_header("Host", "localhost"),
        Request::new(Method::Get, "/boom").with_header("Host", "localhost").with_header("Accept", "application/json"),
        Request::new(Method::Get, "/busy").with_header("Host", "localhost"),
        Request::new(Method::Get, "/busy").with_header("Host", "localhost").with_header("Accept", "application/json"),
    ];
    let mut all_identical = true;
    for req in baseline_cases.iter() {
        let a = default_router.handle(req.clone(), &state).to_bytes(false);
        let b = noop_router.handle(req.clone(), &state).to_bytes(false);
        if a != b {
            all_identical = false;
        }
    }
    c.ok("d5: None formatter matches default responses byte-for-byte", all_identical);

    // 2. Missing route (404): custom problem+json on Accept: json, HTML default fallback on Accept: html.
    let r404_json = custom_router.handle(
        Request::new(Method::Get, "/missing?token=secret_q").with_header("Host", "localhost").with_header("Accept", "application/json"),
        &state,
    );
    let b404_json = s(&r404_json.body);
    c.ok(
        "d5: 404 Accept json uses custom formatter, preserves 404/no-store/HSTS and strips query",
        r404_json.status == 404
            && r404_json.header_value(HeaderName::ContentType).as_deref() == Some("application/problem+json")
            && r404_json.header_value(HeaderName::CacheControl).as_deref() == Some("no-store")
            && r404_json.header_value(HeaderName::Vary).is_none()
            && r404_json.header_named("strict-transport-security").is_some()
            && b404_json.contains("\"kind\":\"not_found\"")
            && b404_json.contains("\"path\":\"/missing\"")
            && b404_json.contains("\"negotiated\":true")
            && !b404_json.contains("secret_q"),
    );
    let r404_html = custom_router.handle(
        Request::new(Method::Get, "/missing").with_header("Host", "localhost").with_header("Accept", "text/html"),
        &state,
    );
    let r404_def = default_router.handle(
        Request::new(Method::Get, "/missing").with_header("Host", "localhost").with_header("Accept", "text/html"),
        &state,
    );
    c.ok(
        "d5: 404 Accept html returns None and keeps default HTML byte-for-byte",
        r404_html.status == 404
            && r404_html.to_bytes(false) == r404_def.to_bytes(false),
    );
    let r404_any = custom_router.handle(
        Request::new(Method::Get, "/missing").with_header("Host", "localhost").with_header("Accept", "*/*"),
        &state,
    );
    c.ok(
        "d5: 404 Accept */* keeps HTML default tie-break",
        r404_any.status == 404
            && r404_any.header_value(HeaderName::ContentType).as_deref() == Some("text/html; charset=utf-8"),
    );

    // 3. Invalid input: 400 (cacheable -> Vary: Accept), 400 forced by CT json (no Vary), 415, 422.
    let r400_plain = custom_router.handle(Request::new(Method::Get, "/bad").with_header("Host", "localhost"), &state);
    c.ok(
        "d5: 400 default Accept formats text and preserves Vary: Accept",
        r400_plain.status == 400
            && r400_plain.header_value(HeaderName::ContentType).as_deref() == Some("text/plain; charset=utf-8")
            && r400_plain.header_value(HeaderName::Vary).as_deref() == Some("Accept")
            && s(&r400_plain.body) == "custom:400:invalid_input:title is empty",
    );
    let r400_ct_json = custom_router.handle(
        Request::new(Method::Get, "/bad")
            .with_header("Host", "localhost")
            .with_header("Content-Type", "application/json"),
        &state,
    );
    c.ok(
        "d5: 400 Content-Type json skips Accept negotiation (no Vary, negotiated=false)",
        r400_ct_json.status == 400
            && r400_ct_json.header_value(HeaderName::ContentType).as_deref() == Some("application/problem+json")
            && r400_ct_json.header_value(HeaderName::Vary).is_none()
            && s(&r400_ct_json.body).contains("\"negotiated\":false")
            && s(&r400_ct_json.body).contains("\"kind\":\"invalid_input\""),
    );
    let r415 = custom_router.handle(
        Request::new(Method::Get, "/umt").with_header("Host", "localhost").with_header("Accept", "application/json"),
        &state,
    );
    c.ok(
        "d5: 415 preserves status and Vary: Accept",
        r415.status == 415
            && r415.header_value(HeaderName::ContentType).as_deref() == Some("application/problem+json")
            && r415.header_value(HeaderName::Vary).as_deref() == Some("Accept")
            && s(&r415.body).contains("\"kind\":\"unsupported_media_type\""),
    );
    let r422 = custom_router.handle(
        Request::new(Method::Get, "/invalid").with_header("Host", "localhost").with_header("Accept", "application/json"),
        &state,
    );
    c.ok(
        "d5: 422 preserves status and Cache-Control: no-store",
        r422.status == 422
            && r422.header_value(HeaderName::CacheControl).as_deref() == Some("no-store")
            && s(&r422.body).contains("\"kind\":\"invalid_input\"")
            && s(&r422.body).contains("\"message\":\"invalid field\""),
    );

    // 4. Unauthorized (401): guarded route, handler 401, login redirect untouched, WWW-Authenticate preserved.
    let r401_guard = custom_router.handle(
        Request::new(Method::Get, "/api/item").with_header("Host", "localhost").with_header("Accept", "application/json"),
        &state,
    );
    c.ok(
        "d5: 401 unauthenticated guarded get_for formatted with status and Vary preserved",
        r401_guard.status == 401
            && r401_guard.header_value(HeaderName::ContentType).as_deref() == Some("application/problem+json")
            && r401_guard.header_value(HeaderName::Vary).as_deref() == Some("Accept")
            && s(&r401_guard.body).contains("\"kind\":\"unauthorized\""),
    );
    let r401_post = custom_router.handle(
        Request::new(Method::Post, "/api/item").with_header("Host", "localhost").with_header("Accept", "application/json"),
        &state,
    );
    c.ok("d5: 401 unauthenticated guarded post_for formatted", r401_post.status == 401 && s(&r401_post.body).contains("\"kind\":\"unauthorized\""));
    let r401_handler = custom_router.handle(
        Request::new(Method::Get, "/auth-err").with_header("Host", "localhost"),
        &state,
    );
    c.ok(
        "d5: 401 handler text formatted with Vary: Accept",
        r401_handler.status == 401
            && r401_handler.header_value(HeaderName::Vary).as_deref() == Some("Accept")
            && s(&r401_handler.body) == "custom:401:unauthorized:missing credentials",
    );
    // 303 browser login redirect on guarded page_for is NOT intercepted.
    let r303 = login_router.handle(
        Request::new(Method::Get, "/dashboard").with_header("Host", "localhost").with_header("Accept", "application/json"),
        &state,
    );
    c.ok(
        "d5: 303 login redirect on page_for is not intercepted",
        r303.status == 303
            && r303.header_value(HeaderName::Location).as_deref() == Some("/login/form")
            && r303.header_value(HeaderName::CacheControl).as_deref() == Some("no-store"),
    );
    // Direct preservation check for WWW-Authenticate + Cache-Control + Vary + duplicate Content-Type cleanup.
    let hv = |t: &str| crate::pure::HeaderValue::new(t.as_bytes()).expect("hv");
    let mut challenge_res = Response::new(401)
        .header(HeaderName::ContentType, hv("text/plain; charset=utf-8"))
        .header(HeaderName::CacheControl, hv("no-store"))
        .header(HeaderName::Vary, hv("Accept"))
        .extra_header("WWW-Authenticate", hv("Bearer realm=\"api\""))
        .extra_header("Content-Type", hv("text/stale"))
        .body(b"unauthenticated".to_vec());
    challenge_res.apply_formatted_error(hv("application/problem+json"), b"{\"error\":\"auth\"}".to_vec());
    let challenge_wire = s(&challenge_res.to_bytes(false));
    c.ok(
        "d5: apply_formatted_error preserves 401, WWW-Authenticate, Cache-Control, Vary and replaces duplicate Content-Type",
        challenge_res.status == 401
            && challenge_res.header_named("WWW-Authenticate").as_deref() == Some("Bearer realm=\"api\"")
            && challenge_res.header_value(HeaderName::CacheControl).as_deref() == Some("no-store")
            && challenge_res.header_value(HeaderName::Vary).as_deref() == Some("Accept")
            && challenge_wire.matches("Content-Type:").count() == 1
            && challenge_wire.contains("Content-Type: application/problem+json\r\n")
            && !challenge_wire.contains("text/stale"),
    );

    // 5. Forbidden (403): policy refusal, cross-origin refusal, missing CSRF.
    let login = custom_router.handle(Request::new(Method::Post, "/login/viewer").with_header("Host", "localhost"), &state);
    let viewer_cookie = session_pair(&login);
    let r403_csrf = custom_router.handle(
        Request::new(Method::Post, "/api/item")
            .with_header("Host", "localhost")
            .with_header("Cookie", &viewer_cookie)
            .with_header("Accept", "application/json"),
        &state,
    );
    c.ok(
        "d5: 403 missing CSRF formatted with status and no-store preserved",
        r403_csrf.status == 403
            && r403_csrf.header_value(HeaderName::CacheControl).as_deref() == Some("no-store")
            && s(&r403_csrf.body).contains("\"kind\":\"forbidden\""),
    );
    let viewer_csrf = custom_router.csrf_token_for_cookie(&viewer_cookie).unwrap_or_default();
    let r403_role = custom_router.handle(
        Request::new(Method::Post, "/api/item")
            .with_header("Host", "localhost")
            .with_header("Cookie", &viewer_cookie)
            .with_header("X-Cascabel-Csrf", &viewer_csrf)
            .with_header("Accept", "application/json"),
        &state,
    );
    c.ok(
        "d5: 403 denied role formatted with status and no-store preserved",
        r403_role.status == 403
            && r403_role.header_value(HeaderName::CacheControl).as_deref() == Some("no-store")
            && s(&r403_role.body).contains("\"kind\":\"forbidden\""),
    );
    let r403_origin = custom_router.handle(
        Request::new(Method::Post, "/api/item")
            .with_header("Host", "localhost")
            .with_header("Sec-Fetch-Site", "cross-site")
            .with_header("Accept", "application/json"),
        &state,
    );
    c.ok(
        "d5: 403 cross-origin formatted with status and no-store preserved",
        r403_origin.status == 403
            && r403_origin.header_value(HeaderName::CacheControl).as_deref() == Some("no-store")
            && s(&r403_origin.body).contains("\"kind\":\"forbidden\""),
    );

    // 6. Method Not Allowed (405): preserves Allow header!
    let r405 = custom_router.handle(
        Request::new(Method::Post, "/bad").with_header("Host", "localhost").with_header("Accept", "application/json"),
        &state,
    );
    c.ok(
        "d5: 405 preserves status, Allow: GET, HEAD, and Cache-Control: no-store",
        r405.status == 405
            && r405.header_value(HeaderName::Allow).as_deref() == Some("GET, HEAD")
            && r405.header_value(HeaderName::CacheControl).as_deref() == Some("no-store")
            && r405.header_value(HeaderName::ContentType).as_deref() == Some("application/problem+json")
            && s(&r405.body).contains("\"kind\":\"method_not_allowed\""),
    );

    // 7. Internal errors (500 & 503): never leak internal detail!
    let r500 = custom_router.handle(
        Request::new(Method::Get, "/boom").with_header("Host", "localhost").with_header("Accept", "application/json"),
        &state,
    );
    let b500 = s(&r500.body);
    c.ok(
        "d5: 500 formatter receives only safe generic message, never internal detail",
        r500.status == 500
            && r500.header_value(HeaderName::CacheControl).as_deref() == Some("no-store")
            && b500.contains("\"kind\":\"internal\"")
            && b500.contains(ErrorKind::Internal.explanation())
            && !b500.contains("poisoned")
            && !b500.contains("hunter2")
            && !b500.contains("app.db"),
    );
    let r503 = custom_router.handle(
        Request::new(Method::Get, "/busy").with_header("Host", "localhost").with_header("Accept", "application/json"),
        &state,
    );
    let b503 = s(&r503.body);
    c.ok(
        "d5: 503 formatter receives only safe Unavailable message, never internal detail",
        r503.status == 503
            && b503.contains("\"kind\":\"unavailable\"")
            && b503.contains(ErrorKind::Unavailable.explanation())
            && !b503.contains("hunter2"),
    );

    // 8. HEAD semantics, Content-Type validation, RPC/stream isolation.
    let head_res = custom_router.handle(
        Request::new(Method::Head, "/missing").with_header("Host", "localhost").with_header("Accept", "application/json"),
        &state,
    );
    let head_wire = s(&head_res.to_bytes(true));
    let expected_len = format!("Content-Length: {}\r\n", head_res.body.len());
    let head_split = head_wire.split("\r\n\r\n").nth(1).unwrap_or("NONEMPTY");
    c.ok(
        "d5: HEAD keeps formatted Content-Type and Content-Length with empty body",
        head_res.status == 404
            && head_res.body.len() > 0
            && head_wire.contains("Content-Type: application/problem+json\r\n")
            && head_wire.contains(&expected_len)
            && head_wire.contains("X-Content-Type-Options: nosniff\r\n")
            && head_split.is_empty(),
    );

    c.ok("d5: FormattedError::new rejects CRLF", crate::router::FormattedError::new("application/json\r\nX-Evil: 1", b"{}".to_vec()).is_none());
    c.ok("d5: FormattedError::new rejects CR", crate::router::FormattedError::new("application/json\rx", b"{}".to_vec()).is_none());
    c.ok("d5: FormattedError::new rejects LF", crate::router::FormattedError::new("application/json\nx", b"{}".to_vec()).is_none());
    c.ok("d5: FormattedError::new rejects NUL", crate::router::FormattedError::new("application/json\0x", b"{}".to_vec()).is_none());
    c.ok("d5: FormattedError::new rejects 0x01", crate::router::FormattedError::new("application/json\x01x", b"{}".to_vec()).is_none());
    c.ok("d5: FormattedError::new rejects DEL 0x7f", crate::router::FormattedError::new("application/json\x7fx", b"{}".to_vec()).is_none());
    c.ok("d5: FormattedError::new rejects empty", crate::router::FormattedError::new("", b"{}".to_vec()).is_none());
    c.ok("d5: FormattedError::new rejects wildcard */*", crate::router::FormattedError::new("*/*", b"{}".to_vec()).is_none());
    c.ok("d5: FormattedError::new rejects wildcard application/*", crate::router::FormattedError::new("application/*", b"{}".to_vec()).is_none());
    c.ok("d5: FormattedError::new rejects wildcard */json", crate::router::FormattedError::new("*/json", b"{}".to_vec()).is_none());
    c.ok("d5: FormattedError::new rejects malformed media type", crate::router::FormattedError::new("not a type", b"{}".to_vec()).is_none());
    c.ok(
        "d5: FormattedError::new accepts valid media type with param",
        crate::router::FormattedError::new(" application/problem+json; charset=utf-8 ", b"{}".to_vec())
            .map(|fe| s(fe.content_type().as_bytes()) == "application/problem+json; charset=utf-8")
            == Some(true),
    );
    let fe_json = crate::router::FormattedError::json(&crate::json::Json::object().field("ok", crate::json::Json::Bool(false)));
    c.ok("d5: FormattedError::json helper", s(fe_json.content_type().as_bytes()) == "application/json" && s(fe_json.body()) == "{\"ok\":false}");
    let fe_html = crate::router::FormattedError::html(text("<b>err</b>"));
    c.ok("d5: FormattedError::html helper", s(fe_html.content_type().as_bytes()) == "text/html; charset=utf-8" && s(fe_html.body()) == "&lt;b&gt;err&lt;/b&gt;");

    // Formatting a non-HTML base error as text/html attaches CSP, Referrer-Policy, and X-Frame-Options.
    fn always_html_formatter(_ctx: &crate::router::ErrorContext<'_>) -> Option<crate::router::FormattedError> {
        Some(crate::router::FormattedError::html(text("custom html")))
    }
    fn upper_html_formatter(_ctx: &crate::router::ErrorContext<'_>) -> Option<crate::router::FormattedError> {
        crate::router::FormattedError::new("TEXT/HTML; charset=utf-8", b"<p>hi</p>".to_vec())
    }
    let html_on_plain_router = make_router(make_access(false), Some(always_html_formatter), false);
    let r_html_400 = html_on_plain_router.handle(Request::new(Method::Get, "/bad").with_header("Host", "localhost"), &state);
    c.ok(
        "d5: FormattedError::html on 400 attaches CSP, Referrer-Policy, X-Frame-Options and keeps 400 + Vary: Accept",
        r_html_400.status == 400
            && r_html_400.header_value(HeaderName::ContentType).as_deref() == Some("text/html; charset=utf-8")
            && r_html_400.header_value(HeaderName::ContentSecurityPolicy).as_deref() == Some(crate::http::HTML_CSP)
            && r_html_400.header_value(HeaderName::ReferrerPolicy).as_deref() == Some("strict-origin-when-cross-origin")
            && r_html_400.header_value(HeaderName::XFrameOptions).as_deref() == Some("DENY")
            && r_html_400.header_value(HeaderName::Vary).as_deref() == Some("Accept"),
    );
    let upper_html_router = make_router(make_access(false), Some(upper_html_formatter), false);
    let r_html_404_json = upper_html_router.handle(
        Request::new(Method::Get, "/missing").with_header("Host", "localhost").with_header("Accept", "application/json"),
        &state,
    );
    c.ok(
        "d5: TEXT/HTML formatted on JSON 404 attaches CSP, Referrer-Policy, X-Frame-Options and keeps 404 + no-store",
        r_html_404_json.status == 404
            && r_html_404_json.header_value(HeaderName::CacheControl).as_deref() == Some("no-store")
            && r_html_404_json.header_value(HeaderName::ContentSecurityPolicy).as_deref() == Some(crate::http::HTML_CSP)
            && r_html_404_json.header_value(HeaderName::ReferrerPolicy).as_deref() == Some("strict-origin-when-cross-origin")
            && r_html_404_json.header_value(HeaderName::XFrameOptions).as_deref() == Some("DENY"),
    );

    // RPC error keeps structured RPC protocol (not formatted by error_formatter).
    let rpc_path = String::from_utf8_lossy(&rpc_proc.sig.path()).to_string();
    let rpc_res = custom_router.handle(
        Request::new(Method::Post, &rpc_path)
            .with_header("Host", "localhost")
            .with_header("Content-Type", "application/json")
            .with_header(crate::proc::SIG_HEADER, &String::from_utf8_lossy(rpc_proc.sig.hash()))
            .with_body(b"{}"),
        &state,
    );
    c.ok(
        "d5: RPC error keeps structured application/json envelope",
        rpc_res.status == 403
            && rpc_res.header_value(HeaderName::ContentType).as_deref() == Some("application/json")
            && !s(&rpc_res.body).contains("\"negotiated\""),
    );

    // Event stream in-band refusal stays text/event-stream (not formatted by error_formatter).
    let ch_key = String::from_utf8_lossy(&ch.sig().key()).to_string();
    let sse_res = custom_router.handle(
        Request::new(Method::Get, &format!("/_cascabel/events?ch={}", ch_key))
            .with_header("Host", "localhost")
            .with_header("Accept", "application/json"),
        &state,
    );
    c.ok(
        "d5: SSE in-band refusal stays text/event-stream",
        sse_res.status == 200
            && sse_res.stream.is_some()
            && sse_res.header_value(HeaderName::ContentType).as_deref() == Some("text/event-stream"),
    );
}

// ---------------------------------------------------------------- B4. omit_log_paths + Cx::route()

fn log_paths_and_route_pattern(c: &mut Checks) {
    struct State {
        seen_routes: std::sync::Mutex<Vec<Option<String>>>,
        layout_routes: std::sync::Mutex<Vec<Option<String>>>,
    }
    fn item_get(cx: &Cx, st: &State) -> Result<Response, Error> {
        let route = cx.route().map(|s| s.to_string());
        st.seen_routes.lock().unwrap().push(route.clone());
        Ok(Response::plain_text(&route.unwrap_or_else(|| "NONE".to_string())))
    }
    fn item_post(cx: &Cx, st: &mut State) -> Result<Response, Error> {
        let route = cx.route().map(|s| s.to_string());
        st.seen_routes.lock().unwrap().push(route.clone());
        Ok(Response::plain_text(&route.unwrap_or_else(|| "NONE".to_string())))
    }
    fn item_page(cx: &Cx, st: &State) -> Result<Html, Error> {
        st.seen_routes.lock().unwrap().push(cx.route().map(|s| s.to_string()));
        Ok(text(cx.route().unwrap_or("NONE")))
    }
    fn item_layout(cx: &Cx, st: &State, inner: Html) -> Result<Html, Error> {
        st.layout_routes.lock().unwrap().push(cx.route().map(|s| s.to_string()));
        Ok(inner)
    }
    fn files_get(cx: &Cx, _st: &State) -> Result<Response, Error> {
        Ok(Response::plain_text(cx.route().unwrap_or("NONE")))
    }
    fn static_get(cx: &Cx, _st: &State) -> Result<Response, Error> {
        Ok(Response::plain_text(cx.route().unwrap_or("NONE")))
    }
    fn boom_get(_cx: &Cx, _st: &State) -> Result<Response, Error> {
        Err(Error::internal("db_secret_value"))
    }
    fn login_ok(cx: &Cx, _st: &State) -> Result<Response, Error> {
        let cookie = cx.start_session(42, 7, "member")?;
        Ok(Response::plain_text("signed-in").with_session(cookie))
    }
    fn guarded_post(cx: &Cx, _st: &mut State, _a: &Allowed, _o: &mut Outbox) -> Result<Response, Error> {
        Ok(Response::plain_text(cx.route().unwrap_or("NONE")))
    }
    fn fmt_with_path(ctx: &crate::router::ErrorContext<'_>) -> Option<crate::router::FormattedError> {
        if ctx.media != crate::router::ErrorMedia::Json {
            return None;
        }
        let body = crate::json::Json::object()
            .field("status", crate::json::Json::Int(ctx.status as i64))
            .field("path", crate::json::Json::str(ctx.path));
        Some(crate::router::FormattedError::json(&body))
    }

    let sentinel_id = "tok_9f8e7d6c5b4a_SECRETID";
    let sentinel_query = "secret_q=hunter2_query_token";
    let sentinel_tail = "private_dir/ssn_000_00_0000.txt";

    // Hand-built Cx has no matched route pattern.
    let manual = Cx::new(Request::new(Method::Get, &format!("/items/{}?{}", sentinel_id, sentinel_query)), Vec::new());
    c.ok("b4: hand-built Cx::route() is None", manual.route().is_none());

    let policy = PolicyDecl::new()
        .roles(&["member"])
        .resource("item", &["edit"])
        .allow("item", "edit", Who::Member);
    let access = Access::new(policy, SessionConfig::new(Hmac::new(b"b4 route and log paths test key!!"), 3600)).expect("access");

    let quiet = Router::<State>::secure(access)
        .omit_log_paths()
        .allowed_hosts(&["allowed.example"])
        .error_formatter(fmt_with_path)
        .layout("/pages", item_layout)
        .public_get("/items/{id}", item_get)
        .public_post("/items/{id}", item_post)
        .public_page("/pages/{id}", item_page)
        .public_get("/files/{*rest}", files_get)
        .public_get("/static", static_get)
        .public_get("/boom/{id}", boom_get)
        .public_post_read("/login", login_ok)
        .post_for("/guarded/{id}", Guard::new("item", "edit"), guarded_post)
        .build()
        .expect("b4 quiet router");

    let ordinary = Router::<State>::public()
        .public_get("/items/{id}", item_get)
        .build()
        .expect("b4 ordinary router");

    let state = RwLock::new(State {
        seen_routes: std::sync::Mutex::new(Vec::new()),
        layout_routes: std::sync::Mutex::new(Vec::new()),
    });

    // Matched GET, HEAD, POST, page+layout, catch-all, and static routes return exact templates.
    let r_get = quiet.handle(
        Request::new(Method::Get, &format!("/items/{}?{}", sentinel_id, sentinel_query))
            .with_header("Host", "allowed.example"),
        &state,
    );
    let body_get = s(&r_get.body);
    c.ok(
        "b4: GET /items/{id} exposes template only, never raw id or query",
        r_get.status == 200
            && body_get == "/items/{id}"
            && !body_get.contains(sentinel_id)
            && !body_get.contains("hunter2"),
    );

    let r_head = quiet.handle(
        Request::new(Method::Head, &format!("/items/{}", sentinel_id))
            .with_header("Host", "allowed.example"),
        &state,
    );
    c.ok("b4: HEAD /items/{id} matches GET template", r_head.status == 200);

    let r_post = quiet.handle(
        Request::new(Method::Post, &format!("/items/{}?{}", sentinel_id, sentinel_query))
            .with_header("Host", "allowed.example")
            .with_header("Origin", "http://allowed.example"),
        &state,
    );
    c.ok("b4: POST /items/{id} exposes template only", r_post.status == 200 && s(&r_post.body) == "/items/{id}");

    let r_page = quiet.handle(
        Request::new(Method::Get, &format!("/pages/{}?{}", sentinel_id, sentinel_query))
            .with_header("Host", "allowed.example"),
        &state,
    );
    let layout_seen = state.read().unwrap().layout_routes.lock().unwrap().clone();
    c.ok(
        "b4: page and layout both see /pages/{id}",
        r_page.status == 200
            && s(&r_page.body) == "/pages/{id}"
            && layout_seen.len() == 1
            && layout_seen[0].as_deref() == Some("/pages/{id}"),
    );

    let r_files = quiet.handle(
        Request::new(Method::Get, &format!("/files/{}?{}", sentinel_tail, sentinel_query))
            .with_header("Host", "allowed.example"),
        &state,
    );
    c.ok(
        "b4: catch-all route returns /files/{*rest} without raw tail",
        r_files.status == 200 && s(&r_files.body) == "/files/{*rest}" && !s(&r_files.body).contains("ssn_000"),
    );

    let r_static = quiet.handle(
        Request::new(Method::Get, &format!("/static?{}", sentinel_query))
            .with_header("Host", "allowed.example"),
        &state,
    );
    c.ok("b4: static route returns /static without query", r_static.status == 200 && s(&r_static.body) == "/static");

    // Log redaction on matched, 404, 405, and 500 requests.
    let req_match = Request::new(Method::Get, &format!("/items/{}?{}", sentinel_id, sentinel_query));
    let req_404 = Request::new(Method::Get, &format!("/missing/{}?{}", sentinel_id, sentinel_query));
    let req_405 = Request::new(Method::Delete, &format!("/items/{}?{}", sentinel_id, sentinel_query));
    let req_500 = Request::new(Method::Get, &format!("/boom/{}?{}", sentinel_id, sentinel_query));
    c.ok(
        "b4: ordinary router keeps query-free path in request_log",
        ordinary.request_log(&req_match) == format!("GET /items/{}", sentinel_id)
            && !ordinary.request_log(&req_match).contains("hunter2"),
    );
    for (label, req, expected) in [
        ("matched", &req_match, "GET [redacted]"),
        ("404", &req_404, "GET [redacted]"),
        ("405", &req_405, "DELETE [redacted]"),
        ("500", &req_500, "GET [redacted]"),
    ] {
        let line = quiet.request_log(req);
        c.ok(
            &format!("b4: omit_log_paths redacts {}", label),
            line == expected && !line.contains(sentinel_id) && !line.contains("hunter2"),
        );
    }
    let err_line = Error::internal("db_secret_value").log_line(&quiet.request_log(&req_500));
    c.ok(
        "b4: internal 500 error log line redacts path and query",
        err_line.starts_with("error 500 GET [redacted]:")
            && !err_line.contains(sentinel_id)
            && !err_line.contains("hunter2"),
    );

    // Unmatched 404 and 405 preserve status, Allow, Cache-Control: no-store, negotiated JSON, and error_formatter path.
    let count_before = state.read().unwrap().seen_routes.lock().unwrap().len();
    let r_404 = quiet.handle(
        Request::new(Method::Get, &format!("/missing/{}?{}", sentinel_id, sentinel_query))
            .with_header("Host", "allowed.example")
            .with_header("Accept", "application/json"),
        &state,
    );
    let b_404 = s(&r_404.body);
    c.ok(
        "b4: 404 preserves status, JSON Content-Type, Cache-Control: no-store, and error_formatter path",
        r_404.status == 404
            && r_404.header_value(HeaderName::ContentType).as_deref() == Some("application/json")
            && r_404.header_value(HeaderName::CacheControl).as_deref() == Some("no-store")
            && b_404.contains(&format!("/missing/{}", sentinel_id))
            && !b_404.contains("hunter2"),
    );

    let r_405 = quiet.handle(
        Request::new(Method::Delete, &format!("/items/{}?{}", sentinel_id, sentinel_query))
            .with_header("Host", "allowed.example")
            .with_header("Accept", "application/json"),
        &state,
    );
    let b_405 = s(&r_405.body);
    c.ok(
        "b4: 405 preserves status, Allow, Cache-Control: no-store, and error_formatter path",
        r_405.status == 405
            && r_405.header_value(HeaderName::Allow).as_deref() == Some("GET, POST, HEAD")
            && r_405.header_value(HeaderName::ContentType).as_deref() == Some("application/json")
            && r_405.header_value(HeaderName::CacheControl).as_deref() == Some("no-store")
            && b_405.contains(&format!("/items/{}", sentinel_id))
            && !b_405.contains("hunter2"),
    );
    let r_vary = quiet.handle(
        Request::new(Method::Post, &format!("/items/{}", sentinel_id))
            .with_header("Host", "allowed.example")
            .with_header("Origin", "http://allowed.example")
            .with_header("Accept", "application/json")
            .with_header("Content-Type", "application/json")
            .with_header("Content-Type", "text/plain"),
        &state,
    );
    c.ok(
        "b4: cacheable negotiated 400 preserves Vary: Accept with omit_log_paths",
        r_vary.status == 400
            && r_vary.header_value(HeaderName::ContentType).as_deref() == Some("application/json")
            && r_vary.header_value(HeaderName::Vary).as_deref() == Some("Accept"),
    );
    c.ok(
        "b4: unmatched 404 and 405 never invoke handlers",
        state.read().unwrap().seen_routes.lock().unwrap().len() == count_before,
    );

    // Host, duplicate Content-Type, CSRF, and 500 redaction remain intact.
    let r_host = quiet.handle(
        Request::new(Method::Get, &format!("/items/{}", sentinel_id))
            .with_header("Host", "evil.example"),
        &state,
    );
    c.ok("b4: Host allowlist still rejects with 421", r_host.status == 421);

    let r_ct = quiet.handle(
        Request::new(Method::Post, &format!("/items/{}", sentinel_id))
            .with_header("Host", "allowed.example")
            .with_header("Origin", "http://allowed.example")
            .with_header("Content-Type", "application/json")
            .with_header("Content-Type", "text/plain"),
        &state,
    );
    c.ok("b4: duplicate Content-Type still rejects with 400", r_ct.status == 400);

    let r_login = quiet.handle(
        Request::new(Method::Post, "/login")
            .with_header("Host", "allowed.example")
            .with_header("Origin", "http://allowed.example"),
        &state,
    );
    let cookie = session_pair(&r_login);
    c.ok("b4: login succeeded for CSRF check", r_login.status == 200 && !cookie.is_empty());

    let r_no_csrf = quiet.handle(
        Request::new(Method::Post, &format!("/guarded/{}", sentinel_id))
            .with_header("Host", "allowed.example")
            .with_header("Origin", "http://allowed.example")
            .with_header("Cookie", &cookie),
        &state,
    );
    c.ok("b4: missing CSRF still rejects with 403", r_no_csrf.status == 403);

    let r_csrf_ok = quiet.handle(
        quiet.with_csrf(
            Request::new(Method::Post, &format!("/guarded/{}", sentinel_id))
                .with_header("Host", "allowed.example")
                .with_header("Origin", "http://allowed.example")
                .with_header("Cookie", &cookie),
        ),
        &state,
    );
    c.ok("b4: valid CSRF allows guarded POST and returns template", r_csrf_ok.status == 200 && s(&r_csrf_ok.body) == "/guarded/{id}");

    let r_500 = quiet.handle(
        Request::new(Method::Get, &format!("/boom/{}?{}", sentinel_id, sentinel_query))
            .with_header("Host", "allowed.example")
            .with_header("Accept", "application/json"),
        &state,
    );
    c.ok(
        "b4: 500 response never leaks internal detail and preserves JSON format",
        r_500.status == 500
            && r_500.header_value(HeaderName::ContentType).as_deref() == Some("application/json")
            && !s(&r_500.body).contains("db_secret_value")
            && !s(&r_500.body).contains("hunter2"),
    );
}
