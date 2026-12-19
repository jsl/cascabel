//! Example app: island form controls and a model-dependent reload (client/DESIGN.md §12).
//!
//! `/` serves `topic_notes` on the JavaScript backend (`client_js` + `client_runtime`, CSP
//! `script-src 'self'`): a label and a `<select>` of topics, a label and a `<textarea>`, and a
//! live region that re-fetches `/topics/{topic}/live` for the topic the island's model holds.
//! That path is the typed route `routes::live()`, the same value the handler is registered
//! under; the island gets it through `client_runtime::text_path`, never as text.
//!
//! `/wasm` serves `topic_form` (the same controls without the reload, which the WebAssembly
//! backend refuses) through `client_shim`, under `client_shim::allow_wasm`.
//!
//!   topics                 serve on HOST:PORT (default 127.0.0.1:3000)
//!   topics --self-check    routes, headers and markup, no socket
//!   topics --page [/wasm]  print a page's HTML
//!
//! With `CASCABEL_TEST_REPLAY=1` (examples/topics/test/browser.sh only) both pages also load
//! `/test/replay.js`, which drives the controls with real DOM events.

use std::sync::RwLock;

use cascabel::view::{el, text};
use cascabel::{AttrName, Attrs, Cx, Error, Html, Method, PathText, Request, Response, Router, StaticType, Tag};
use client_expr::{examples, Checked, Model, Value};
use client_runtime::{text_path, HasIslands, Islands, Linked};
use client_shim::{allow_wasm, HasWasmIslands, WasmIslands, WASM_HTML_CSP};

const REPLAY_JS: &str = include_str!("replay.js");

/// The topics the live route knows; `gone` is an option of the select that the server answers
/// 404 for (the reload's `fail`), and the empty option has no path at all (no request).
const TOPICS: [&str; 4] = ["general", "x y", "caf\u{e9}/?", "gone"];
const KNOWN: [&str; 3] = ["general", "x y", "caf\u{e9}/?"];

mod routes {
    use cascabel::{root, PathText, Route0, Route1};

    pub fn home() -> Route0 {
        root()
    }
    pub fn wasm() -> Route0 {
        root().lit("wasm")
    }
    /// The live region of one topic: the island's reload path (`text_path(&live())`).
    pub fn live() -> Route1<PathText> {
        root().lit("topics").param("topic").lit("live")
    }
    pub fn replay() -> Route0 {
        root().lit("test").lit("replay.js")
    }
}

struct App {
    islands: Linked,
    wasm: WasmIslands,
    notes: Checked,
    form: Checked,
    replay: bool,
}

impl HasIslands for App {
    fn islands(&self) -> &Linked {
        &self.islands
    }
}

impl HasWasmIslands for App {
    fn wasm_islands(&self) -> &WasmIslands {
        &self.wasm
    }
}

fn strs(xs: &[&str]) -> Value {
    Value::Strs(xs.iter().map(|x| x.as_bytes().to_vec()).collect())
}

/// The model both pages start from: topic `general`, a first note, nothing tried.
fn model(c: &Checked) -> Result<Model, Error> {
    let mut topics = vec![""];
    topics.extend_from_slice(&TOPICS);
    c.model(vec![
        Value::Str(b"general".to_vec()),
        strs(&topics),
        strs(&["(none)", "General", "X & Y", "Caf\u{e9} <?>", "Gone"]),
        Value::Str(b"first <note> & \"more\"".to_vec()),
        Value::Bool(false),
        Value::Str(Vec::new()),
    ])
    .ok_or_else(|| Error::internal("topic model"))
}

fn document(app: &App, title: &str, scripts: Html, island: Html) -> Html {
    let mut head = vec![scripts];
    if app.replay {
        head.push(cascabel::view::script(&routes::replay().href()));
    }
    cascabel::view::document(
        title,
        head,
        vec![el(Tag::Main, Attrs::new(), vec![
            el(Tag::H1, Attrs::new(), vec![text(title)]),
            island,
            el(Tag::Div, Attrs::new().set(AttrName::Id, b"replay-result"), vec![]),
        ])],
    )
}

/// GET /: `topic_notes` on the JavaScript backend.
fn home(_cx: &Cx, app: &App) -> Result<Html, Error> {
    let m = model(&app.notes)?;
    Ok(document(app, "Topics", client_runtime::scripts(&[&app.notes]), client_runtime::embed(&app.notes, &m, vec![Html::empty()])))
}

/// GET /wasm: `topic_form` on the WebAssembly backend.
fn wasm(_cx: &Cx, app: &App) -> Result<Response, Error> {
    let m = model(&app.form)?;
    let island = client_shim::embed(&app.wasm, &app.form, &m, vec![Html::empty()]).ok_or_else(|| Error::internal("topic_form not added"))?;
    Ok(allow_wasm(Response::html(document(app, "Topics (Wasm)", client_shim::scripts(), island))))
}

/// GET /topics/{topic}/live: the topic's live region, as a fragment; 404 for an unknown topic.
fn live(cx: &Cx, _app: &App) -> Result<Html, Error> {
    let topic: PathText = routes::live().arg(cx)?;
    if !KNOWN.iter().any(|k| *k == topic.as_str()) {
        return Err(Error::not_found());
    }
    Ok(el(Tag::P, Attrs::new().set(AttrName::Class, b"topic"), vec![text(&format!("Live: {}", topic.as_str()))]))
}

fn replay_js(_cx: &Cx, app: &App) -> Result<Response, Error> {
    if !app.replay {
        return Err(Error::not_found());
    }
    Ok(Response::static_bytes(StaticType::JavaScript, REPLAY_JS.as_bytes()))
}

fn router() -> Router<App> {
    let builder = Router::public()
        .public_page(routes::home(), home)
        .public_get(routes::wasm(), wasm)
        .public_page(routes::live(), live)
        .public_get(routes::replay(), replay_js);
    client_runtime::routes(client_shim::routes(builder)).build().expect("topics router")
}

fn app(router: &Router<App>, replay: bool) -> App {
    let notes = examples::topic_notes_at(&text_path(&routes::live()));
    let form = examples::topic_form();
    let mut islands = Islands::new();
    islands.add(&notes);
    let islands = match islands.link(router) {
        Ok(linked) => linked,
        Err(_) => panic!("topics: islands do not link"),
    };
    let mut wasm = WasmIslands::new();
    wasm.add(&form);
    App { islands, wasm, notes, form, replay }
}

fn get(router: &Router<App>, state: &RwLock<App>, path: &str) -> Response {
    router.handle(Request::new(Method::Get, path).with_header("Host", "localhost"), state)
}

fn fragment(router: &Router<App>, state: &RwLock<App>, path: &str) -> Response {
    router.handle(Request::new(Method::Get, path).with_header("Host", "localhost").with_header("X-Cascabel-Fragment", "1"), state)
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

    // The island's reload path is the route's pattern (one declaration).
    let path = text_path(&routes::live());
    check(path.hole().before().len() == 1 && path.hole().after().len() == 1 && path.hole().is_text(), "text_path(live): /topics/{topic}/live");
    for (topic, want) in [("general", "/topics/general/live"), ("x y", "/topics/x%20y/live"), ("caf\u{e9}/?", "none")] {
        let got = match client_expr::hole::fill(path.hole(), &Value::Str(topic.as_bytes().to_vec())) {
            Some(h) => String::from_utf8_lossy(h.as_bytes()).to_string(),
            None => "none".to_string(),
        };
        check(got == want, &format!("fill {:?}: {} (got {})", topic, want, got));
        match PathText::new(topic) {
            Some(t) => check(String::from_utf8_lossy(routes::live().href(&t).as_bytes()) == want, &format!("Route1::href {:?} agrees with fill", topic)),
            None => check(want == "none", &format!("PathText refuses {:?} exactly when fill does", topic)),
        }
    }

    // GET /: the JavaScript page.
    let page = get(&router, &state, "/");
    let html = String::from_utf8_lossy(&page.body).to_string();
    check(page.status == 200, "page: 200");
    let csp = header(&page, H::ContentSecurityPolicy);
    check(csp.contains("script-src 'self'") && !csp.contains("unsafe"), "page: CSP script-src 'self', nothing unsafe");
    check(html.matches("<script").count() == html.matches("<script src=\"/").count(), "page: every script is same-origin");
    check(!html.contains(" onclick") && !html.contains(" oninput") && !html.contains(" style="), "page: no handler or style attributes");
    check(html.contains(concat!(
        "<label for=\"topic\">Topic</label><select id=\"topic\" name=\"topic\"><option value=\"\">(none)</option>",
        "<option value=\"general\" selected>General</option><option value=\"x y\">X &amp; Y</option>",
        "<option value=\"caf\u{e9}/?\">Caf\u{e9} &lt;?&gt;</option><option value=\"gone\">Gone</option></select>",
        "<label for=\"note\">Note</label><textarea id=\"note\" name=\"note\" rows=\"3\" required>first &lt;note&gt; &amp; \"more\"</textarea>",
    )), "page: label, select with its options (one selected), label, textarea");
    check(html.contains("<div id=\"live\" class=\"live\"></div>"), "page: empty live slot");
    let js = String::from_utf8_lossy(&get(&router, &state, "/_cascabel/islands/topic_notes.js").body).to_string();
    check(js.contains("P.path([\"topics\"], [\"live\"], "), "topic_notes.js: the reload path is P.path over the route's literals");
    check(!js.contains("\"/topics/"), "topic_notes.js: no path text built from the model");

    // GET /topics/{topic}/live.
    let r = fragment(&router, &state, "/topics/x%20y/live");
    check(r.status == 200 && r.body == b"<p class=\"topic\">Live: x y</p>", &format!("live x y: the fragment (got {} {})", r.status, String::from_utf8_lossy(&r.body)));
    let r = fragment(&router, &state, "/topics/caf%C3%A9%2F%3F/live");
    check(r.status == 404 || r.status == 400, &format!("live: an encoded slash is refused by the router (got {})", r.status));
    check(fragment(&router, &state, "/topics/gone/live").status == 404, "live gone: 404 (the reload's fail)");
    check(fragment(&router, &state, "/topics/../live").status != 200, "live ..: refused");

    // GET /wasm.
    let w = get(&router, &state, "/wasm");
    let whtml = String::from_utf8_lossy(&w.body).to_string();
    check(w.status == 200 && header(&w, H::ContentSecurityPolicy) == WASM_HTML_CSP, "wasm page: 200 under WASM_HTML_CSP");
    check(whtml.contains("<script src=\"/_cascabel/shim.js\" defer></script>") && whtml.matches("<script").count() == 1, "wasm page: one script, the shim");
    check(whtml.contains("<option value=\"general\" selected>General</option>") && whtml.contains("<textarea id=\"note\""), "wasm page: the same controls");
    check(get(&router, &state, "/test/replay.js").status == 404, "replay.js: 404 unless enabled");
    drop(check);
    (failures, total)
}

fn main() {
    let args: Vec<String> = std::env::args().collect();
    let replay = std::env::var("CASCABEL_TEST_REPLAY").map(|v| v == "1").unwrap_or(false);
    if args.iter().any(|a| a == "--self-check") {
        let (failures, total) = self_check();
        if failures.is_empty() {
            println!("topics self-check: all passed ({} checks)", total);
        } else {
            for f in failures.iter() {
                println!("FAIL {}", f);
            }
            std::process::exit(1);
        }
        return;
    }
    if let Some(i) = args.iter().position(|a| a == "--page") {
        let router = router();
        let state = RwLock::new(app(&router, replay));
        let path = args.get(i + 1).cloned().unwrap_or_else(|| "/".to_string());
        print!("{}", String::from_utf8_lossy(&get(&router, &state, &path).body));
        return;
    }
    let router = router();
    let state = app(&router, replay);
    cascabel::start(router, state).unwrap();
}
