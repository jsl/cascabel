//! Example app: a minimal todo list ("hello world" of Cascabel) using schema-driven types,
//! SQLite/in-memory persistence, typed procedures, WebSocket push, and WebAssembly islands
//! with zero hand-written JavaScript.
//!
//! Guarantees (honesty):
//! - Types / contracts: `db_schema` and `db_query` enforce schema bounds (`title: Text 1..=120`)
//!   and parameterised SQL (proved in `./verify.sh`, except `selfcheck`/Rust-dialect files).
//! - Drafted / unproved: `cascabel_forms` contracts are drafted, not checked; `build.sh` and
//!   `build-sqlite.sh` use `rattle build --unproved` (contracts unchecked).
//! - Tested: `--self-check` and `smoke-with-rattle.sh` (two-tab headless Chromium + SQLite).
//!
//! Note: `cascabel_forms::plan` derives `<entity>_create` (`todo_create`) for `todo_add`.
//!   todo [--self-check | --page]   serve on HOST:PORT (default 127.0.0.1:4732; TODO_DB if sqlite)

use std::sync::{Arc, RwLock};

use cascabel::view::{el, text};
use cascabel::{
    codec, AttrName, Attrs, Channel, Codec, Cx, Error, Html, Method, Outbox, ProcError, Procedure,
    Request, Response, Router, Tag, WriteProc,
};
use cascabel_core::Flag;
use cascabel_forms::{empty_model, glue, island, plan, proc_sig, FormMode, FormOptions, FormPlan};
use client_expr::wire::{record_blob, record_from_blob, Bound, Record};
use client_expr::{Builder, Checked, Name, MAX_INT};
use client_shim::{
    allow_wasm, base64, cursor_meta, embed, scripts, sha256, HasWasmIslands, WasmIslands,
    SHIM_JS, WASM_HTML_CSP,
};
use db_query::{describe, Col, DbError, Dir, Filter, MigratePolicy, Select};
use db_runtime::{default_config, Db};
use db_schema::{Changeset, EntityDef, FieldDef, FieldType, Row, Schema, Value};
#[cfg(not(feature = "sqlite"))]
use db_sqlite::MemBackend as Store;
#[cfg(feature = "sqlite")]
use db_sqlite::SqliteBackend as Store;

const TODO: usize = 0;
const TITLE: usize = 0;
const DONE: usize = 1;
const CSS: &str = concat!(
    "main{max-width:36rem;margin:2rem auto;font:1rem/1.5 sans-serif}\n",
    ".todos{list-style:none;padding:0}.todo{display:flex;justify-content:space-between;padding:.4rem 0;border-bottom:1px solid #eee}\n",
    ".todo.done .title{text-decoration:line-through;color:#777}.item-actions{display:flex;gap:.4rem}.error{color:#a00}\n",
);

mod routes {
    use cascabel::{root, Route0};
    pub fn home() -> Route0 { root() }
    pub fn todos() -> Route0 { root().lit("todos") }
    pub fn stylesheet() -> Route0 { root().lit("assets").lit("todo.css") }
}

fn todo_def() -> EntityDef {
    EntityDef {
        name: "todo".to_string(),
        fields: vec![
            FieldDef { name: "title".to_string(), ty: FieldType::Text { min_len: 1, max_len: 120 }, nullable: false, default: None },
            FieldDef { name: "done".to_string(), ty: FieldType::Bool, nullable: false, default: Some(Value::Int(0)) },
        ],
        uniques: vec![],
        checks: vec![],
    }
}

fn n(s: &str) -> Name {
    match Name::new(s.as_bytes()) { Some(v) => v, None => panic!("bad name {}", s) }
}

// ---------------------------------------------------------------- channel and procedures

#[derive(Clone)]
struct TodoEvent { id: i64, change: &'static str }

fn event_enc(e: &TodoEvent) -> Vec<client_expr::Value> {
    vec![client_expr::Value::Int(e.id), client_expr::Value::Str(e.change.as_bytes().to_vec())]
}

fn event_dec(r: &Record) -> Option<TodoEvent> {
    let change = match r.str(1) { b"created" => "created", b"toggled" => "toggled", b"deleted" => "deleted", _ => return None };
    Some(TodoEvent { id: r.int(0), change })
}

fn todos_channel() -> Channel<TodoEvent> {
    let shape = codec::shape(&[("id", Bound::Int { min: 0, max: MAX_INT }), ("change", Bound::Str { max_bytes: 8 })]);
    Channel::new("todos", Codec::new(shape, event_enc, event_dec))
}

fn add_proc(p: &FormPlan) -> WriteProc<Record, Record> { glue::form_proc(p, "todo_create") }
fn toggle_proc() -> WriteProc<i64, ()> { Procedure::write("todo_toggle", codec::int("id", 1, MAX_INT), codec::unit()) }
fn delete_proc() -> WriteProc<i64, ()> { Procedure::write("todo_delete", codec::int("id", 1, MAX_INT), codec::unit()) }

// ---------------------------------------------------------------- state and handlers

struct App {
    wasm: WasmIslands,
    db: Db<Store>,
    def: Arc<EntityDef>,
    plan: FormPlan,
    todo_form: Checked,
    todo_item: Checked,
    todo_list: Checked,
}

impl HasWasmIslands for App {
    fn wasm_islands(&self) -> &WasmIslands { &self.wasm }
}

fn db_error(def: &EntityDef, e: DbError) -> ProcError {
    match e {
        DbError::Invalid(issues) => ProcError::Invalid(glue::issues_of(def, &issues)),
        DbError::NotFound => ProcError::NotFound,
        other => ProcError::Internal(describe(&other)),
    }
}

fn todo_add(_cx: &Cx, app: &mut App, args: Record, out: &mut Outbox) -> Result<Record, ProcError> {
    let row = glue::validate(&app.def, &app.plan, &args, None)?;
    let id = app.db.transaction(move |tx| tx.insert(&row)).map_err(|e| db_error(&app.def, e))?;
    out.publish(&todos_channel(), &TodoEvent { id, change: "created" })?;
    glue::saved(id)
}

fn todo_toggle(_cx: &Cx, app: &mut App, id: i64, out: &mut Outbox) -> Result<(), ProcError> {
    app.db.transaction(move |tx| {
        let row = tx.get(TODO, id)?.ok_or(DbError::NotFound)?;
        let mut cs = Changeset::for_update(&row);
        cs.put(DONE, Value::Int(if row.boolean(DONE) { 0 } else { 1 }));
        let valid = cs.validate().map_err(DbError::Invalid)?;
        tx.update(&valid)
    }).map_err(|e| db_error(&app.def, e))?;
    out.publish(&todos_channel(), &TodoEvent { id, change: "toggled" })
}

fn todo_delete(_cx: &Cx, app: &mut App, id: i64, out: &mut Outbox) -> Result<(), ProcError> {
    if !app.db.transaction(move |tx| tx.delete(TODO, id)).map_err(|e| db_error(&app.def, e))? {
        return Err(ProcError::NotFound);
    }
    out.publish(&todos_channel(), &TodoEvent { id, change: "deleted" })
}

fn allow_todos(_cx: &Cx, _app: &App) -> Result<(), ProcError> { Ok(()) }

// ---------------------------------------------------------------- views

fn todos_html(app: &App) -> Result<Html, Error> {
    let q = Select { entity: TODO, filter: Filter::All, order: vec![(Col::Id, Dir::Asc)], limit: None, offset: 0 };
    let rows: Vec<Row> = app.db.read(move |tx| tx.select(&q)).map_err(|e| Error::internal(&describe(&e)))?;
    let mut items = Vec::new();
    for row in rows.iter() {
        let done = row.boolean(DONE);
        let model = app.todo_item.model(vec![
            client_expr::Value::Int(row.id()), client_expr::Value::Bool(done),
            client_expr::Value::Bool(false), client_expr::Value::Str(Vec::new()),
        ]).ok_or_else(|| Error::internal("item model"))?;
        let actions = embed(&app.wasm, &app.todo_item, &model, vec![]).ok_or_else(|| Error::internal("todo_item"))?;
        let title = el(Tag::SpanElement, Attrs::new().set(AttrName::Class, b"title"), vec![text(row.text(TITLE))]);
        let cls: &[u8] = if done { b"todo done" } else { b"todo" };
        items.push(el(Tag::Li, Attrs::new().set(AttrName::Class, cls), vec![title, actions]));
    }
    Ok(cascabel::view::fragment(items))
}

fn todos_page(_cx: &Cx, app: &App) -> Result<Html, Error> { todos_html(app) }

fn home(cx: &Cx, app: &App) -> Result<Response, Error> {
    let fm = empty_model(&app.plan, &app.todo_form).ok_or_else(|| Error::internal("form model"))?;
    let lm = app.todo_list.model(vec![client_expr::Value::Int(0)]).ok_or_else(|| Error::internal("list model"))?;
    let css = cascabel::view::void(cascabel::VoidTag::Link,
        Attrs::new().set(AttrName::Rel, b"stylesheet").url(cascabel::UrlAttr::Href, &routes::stylesheet().href()));
    let form = embed(&app.wasm, &app.todo_form, &fm, vec![]).ok_or_else(|| Error::internal("todo_form"))?;
    let list = embed(&app.wasm, &app.todo_list, &lm, vec![todos_html(app)?]).ok_or_else(|| Error::internal("todo_list"))?;
    let doc = cascabel::view::document("Todo", vec![cursor_meta(cx.event_cursor()), css, scripts()],
        vec![el(Tag::Main, Attrs::new(), vec![el(Tag::H1, Attrs::new(), vec![text("Todo")]), form, list])]);
    Ok(allow_wasm(Response::html(doc)))
}

fn stylesheet(_cx: &Cx, _app: &App) -> Result<Response, Error> {
    Ok(Response::static_bytes(cascabel::StaticType::Css, CSS.as_bytes()))
}

// ---------------------------------------------------------------- islands and assembly

fn list_island() -> Checked {
    use cascabel::pure::{AttrName as A, Tag as T};
    let chan = todos_channel();
    let mut b = Builder::new(n("todo_list"));
    let seen = b.field_int(n("seen"));
    let changed = b.msg_rec(n("changed"), chan.sig().event());
    let resync = b.msg(n("resync"));
    let slot = n("todos");
    let href = routes::todos().href();
    let (yes, one, cur) = (b.bool(true), b.int(1), b.get_int(seen));
    let next = b.add(cur, one);
    let s = b.set_int(seen, next);
    let fx = b.reload(&slot, &href, None, None);
    b.on(changed.tag(), vec![s], vec![fx]);
    let fx2 = b.reload(&slot, &href, None, None);
    b.on(resync.tag(), vec![], vec![fx2]);
    b.listen(chan.sig(), yes, changed, Some(resync));
    let (a, c, dc) = (b.id(&slot), b.attr(A::Class, b"todos"), b.attr(A::Class, b"todo-list"));
    let list = b.slot(T::Ul, vec![a, c]);
    let root = b.el(T::Div, vec![dc], vec![list]);
    match b.finish(root) { Ok(v) => v, Err(_) => panic!("todo_list does not check") }
}

fn item_island() -> Checked {
    use cascabel::pure::{AttrName as A, Tag as T};
    let (tog, del) = (toggle_proc(), delete_proc());
    let mut b = Builder::new(n("todo_item"));
    let (id, done, busy, err) = (b.field_int(n("id")), b.field_bool(n("done")), b.field_bool(n("busy")), b.field_str(n("err")));
    let (tog_m, del_m, ok_m, failed) = (b.msg(n("toggle")), b.msg(n("delete")), b.msg_rec(n("ok"), tog.sig().result()), b.msg_err(n("failed")));
    let (yes, no, empty, g_busy, g_id, g_done) = (b.bool(true), b.bool(false), b.str(b""), b.get_bool(busy), b.get_int(id), b.get_bool(done));
    let not_busy = b.not(g_busy);
    for (msg, sig) in [(tog_m, tog.sig()), (del_m, del.sig())] {
        let a = b.with_int(b"id", g_id);
        let call = b.call(sig, not_busy, vec![a], ok_m, failed);
        let (s1, s2) = (b.set_bool(busy, yes), b.set_str(err, empty));
        b.on(msg.tag(), vec![s1, s2], vec![call]);
    }
    let s = b.set_bool(busy, no);
    b.on(ok_m.tag(), vec![s], vec![]);
    let (code, k3, gone, other) = (b.err_code(failed), b.int(3), b.str(b"This todo is gone."), b.str(b"Could not save; try again."));
    let is_gone = b.eq_int(code, k3);
    let msg = b.if_str(is_gone, gone, other);
    let (s1, s2) = (b.set_bool(busy, no), b.set_str(err, msg));
    b.on(failed.tag(), vec![s1, s2], vec![]);

    let (undo_l, done_l) = (b.str(b"Undo"), b.str(b"Done"));
    let tog_l = b.if_str(g_done, undo_l, done_l);
    let (tc, td, ton, tt) = (b.attr(A::Class, b"toggle"), b.flag(Flag::Disabled, g_busy), b.on_click(tog_m), b.text(tog_l));
    let tog_btn = b.el(T::Button, vec![tc, td, ton], vec![tt]);
    let (dc, dd, don, del_l) = (b.attr(A::Class, b"delete"), b.flag(Flag::Disabled, g_busy), b.on_click(del_m), b.str(b"Delete"));
    let dt = b.text(del_l);
    let del_btn = b.el(T::Button, vec![dc, dd, don], vec![dt]);
    let (g_err, ec, er) = (b.get_str(err), b.attr(A::Class, b"error"), b.attr(A::Role, b"status"));
    let et = b.text(g_err);
    let status = b.el(T::SpanElement, vec![ec, er], vec![et]);
    let rc = b.attr(A::Class, b"item-actions");
    let root = b.el(T::SpanElement, vec![rc], vec![tog_btn, del_btn, status]);
    match b.finish(root) { Ok(v) => v, Err(_) => panic!("todo_item does not check") }
}

fn todo_plan(def: &EntityDef) -> FormPlan {
    let opts = FormOptions { island: n("todo_form"), mode: FormMode::Create, fields: vec![TITLE], submit_label: b"Add".to_vec() };
    match plan(def, opts) { Ok(p) => p, Err(_) => panic!("todo plan") }
}

fn router(p: &FormPlan) -> Router<App> {
    client_shim::routes(
        Router::public()
            .public_get(routes::home(), home)
            .public_page(routes::todos(), todos_page)
            .public_get(routes::stylesheet(), stylesheet)
            .public_procedure_mut(&add_proc(p), todo_add)
            .public_procedure_mut(&toggle_proc(), todo_toggle)
            .public_procedure_mut(&delete_proc(), todo_delete)
            .public_channel(&todos_channel(), allow_todos),
    )
    .build()
    .expect("todo router")
}

#[cfg(not(feature = "sqlite"))]
fn store() -> Store { Store::new() }

#[cfg(feature = "sqlite")]
fn store() -> Store { Store::file(&std::env::var("TODO_DB").unwrap_or_else(|_| "todo.sqlite3".to_string())) }

fn app(router: &Router<App>) -> App {
    let schema = match Schema::new(vec![todo_def()]) { Ok(s) => s, Err(_) => panic!("todo schema") };
    let def = match schema.entity(TODO) { Some(d) => Arc::clone(d), None => panic!("todo entity") };
    let mut db = match Db::open(store(), schema, Vec::new(), default_config()) {
        Ok(db) => db, Err(e) => panic!("open: {}", describe(&e)),
    };
    if let Err(e) = db.migrate(MigratePolicy::Safe) { panic!("migrate: {}", describe(&e)); }
    let plan = todo_plan(&def);
    let todo_form = match island(&plan, &proc_sig(&plan)) { Ok(c) => c, Err(_) => panic!("todo_form") };
    let (todo_item, todo_list) = (item_island(), list_island());
    let mut wasm = WasmIslands::new();
    wasm.add(&todo_form);
    wasm.add(&todo_item);
    wasm.add(&todo_list);
    if let Err(errors) = wasm.link(router) {
        for e in errors.iter() { eprintln!("link error: {} -> {} ({:?})", e.island, e.name, e.problem); }
        std::process::exit(1);
    }
    App { wasm, db, def, plan, todo_form, todo_item, todo_list }
}

// ---------------------------------------------------------------- self-check

fn hdr(r: &Response, name: cascabel::HeaderName) -> String { r.header_value(name).unwrap_or_default() }

fn decode_hex(s: &str) -> Option<Vec<u8>> {
    let b = s.as_bytes();
    if b.len() % 2 != 0 { return None; }
    let nib = |c: u8| match c { b'0'..=b'9' => Some(c - b'0'), b'a'..=b'f' => Some(c - b'a' + 10), _ => None };
    let mut out = Vec::with_capacity(b.len() / 2);
    for i in (0..b.len()).step_by(2) { out.push((nib(b[i])? << 4) | nib(b[i + 1])?); }
    Some(out)
}

fn self_check() -> Vec<String> {
    use cascabel::{Delivery, HeaderName as H};
    use client_expr::Value as V;
    let mut failures = Vec::new();
    let mut check = |ok: bool, what: &str| { if !ok { failures.push(what.to_string()); } };
    let p = todo_plan(&todo_def());
    let router = self::router(&p);
    let state = RwLock::new(app(&router));
    let get = |path: &str| router.handle(Request::new(Method::Get, path), &state);

    let page = get("/");
    let html = String::from_utf8_lossy(&page.body).to_string();
    check(page.status == 200 && hdr(&page, H::ContentSecurityPolicy) == WASM_HTML_CSP, "GET /: 200 + WASM_HTML_CSP");
    check(html.matches("<script").count() == 1 && html.contains("<script src=\"/_cascabel/shim.js\" defer></script>"), "GET /: only shim.js");
    check(!html.contains("cascabel-island") && !html.contains("runtime.js"), "GET /: zero JS islands");
    check(html.contains("name=\"cascabel-cursor\"") && html.contains("class=\"cascabel-wasm\""), "GET /: cursor + wasm islands");
    check(get("/_cascabel/shim.js").body == SHIM_JS.as_bytes(), "shim.js: matches SHIM_JS");
    check(get("/assets/todo.css").status == 200 && get("/todos").status == 200, "css + /todos: 200");
    check(get("/_cascabel/runtime.js").status == 404 && get("/_cascabel/islands/todo_form.js").status == 404, "JS routes: 404");

    {
        let g = state.read().unwrap();
        for isl in [&g.todo_form, &g.todo_item, &g.todo_list] {
            let file = g.wasm.file_name(isl.name()).unwrap_or_default();
            let sri = g.wasm.integrity(isl.name()).unwrap_or_default();
            let r = get(&format!("/_cascabel/wasm/{}", file));
            check(r.status == 200 && hdr(&r, H::ContentType) == "application/wasm" && r.body.starts_with(b"\0asm"), &format!("{}: 200 wasm", file));
            check(sri == format!("sha256-{}", base64(&sha256(&r.body))), &format!("{}: SRI matches", file));
        }
        let bad = g.wasm.file_name(g.todo_form.name()).unwrap_or_default().replacen(".", ".f", 1);
        check(get(&format!("/_cascabel/wasm/{}", bad)).status == 404, "wasm wrong hash: 404");
        let mut unlinked = WasmIslands::new();
        unlinked.add(&g.todo_form);
        check(unlinked.link(&Router::<App>::public().build().expect("empty router")).is_err(), "WasmIslands::link refuses empty router");
    }

    let chan = todos_channel();
    let chan_h = String::from_utf8_lossy(chan.sig().hash()).to_string();
    let stream = router.handle(
        Request::new(Method::Get, &format!("/_cascabel/events?fmt=hex&ch=todos.{}&since={}", chan_h, router.hub().cursor().text()))
            .with_header("Host", "localhost"),
        &state,
    );
    check(stream.status == 200 && hdr(&stream, H::ContentType) == "text/event-stream", "events: 200");
    let next_ev = || -> Option<(i64, String)> {
        let Delivery::Frame(bytes) = stream.stream.as_ref()?.subscription.as_ref()?.try_next()? else { return None };
        let frame = String::from_utf8_lossy(&bytes);
        let raw = decode_hex(&frame.lines().find(|l| l.starts_with("data: "))?[6..])?;
        let rec = record_from_blob(chan.sig().event(), &raw).ok()?;
        Some((rec.int(0), String::from_utf8_lossy(rec.str(1)).to_string()))
    };
    let call = |name: &str, h: &str, blob: Vec<u8>| {
        router.handle(Request::new(Method::Post, &format!("/_cascabel/rpc/{}", name))
            .with_header("Host", "localhost").with_header("Content-Type", "application/vnd.cascabel.record")
            .with_header("X-Cascabel-Sig", h).with_body(&blob), &state)
    };
    let rec = |s: &client_expr::wire::Shape, vs: Vec<V>| Record::new(s, vs).unwrap_or_else(|_| panic!("bad rec"));

    let ap = add_proc(&p);
    let ah = String::from_utf8_lossy(ap.sig().hash()).to_string();
    let ok_blob = record_blob(ap.sig().args(), &rec(ap.sig().args(), vec![V::Str(b"Buy milk".to_vec())]));
    let r = call("todo_create", &ah, ok_blob.clone());
    check(r.status == 200 && matches!(record_from_blob(ap.sig().result(), &r.body), Ok(v) if v.int(0) == 1), "todo_add: 200 id=1");
    check(matches!(next_ev(), Some((1, ref c)) if c == "created"), "events: {1, created}");
    check(String::from_utf8_lossy(&get("/todos").body).contains("Buy milk"), "/todos shows Buy milk");

    let bad_blob = record_blob(ap.sig().args(), &rec(ap.sig().args(), vec![V::Str(Vec::new())]));
    check(call("todo_create", &ah, bad_blob).status == 422, "todo_add empty title: 422");
    let stale = call("todo_create", "0000000000000000", ok_blob);
    check(stale.status == 409 && String::from_utf8_lossy(&stale.to_bytes(false)).contains("X-Cascabel-Stale: 1\r\n"), "stale: 409 + header");
    check(next_ev().is_none(), "events: refused writes publish nothing");

    let (tp, dp) = (toggle_proc(), delete_proc());
    let (th, dh) = (String::from_utf8_lossy(tp.sig().hash()).to_string(), String::from_utf8_lossy(dp.sig().hash()).to_string());
    let id_blob = |id: i64| record_blob(tp.sig().args(), &rec(tp.sig().args(), vec![V::Int(id)]));
    check(call("todo_toggle", &th, id_blob(99)).status == 404 && call("todo_toggle", &th, id_blob(1)).status == 200, "todo_toggle: 404 / 200");
    check(matches!(next_ev(), Some((1, ref c)) if c == "toggled"), "events: {1, toggled}");
    check(String::from_utf8_lossy(&get("/todos").body).contains("class=\"todo done\""), "/todos shows done");
    check(call("todo_delete", &dh, id_blob(99)).status == 404 && call("todo_delete", &dh, id_blob(1)).status == 200, "todo_delete: 404 / 200");
    check(matches!(next_ev(), Some((1, ref c)) if c == "deleted"), "events: {1, deleted}");
    check(!String::from_utf8_lossy(&get("/todos").body).contains("Buy milk"), "/todos empty after delete");
    drop(check);
    failures
}

fn main() {
    let args: Vec<String> = std::env::args().collect();
    if args.iter().any(|a| a == "--self-check") {
        let failures = self_check();
        if failures.is_empty() { println!("todo self-check: all passed"); return; }
        for f in failures.iter() { println!("FAIL {}", f); }
        std::process::exit(1);
    }
    let p = todo_plan(&todo_def());
    let router = router(&p);
    let state = app(&router);
    if args.iter().any(|a| a == "--page") {
        let state = RwLock::new(state);
        print!("{}", String::from_utf8_lossy(&router.handle(Request::new(Method::Get, "/"), &state).body));
        return;
    }
    let host = std::env::var("HOST").unwrap_or_else(|_| "127.0.0.1".to_string());
    let port = std::env::var("PORT").unwrap_or_else(|_| "4732".to_string());
    let listener = std::net::TcpListener::bind(format!("{}:{}", host, port)).unwrap_or_else(|e| {
        eprintln!("todo: cannot listen on {}:{}: {}", host, port, e);
        std::process::exit(1);
    });
    println!("todo: http://{}:{}/", host, port);
    cascabel::serve(listener, router, state).unwrap();
}
