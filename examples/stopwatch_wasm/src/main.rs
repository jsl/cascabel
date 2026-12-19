//! Example app: the counter and stopwatch islands of `client_expr::examples`, run in the
//! browser as WebAssembly modules (client/WASM-DESIGN.md) through `client_shim`. The page
//! loads one script, `/_cascabel/shim.js`; each island is a module served from
//! `/_cascabel/wasm/NAME.HASH16.wasm` and fetched with its SRI hash.
//!
//! Pages are served through `.get` handlers wrapped in `client_shim::allow_wasm`, because
//! `cascabel::http::HTML_CSP` deliberately has no `'wasm-unsafe-eval'` (Wasm is opt-in per page;
//! docs/wasm.md, "CSP").
//! Stopping the stopwatch posts its `save` form (`REFRESH`); `POST /timer/stop` answers the
//! saved runs as a fragment for the `entries` slot, or a 303 without JavaScript.
//!
//!   stopwatch_wasm               serve on HOST:PORT (default 127.0.0.1:3000)
//!   stopwatch_wasm --self-check  routes, headers and placeholder markup, no socket
//!   stopwatch_wasm --page        print the home page's HTML
//!
//! With `CASCABEL_TEST_REPLAY=1` (client/shim/test/browser.sh only) it also serves
//! `/test/replay.js`, `/plain` (the same page under the server's default CSP, which blocks
//! Wasm compilation) and `/test/expect/...` (the server's render for a given model).

use std::sync::RwLock;
use std::time::{SystemTime, UNIX_EPOCH};

use cascabel::view::{el, text};
use cascabel::{encode_form, AttrName, Attrs, Cx, Error, Field, Html, Method, Request, Response, Router, StaticType, Tag};
use client_expr::{examples, render, Checked, Model, Value};
use client_shim::{allow_wasm, embed, scripts, sha256, base64, HasWasmIslands, WasmIslands, SHIM_JS, WASM_HTML_CSP};

const ELAPSED: Field = Field::new("elapsed_ms", "Elapsed");
const REPLAY_JS: &str = include_str!("replay.js");
const STYLESHEET: &str = ".stopwatch .elapsed { font: 2rem monospace; }\n.counter .count { margin: 0 0.5rem; }\n";

mod routes {
    use cascabel::{root, Route0, Route1};

    pub fn home() -> Route0 {
        root()
    }
    pub fn plain() -> Route0 {
        root().lit("plain")
    }
    pub fn stop() -> Route0 {
        root().lit("timer").lit("stop")
    }
    pub fn stylesheet() -> Route0 {
        root().lit("assets").lit("stopwatch_wasm.css")
    }
    pub fn replay() -> Route0 {
        root().lit("test").lit("replay.js")
    }
    pub fn expect_counter() -> Route1<u64> {
        root().lit("test").lit("expect").lit("counter").param("count")
    }
    pub fn expect_stopwatch() -> Route0 {
        root().lit("test").lit("expect").lit("stopwatch")
    }
}

struct App {
    islands: WasmIslands,
    counter: Checked,
    stopwatch: Checked,
    entries: Vec<u64>,
    replay: bool,
}

impl HasWasmIslands for App {
    fn wasm_islands(&self) -> &WasmIslands {
        &self.islands
    }
}

fn now_ms() -> i64 {
    match SystemTime::now().duration_since(UNIX_EPOCH) {
        Ok(d) => d.as_millis() as i64,
        Err(_) => 0,
    }
}

fn entries(app: &App) -> Html {
    let mut out = Html::empty();
    for ms in app.entries.iter() {
        let secs = ms / 1000;
        let label = format!("{:02}:{:02}:{:02}", secs / 3600, (secs / 60) % 60, secs % 60);
        out.push(el(Tag::Li, Attrs::new(), vec![text(&label)]));
    }
    out
}

fn counter_model(app: &App, n: i64) -> Result<Model, Error> {
    app.counter.model(vec![Value::Int(n)]).ok_or_else(|| Error::internal("counter model"))
}

fn stopwatch_model(app: &App, now: i64) -> Result<Model, Error> {
    app.stopwatch
        .model(vec![Value::Bool(false), Value::Int(0), Value::Int(0), Value::Int(now), Value::Int(0)])
        .ok_or_else(|| Error::internal("stopwatch model"))
}

fn page(app: &App) -> Result<Response, Error> {
    let counter = counter_model(app, 0)?;
    let stopwatch = stopwatch_model(app, now_ms())?;
    let mut head = vec![
        cascabel::view::void(
            cascabel::VoidTag::Link,
            Attrs::new().set(AttrName::Rel, b"stylesheet").url(cascabel::UrlAttr::Href, &routes::stylesheet().href()),
        ),
    ];
    // The replay (test only) goes first, so its console hook sees the shim's first errors.
    if app.replay {
        head.push(cascabel::view::script(&routes::replay().href()));
    }
    head.push(scripts());
    let sw = embed(&app.islands, &app.stopwatch, &stopwatch, vec![entries(app)]).ok_or_else(|| Error::internal("stopwatch not added"))?;
    let ct = embed(&app.islands, &app.counter, &counter, vec![]).ok_or_else(|| Error::internal("counter not added"))?;
    Ok(Response::html(cascabel::view::document(
        "Wasm islands",
        head,
        vec![el(Tag::Main, Attrs::new(), vec![
            el(Tag::H1, Attrs::new(), vec![text("Stopwatch")]),
            sw,
            el(Tag::H2, Attrs::new(), vec![text("Counter")]),
            ct,
            el(Tag::Div, Attrs::new().set(AttrName::Id, b"replay-result"), vec![]),
        ])],
    )))
}

/// GET /: the page, with the CSP that allows Wasm compilation.
fn home(_cx: &Cx, app: &App) -> Result<Response, Error> {
    Ok(allow_wasm(page(app)?))
}

/// GET /plain (replay only): the same page under the server's default HTML_CSP.
fn plain(_cx: &Cx, app: &App) -> Result<Response, Error> {
    if !app.replay {
        return Err(Error::not_found());
    }
    page(app)
}

fn stop(cx: &Cx, app: &mut App) -> Result<Response, Error> {
    let elapsed = cx.form()?.require_u64(ELAPSED)?;
    if elapsed > 1000 * 60 * 60 * 24 * 365 {
        return Err(Error::bad_request("elapsed_ms out of range"));
    }
    app.entries.push(elapsed);
    Ok(Response::see_other_or_fragment(cx, &routes::home().href(), entries(app)))
}

fn replay_js(_cx: &Cx, app: &App) -> Result<Response, Error> {
    if !app.replay {
        return Err(Error::not_found());
    }
    Ok(Response::static_bytes(StaticType::JavaScript, REPLAY_JS.as_bytes()))
}

/// The server's render of the counter at `count`, as text, for the browser test.
fn expect_counter(cx: &Cx, app: &App) -> Result<Response, Error> {
    if !app.replay {
        return Err(Error::not_found());
    }
    let n = routes::expect_counter().arg(cx)?;
    let m = counter_model(app, n.min(1_000_000) as i64)?;
    Ok(Response::static_bytes(StaticType::PlainText, &render(&app.counter, &m, vec![]).into_bytes()))
}

/// The server's render of a stopped, reset stopwatch with the saved runs in its slot.
fn expect_stopwatch(_cx: &Cx, app: &App) -> Result<Response, Error> {
    if !app.replay {
        return Err(Error::not_found());
    }
    let m = stopwatch_model(app, 0)?;
    Ok(Response::static_bytes(StaticType::PlainText, &render(&app.stopwatch, &m, vec![entries(app)]).into_bytes()))
}

fn stylesheet(_cx: &Cx, _app: &App) -> Result<Response, Error> {
    Ok(Response::static_bytes(StaticType::Css, STYLESHEET.as_bytes()))
}

fn app(replay: bool) -> App {
    let counter = examples::counter();
    let stopwatch = examples::stopwatch_at(&routes::stop().href());
    let mut islands = WasmIslands::new();
    islands.add(&counter);
    islands.add(&stopwatch);
    App { islands, counter, stopwatch, entries: Vec::new(), replay }
}

fn router() -> Router<App> {
    let builder = Router::public()
        .public_get(routes::home(), home)
        .public_get(routes::plain(), plain)
        .public_post(routes::stop(), stop)
        .public_get(routes::stylesheet(), stylesheet)
        .public_get(routes::replay(), replay_js)
        .public_get(routes::expect_counter(), expect_counter)
        .public_get(routes::expect_stopwatch(), expect_stopwatch);
    client_shim::routes(builder).build().expect("stopwatch_wasm router")
}

fn get(router: &Router<App>, state: &RwLock<App>, path: &str) -> Response {
    router.handle(Request::new(Method::Get, path), state)
}

fn header(r: &Response, name: cascabel::HeaderName) -> String {
    r.header_value(name).unwrap_or_default()
}

fn self_check() -> Vec<String> {
    use cascabel::HeaderName as H;
    let mut failures = Vec::new();
    let mut check = |ok: bool, what: &str| {
        if !ok {
            failures.push(what.to_string());
        }
    };
    let router = self::router();
    let state = RwLock::new(app(false));

    let shim = get(&router, &state, "/_cascabel/shim.js");
    check(shim.status == 200, "shim.js: 200");
    check(header(&shim, H::ContentType) == "text/javascript; charset=utf-8", "shim.js: content type");
    check(shim.body == SHIM_JS.as_bytes(), "shim.js: body is the embedded shim");

    let (files, sris) = {
        let g = state.read().unwrap();
        let mut files = Vec::new();
        let mut sris = Vec::new();
        for c in [&g.counter, &g.stopwatch] {
            files.push(g.islands.file_name(c.name()).unwrap_or_default());
            sris.push(g.islands.integrity(c.name()).unwrap_or_default());
        }
        (files, sris)
    };
    for (file, sri) in files.iter().zip(sris.iter()) {
        let r = get(&router, &state, &format!("/_cascabel/wasm/{}", file));
        check(r.status == 200, &format!("{}: 200 (got {})", file, r.status));
        check(header(&r, H::ContentType) == "application/wasm", &format!("{}: Content-Type application/wasm, no parameter", file));
        check(header(&r, H::CacheControl) == "public, max-age=31536000, immutable", &format!("{}: immutable", file));
        check(header(&r, H::ContentSecurityPolicy) == "default-src 'none'; sandbox", &format!("{}: sandbox CSP", file));
        check(String::from_utf8_lossy(&r.to_bytes(false)).contains("X-Content-Type-Options: nosniff"), &format!("{}: nosniff", file));
        check(&r.body[..4] == b"\0asm", &format!("{}: a Wasm module", file));
        check(*sri == format!("sha256-{}", base64(&sha256(&r.body))), &format!("{}: integrity matches the served bytes", file));
        let head = Request::new(Method::Head, &format!("/_cascabel/wasm/{}", file));
        check(router.handle(head, &state).status == 200, &format!("{}: HEAD", file));
    }
    let counter_file = files[0].clone();
    let wrong = counter_file.replacen(".", ".f", 1);
    for bad in [
        format!("/_cascabel/wasm/{}", wrong),
        "/_cascabel/wasm/counter.wasm".to_string(),
        "/_cascabel/wasm/counter.0000000000000000.wasm".to_string(),
        "/_cascabel/wasm/nope.0123456789abcdef.wasm".to_string(),
        "/_cascabel/wasm/COUNTER.0123456789abcdef.wasm".to_string(),
        "/_cascabel/wasm/..%2Fshim.js".to_string(),
        "/_cascabel/wasm/".to_string(),
        "/_cascabel/runtime.js".to_string(),
    ] {
        let s = get(&router, &state, &bad).status;
        check(s == 404 || s == 400 || s == 308, &format!("{}: refused (got {})", bad, s));
    }

    let page = get(&router, &state, "/");
    let html = String::from_utf8_lossy(&page.body).to_string();
    check(page.status == 200, "page: 200");
    check(header(&page, H::ContentSecurityPolicy) == WASM_HTML_CSP, "page: CSP allows wasm-unsafe-eval (allow_wasm)");
    check(!header(&page, H::ContentSecurityPolicy).contains("'unsafe-eval'") || header(&page, H::ContentSecurityPolicy).contains("'wasm-unsafe-eval'"), "page: no plain unsafe-eval");
    check(html.matches("<script").count() == 1 && html.contains("<script src=\"/_cascabel/shim.js\" defer></script>"), "page: exactly one script, the shim");
    check(!html.contains(" onclick") && !html.contains(" style="), "page: no handler or style attributes");
    check(html.contains(&format!(
        concat!(
            "<div class=\"cascabel-wasm\"><input type=\"hidden\" name=\"cascabel-wasm\" value=\"{}\" autocomplete=\"off\">",
            "<input type=\"hidden\" name=\"cascabel-sri\" value=\"{}\" autocomplete=\"off\">",
            "<input type=\"hidden\" name=\"cascabel-model\" value=\"0000000000000000\" autocomplete=\"off\">",
            "<div class=\"counter\"><button>-</button><span class=\"count\">0</span><button>+</button><button disabled>reset</button></div></div>"
        ),
        counter_file.trim_end_matches(".wasm"),
        sris[0]
    )), "page: counter placeholder of §5.3");
    check(html.contains("<input type=\"hidden\" name=\"cascabel-model\" value=\"00000000000000000000000000000000"), "page: stopwatch model blob (running false, started_at 0, banked 0)");
    check(html.contains("<form id=\"save\" method=\"post\" action=\"/timer/stop\">"), "page: island form posts to the typed stop route");
    check(html.contains("<ul id=\"entries\" class=\"entries\"></ul>"), "page: empty entries slot");
    check(!html.contains("cascabel-island") && !html.contains("runtime.js"), "page: nothing of the JavaScript backend");
    for p in ["/plain", "/test/replay.js", "/test/expect/counter/3", "/test/expect/stopwatch"] {
        check(get(&router, &state, p).status == 404, &format!("{}: 404 without the replay switch", p));
    }

    let post = |fragment: bool, body: &[u8]| {
        let mut r = Request::new(Method::Post, "/timer/stop")
            .with_header("Host", "localhost")
            .with_header("Content-Type", "application/x-www-form-urlencoded")
            .with_body(body);
        if fragment {
            r = r.with_header("X-Cascabel-Fragment", "1");
        }
        router.handle(r, &state)
    };
    check(post(false, &encode_form(&[(ELAPSED, "3722500")])).status == 303, "stop: plain post is 303");
    let frag = post(true, &encode_form(&[(ELAPSED, "1000")]));
    check(frag.status == 200 && header(&frag, H::ContentType).starts_with("text/html"), "stop: fragment is text/html");
    check(String::from_utf8_lossy(&frag.body) == "<li>01:02:02</li><li>00:00:01</li>", "stop: fragment is the list");
    check(post(true, b"elapsed_ms=-5").status == 400, "stop: negative is 400");

    let rstate = RwLock::new(app(true));
    let plain = get(&router, &rstate, "/plain");
    check(plain.status == 200 && header(&plain, H::ContentSecurityPolicy) == cascabel::http::HTML_CSP, "replay: /plain keeps the default CSP");
    check(String::from_utf8_lossy(&get(&router, &rstate, "/test/expect/counter/3").body)
        == "<div class=\"counter\"><button>-</button><span class=\"count\">3</span><button>+</button><button>reset</button></div>", "replay: expected counter render");
    check(String::from_utf8_lossy(&get(&router, &rstate, "/").body).contains("<script src=\"/test/replay.js\" defer></script>"), "replay: page loads replay.js");

    let mut dup = WasmIslands::new();
    check(dup.try_add(&examples::counter()).is_ok(), "try_add: first");
    check(dup.try_add(&examples::counter()).is_err(), "try_add: duplicate refused");
    drop(check);
    failures
}

fn main() {
    let args: Vec<String> = std::env::args().collect();
    let replay = std::env::var("CASCABEL_TEST_REPLAY").map(|v| v == "1").unwrap_or(false);
    if args.iter().any(|a| a == "--self-check") {
        let failures = self_check();
        if failures.is_empty() {
            println!("stopwatch_wasm self-check: all passed");
        } else {
            for f in failures.iter() {
                println!("FAIL {}", f);
            }
            std::process::exit(1);
        }
        return;
    }
    if args.iter().any(|a| a == "--page") {
        let state = RwLock::new(app(replay));
        print!("{}", String::from_utf8_lossy(&get(&router(), &state, "/").body));
        return;
    }
    cascabel::start(router(), app(replay)).unwrap();
}
