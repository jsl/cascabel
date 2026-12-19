//! Example app: a stopwatch island (start/stop/reset, a clock that ticks every 250 ms)
//! and a counter island, both from `client_expr::examples` (client/DESIGN.md §8),
//! compiled to JavaScript by `client_js` and served by `client_runtime`. There is no
//! hand-written app JavaScript: the page loads the runtime and the two compiled
//! island files, all same-origin, under `script-src 'self'`.
//!
//! Stopping the stopwatch posts the island's `save` form through the runtime's
//! `Refresh` effect; `POST /timer/stop` answers the saved runs as an HTML fragment
//! (`Response::see_other_or_fragment`), which the runtime puts into the `entries`
//! slot. Without JavaScript the same form post gets a 303 back to the page.
//!
//! Every path is a typed route declared once in `routes`; the island's form action
//! is built from `routes::stop()`, the same value the handler is registered under.
//!
//! Laps (DESIGN-SERVER-CALLS.md §9.2): the island's Lap button calls the typed write
//! procedure `save_lap` (`POST /_cascabel/rpc/save_lap`), whose handler stores the lap and
//! publishes on the `laps` channel. Every open page listens on `laps` over one event stream
//! and reloads its `lap_list` slot from `GET /laps`, so a lap in one tab shows in all. The
//! page carries its event cursor (`cursor_meta`), so a page's stream replays exactly the
//! writes made after it was rendered. The islands are served only through
//! `Islands::link(&router)`, which fails unless `save_lap` and `laps` are registered with
//! the signatures the island was built against.
//!
//!   stopwatch                 serve on HOST:PORT (default 127.0.0.1:3000)
//!   stopwatch --self-check    run this crate's checks, no socket
//!   stopwatch --page          print the home page's HTML
//!   stopwatch --island NAME   print the island file served at /_cascabel/islands/NAME.js
//!   stopwatch --unlinked      link against a router without save_lap/laps: must fail
//!                             (prints the problems and exits 1; checked out of process)
//!
//! `STOPWATCH_LAP_MAX_MS=N` (test only) registers `save_lap` with another argument bound,
//! so another hash, and serves a small variant island built against it: a "deploy" with a
//! changed signature, for client/runtime/test/two_tabs.sh.
//!
//! With `CASCABEL_TEST_REPLAY=1` the page also loads `/test/replay.js`, a script that
//! clicks through the islands; it exists only for client/runtime/test/browser.sh and
//! is 404 otherwise.

use std::sync::RwLock;
use std::time::{SystemTime, UNIX_EPOCH};

use cascabel::view::{el, text};
use cascabel::{codec, encode_form, AttrName, Attrs, Channel, Cx, Error, Field, Html, Method, Outbox, ProcError, Procedure, Request, Response, Router, StaticType, Tag, WriteProc};
use client_expr::wire::{ChanSig, ProcSig};
use client_expr::{examples, Builder, Checked, Name, Value, MAX_INT};
use client_runtime::{cursor_meta, embed, is_fragment_request, scripts, HasIslands, Islands, LinkProblem, Linked, RUNTIME_JS};

const ELAPSED: Field = Field::new("elapsed_ms", "Elapsed");
const REPLAY_JS: &str = include_str!("replay.js");
const STYLESHEET: &str = ".stopwatch .elapsed { font: 2rem monospace; }\n.counter .count { margin: 0 0.5rem; }\n";

/// The app's paths, each declared once: registration and links use the same value.
mod routes {
    use cascabel::{root, Route0};

    pub fn home() -> Route0 {
        root()
    }
    pub fn stop() -> Route0 {
        root().lit("timer").lit("stop")
    }
    pub fn stylesheet() -> Route0 {
        root().lit("assets").lit("stopwatch.css")
    }
    pub fn replay() -> Route0 {
        root().lit("test").lit("replay.js")
    }
    pub fn laps() -> Route0 {
        root().lit("laps")
    }
}

/// The largest lap: one year of milliseconds, as in the `save_lap` signature of §9.2.
const LAP_MAX_MS: i64 = 31536000000;

/// `save_lap`'s argument bound: `LAP_MAX_MS`, or `STOPWATCH_LAP_MAX_MS` in the test-only
/// "changed signature" mode.
fn lap_max() -> i64 {
    match std::env::var("STOPWATCH_LAP_MAX_MS") {
        Ok(text) => match text.parse::<i64>() {
            Ok(n) if n >= 0 && n <= LAP_MAX_MS => n,
            _ => LAP_MAX_MS,
        },
        Err(_) => LAP_MAX_MS,
    }
}

/// The write procedure `save_lap`: `{elapsed_ms}` -> `{count}`. Declared once; the router
/// registers it and the island's call is checked against its hash by `Islands::link`.
fn save_lap_proc(max_ms: i64) -> WriteProc<i64, i64> {
    Procedure::write("save_lap", codec::int("elapsed_ms", 0, max_ms), codec::int("count", 0, MAX_INT))
}

/// The channel `laps`: `{count}`, published after every saved lap.
fn laps_channel() -> Channel<i64> {
    Channel::new("laps", codec::int("count", 0, MAX_INT))
}

struct App {
    islands: Linked,
    counter: Checked,
    stopwatch: Checked,
    entries: Vec<u64>,
    laps: Vec<i64>,
    replay: bool,
}

impl HasIslands for App {
    fn islands(&self) -> &Linked {
        &self.islands
    }
}

fn now_ms() -> i64 {
    match SystemTime::now().duration_since(UNIX_EPOCH) {
        Ok(d) => d.as_millis() as i64,
        Err(_) => 0,
    }
}

/// The slot's children: one `<li>` per saved run, newest last.
fn entries(app: &App) -> Html {
    let mut out = Html::empty();
    for ms in app.entries.iter() {
        let secs = ms / 1000;
        let label = format!("{:02}:{:02}:{:02}", secs / 3600, (secs / 60) % 60, secs % 60);
        out.push(el(Tag::Li, Attrs::new(), vec![text(&label)]));
    }
    out
}

/// The `lap_list` slot's children: one `<li>` per saved lap, oldest first.
fn lap_items(app: &App) -> Html {
    let mut out = Html::empty();
    for ms in app.laps.iter() {
        let secs = ms / 1000;
        let label = format!("{:02}:{:02}:{:02}.{:03}", secs / 3600, (secs / 60) % 60, secs % 60, ms % 1000);
        out.push(el(Tag::Li, Attrs::new(), vec![text(&label)]));
    }
    out
}

/// GET /laps: the lap list, which the runtime's `reload` effect asks for as a fragment.
fn laps_page(_cx: &Cx, app: &App) -> Result<Html, Error> {
    Ok(lap_items(app))
}

/// The `save_lap` handler, under the write lock. Its event is sequenced only if it returns
/// `Ok` (the router flushes the outbox before unlocking).
fn save_lap(_cx: &Cx, app: &mut App, elapsed_ms: i64, out: &mut Outbox) -> Result<i64, ProcError> {
    if app.laps.len() >= 10000 {
        return Err(ProcError::Conflict);
    }
    app.laps.push(elapsed_ms);
    let count = app.laps.len() as i64;
    out.publish(&laps_channel(), &count)?;
    Ok(count)
}

fn allow_laps(_cx: &Cx, _app: &App) -> Result<(), ProcError> {
    Ok(())
}

fn home(cx: &Cx, app: &App) -> Result<Html, Error> {
    let counter = app.counter.model(vec![Value::Int(0)]).ok_or_else(|| Error::internal("counter model"))?;
    let laps = Value::Int(app.laps.len() as i64);
    let variant = app.stopwatch.fields().len() == 1;
    let values = if variant {
        vec![laps]
    } else {
        vec![Value::Bool(false), Value::Int(0), Value::Int(0), Value::Int(now_ms()), Value::Int(0), laps]
    };
    let stopwatch = app.stopwatch.model(values).ok_or_else(|| Error::internal("stopwatch model"))?;
    let slots = if variant { vec![lap_items(app)] } else { vec![entries(app), lap_items(app)] };
    let mut head = vec![
        cursor_meta(cx),
        cascabel::view::void(
            cascabel::VoidTag::Link,
            Attrs::new().set(AttrName::Rel, b"stylesheet").url(cascabel::UrlAttr::Href, &routes::stylesheet().href()),
        ),
        scripts(&[&app.counter, &app.stopwatch]),
    ];
    if app.replay {
        head.push(cascabel::view::script(&routes::replay().href()));
    }
    Ok(cascabel::view::document(
        "Stopwatch",
        head,
        vec![el(Tag::Main, Attrs::new(), vec![
            el(Tag::H1, Attrs::new(), vec![text("Stopwatch")]),
            embed(&app.stopwatch, &stopwatch, slots),
            el(Tag::H2, Attrs::new(), vec![text("Counter")]),
            embed(&app.counter, &counter, vec![]),
            el(Tag::Div, Attrs::new().set(AttrName::Id, b"replay-result"), vec![]),
        ])],
    ))
}

/// POST /timer/stop: an untrusted `elapsed_ms` from the page's model. A normal form
/// post gets a 303; the runtime's refresh (`X-Cascabel-Fragment: 1`) gets the list.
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

fn stylesheet(_cx: &Cx, _app: &App) -> Result<Response, Error> {
    Ok(Response::static_bytes(StaticType::Css, STYLESHEET.as_bytes()))
}

fn n(text: &str) -> Name {
    Name::new(text.as_bytes()).expect("example name")
}

/// Test only (`STOPWATCH_LAP_MAX_MS`): a small `stopwatch` island built against another
/// `save_lap` signature, so a page from before the "deploy" sees `stale` and reloads into
/// this one. Fields `laps`; messages `lap` (0), `lap_saved` (1), `lap_failed` (2),
/// `lap_event` (3), `lap_resync` (4); the same classes and slot id as the real island.
fn variant_island(sig: &ProcSig, chan: &ChanSig) -> Checked {
    use cascabel::pure::{AttrName as A, Tag as T};
    let mut b = Builder::new(n("stopwatch"));
    let laps = b.field_int(n("laps"));
    let lap = b.msg(n("lap"));
    let saved = b.msg_rec(n("lap_saved"), sig.result());
    let failed = b.msg_err(n("lap_failed"));
    let event = b.msg_rec(n("lap_event"), chan.event());
    let resync = b.msg(n("lap_resync"));
    let list = n("lap_list");
    let href = routes::laps().href();
    let yes = b.bool(true);
    let zero = b.int(0);
    let arg = b.with_int(b"elapsed_ms", zero);
    let fx = b.call(sig, yes, vec![arg], saved, failed);
    b.on(lap.tag(), vec![], vec![fx]);
    let count = b.rec_int(saved, b"count");
    let s = b.set_int(laps, count);
    b.on(saved.tag(), vec![s], vec![]);
    let count = b.rec_int(event, b"count");
    let s = b.set_int(laps, count);
    let fx = b.reload(&list, &href, None, None);
    b.on(event.tag(), vec![s], vec![fx]);
    let fx = b.reload(&list, &href, None, None);
    b.on(resync.tag(), vec![], vec![fx]);
    b.listen(chan, yes, event, Some(resync));
    let g = b.get_int(laps);
    let shown = b.show(g);
    let label = b.str(b"Lap");
    let a = b.on_click(lap);
    let t = b.text(label);
    let v_lap = b.el(T::Button, vec![a], vec![t]);
    let a = b.attr(A::Class, b"laps");
    let t = b.text(shown);
    let v_laps = b.el(T::SpanElement, vec![a], vec![t]);
    let a = b.id(&list);
    let v_list = b.slot(T::Ol, vec![a]);
    let a = b.attr(A::Class, b"stopwatch");
    let root = b.el(T::Div, vec![a], vec![v_lap, v_laps, v_list]);
    match b.finish(root) {
        Ok(c) => c,
        Err(_) => panic!("variant island does not check"),
    }
}

/// The islands this app serves, before linking.
fn make_islands() -> (Islands, Checked, Checked) {
    let counter = examples::counter();
    let stopwatch = if lap_max() == LAP_MAX_MS {
        examples::stopwatch_laps(&routes::stop().href(), &routes::laps().href())
    } else {
        variant_island(save_lap_proc(lap_max()).sig(), laps_channel().sig())
    };
    let mut islands = Islands::new();
    islands.add(&counter);
    islands.add(&stopwatch);
    (islands, counter, stopwatch)
}

/// Links the islands against `router` (a start-up error if anything is missing or changed:
/// the problems are printed and the process exits 1) and builds the state.
fn app(router: &Router<App>, replay: bool) -> App {
    let (islands, counter, stopwatch) = make_islands();
    let islands = match islands.link(router) {
        Ok(linked) => linked,
        Err(errors) => {
            for e in errors.iter() {
                eprintln!("link error: island {} uses {} ({:?})", e.island, e.name, e.problem);
            }
            eprintln!("stopwatch: islands do not link against the router; not serving");
            std::process::exit(1);
        }
    };
    App { islands, counter, stopwatch, entries: Vec::new(), laps: Vec::new(), replay }
}

fn router() -> Router<App> {
    let builder = Router::public()
        .public_page(routes::home(), home)
        .public_page(routes::laps(), laps_page)
        .public_post(routes::stop(), stop)
        .public_get(routes::stylesheet(), stylesheet)
        .public_get(routes::replay(), replay_js)
        .public_procedure_mut(&save_lap_proc(lap_max()), save_lap)
        .public_channel(&laps_channel(), allow_laps);
    client_runtime::routes(builder).build().expect("stopwatch router")
}

/// The same routes without `save_lap` and `laps`, for `--unlinked` and the link checks.
fn bare_router() -> Router<App> {
    let builder = Router::public().public_page(routes::home(), home).public_post(routes::stop(), stop);
    client_runtime::routes(builder).build().expect("bare stopwatch router")
}

fn get(router: &Router<App>, state: &RwLock<App>, path: &str) -> Response {
    router.handle(Request::new(Method::Get, path), state)
}

fn header(r: &Response, name: cascabel::HeaderName) -> String {
    r.header_value(name).unwrap_or_default()
}

fn self_check() -> (Vec<String>, usize) {
    use cascabel::HeaderName as H;
    let mut failures = Vec::new();
    let mut total = 0;
    let mut check = |ok: bool, what: &str| {
        total += 1;
        if !ok {
            failures.push(what.to_string());
        }
    };
    let router = self::router();
    let state = RwLock::new(app(&router, false));

    let rt = get(&router, &state, "/_cascabel/runtime.js");
    check(rt.status == 200, "runtime.js: status 200");
    check(header(&rt, H::ContentType) == "text/javascript; charset=utf-8", "runtime.js: content type");
    check(header(&rt, H::CacheControl) == "no-cache", "runtime.js: no-cache");
    check(rt.body == RUNTIME_JS.as_bytes(), "runtime.js: body is the embedded runtime");
    check(String::from_utf8_lossy(&rt.to_bytes(false)).contains("X-Content-Type-Options: nosniff"), "runtime.js: nosniff");

    for name in ["counter", "stopwatch"] {
        let r = get(&router, &state, &format!("/_cascabel/islands/{}.js", name));
        let body = String::from_utf8_lossy(&r.body).to_string();
        check(r.status == 200, &format!("{}.js: status 200", name));
        check(header(&r, H::ContentType) == "text/javascript; charset=utf-8", &format!("{}.js: content type", name));
        check(header(&r, H::CacheControl) == "no-cache", &format!("{}.js: no-cache", name));
        check(body.contains(&format!("C.define(\"{}\"", name)), &format!("{}.js: defines the island", name));
    }
    for bad in ["/_cascabel/islands/nope.js", "/_cascabel/islands/counter", "/_cascabel/islands/counter.css",
        "/_cascabel/islands/runtime.js", "/_cascabel/other.js", "/_cascabel/islands/..%2Fruntime.js"]
    {
        let s = get(&router, &state, bad).status;
        check(s == 404 || s == 400, &format!("{}: refused (got {})", bad, s));
    }
    {
        let guard = state.read().unwrap();
        check(guard.islands.respond("../runtime.js").is_err(), "respond: ../runtime.js is 404");
        check(guard.islands.respond("islands/").is_err(), "respond: islands/ is 404");
        check(guard.islands.respond("islands/.js").is_err(), "respond: islands/.js is 404");
        check(guard.islands.respond("runtime.js").is_ok(), "respond: runtime.js");
    }

    let page = get(&router, &state, "/");
    let html = String::from_utf8_lossy(&page.body).to_string();
    check(page.status == 200, "page: status 200");
    check(
        html.matches("<script").count() == html.matches("\" defer></script>").count(),
        "page: no inline script (every script element is src + defer with an empty body)",
    );
    check(html.matches("<script").count() == html.matches("<script src=\"/").count(), "page: every script is same-origin");
    check(!html.contains(" onclick") && !html.contains(" style="), "page: no handler or style attributes");
    check(html.contains("<form id=\"save\" method=\"post\" action=\"/timer/stop\">"), "page: island form posts to the typed stop route");
    check(html.find("class=\"stopwatch\"") < html.find("class=\"counter\""), "page: stopwatch, then counter");
    let rt_tag = html.find("<script src=\"/_cascabel/runtime.js\" defer></script>");
    let c_tag = html.find("<script src=\"/_cascabel/islands/counter.js\" defer></script>");
    let s_tag = html.find("<script src=\"/_cascabel/islands/stopwatch.js\" defer></script>");
    check(rt_tag.is_some() && c_tag.is_some() && s_tag.is_some(), "page: three script tags");
    check(rt_tag < c_tag && c_tag < s_tag, "page: runtime first, then islands in order");
    check(html.find("</head>") > s_tag, "page: scripts are in <head>");
    check(html.contains(concat!(
        "<div class=\"cascabel-island\"><input type=\"hidden\" name=\"cascabel-island\" value=\"counter\" autocomplete=\"off\">",
        "<input type=\"hidden\" name=\"cascabel-model\" value=\"{&quot;count&quot;:0}\" autocomplete=\"off\">",
        "<div class=\"counter\"><button>-</button><span class=\"count\">0</span><button>+</button><button disabled>reset</button></div></div>"
    )), "page: counter placeholder (§7.1) with the §8 render");
    check(html.contains("<input type=\"hidden\" name=\"cascabel-model\" value=\"{&quot;running&quot;:false,&quot;started_at&quot;:0,&quot;banked&quot;:0,&quot;now&quot;:"),
        "page: stopwatch model JSON, attribute-escaped");
    check(html.contains("<span class=\"elapsed\" role=\"timer\">00:00:00</span>"), "page: stopwatch clock");
    check(html.contains("<ul id=\"entries\" class=\"entries\"></ul>"), "page: empty entries slot");
    check(html.contains("<button>Lap</button><span class=\"laps\">0</span><ol id=\"lap_list\"></ol>"), "page: Lap button, count 0, empty lap_list slot");
    let cursor0 = router.hub().cursor().text();
    check(html.contains(&format!("<meta name=\"cascabel-cursor\" content=\"{}\">", cursor0)), &format!("page: cursor meta {} in the head", cursor0));
    check(html.find("cascabel-cursor") < html.find("</head>"), "page: cursor meta is in <head>");
    check(cursor0.ends_with(".0") && cursor0.len() > 3, "hub: cursor EPOCH.0 before any write");
    check(!html.contains("replay.js"), "page: no replay script without the env var");
    let csp = header(&page, H::ContentSecurityPolicy);
    check(csp.contains("script-src 'self'"), "page: CSP script-src 'self'");
    check(!csp.contains("unsafe-inline") && !csp.contains("unsafe-eval"), "page: CSP has no inline/eval allowance");
    let css = get(&router, &state, "/assets/stopwatch.css");
    check(css.status == 200 && header(&css, H::ContentType).starts_with("text/css"), "stylesheet: served as text/css");
    check(get(&router, &state, "/test/replay.js").status == 404, "replay.js: 404 unless enabled");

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
    let plain = post(false, &encode_form(&[(ELAPSED, "3722500")]));
    check(plain.status == 303, &format!("stop: plain post is 303 (got {})", plain.status));
    let frag = post(true, &encode_form(&[(ELAPSED, "1000")]));
    let frag_html = String::from_utf8_lossy(&frag.body).to_string();
    check(frag.status == 200, "stop: fragment post is 200");
    check(header(&frag, H::ContentType).starts_with("text/html"), "stop: fragment is text/html");
    check(frag_html == "<li>01:02:02</li><li>00:00:01</li>", &format!("stop: fragment is the list (got {})", frag_html));
    check(post(true, b"elapsed_ms=-5").status == 400, "stop: negative elapsed is 400");
    check(post(true, b"elapsed_ms=%3Cscript%3E").status == 400, "stop: non-number is 400");
    let page2 = String::from_utf8_lossy(&get(&router, &state, "/").body).to_string();
    check(page2.contains("<ul id=\"entries\" class=\"entries\"><li>01:02:02</li><li>00:00:01</li></ul>"), "page: slot holds the entries");

    let cx_frag = Cx::new(Request::new(Method::Post, "/x").with_header("X-Cascabel-Fragment", "1"), vec![]);
    let cx_plain = Cx::new(Request::new(Method::Post, "/x"), vec![]);
    check(is_fragment_request(&cx_frag) && !is_fragment_request(&cx_plain), "is_fragment_request");

    let replay_router = self::router();
    let replay_state = RwLock::new(app(&replay_router, true));
    let r = get(&replay_router, &replay_state, "/");
    check(String::from_utf8_lossy(&r.body).contains("<script src=\"/test/replay.js\" defer></script>"), "replay: page loads it when enabled");
    check(get(&replay_router, &replay_state, "/test/replay.js").status == 200, "replay: served when enabled");

    // Rattle has no unwinding (`catch_unwind` always returns `Ok`; a panic aborts the
    // process), so the duplicate check is tested through `try_add`, and the panic of
    // `add` itself by `--duplicate-island` (expected to die), run from the smoke script.
    let mut dup = Islands::new();
    check(dup.try_add(&examples::counter()).is_ok(), "Islands::try_add: first add");
    let second = dup.try_add(&examples::counter());
    check(
        matches!(&second, Err(name) if name.as_bytes() == b"counter"),
        "Islands::try_add refuses a duplicate name",
    );
    match dup.link(&bare_router()) {
        Ok(linked) => check(linked.respond("islands/counter.js").is_ok(), "Islands::try_add: the first one is still served"),
        Err(_) => check(false, "a counter-only Islands links against any router"),
    }

    for (ok, what) in laps_checks(&router, &state).into_iter().chain(link_checks().into_iter()) {
        check(ok, &what);
    }
    drop(check);
    (failures, total)
}

/// §9.2 over `router.handle`: the island file's procs/chans/listens, `save_lap` and its §5.2
/// answers, the event it publishes (seen through `response.stream`), `GET /laps`.
fn laps_checks(router: &Router<App>, state: &RwLock<App>) -> Vec<(bool, String)> {
    use cascabel::{Delivery, HeaderName as H};
    let mut out: Vec<(bool, String)> = Vec::new();
    let mut check = |ok: bool, what: &str| out.push((ok, what.to_string()));
    let js = String::from_utf8_lossy(&get(router, state, "/_cascabel/islands/stopwatch.js").body).to_string();
    check(js.contains("\"/_cascabel/rpc/save_lap\"") && js.contains("\"7144cc62abb20877\""), "stopwatch.js: procs has save_lap's path and hash");
    check(js.contains("\"975604f5868c7ef3\"") && js.contains("listens:"), "stopwatch.js: chans has laps' hash, and listens");
    let sig = save_lap_proc(LAP_MAX_MS);
    check(sig.sig().hash() == b"7144cc62abb20877", "save_lap hash is the §2.3 vector");
    check(laps_channel().sig().hash() == b"975604f5868c7ef3", "laps hash is the §2.3 vector");

    let before = router.hub().cursor().text();
    let events = format!("/_cascabel/events?ch=laps.975604f5868c7ef3&since={}", before);
    let stream = router.handle(Request::new(Method::Get, &events).with_header("Host", "localhost"), state);
    check(stream.status == 200 && header(&stream, H::ContentType) == "text/event-stream", &format!("events: 200 text/event-stream (got {})", stream.status));
    let call = |sig: &str, body: &[u8], origin: Option<&str>| {
        let mut r = Request::new(Method::Post, "/_cascabel/rpc/save_lap")
            .with_header("Host", "localhost")
            .with_header("Content-Type", "application/json")
            .with_header("X-Cascabel-Sig", sig)
            .with_body(body);
        if let Some(o) = origin {
            r = r.with_header("Origin", o);
        }
        router.handle(r, state)
    };
    let ok = call("7144cc62abb20877", b"{\"elapsed_ms\":1500}", None);
    check(ok.status == 200 && ok.body == b"{\"ok\":{\"count\":1}}", &format!("save_lap: 200 {{ok:{{count:1}}}} (got {} {})", ok.status, String::from_utf8_lossy(&ok.body)));
    check(header(&ok, H::ContentType).starts_with("application/json") && header(&ok, H::CacheControl) == "no-store", "save_lap: JSON, no-store");
    let stale = call("0000000000000000", b"{\"elapsed_ms\":1500}", None);
    check(stale.status == 409 && stale.body == b"{\"err\":\"stale\"}", "save_lap: another hash is 409 stale");
    let bad = call("7144cc62abb20877", b"{\"elapsed_ms\":-1}", None);
    check(bad.status == 422 && String::from_utf8_lossy(&bad.body).contains("\"elapsed_ms\",\"too_small\""), &format!("save_lap: -1 is 422 too_small (got {} {})", bad.status, String::from_utf8_lossy(&bad.body)));
    let foreign = call("7144cc62abb20877", b"{\"elapsed_ms\":1}", Some("http://evil.example"));
    check(foreign.status == 403, "save_lap: a foreign Origin is 403");
    let after = router.hub().cursor().text();
    check(after != before && after.ends_with(".1"), &format!("hub: exactly one event sequenced ({} -> {})", before, after));
    match stream.stream.as_ref().and_then(|s| s.subscription.as_ref()).and_then(|sub| sub.try_next()) {
        Some(Delivery::Frame(bytes)) => {
            let frame = String::from_utf8_lossy(&bytes).to_string();
            check(frame == format!("id: {}\nevent: c-laps\ndata: {{\"count\":1}}\n\n", after), &format!("events: the lap's frame reached the open stream ({:?})", frame));
        }
        _ => check(false, "events: no frame on the open stream"),
    }
    let frag = router.handle(Request::new(Method::Get, "/laps").with_header("X-Cascabel-Fragment", "1"), state);
    check(frag.status == 200 && frag.body == b"<li>00:00:01.500</li>", &format!("GET /laps fragment (got {})", String::from_utf8_lossy(&frag.body)));
    let page = String::from_utf8_lossy(&get(router, state, "/").body).to_string();
    check(page.contains("<span class=\"laps\">1</span><ol id=\"lap_list\"><li>00:00:01.500</li></ol>"), "page: count 1 and the lap in the slot");
    check(page.contains(&format!("content=\"{}\"", after)), "page: the cursor moved with the write");
    drop(check);
    out
}

/// `Islands::link` refuses islands whose procedure or channel is missing or changed.
fn link_checks() -> Vec<(bool, String)> {
    let mut out: Vec<(bool, String)> = Vec::new();
    let mut check = |ok: bool, what: &str| out.push((ok, what.to_string()));
    let (islands, _, _) = make_islands();
    match islands.link(&bare_router()) {
        Ok(_) => check(false, "link: must fail without save_lap and laps"),
        Err(errors) => {
            let saw = |name: &str, p: LinkProblem| errors.iter().any(|e| e.island == "stopwatch" && e.name == name && e.problem == p);
            check(errors.len() == 2, &format!("link: two problems without save_lap/laps (got {})", errors.len()));
            check(saw("save_lap", LinkProblem::UnknownProcedure), "link: save_lap UnknownProcedure");
            check(saw("laps", LinkProblem::UnknownChannel), "link: laps UnknownChannel");
        }
    }
    let changed: Router<App> = client_runtime::routes(
        Router::public()
            .public_procedure_mut(&save_lap_proc(1000), save_lap)
            .public_channel(&Channel::new("laps", codec::int("count", 0, 1000)), allow_laps),
    )
    .build()
    .expect("changed router");
    let (islands, _, _) = make_islands();
    match islands.link(&changed) {
        Ok(_) => check(false, "link: must fail when the shapes changed"),
        Err(errors) => {
            let saw = |name: &str, p: LinkProblem| errors.iter().any(|e| e.name == name && e.problem == p);
            check(saw("save_lap", LinkProblem::ProcedureChanged), "link: save_lap ProcedureChanged (another argument bound)");
            check(saw("laps", LinkProblem::ChannelChanged), "link: laps ChannelChanged (another event bound)");
        }
    }
    let (islands, _, _) = make_islands();
    check(islands.link(&router()).is_ok(), "link: succeeds against the real router");
    drop(check);
    out
}

fn main() {
    let args: Vec<String> = std::env::args().collect();
    let replay = std::env::var("CASCABEL_TEST_REPLAY").map(|v| v == "1").unwrap_or(false);
    if args.iter().any(|a| a == "--self-check") {
        let (failures, total) = self_check();
        if failures.is_empty() {
            println!("stopwatch self-check: all passed ({} checks)", total);
        } else {
            for f in failures.iter() {
                println!("FAIL {}", f);
            }
            std::process::exit(1);
        }
        return;
    }
    if args.iter().any(|a| a == "--duplicate-island") {
        // Must not return: `Islands::add` panics on the second add.
        let mut i = Islands::new();
        i.add(&examples::counter());
        i.add(&examples::counter());
        println!("BUG: duplicate island accepted");
        return;
    }
    if args.iter().any(|a| a == "--unlinked") {
        // Must not return: linking fails, `app` prints the problems and exits 1.
        let _ = app(&bare_router(), false);
        println!("BUG: islands linked without save_lap and laps");
        return;
    }
    if let Some(i) = args.iter().position(|a| a == "--island") {
        // Prints the island file this server would serve (for the Node differential test).
        let router = router();
        let state = RwLock::new(app(&router, false));
        let name = args.get(i + 1).cloned().unwrap_or_default();
        let r = get(&router, &state, &format!("/_cascabel/islands/{}.js", name));
        if r.status != 200 {
            eprintln!("no island {:?}", name);
            std::process::exit(1);
        }
        print!("{}", String::from_utf8_lossy(&r.body));
        return;
    }
    if args.iter().any(|a| a == "--page") {
        let router = router();
        let state = RwLock::new(app(&router, replay));
        let page = get(&router, &state, "/");
        print!("{}", String::from_utf8_lossy(&page.body));
        return;
    }
    let router = router();
    let state = app(&router, replay);
    cascabel::start(router, state).unwrap();
}
