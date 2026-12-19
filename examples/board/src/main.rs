//! Example app (DESIGN-SERVER-CALLS.md §9.3): a small cards board persisted through
//! cascabel-db, whose create and edit forms are derived from the schema by `cascabel_forms`.
//! There is no hand-written JavaScript: every island is built here with `client_expr` and
//! compiled by `client_js`.
//!
//! One declaration each:
//! - the `card` `EntityDef` gives two form islands, `card_form` (Create) and `card_edit`
//!   (Update, one instance per card), with client checks compiled from the schema's bounds,
//!   enum and the closed check `due_after_start`; the `card_create` and `card_update`
//!   procedures' codecs and signatures; and the server's re-validation through `Changeset`;
//! - `card_create`, `card_update`, `card_move` and `card_delete` are typed procedures; their
//!   routes and hashes are what the islands are linked against (`Islands::link`);
//! - `card_actions` (one instance per card) calls `card_move` and `card_delete`;
//! - the `cards` channel ({id, change}) gives `publish` in every write and the list
//!   island's `listen`, which reloads the `cards` slot from `GET /cards` (so every other
//!   tab follows a write).
//!
//! Storage: `db_runtime::Db` (one writer thread, reader threads) over
//! `db_sqlite::MemBackend` by default (data lives as long as the process). Built with
//! `--feature board/sqlite --feature db_sqlite/sqlite` (examples/board/build-sqlite.sh, the
//! per-crate route that joins SQLite) it uses `db_sqlite::SqliteBackend::file($BOARD_DB)`
//! instead (default `board.sqlite3` in the working directory), so cards survive a restart.
//!
//! Access (docs/access-control.md): three demo users in two accounts sign in at `/login`
//! (alice, admin of account 1; bob, member of account 1; carol, member of account 2). The
//! policy below is the whole of who may do what; every route names one of its rules or says
//! `public`; cards live in a `TenantTable`, so a handler reaches only its own account's
//! cards and only with the evidence the router hands it. `board --review` prints the policy,
//! the registrations and the configuration as tables.
//!
//! Configuration (`config_decl`): `SESSION_KEY` (hex, at least 32 bytes) and `DEMO_PASSWORD`
//! (hex of the demo users' password, at least 8 bytes) are required secrets with no default;
//! without them the board lists what is missing and does not start.
//!
//!   board                 serve on HOST:PORT (default 127.0.0.1:4731)
//!   board --wasm          serve all four islands on the WebAssembly backend (or BOARD_WASM=1)
//!   board --self-check    every route, create/update/move/delete round trips, each
//!                         ProcError, a stale hash, events seen through `response.stream`,
//!                         and every access refusal; no socket, no environment
//!                         (with `--wasm`: Wasm routes, SRI, CSP, binary RPC + hex events)
//!   board --review        the policy, registration and configuration tables
//!   board --page          print the login page's HTML

use std::sync::{Arc, RwLock};

use cascabel::view::{el, group, post_form, submit, text};
use cascabel::{
    codec, registration_table, Access, Allowed, AttrName, Attrs, Audience, Channel, Codec, Cx, Error, Guard, Html, Located,
    Method, Outbox, PolicyDecl, ProcError, Procedure, Request, Response, Router, SecureBuilder, SessionConfig, Tag, Tenant, Who,
    WriteProc,
};
use cascabel_authz::{verify_password, Hmac, Secret, SALT_LEN};
use cascabel_config::{ConfigDecl, FlagKey, IntKey, SecretKey, TextKey};
use cascabel_scope::TenantTable;
use cascabel::{InForm, Node};
use cascabel_forms::{empty_model, glue, island, model_from_texts, plan, proc_sig, FormMode, FormOptions, FormPlan};
use client_expr::wire::{record_blob, record_from_blob, Bound, Record};
use client_expr::{Builder, Checked, Model, Name, MAX_INT};
use cascabel_core::Flag;
use client_runtime::{cursor_meta, embed, scripts, HasIslands, Islands, Linked};
use client_shim::{
    base64, cursor_meta as wasm_cursor_meta, embed as wasm_embed, scripts as wasm_scripts, sha256,
    HasWasmIslands, WasmIslands, SHIM_JS, WASM_HTML_CSP,
};
use db_query::{describe, Col, DbError, Dir, Filter, MigratePolicy};
use db_runtime::{default_config, Db};
use db_schema::{row_to_form, Changeset, Check, CmpOp, EntityDef, FieldDef, FieldType, IssueCode, NamedCheck, Operand, Row, Schema, UniqueDef, Value};
#[cfg(not(feature = "sqlite"))]
use db_sqlite::MemBackend as Store;
#[cfg(feature = "sqlite")]
use db_sqlite::SqliteBackend as Store;

const CARD: usize = 0;
const TITLE: usize = 0;
const BODY: usize = 1;
const LANE: usize = 2;
const PRIORITY: usize = 3;
const URGENT: usize = 4;
const START_DAY: usize = 5;
const DUE_DAY: usize = 6;
/// The account a card belongs to and the user who created it: set by the `TenantTable`,
/// never by a form.
const ACCOUNT: usize = 7;
const LANES: [&str; 3] = ["todo", "doing", "done"];
const STYLESHEET: &str = ".board { display: flex; gap: 1rem; }\n.lane { flex: 1; }\n.field .error { color: #a00; }\n";

mod routes {
    use cascabel::{root, Route0};

    pub fn home() -> Route0 {
        root()
    }
    pub fn cards() -> Route0 {
        root().lit("cards")
    }
    pub fn stylesheet() -> Route0 {
        root().lit("assets").lit("board.css")
    }
    pub fn login() -> Route0 {
        root().lit("login")
    }
    pub fn logout() -> Route0 {
        root().lit("logout")
    }
}

fn field(name: &str, ty: FieldType, nullable: bool, default: Option<Value>) -> FieldDef {
    FieldDef { name: name.to_string(), ty, nullable, default }
}

/// §9.3: `card { title: Text 1..=80; body: Text 0..=500; lane: Enum[todo, doing, done]
/// default todo; priority: Int 1..=5 default 3; urgent: Bool default 0; start_day,
/// due_day: Int 0..=100000 nullable }`, check `due_after_start`, unique `title`.
fn card_def() -> EntityDef {
    EntityDef {
        name: "card".to_string(),
        fields: vec![
            field("title", FieldType::Text { min_len: 1, max_len: 80 }, false, None),
            field("body", FieldType::Text { min_len: 0, max_len: 500 }, false, Some(Value::Text(String::new()))),
            field("lane", FieldType::Enum { names: LANES.iter().map(|s| s.to_string()).collect() }, false, Some(Value::Text("todo".to_string()))),
            field("priority", FieldType::Int { min: 1, max: 5 }, false, Some(Value::Int(3))),
            field("urgent", FieldType::Bool, false, Some(Value::Int(0))),
            field("start_day", FieldType::Int { min: 0, max: 100000 }, true, None),
            field("due_day", FieldType::Int { min: 0, max: 100000 }, true, None),
            field("account", FieldType::Int { min: 1, max: MAX_INT }, false, None),
            field("owner", FieldType::Int { min: 1, max: MAX_INT }, false, None),
        ],
        // Unique per account: a title taken in another account must not be visible here.
        uniques: vec![UniqueDef { name: "title_in_account".to_string(), fields: vec![ACCOUNT, TITLE] }],
        checks: vec![NamedCheck {
            name: "due_after_start".to_string(),
            check: Check::Cmp { left: Operand::Field(DUE_DAY), op: CmpOp::Ge, right: Operand::Field(START_DAY) },
        }],
    }
}

fn n(text: &str) -> Name {
    match Name::new(text.as_bytes()) {
        Some(name) => name,
        None => panic!("bad name {}", text),
    }
}

// ---------------------------------------------------------------- channel and procedures

/// A `cards` event: which card, and what happened to it.
#[derive(Clone)]
struct CardEvent {
    id: i64,
    change: &'static str,
}

fn event_enc(e: &CardEvent) -> Vec<client_expr::Value> {
    vec![client_expr::Value::Int(e.id), client_expr::Value::Str(e.change.as_bytes().to_vec())]
}

fn event_dec(r: &Record) -> Option<CardEvent> {
    let change = match r.str(1) {
        b"created" => "created",
        b"moved" => "moved",
        b"updated" => "updated",
        b"deleted" => "deleted",
        _ => return None,
    };
    Some(CardEvent { id: r.int(0), change })
}

fn cards_channel() -> Channel<CardEvent> {
    let shape = codec::shape(&[("id", Bound::Int { min: 0, max: MAX_INT }), ("change", Bound::Str { max_bytes: 8 })]);
    Channel::new("cards", Codec::new(shape, event_enc, event_dec))
}

/// `card_create`: derived from the plan (`args_shape`/`result_shape`), the record codec.
fn create_proc(app_plan: &FormPlan) -> WriteProc<Record, Record> {
    glue::form_proc(app_plan, "card_create")
}

/// `card_update`: the Update plan's codec (`id` first).
fn update_proc(edit_plan: &FormPlan) -> WriteProc<Record, Record> {
    glue::form_proc(edit_plan, "card_update")
}

struct MoveArgs {
    id: i64,
    lane: String,
}

fn move_enc(a: &MoveArgs) -> Vec<client_expr::Value> {
    vec![client_expr::Value::Int(a.id), client_expr::Value::Str(a.lane.as_bytes().to_vec())]
}

fn move_dec(r: &Record) -> Option<MoveArgs> {
    match String::from_utf8(r.str(1).to_vec()) {
        Ok(lane) => Some(MoveArgs { id: r.int(0), lane }),
        Err(_) => None,
    }
}

/// `card_move`: hand-written codec `{id: Int 1..=MAX_INT, lane: Str 8}` → `{}`.
fn move_proc() -> WriteProc<MoveArgs, ()> {
    let shape = codec::shape(&[("id", Bound::Int { min: 1, max: MAX_INT }), ("lane", Bound::Str { max_bytes: 8 })]);
    Procedure::write("card_move", Codec::new(shape, move_enc, move_dec), codec::unit())
}

/// `card_delete`: `{id}` → `{}`.
fn delete_proc() -> WriteProc<i64, ()> {
    Procedure::write("card_delete", codec::int("id", 1, MAX_INT), codec::unit())
}

// ---------------------------------------------------------------- access

/// Who may do what to cards. Everything not granted here is refused, and every grant is
/// inside the user's own account (the decision function adds that; no rule can lift it).
fn policy() -> PolicyDecl {
    PolicyDecl::new()
        .roles(&["member", "admin"])
        .resource("card", &["view", "create", "edit", "move", "delete"])
        .allow("card", "view", Who::Member)
        .allow("card", "create", Who::Member)
        .allow("card", "move", Who::Member)
        .allow("card", "edit", Who::Owner)
        .allow("card", "edit", Who::Role("admin"))
        .allow("card", "delete", Who::Role("admin"))
}

/// Every setting the board reads.
struct Keys {
    host: TextKey,
    port: IntKey,
    ttl: IntKey,
    insecure: FlagKey,
    session_key: SecretKey,
    demo_password: SecretKey,
}

fn config_decl() -> (ConfigDecl, Keys) {
    let mut d = ConfigDecl::new();
    let keys = Keys {
        host: d.text("HOST", Some("127.0.0.1"), 64, "address to listen on"),
        port: d.int("PORT", 1, 65535, Some(4731), "TCP port"),
        ttl: d.int("SESSION_TTL_SECONDS", 1, 7 * 86400, Some(3600), "how long a sign-in lasts"),
        insecure: d.flag("DANGEROUSLY_INSECURE_COOKIES", false, "drop Secure and __Host- from the session cookie (plain-http development only)"),
        session_key: d.secret("SESSION_KEY", 32, "HMAC-SHA-256 key that signs session cookies"),
        demo_password: d.secret("DEMO_PASSWORD", 8, "the demo users' password (hex of its bytes)"),
    };
    (d, keys)
}

/// A demo user. The password is kept only as `hash_password`'s output.
struct User {
    name: &'static str,
    principal: u64,
    account: u64,
    role: &'static str,
    stored: Vec<u8>,
}

/// The three demo users, all with the secret password, each with its own salt. Only the
/// hashes are kept (`Secret::password_hash`); the secret is dropped here.
fn users(password: Secret) -> Vec<User> {
    let people: [(&'static str, u64, u64, &'static str); 3] = [("alice", 1, 1, "admin"), ("bob", 2, 1, "member"), ("carol", 3, 2, "member")];
    people
        .iter()
        .map(|(name, principal, account, role)| User {
            name,
            principal: *principal,
            account: *account,
            role,
            stored: password.password_hash(&cascabel::access::random_bytes(SALT_LEN)),
        })
        .collect()
}

fn access(key: Hmac, ttl: u64, insecure: bool) -> Access {
    let mut sessions = SessionConfig::new(key, ttl).login_page(routes::login().href());
    if insecure {
        sessions = sessions.dangerously_insecure_cookies();
    }
    match Access::new(policy(), sessions) {
        Ok(a) => a,
        Err(issues) => {
            for i in issues.iter() {
                eprintln!("board: {}", i);
            }
            std::process::exit(1);
        }
    }
}

// ---------------------------------------------------------------- state

struct App {
    js: Option<Linked>,
    wasm: Option<WasmIslands>,
    /// The cards, reachable only with a `Tenant` or an `Allowed`. There is no other `Db`.
    cards: TenantTable<Store>,
    users: Vec<User>,
    def: Arc<EntityDef>,
    plan: FormPlan,
    edit_plan: FormPlan,
    card_form: Checked,
    card_edit: Checked,
    card_actions: Checked,
    card_list: Checked,
}

impl HasIslands for App {
    fn islands(&self) -> &Linked {
        match &self.js {
            Some(j) => j,
            None => panic!("js islands not configured"),
        }
    }
}

impl HasWasmIslands for App {
    fn wasm_islands(&self) -> &WasmIslands {
        match &self.wasm {
            Some(w) => w,
            None => panic!("wasm islands not configured"),
        }
    }
}

impl App {
    fn embed_island(&self, island: &Checked, model: &Model, slots: Vec<Html>) -> Result<Html, Error> {
        match &self.wasm {
            Some(w) => wasm_embed(w, island, model, slots).ok_or_else(|| Error::internal("wasm island missing")),
            None => Ok(embed(island, model, slots)),
        }
    }

    fn head_scripts(&self) -> Html {
        if self.wasm.is_some() {
            wasm_scripts()
        } else {
            scripts(&[&self.card_form, &self.card_list, &self.card_actions, &self.card_edit])
        }
    }

    fn head_cursor(&self, cx: &Cx) -> Html {
        if self.wasm.is_some() {
            wasm_cursor_meta(cx.event_cursor())
        } else {
            cursor_meta(cx)
        }
    }
}

/// A database error as a procedure error: validation and mapped constraints (a duplicate
/// title is `Invalid([title: not_unique])`) come back in the form's slots.
fn db_error(def: &EntityDef, e: DbError) -> ProcError {
    match e {
        // The unique key is (account, title); shown under the title, the only part a user types.
        DbError::Invalid(issues) if issues.iter().any(|i| i.code == IssueCode::NotUnique) => glue::issue("title", IssueCode::NotUnique),
        DbError::Invalid(issues) => ProcError::Invalid(glue::issues_of(def, &issues)),
        DbError::NotFound => ProcError::NotFound,
        other => ProcError::Internal(describe(&other)),
    }
}

// ---------------------------------------------------------------- handlers

/// The `card_create` handler, under the write lock: the changeset starts in the evidence's
/// account and owner, is re-validated through `Changeset`, inserted in one transaction, and
/// published to that account's listeners only after it committed.
fn card_create(_cx: &Cx, app: &mut App, args: Record, allowed: &Allowed, out: &mut Outbox) -> Result<Record, ProcError> {
    let row = glue::validate_changeset(&app.def, &app.plan, &args, app.cards.for_insert(allowed))?;
    let id = app.cards.insert(allowed, row).map_err(|e| db_error(&app.def, e))?;
    out.publish_to(&cards_channel(), &allowed.tenant(), &CardEvent { id, change: "created" })?;
    glue::saved(id)
}

/// The `card_update` handler: the router has located the card, checked that it is in the
/// user's account and that the user may edit it; `edit` re-reads it in the transaction,
/// casts the form's fields onto it, writes the account and owner back, and validates.
fn card_update(_cx: &Cx, app: &mut App, args: Record, allowed: &Allowed, out: &mut Outbox) -> Result<Record, ProcError> {
    let plan = app.edit_plan.clone();
    app.cards
        .edit(allowed, move |row| Ok(Some(glue::cast(&plan, &args, Changeset::for_update(row)))))
        .map_err(|e| db_error(&app.def, e))?;
    let id = allowed.object() as i64;
    out.publish_to(&cards_channel(), &allowed.tenant(), &CardEvent { id, change: "updated" })?;
    glue::saved(id)
}

/// Moves the card the evidence is about to `lane`: `Invalid` for a lane outside the enum,
/// `NotFound`, `Conflict` when it is already there.
fn move_card(app: &mut App, allowed: &Allowed, lane: &str) -> Result<(), ProcError> {
    if !LANES.contains(&lane) {
        return Err(glue::issue("lane", IssueCode::NotInEnum));
    }
    let lane = lane.to_string();
    let moved = app
        .cards
        .edit(allowed, move |row| {
            if row.text(LANE) == lane.as_str() {
                return Ok(None);
            }
            let mut cs = Changeset::for_update(row);
            cs.put(LANE, Value::Text(lane.clone()));
            Ok(Some(cs))
        })
        .map_err(|e| db_error(&app.def, e))?;
    if moved { Ok(()) } else { Err(ProcError::Conflict) }
}

fn card_move(_cx: &Cx, app: &mut App, args: MoveArgs, allowed: &Allowed, out: &mut Outbox) -> Result<(), ProcError> {
    move_card(app, allowed, &args.lane)?;
    out.publish_to(&cards_channel(), &allowed.tenant(), &CardEvent { id: args.id, change: "moved" })
}

fn card_delete(_cx: &Cx, app: &mut App, id: i64, allowed: &Allowed, out: &mut Outbox) -> Result<(), ProcError> {
    let gone = app.cards.delete(allowed).map_err(|e| db_error(&app.def, e))?;
    if !gone {
        return Err(ProcError::NotFound);
    }
    out.publish_to(&cards_channel(), &allowed.tenant(), &CardEvent { id, change: "deleted" })
}

/// Where card `id` lives, for the router's object guards.
fn locate_card(app: &App, id: i64) -> Option<Located> {
    app.cards.locate(id).ok().flatten()
}

fn update_id(args: &Record) -> i64 {
    args.int(0)
}

fn move_id(args: &MoveArgs) -> i64 {
    args.id
}

fn delete_id(id: &i64) -> i64 {
    *id
}

// ---------------------------------------------------------------- sign-in

mod login_form {
    use cascabel::Field;
    pub const USER: Field = Field::new("user", "User");
    pub const PASSWORD: Field = Field::new("password", "Password");
}

fn login_page(cx: &Cx, _app: &App) -> Result<Html, Error> {
    let failed = match cx.query() {
        Ok(q) => q.get_named("failed").is_some(),
        Err(_) => false,
    };
    let mut body = vec![el(Tag::H1, Attrs::new(), vec![text("Sign in")])];
    if failed {
        body.push(el(Tag::P, Attrs::new().set(AttrName::Role, b"alert"), vec![text("Wrong user or password.")]));
    }
    body.push(post_form(&routes::login().href(), vec![
        group(Tag::P, Attrs::new(), vec![
            login_form::USER.label(),
            login_form::USER.input(Attrs::new().set(AttrName::Type, b"text").set(AttrName::Autocomplete, b"username").flag(Flag::Required, true)),
        ]),
        group(Tag::P, Attrs::new(), vec![
            login_form::PASSWORD.label(),
            login_form::PASSWORD.input(Attrs::new().set(AttrName::Type, b"password").set(AttrName::Autocomplete, b"current-password").flag(Flag::Required, true)),
        ]),
        submit("Sign in"),
    ]));
    Ok(cascabel::view::document("Sign in", vec![], vec![el(Tag::Main, Attrs::new(), body)]))
}

/// `POST /login`, under the read lock (a hash takes about 0.3 s). An unknown user costs the
/// same hash as a known one. Success starts a session (`start_session` revokes any the
/// request presented) and goes home; failure goes back to the form. Nothing is logged.
fn login(cx: &Cx, app: &App) -> Result<Response, Error> {
    let form = cx.form()?;
    let name = form.get(login_form::USER).unwrap_or("");
    let password = form.get(login_form::PASSWORD).unwrap_or("");
    let user = app.users.iter().find(|u| u.name == name);
    let stored = match user {
        Some(u) => u.stored.as_slice(),
        None => app.users[0].stored.as_slice(),
    };
    let matched = verify_password(stored, password.as_bytes());
    match user {
        Some(u) if matched => {
            let cookie = cx.start_session(u.principal, u.account, u.role)?;
            Ok(Response::see_other(&routes::home().href()).with_session(cookie))
        }
        _ => match cascabel::Href::parse(b"/login?failed=1") {
            Some(href) => Ok(Response::see_other(&href)),
            None => Err(Error::internal("login href")),
        },
    }
}

fn logout(cx: &Cx, _app: &App) -> Result<Response, Error> {
    let cookie = cx.end_session()?;
    Ok(Response::see_other(&routes::login().href()).with_session(cookie))
}

// ---------------------------------------------------------------- views

fn all_cards(app: &App, tenant: &Tenant) -> Result<Vec<Row>, Error> {
    app.cards.list(tenant, Filter::All, vec![(Col::Id, Dir::Asc)]).map_err(|e| Error::internal(&describe(&e)))
}

/// The edit form's model for `row`: the plan's fields as `row_to_form` shows them.
fn edit_model(app: &App, row: &Row) -> Result<client_expr::Model, Error> {
    let shown = row_to_form(row);
    let mut texts: Vec<Vec<u8>> = Vec::new();
    for k in app.edit_plan.field_indices().iter() {
        match shown.get(*k) {
            Some((_, t)) => texts.push(t.as_bytes().to_vec()),
            None => return Err(Error::internal("edit model: field")),
        }
    }
    model_from_texts(&app.edit_plan, &app.card_edit, row.id(), &texts).ok_or_else(|| Error::internal("edit model"))
}

/// The three lanes; each card with its `card_actions` and `card_edit` islands. Also
/// `GET /cards`, the fragment the list island reloads.
fn cards_html(app: &App, tenant: &Tenant) -> Result<Html, Error> {
    let rows = all_cards(app, tenant)?;
    let mut lanes = Vec::new();
    for lane in LANES.iter() {
        let mut items = Vec::new();
        for row in rows.iter().filter(|r| r.text(LANE) == *lane) {
            let mut line = format!("{} (p{})", row.text(TITLE), row.int(PRIORITY));
            if row.boolean(URGENT) {
                line.push_str(" urgent");
            }
            if let (Some(s), Some(d)) = (row.opt_int(START_DAY), row.opt_int(DUE_DAY)) {
                line.push_str(&format!(" days {}-{}", s, d));
            } else if let Some(d) = row.opt_int(DUE_DAY) {
                line.push_str(&format!(" due {}", d));
            }
            let mut parts = vec![el(Tag::Strong, Attrs::new(), vec![text(&line)])];
            if !row.text(BODY).is_empty() {
                parts.push(el(Tag::P, Attrs::new(), vec![text(row.text(BODY))]));
            }
            let actions = app
                .card_actions
                .model(vec![
                    client_expr::Value::Int(row.id()),
                    client_expr::Value::Str(lane.as_bytes().to_vec()),
                    client_expr::Value::Bool(false),
                    client_expr::Value::Str(Vec::new()),
                ])
                .ok_or_else(|| Error::internal("actions model"))?;
            parts.push(app.embed_island(&app.card_actions, &actions, vec![])?);
            parts.push(app.embed_island(&app.card_edit, &edit_model(app, row)?, vec![])?);
            items.push(el(Tag::Li, Attrs::new().set(AttrName::Class, b"card"), parts));
        }
        lanes.push(el(Tag::Section, Attrs::new().set(AttrName::Class, b"lane"), vec![
            el(Tag::H2, Attrs::new(), vec![text(lane)]),
            el(Tag::Ul, Attrs::new(), items),
        ]));
    }
    Ok(cascabel::view::fragment(lanes))
}

fn cards_page(_cx: &Cx, app: &App, allowed: &Allowed) -> Result<Html, Error> {
    cards_html(app, &allowed.tenant())
}

fn home(cx: &Cx, app: &App, allowed: &Allowed) -> Result<Html, Error> {
    let who = allowed.subject();
    let user = app.users.iter().find(|u| u.principal == who.principal());
    let line = match user {
        Some(u) => format!("{} ({}, account {})", u.name, u.role, u.account),
        None => String::new(),
    };
    let form_model = empty_model(&app.plan, &app.card_form).ok_or_else(|| Error::internal("form model"))?;
    let list_model = app.card_list.model(vec![client_expr::Value::Int(0)]).ok_or_else(|| Error::internal("list model"))?;
    let head = vec![
        app.head_cursor(cx),
        cascabel::view::void(
            cascabel::VoidTag::Link,
            Attrs::new().set(AttrName::Rel, b"stylesheet").url(cascabel::UrlAttr::Href, &routes::stylesheet().href()),
        ),
        app.head_scripts(),
    ];
    Ok(cascabel::view::document("Board", head, vec![el(Tag::Main, Attrs::new(), vec![
        el(Tag::H1, Attrs::new(), vec![text("Board")]),
        el(Tag::P, Attrs::new().set(AttrName::Class, b"who"), vec![text(&line)]),
        post_form(&routes::logout().href(), vec![submit("Sign out")]),
        app.embed_island(&app.card_form, &form_model, vec![])?,
        app.embed_island(&app.card_list, &list_model, vec![cards_html(app, &allowed.tenant())?])?,
    ])]))
}

fn stylesheet(_cx: &Cx, _app: &App) -> Result<Response, Error> {
    Ok(Response::static_bytes(cascabel::StaticType::Css, STYLESHEET.as_bytes()))
}

// ---------------------------------------------------------------- islands and assembly

/// `card_list`: a slot that reloads from `GET /cards` on every `cards` event and on resync.
/// Field `seen` counts events (shown nowhere; it keeps the model non-empty).
fn list_island() -> Checked {
    use cascabel::pure::{AttrName as A, Tag as T};
    let chan = cards_channel();
    let mut b = Builder::new(n("card_list"));
    let seen = b.field_int(n("seen"));
    let changed = b.msg_rec(n("changed"), chan.sig().event());
    let resync = b.msg(n("resync"));
    let slot = n("cards");
    let href = routes::cards().href();
    let yes = b.bool(true);
    let one = b.int(1);
    let cur = b.get_int(seen);
    let next = b.add(cur, one);
    let s = b.set_int(seen, next);
    let fx = b.reload(&slot, &href, None, None);
    b.on(changed.tag(), vec![s], vec![fx]);
    let fx = b.reload(&slot, &href, None, None);
    b.on(resync.tag(), vec![], vec![fx]);
    b.listen(chan.sig(), yes, changed, Some(resync));
    let a = b.id(&slot);
    let c = b.attr(A::Class, b"board");
    let list = b.slot(T::Div, vec![a, c]);
    let a = b.attr(A::Class, b"cards");
    let root = b.el(T::Div, vec![a], vec![list]);
    match b.finish(root) {
        Ok(c) => c,
        Err(_) => panic!("card_list does not check"),
    }
}

/// `card_actions`: Move buttons for the two other lanes and Delete, each a guarded call
/// (`¬busy`) of a typed procedure. Success needs no handling here: the `cards` event that the
/// write publishes reloads the list, which replaces this island. A refusal shows a message.
fn actions_island() -> Checked {
    use cascabel::pure::{AttrName as A, Tag as T};
    let mv = move_proc();
    let del = delete_proc();
    let mut b = Builder::new(n("card_actions"));
    let id = b.field_int(n("id"));
    let lane = b.field_str(n("lane"));
    let busy = b.field_bool(n("busy"));
    let err = b.field_str(n("err"));
    let to: Vec<_> = LANES.iter().map(|l| b.msg(n(&format!("to_{}", l)))).collect();
    let del_m = b.msg(n("delete"));
    let done = b.msg_rec(n("done"), mv.sig().result());
    let failed = b.msg_err(n("failed"));
    let yes = b.bool(true);
    let no = b.bool(false);
    let empty = b.str(b"");
    let g_busy = b.get_bool(busy);
    let not_busy = b.not(g_busy);
    let g_id = b.get_int(id);
    let g_lane = b.get_str(lane);
    let mut buttons = Vec::new();
    for (k, l) in LANES.iter().enumerate() {
        let lit = b.str(l.as_bytes());
        let a1 = b.with_int(b"id", g_id);
        let a2 = b.with_str(b"lane", lit);
        let call = b.call(mv.sig(), not_busy, vec![a1, a2], done, failed);
        let s1 = b.set_bool(busy, yes);
        let s2 = b.set_str(err, empty);
        b.on(to[k].tag(), vec![s1, s2], vec![call]);
        let here = b.eq_str(g_lane, lit);
        let h = b.flag(Flag::Hidden, here);
        let d = b.flag(Flag::Disabled, g_busy);
        let c = b.on_click(to[k]);
        let label = b.str(format!("Move to {}", l).as_bytes());
        let t = b.text(label);
        buttons.push(b.el(T::Button, vec![h, d, c], vec![t]));
    }
    let a1 = b.with_int(b"id", g_id);
    let call = b.call(del.sig(), not_busy, vec![a1], done, failed);
    let s1 = b.set_bool(busy, yes);
    let s2 = b.set_str(err, empty);
    b.on(del_m.tag(), vec![s1, s2], vec![call]);
    let d = b.flag(Flag::Disabled, g_busy);
    let c = b.on_click(del_m);
    let label = b.str(b"Delete");
    let t = b.text(label);
    buttons.push(b.el(T::Button, vec![d, c], vec![t]));
    let s = b.set_bool(busy, no);
    b.on(done.tag(), vec![s], vec![]);
    // failed: the lane issue if there is one, else a message per error code.
    let code = b.err_code(failed);
    let issue = b.err_issue(failed, b"lane");
    let has_issue = b.is_empty(issue);
    let has_issue = b.not(has_issue);
    let k3 = b.int(3);
    let k4 = b.int(4);
    let is_gone = b.eq_int(code, k3);
    let is_conflict = b.eq_int(code, k4);
    let gone = b.str(b"This card is gone.");
    let conflict = b.str(b"Nothing to change.");
    let other = b.str(b"Could not save; try again.");
    let msg = b.if_str(is_conflict, conflict, other);
    let msg = b.if_str(is_gone, gone, msg);
    let msg = b.if_str(has_issue, issue, msg);
    let s1 = b.set_bool(busy, no);
    let s2 = b.set_str(err, msg);
    b.on(failed.tag(), vec![s1, s2], vec![]);
    let g_err = b.get_str(err);
    let t = b.text(g_err);
    let a = b.attr(A::Class, b"error");
    let r = b.attr(A::Role, b"status");
    buttons.push(b.el(T::SpanElement, vec![a, r], vec![t]));
    let a = b.attr(A::Class, b"actions");
    let root = b.el(T::Div, vec![a], buttons);
    match b.finish(root) {
        Ok(c) => c,
        Err(_) => panic!("card_actions does not check"),
    }
}

fn edit_plan(def: &EntityDef) -> FormPlan {
    let options = FormOptions {
        island: n("card_edit"),
        mode: FormMode::Update,
        fields: vec![TITLE, BODY, PRIORITY, URGENT, START_DAY, DUE_DAY],
        submit_label: b"Save".to_vec(),
    };
    match plan(def, options) {
        Ok(p) => p,
        Err(_) => panic!("edit plan"),
    }
}

fn card_plan(def: &EntityDef) -> FormPlan {
    let options = FormOptions {
        island: n("card_form"),
        mode: FormMode::Create,
        fields: vec![TITLE, BODY, LANE, PRIORITY, URGENT, START_DAY, DUE_DAY],
        submit_label: b"Add card".to_vec(),
    };
    match plan(def, options) {
        Ok(p) => p,
        Err(_) => panic!("card plan"),
    }
}

/// Every route, each with its rule or `public`. `build` refuses a rule the policy does not
/// declare; there is no registration without one of the two.
fn registrations(access: Access, app_plan: &FormPlan, edit: &FormPlan, wasm_mode: bool) -> SecureBuilder<App> {
    let builder = Router::secure(access)
        .public_page(routes::login(), login_page)
        .public_post_read(routes::login(), login)
        .public_post_read(routes::logout(), logout)
        .public_get(routes::stylesheet(), stylesheet)
        .page_for(routes::cards(), Guard::new("card", "view"), cards_page)
        .procedure_mut_for(&create_proc(app_plan), Guard::new("card", "create"), card_create)
        .procedure_on(&update_proc(edit), Guard::new("card", "edit").on(update_id, locate_card), card_update)
        .procedure_on(&move_proc(), Guard::new("card", "move").on(move_id, locate_card), card_move)
        .procedure_on(&delete_proc(), Guard::new("card", "delete").on(delete_id, locate_card), card_delete)
        .channel_for(&cards_channel(), Guard::new("card", "view"), Audience::Tenant);
    if wasm_mode {
        builder
            .page_wasm_for(routes::home(), Guard::new("card", "view"), home)
            .public_routes(client_shim::routes)
    } else {
        builder
            .page_for(routes::home(), Guard::new("card", "view"), home)
            .public_routes(client_runtime::routes)
    }
}

fn router(access: Access, app_plan: &FormPlan, edit: &FormPlan, wasm_mode: bool) -> Router<App> {
    match registrations(access, app_plan, edit, wasm_mode).build() {
        Ok(r) => r,
        Err(issues) => {
            for i in issues.iter() {
                eprintln!("board: {}", i);
            }
            std::process::exit(1);
        }
    }
}

/// Opens the database, migrates, links the islands against `router` (a start-up error if a
/// procedure or channel is missing or changed) and builds the state.
fn app(router: &Router<App>, users: Vec<User>, wasm_mode: bool) -> App {
    let schema = match Schema::new(vec![card_def()]) {
        Ok(s) => s,
        Err(_) => panic!("card schema"),
    };
    let def = match schema.entity(CARD) {
        Some(d) => Arc::clone(d),
        None => panic!("card entity"),
    };
    let mut db = match Db::open(store(), schema, Vec::new(), default_config()) {
        Ok(db) => db,
        Err(e) => panic!("open: {}", describe(&e)),
    };
    if let Err(e) = db.migrate(MigratePolicy::Safe) {
        panic!("migrate: {}", describe(&e));
    }
    let card_plan = card_plan(&def);
    let card_form = match island(&card_plan, &proc_sig(&card_plan)) {
        Ok(c) => c,
        Err(_) => panic!("card_form does not check"),
    };
    let edit_plan = edit_plan(&def);
    let card_edit = match island(&edit_plan, &proc_sig(&edit_plan)) {
        Ok(c) => c,
        Err(_) => panic!("card_edit does not check"),
    };
    let card_actions = actions_island();
    let card_list = list_island();
    let (js, wasm) = if wasm_mode {
        let mut w = WasmIslands::new();
        w.add(&card_form);
        w.add(&card_list);
        w.add(&card_actions);
        w.add(&card_edit);
        if let Err(errors) = w.link(router) {
            for e in errors.iter() {
                eprintln!("link error: island {} uses {} ({:?})", e.island, e.name, e.problem);
            }
            eprintln!("board: wasm islands do not link against the router; not serving");
            std::process::exit(1);
        }
        (None, Some(w))
    } else {
        let mut islands = Islands::new();
        islands.add(&card_form);
        islands.add(&card_list);
        islands.add(&card_actions);
        islands.add(&card_edit);
        let linked = match islands.link(router) {
            Ok(linked) => linked,
            Err(errors) => {
                for e in errors.iter() {
                    eprintln!("link error: island {} uses {} ({:?})", e.island, e.name, e.problem);
                }
                eprintln!("board: islands do not link against the router; not serving");
                std::process::exit(1);
            }
        };
        (Some(linked), None)
    };
    let cards = match TenantTable::new(db, Arc::clone(&def), CARD, "account", Some("owner")) {
        Ok(t) => t,
        Err(e) => panic!("card table: {}", e),
    };
    App { js, wasm, cards, users, def, plan: card_plan, edit_plan, card_form, card_edit, card_actions, card_list }
}

#[cfg(not(feature = "sqlite"))]
fn store() -> Store {
    Store::new()
}

/// `$BOARD_DB` (default `board.sqlite3`), created if missing.
#[cfg(feature = "sqlite")]
fn store() -> Store {
    let path = std::env::var("BOARD_DB").unwrap_or_else(|_| "board.sqlite3".to_string());
    Store::file(&path)
}

fn plans_for_router() -> (FormPlan, FormPlan) {
    let def = card_def();
    (card_plan(&def), edit_plan(&def))
}

// ---------------------------------------------------------------- self-check

fn header(r: &Response, name: cascabel::HeaderName) -> String {
    r.header_value(name).unwrap_or_default()
}

/// The key the self-check signs with (no environment is read).
const TEST_KEY: &[u8] = b"board self-check key, 32 bytes!!";
const TEST_PASSWORD: &[u8] = b"self-check password";

fn self_check() -> Vec<String> {
    use cascabel::{Delivery, HeaderName as H};
    let mut failures = Vec::new();
    let mut check = |ok: bool, what: &str| {
        if !ok {
            failures.push(what.to_string());
        }
    };
    let (p, ep) = plans_for_router();
    let router = self::router(access(Hmac::new(TEST_KEY), 3600, false), &p, &ep, false);
    let state = RwLock::new(app(&router, users(Secret::new(TEST_PASSWORD.to_vec())), false));
    let body = |r: &Response| String::from_utf8_lossy(&r.body).to_string();
    let send = |r: Request, cookie: &str| {
        // A session's writes carry its CSRF token, as the page's forms and the client runtime send it.
        let r = if cookie.is_empty() { r } else { router.with_csrf(r.with_header("Cookie", cookie)) };
        router.handle(r, &state)
    };
    let get_as = |path: &str, cookie: &str| send(Request::new(Method::Get, path).with_header("Host", "localhost"), cookie);
    // Signs in; the `Cookie` header value to send back, or "" when refused.
    let sign_in = |user: &str, password: &str, cookie: &str| -> (Response, String) {
        let form = format!("user={}&password={}", user, password);
        let r = send(
            Request::new(Method::Post, "/login")
                .with_header("Host", "localhost")
                .with_header("Content-Type", "application/x-www-form-urlencoded")
                .with_body(form.as_bytes()),
            cookie,
        );
        let jar = match r.set_cookie() {
            Some(set) => set.split(';').next().unwrap_or("").to_string(),
            None => String::new(),
        };
        (r, jar)
    };
    let password = String::from_utf8_lossy(TEST_PASSWORD).replace(' ', "+");
    let (signed, alice) = sign_in("alice", &password, "");
    check(signed.status == 303 && header(&signed, H::Location) == "/", &format!("alice signs in: 303 to / (got {})", signed.status));
    let set = signed.set_cookie().unwrap_or_default();
    check(set.starts_with("__Host-cascabel=") && set.ends_with("; Path=/; Max-Age=3600; HttpOnly; Secure; SameSite=Lax"), &format!("session cookie flags ({})", set));
    check(alice.len() == "__Host-cascabel=".len() + cascabel_authz::SESSION_COOKIE_LEN as usize, "session cookie: 148 hex characters");
    check(header(&signed, H::CacheControl) == "no-store", "sign-in response: no-store");
    let get = |path: &str| get_as(path, &alice);
    let sig = proc_sig(&p);
    let hash = String::from_utf8_lossy(sig.hash()).to_string();

    // Every route.
    let page = get("/");
    let html = String::from_utf8_lossy(&page.body).to_string();
    check(page.status == 200, "page: 200");
    check(html.contains("alice (admin, account 1)"), "page: who is signed in");
    check(html.contains("<form class=\"cascabel-form\">"), "page: the derived form island");
    check(html.contains("aria-label=\"title\"") && html.contains("maxlength=\"80\""), "page: title input, aria-label, maxlength 80");
    check(html.contains("type=\"radio\" value=\"doing\""), &format!("page: lane radios"));
    check(html.contains("inputmode=\"numeric\""), "page: numbers are text with inputmode numeric");
    check(!html.contains("type=\"number\""), "page: no type=number");
    check(!html.contains("aria-label=\"account\"") && !html.contains("aria-label=\"owner\""), "page: account and owner are not form fields");
    check(html.contains("<div id=\"cards\" class=\"board\"><section class=\"lane\"><h2>todo</h2><ul></ul></section>"), "page: empty board in the slot");
    check(html.contains("name=\"cascabel-cursor\""), "page: cursor meta");
    for (path, want) in [("/_cascabel/runtime.js", 200), ("/_cascabel/islands/card_form.js", 200), ("/_cascabel/islands/card_list.js", 200), ("/assets/board.css", 200), ("/cards", 200), ("/login", 200), ("/nope", 404)] {
        let s = get(path).status;
        check(s == want, &format!("GET {}: {} (got {})", path, want, s));
    }
    let js = String::from_utf8_lossy(&get("/_cascabel/islands/card_form.js").body).to_string();
    check(js.contains("\"/_cascabel/rpc/card_create\"") && js.contains(&format!("\"{}\"", hash)), "card_form.js: procs has card_create's path and hash");
    check(js.contains("P.isInt(") && js.contains("P.utf8len("), "card_form.js: compiled checks use the new operators");
    let js = String::from_utf8_lossy(&get("/_cascabel/islands/card_list.js").body).to_string();
    check(js.contains("listens:") && js.contains("\"cards\""), "card_list.js: listens on cards");

    // Open event streams, to see the events of the writes below: alice's and carol's.
    let chan_hash = String::from_utf8_lossy(cards_channel().sig().hash()).to_string();
    let open_stream = |cookie: &str| {
        let since = router.hub().cursor().text();
        get_as(&format!("/_cascabel/events?ch=cards.{}&since={}", chan_hash, since), cookie)
    };
    let stream = open_stream(&alice);
    check(stream.status == 200 && header(&stream, H::ContentType) == "text/event-stream", "events: 200 text/event-stream");
    let next = |s: &Response| s.stream.as_ref().and_then(|s| s.subscription.as_ref()).and_then(|sub| sub.try_next());
    let (_, carol) = sign_in("carol", &password, "");
    let carol_stream = open_stream(&carol);
    check(carol_stream.stream.as_ref().map(|s| s.subscription.is_some()).unwrap_or(false), "events: carol's stream subscribed");

    let call_as = |name: &str, h: &str, body: &str, origin: Option<&str>, cookie: &str| {
        let mut r = Request::new(Method::Post, &format!("/_cascabel/rpc/{}", name))
            .with_header("Host", "localhost")
            .with_header("Content-Type", "application/json")
            .with_header("X-Cascabel-Sig", h)
            .with_body(body.as_bytes());
        if let Some(o) = origin {
            r = r.with_header("Origin", o);
        }
        send(r, cookie)
    };
    let call = |name: &str, h: &str, body: &str, origin: Option<&str>| call_as(name, h, body, origin, &alice);
    let good = r#"{"title":"Write docs","body":"","lane":"doing","priority":"2","urgent":true,"start_day":"10","due_day":"12"}"#;

    // A create round trip.
    let ok = call("card_create", &hash, good, None);
    check(ok.status == 200 && body(&ok) == "{\"ok\":{\"id\":1}}", &format!("card_create: 200 {{ok:{{id:1}}}} (got {} {})", ok.status, body(&ok)));
    let frag = send(Request::new(Method::Get, "/cards").with_header("X-Cascabel-Fragment", "1"), &alice);
    check(body(&frag).contains("<h2>doing</h2><ul><li class=\"card\"><strong>Write docs (p2) urgent days 10-12</strong>"), &format!("GET /cards shows the card (got {})", body(&frag)));
    let after = router.hub().cursor().text();
    match next(&stream) {
        Some(Delivery::Frame(bytes)) => {
            let frame = String::from_utf8_lossy(&bytes).to_string();
            check(frame == format!("id: {}\nevent: c-cards\ndata: {{\"id\":1,\"change\":\"created\"}}\n\n", after), &format!("events: the create's frame ({:?})", frame));
        }
        _ => check(false, "events: no frame after card_create"),
    }
    check(next(&carol_stream).is_none(), "events: carol (account 2) hears nothing of account 1's create");

    // Each ProcError.
    let dup = call("card_create", &hash, good, None);
    check(dup.status == 422 && body(&dup).contains("[\"title\",\"not_unique\",\"This value is already taken.\"]"), &format!("duplicate title: 422 under title (got {} {})", dup.status, body(&dup)));
    let invalid = r#"{"title":"","body":"","lane":"todo","priority":"9","urgent":false,"start_day":"10","due_day":"9"}"#;
    let bad = call("card_create", &hash, invalid, None);
    let b = body(&bad);
    check(bad.status == 422 && b.contains("[\"title\",\"too_short\",") && b.contains("[\"priority\",\"too_large\",") && b.contains("[\"\",\"check_failed\","),
        &format!("server re-validation: 422 with every issue (got {} {})", bad.status, b));
    let wire = call("card_create", &hash, r#"{"title":"x"}"#, None);
    check(wire.status == 422 && body(&wire).contains("\"required\""), &format!("shape: missing fields 422 required (got {} {})", wire.status, body(&wire)));
    let forbidden = call("card_create", &hash, good, Some("http://evil.example"));
    check(forbidden.status == 403 && body(&forbidden) == "{\"err\":\"forbidden\"}", "foreign Origin: 403 forbidden");
    let stale = call("card_create", "0000000000000000", good, None);
    check(stale.status == 409 && body(&stale) == "{\"err\":\"stale\"}", "stale hash: 409 stale");
    let move_hash = String::from_utf8_lossy(move_proc().sig().hash()).to_string();
    let delete_hash = String::from_utf8_lossy(delete_proc().sig().hash()).to_string();
    let r = call("card_move", &move_hash, r#"{"id":99,"lane":"done"}"#, None);
    check(r.status == 404 && body(&r) == "{\"err\":\"not_found\"}", &format!("card_move unknown id: 404 (got {} {})", r.status, body(&r)));
    let r = call("card_move", &move_hash, r#"{"id":1,"lane":"later"}"#, None);
    check(r.status == 422 && body(&r).contains("[\"lane\",\"not_in_enum\""), "card_move bad lane: 422 not_in_enum");
    let r = call("card_move", &move_hash, r#"{"id":1,"lane":"doing"}"#, None);
    check(r.status == 409 && body(&r) == "{\"err\":\"conflict\"}", &format!("card_move to its own lane: 409 conflict (got {} {})", r.status, body(&r)));
    let r = call("card_move", &move_hash, r#"{"id":1,"lane":"done"}"#, None);
    check(r.status == 200 && body(&r) == "{\"ok\":{}}", &format!("card_move: 200 (got {} {})", r.status, body(&r)));
    match next(&stream) {
        Some(Delivery::Frame(bytes)) => check(String::from_utf8_lossy(&bytes).contains("{\"id\":1,\"change\":\"moved\"}"), "events: the move's frame"),
        _ => check(false, "events: no frame after card_move"),
    }
    check(next(&stream).is_none(), "events: refused writes published nothing");

    // A second card, then card_update, the actions island's calls and the edit form.
    let second = call("card_create", &hash, r#"{"title":"Plan","body":"b","lane":"todo","priority":"","urgent":false,"start_day":"","due_day":""}"#, None);
    check(second.status == 422 && body(&second).contains("[\"priority\",\"required\""), "an empty non-null number is required (no default through the form)");
    let second = call("card_create", &hash, r#"{"title":"Plan","body":"b","lane":"todo","priority":"3","urgent":false,"start_day":"","due_day":"5"}"#, None);
    check(second.status == 200 && body(&second) == "{\"ok\":{\"id\":2}}", &format!("second card (one day empty: the check passes) (got {})", body(&second)));
    let _ = next(&stream);
    let edit_hash = String::from_utf8_lossy(proc_sig(&ep).hash()).to_string();
    let page = body(&get("/"));
    check(page.contains("value=\"card_actions\"") && page.contains("value=\"card_edit\""), "page: each card embeds card_actions and card_edit");
    check(page.contains("value=\"Plan\""), "page: the edit form shows the card's title");
    let js = body(&get("/_cascabel/islands/card_actions.js"));
    check(js.contains("\"/_cascabel/rpc/card_move\"") && js.contains("\"/_cascabel/rpc/card_delete\"") && js.contains(&format!("\"{}\"", move_hash)), "card_actions.js: procs card_move and card_delete with their hashes");
    let js = body(&get("/_cascabel/islands/card_edit.js"));
    check(js.contains("\"/_cascabel/rpc/card_update\"") && js.contains(&format!("\"{}\"", edit_hash)), "card_edit.js: procs card_update with its hash");
    let upd = r#"{"id":2,"title":"Plan v2","body":"b2","priority":"4","urgent":true,"start_day":"3","due_day":"5"}"#;
    let r = call("card_update", &edit_hash, upd, None);
    check(r.status == 200 && body(&r) == "{\"ok\":{\"id\":2}}", &format!("card_update: 200 (got {} {})", r.status, body(&r)));
    match next(&stream) {
        Some(Delivery::Frame(bytes)) => check(String::from_utf8_lossy(&bytes).contains("{\"id\":2,\"change\":\"updated\"}"), "events: the update's frame"),
        _ => check(false, "events: no frame after card_update"),
    }
    check(body(&get("/cards")).contains("Plan v2 (p4) urgent days 3-5"), "GET /cards shows the update");
    let r = call("card_update", &edit_hash, r#"{"id":2,"title":"Write docs","body":"","priority":"4","urgent":false,"start_day":"","due_day":""}"#, None);
    check(r.status == 422 && body(&r).contains("[\"title\",\"not_unique\""), &format!("card_update to a taken title: 422 not_unique (got {})", body(&r)));
    let r = call("card_update", &edit_hash, r#"{"id":2,"title":"Plan v3","body":"","priority":"4","urgent":false,"start_day":"9","due_day":"5"}"#, None);
    check(r.status == 422 && body(&r).contains("[\"\",\"check_failed\""), &format!("card_update breaking due_after_start: 422 (got {})", body(&r)));
    let r = call("card_update", &edit_hash, r#"{"id":77,"title":"Ghost","body":"","priority":"4","urgent":false,"start_day":"","due_day":""}"#, None);
    check(r.status == 404, &format!("card_update unknown id: 404 (got {})", r.status));
    check(next(&stream).is_none(), "events: refused updates published nothing");

    // ------------------------------------------------------------ access
    // No session: pages go to the sign-in page, procedures and streams are refused.
    let r = get_as("/", "");
    check(r.status == 303 && header(&r, H::Location) == "/login", &format!("no session: GET / is 303 to /login (got {})", r.status));
    check(get_as("/cards", "").status == 303, "no session: GET /cards is 303");
    let r = call_as("card_create", &hash, good, None, "");
    check(r.status == 401 && body(&r) == "{\"err\":\"unauthenticated\"}", &format!("no session: card_create 401 unauthenticated (got {} {})", r.status, body(&r)));
    let r = call_as("card_delete", &delete_hash, r#"{"id":1}"#, None, "");
    check(r.status == 401, "no session: card_delete 401");
    let r = open_stream("");
    check(r.stream.as_ref().map(|s| s.subscription.is_none() && String::from_utf8_lossy(&s.preamble).contains("denied")).unwrap_or(false), "no session: the stream is refused in-band (denied)");
    // Wrong credentials.
    let (r, jar) = sign_in("alice", "wrong", "");
    check(r.status == 303 && header(&r, H::Location) == "/login?failed=1" && jar.is_empty(), "wrong password: back to the form, no cookie");
    let (r, jar) = sign_in("mallory", &password, "");
    check(r.status == 303 && header(&r, H::Location) == "/login?failed=1" && jar.is_empty(), "unknown user: the same answer");
    // Changed, forged, expired cookies.
    let mut tampered = alice.clone().into_bytes();
    let at = tampered.len() - 5;
    tampered[at] = if tampered[at] == b'0' { b'1' } else { b'0' };
    let tampered = String::from_utf8_lossy(&tampered).to_string();
    check(get_as("/", &tampered).status == 303 && call_as("card_create", &hash, good, None, &tampered).status == 401, "a changed cookie byte: refused");
    let other_key = Hmac::new(b"another key, also thirty-two by!");
    let forged = String::from_utf8_lossy(&cascabel_authz::issue_session(&other_key, &[9u8; 16], 1, 1, 1, u64::MAX / 2)).to_string();
    check(get_as("/", &format!("__Host-cascabel={}", forged)).status == 303, "a cookie signed with another key: refused");
    let key = Hmac::new(TEST_KEY);
    let expired = String::from_utf8_lossy(&cascabel_authz::issue_session(&key, &[9u8; 16], 1, 1, 1, 1000)).to_string();
    check(get_as("/", &format!("__Host-cascabel={}", expired)).status == 303, "an expired cookie with a good signature: refused");
    let unknown = String::from_utf8_lossy(&cascabel_authz::issue_session(&key, &[9u8; 16], 1, 1, 1, u64::MAX / 2)).to_string();
    check(get_as("/", &format!("__Host-cascabel={}", unknown)).status == 303, "a well-signed cookie this server never issued (not live): refused");
    // Roles, owners and accounts. bob is a member of account 1; carol of account 2.
    let (_, bob) = sign_in("bob", &password, "");
    check(body(&get_as("/", &bob)).contains("bob (member, account 1)"), "bob signs in");
    let r = call_as("card_delete", &delete_hash, r#"{"id":1}"#, None, &bob);
    check(r.status == 403 && body(&r) == "{\"err\":\"forbidden\"}", &format!("member deletes: 403 forbidden (got {} {})", r.status, body(&r)));
    let r = call_as("card_update", &edit_hash, r#"{"id":1,"title":"Mine now","body":"","priority":"1","urgent":false,"start_day":"","due_day":""}"#, None, &bob);
    check(r.status == 403, &format!("member edits someone else's card: 403 (got {})", r.status));
    let r = call_as("card_create", &hash, r#"{"title":"Bob's","body":"","lane":"todo","priority":"1","urgent":false,"start_day":"","due_day":""}"#, None, &bob);
    check(r.status == 200 && body(&r) == "{\"ok\":{\"id\":3}}", &format!("member creates: 200 (got {})", body(&r)));
    let _ = next(&stream);
    let r = call_as("card_update", &edit_hash, r#"{"id":3,"title":"Bob's v2","body":"","priority":"1","urgent":false,"start_day":"","due_day":""}"#, None, &bob);
    check(r.status == 200, &format!("member edits own card: 200 (got {} {})", r.status, body(&r)));
    let _ = next(&stream);
    let r = call_as("card_move", &move_hash, r#"{"id":1,"lane":"todo"}"#, None, &bob);
    check(r.status == 200, "member moves any card of the account: 200");
    let _ = next(&stream);
    // carol, in account 2: account 1's cards do not exist for her.
    check(!body(&get_as("/cards", &carol)).contains("class=\"card\""), "carol sees no card of account 1");
    let missing = call_as("card_move", &move_hash, r#"{"id":999,"lane":"done"}"#, None, &carol);
    for (name, h, args) in [("card_move", &move_hash, r#"{"id":1,"lane":"done"}"#), ("card_delete", &delete_hash, r#"{"id":1}"#),
        ("card_update", &edit_hash, r#"{"id":1,"title":"Hijack","body":"","priority":"1","urgent":false,"start_day":"","due_day":""}"#)] {
        let r = call_as(name, h, args, None, &carol);
        check(r.status == 404 && body(&r) == body(&missing) && body(&r) == "{\"err\":\"not_found\"}", &format!("carol {} on account 1's card: the bytes of a missing card (got {} {})", name, r.status, body(&r)));
    }
    let r = call_as("card_create", &hash, good, None, &carol);
    check(r.status == 200 && body(&r) == "{\"ok\":{\"id\":4}}", &format!("carol may reuse a title taken in account 1 (got {})", body(&r)));
    match next(&carol_stream) {
        Some(Delivery::Frame(bytes)) => check(String::from_utf8_lossy(&bytes).contains("{\"id\":4,\"change\":\"created\"}"), "events: carol hears her account's create"),
        _ => check(false, "events: carol heard nothing of her own create"),
    }
    check(next(&stream).is_none(), "events: alice hears nothing of account 2's create");
    check(!body(&get_as("/cards", &alice)).contains("Write docs (p2) urgent days 10-12</strong></li><li"), "alice's board holds only account 1's cards");
    check(body(&get_as("/cards", &carol)).matches("class=\"card\"").count() == 1, "carol's board holds her one card");
    // Rotation and sign-out.
    let (_, alice2) = sign_in("alice", &password, &alice);
    check(get_as("/", &alice).status == 303 && get_as("/", &alice2).status == 200, "signing in again revokes the session presented");
    let out = send(Request::new(Method::Post, "/logout").with_header("Host", "localhost"), &alice2);
    check(out.status == 303 && out.set_cookie().map(|c| c.contains("=; Path=/; Max-Age=0;")).unwrap_or(false), "sign-out clears the cookie");
    check(get_as("/", &alice2).status == 303, "after sign-out the old cookie is refused");
    let (_, admin) = sign_in("alice", &password, "");

    // The admin deletes.
    let r = call_as("card_move", &move_hash, r#"{"id":2,"lane":"doing"}"#, None, &admin);
    check(r.status == 200, "card_move card 2: 200");
    let r = call_as("card_delete", &delete_hash, r#"{"id":2}"#, None, &admin);
    check(r.status == 200, "card_delete card 2: 200");
    let r = call_as("card_delete", &delete_hash, r#"{"id":2}"#, None, &admin);
    check(r.status == 404 && body(&r) == "{\"err\":\"not_found\"}", "card_delete again: 404 not_found");
    let r = call_as("card_delete", &delete_hash, r#"{"id":1}"#, None, &admin);
    check(r.status == 200, "card_delete: 200");
    let r = call_as("card_delete", &delete_hash, r#"{"id":3}"#, None, &admin);
    check(r.status == 200, "card_delete: bob's card, by the admin: 200");
    let frag = body(&get_as("/cards", &admin));
    check(!frag.contains("class=\"card\""), "board empty after the deletes");
    let page = body(&get_as("/", &admin));
    check(page.contains(&format!("content=\"{}\"", router.hub().cursor().text())), "page: the cursor moved with the writes");

    // Registration names that the policy does not declare stop the build.
    fn nothing(_: &Cx, _: &App, _: &Allowed) -> Result<Html, Error> {
        Ok(text(""))
    }
    let refused = Router::<App>::secure(access(Hmac::new(TEST_KEY), 60, false)).page_for("/x", Guard::new("card", "archive"), nothing).build();
    check(matches!(refused, Err(ref e) if e.len() == 1 && e[0].contains("card.archive")), "an undeclared rule: build refuses and names it");
    let table = policy().table();
    check(table.contains("| card | edit | own | yes |") && table.contains("| card | delete |  | yes |"), &format!("policy table ({})", table));
    drop(check);
    failures
}

fn decode_hex_bytes(s: &str) -> Option<Vec<u8>> {
    let b = s.as_bytes();
    if b.len() % 2 != 0 {
        return None;
    }
    let nib = |c: u8| match c {
        b'0'..=b'9' => Some(c - b'0'),
        b'a'..=b'f' => Some(c - b'a' + 10),
        b'A'..=b'F' => Some(c - b'A' + 10),
        _ => None,
    };
    let mut out = Vec::with_capacity(b.len() / 2);
    let mut i = 0;
    while i < b.len() {
        out.push((nib(b[i])? << 4) | nib(b[i + 1])?);
        i += 2;
    }
    Some(out)
}

fn decode_err_blob(b: &[u8]) -> Option<(i64, Vec<(String, String, String)>)> {
    if b.len() < 12 {
        return None;
    }
    let code = i64::from_le_bytes([b[0], b[1], b[2], b[3], b[4], b[5], b[6], b[7]]);
    let count = u32::from_le_bytes([b[8], b[9], b[10], b[11]]) as usize;
    let mut pos = 12;
    let mut read_str = || -> Option<String> {
        if pos + 4 > b.len() {
            return None;
        }
        let n = u32::from_le_bytes([b[pos], b[pos + 1], b[pos + 2], b[pos + 3]]) as usize;
        pos += 4;
        if pos + n > b.len() {
            return None;
        }
        let s = String::from_utf8_lossy(&b[pos..pos + n]).to_string();
        pos += n;
        Some(s)
    };
    let mut issues = Vec::new();
    for _ in 0..count {
        issues.push((read_str()?, read_str()?, read_str()?));
    }
    if pos == b.len() { Some((code, issues)) } else { None }
}

fn self_check_wasm() -> Vec<String> {
    use cascabel::{Delivery, HeaderName as H};
    use client_expr::Value as V;
    let mut failures = Vec::new();
    let mut check = |ok: bool, what: &str| {
        if !ok {
            failures.push(what.to_string());
        }
    };
    let (p, ep) = plans_for_router();
    let router = self::router(access(Hmac::new(TEST_KEY), 3600, false), &p, &ep, true);
    let state = RwLock::new(app(&router, users(Secret::new(TEST_PASSWORD.to_vec())), true));
    let send = |r: Request, cookie: &str| {
        // A session's writes carry its CSRF token, as the page's forms and the client runtime send it.
        let r = if cookie.is_empty() { r } else { router.with_csrf(r.with_header("Cookie", cookie)) };
        router.handle(r, &state)
    };
    let get_as = |path: &str, cookie: &str| send(Request::new(Method::Get, path).with_header("Host", "localhost"), cookie);
    let sign_in = |user: &str, password: &str| -> String {
        let form = format!("user={}&password={}", user, password);
        let r = send(
            Request::new(Method::Post, "/login")
                .with_header("Host", "localhost")
                .with_header("Content-Type", "application/x-www-form-urlencoded")
                .with_body(form.as_bytes()),
            "",
        );
        r.set_cookie().and_then(|s| s.split(';').next().map(|c| c.to_string())).unwrap_or_default()
    };
    let password = String::from_utf8_lossy(TEST_PASSWORD).replace(' ', "+");
    let alice = sign_in("alice", &password);
    let bob = sign_in("bob", &password);
    let carol = sign_in("carol", &password);
    let get = |path: &str| get_as(path, &alice);

    // Unauthenticated visitors to Wasm pages redirect 303 to /login just like JS mode.
    let anon_home = get_as("/", "");
    check(anon_home.status == 303 && header(&anon_home, H::Location) == "/login",
        &format!("wasm no session: GET / is 303 to /login (got {})", anon_home.status));
    check(get_as("/cards", "").status == 303, "wasm no session: GET /cards is 303");

    // Home page CSP, shim script, Wasm island placeholders, no JS backend scripts.
    let page = get("/");
    let html = String::from_utf8_lossy(&page.body).to_string();
    check(page.status == 200, "wasm page: 200");
    check(html.contains("alice (admin, account 1)"), "wasm page: who is signed in");
    check(header(&page, H::ContentSecurityPolicy) == WASM_HTML_CSP, "wasm page: CSP allows wasm-unsafe-eval");
    check(html.matches("<script").count() == 1 && html.contains("<script src=\"/_cascabel/shim.js\" defer></script>"),
        "wasm page: only /_cascabel/shim.js script");
    check(!html.contains("cascabel-island") && !html.contains("runtime.js") && !html.contains("/_cascabel/islands/"),
        "wasm page: zero JavaScript backend scripts");
    check(html.contains("name=\"cascabel-cursor\""), "wasm page: cursor meta");
    check(html.contains("class=\"cascabel-wasm\"") && html.contains("name=\"cascabel-wasm\"")
        && html.contains("name=\"cascabel-sri\"") && html.contains("name=\"cascabel-model\""),
        "wasm page: Wasm island markup");
    check(get("/_cascabel/shim.js").body == SHIM_JS.as_bytes(), "wasm: shim.js served");
    check(get("/_cascabel/runtime.js").status == 404, "wasm: runtime.js is 404");
    check(get("/_cascabel/islands/card_form.js").status == 404, "wasm: JS islands are 404");

    // All 4 Wasm modules, SRI, headers, bad hash 404.
    {
        let g = state.read().unwrap();
        let wasm = g.wasm_islands();
        for island in [&g.card_form, &g.card_list, &g.card_actions, &g.card_edit] {
            let file = wasm.file_name(island.name()).unwrap_or_default();
            let sri = wasm.integrity(island.name()).unwrap_or_default();
            let r = get(&format!("/_cascabel/wasm/{}", file));
            check(r.status == 200, &format!("wasm {}: 200", file));
            check(header(&r, H::ContentType) == "application/wasm", &format!("wasm {}: Content-Type", file));
            check(header(&r, H::CacheControl) == "public, max-age=31536000, immutable", &format!("wasm {}: immutable", file));
            check(header(&r, H::ContentSecurityPolicy) == "default-src 'none'; sandbox", &format!("wasm {}: sandbox CSP", file));
            check(r.body.len() > 8 && &r.body[..4] == b"\0asm", &format!("wasm {}: magic", file));
            check(sri == format!("sha256-{}", base64(&sha256(&r.body))), &format!("wasm {}: SRI matches", file));
        }
        let bad = wasm.file_name(g.card_form.name()).unwrap_or_default().replacen(".", ".f", 1);
        check(get(&format!("/_cascabel/wasm/{}", bad)).status == 404, "wasm: wrong hash 404");
    }

    // Link refusal check against an empty router.
    {
        let g = state.read().unwrap();
        let mut unlinked = WasmIslands::new();
        unlinked.add(&g.card_form);
        unlinked.add(&g.card_list);
        let empty: Router<App> = Router::public().build().expect("empty router");
        check(unlinked.link(&empty).is_err(), "WasmIslands::link refuses empty router");
    }

    // Hex event stream + binary RPC round trips, partitioned by account.
    let chan = cards_channel();
    let chan_hash = String::from_utf8_lossy(chan.sig().hash()).to_string();
    let open_hex = |cookie: &str| {
        let since = router.hub().cursor().text();
        get_as(&format!("/_cascabel/events?fmt=hex&ch=cards.{}&since={}", chan_hash, since), cookie)
    };
    let stream = open_hex(&alice);
    check(stream.status == 200 && header(&stream, H::ContentType) == "text/event-stream", "wasm events: 200 text/event-stream");
    let carol_stream = open_hex(&carol);
    check(carol_stream.stream.as_ref().map(|s| s.subscription.is_some()).unwrap_or(false), "wasm events: carol subscribed");
    let anon_stream = open_hex("");
    check(anon_stream.stream.as_ref().map(|s| s.subscription.is_none() && String::from_utf8_lossy(&s.preamble).contains("denied")).unwrap_or(false),
        "wasm events: anonymous denied in-band");

    let call_bin_as = |name: &str, h: &str, body: Vec<u8>, origin: Option<&str>, cookie: &str| {
        let mut r = Request::new(Method::Post, &format!("/_cascabel/rpc/{}", name))
            .with_header("Host", "localhost")
            .with_header("Content-Type", "application/vnd.cascabel.record")
            .with_header("X-Cascabel-Sig", h)
            .with_body(&body);
        if let Some(o) = origin {
            r = r.with_header("Origin", o);
        }
        send(r, cookie)
    };
    let call_bin = |name: &str, h: &str, body: Vec<u8>, origin: Option<&str>| call_bin_as(name, h, body, origin, &alice);
    let make_rec = |shape: &client_expr::wire::Shape, vs: Vec<V>| -> Record {
        match Record::new(shape, vs) {
            Ok(r) => r,
            Err(_) => panic!("bad test record"),
        }
    };
    let create_p = create_proc(&p);
    let create_hash = String::from_utf8_lossy(create_p.sig().hash()).to_string();
    let good_rec = make_rec(create_p.sig().args(), vec![
        V::Str(b"Write docs".to_vec()), V::Str(Vec::new()), V::Str(b"doing".to_vec()),
        V::Str(b"2".to_vec()), V::Bool(true), V::Str(b"10".to_vec()), V::Str(b"12".to_vec()),
    ]);
    let good_blob = record_blob(create_p.sig().args(), &good_rec);

    // Anonymous binary call: 401 binary error.
    let unauth = call_bin_as("card_create", &create_hash, good_blob.clone(), None, "");
    check(unauth.status == 401 && header(&unauth, H::ContentType) == "application/vnd.cascabel.error"
        && matches!(decode_err_blob(&unauth.body), Some((5, _))), "wasm anonymous: 401 binary error 5");

    let ok = call_bin("card_create", &create_hash, good_blob.clone(), None);
    check(ok.status == 200 && header(&ok, H::ContentType) == "application/vnd.cascabel.record", "wasm card_create: 200 record");
    let ok_rec = record_from_blob(create_p.sig().result(), &ok.body);
    check(matches!(&ok_rec, Ok(r) if r.int(0) == 1), "wasm card_create: result id=1");
    let frag = send(Request::new(Method::Get, "/cards").with_header("X-Cascabel-Fragment", "1"), &alice);
    let frag_s = String::from_utf8_lossy(&frag.body).to_string();
    check(frag_s.contains("Write docs (p2) urgent days 10-12") && frag_s.contains("cascabel-wasm") && !frag_s.contains("cascabel-island"),
        "wasm GET /cards: renders card + Wasm per-card islands");

    let next_hex_event = |s: &Response| -> Option<(i64, String)> {
        let Delivery::Frame(bytes) = s.stream.as_ref()?.subscription.as_ref()?.try_next()? else { return None };
        let frame = String::from_utf8_lossy(&bytes);
        let data_line = frame.lines().find(|l| l.starts_with("data: "))?;
        let raw = decode_hex_bytes(&data_line[6..])?;
        let rec = record_from_blob(chan.sig().event(), &raw).ok()?;
        Some((rec.int(0), String::from_utf8_lossy(rec.str(1)).to_string()))
    };
    check(matches!(next_hex_event(&stream), Some((1, ref c)) if c == "created"), "wasm events: hex frame decodes {1, created}");
    check(next_hex_event(&carol_stream).is_none(), "wasm events: carol hears nothing of account 1's create");

    // Binary errors: duplicate 422, foreign Origin 403, stale 409.
    let dup = call_bin("card_create", &create_hash, good_blob.clone(), None);
    let dup_err = decode_err_blob(&dup.body);
    check(dup.status == 422 && header(&dup, H::ContentType) == "application/vnd.cascabel.error"
        && matches!(&dup_err, Some((1, iss)) if iss.iter().any(|(f, c, _)| f == "title" && c == "not_unique")),
        "wasm duplicate: 422 binary error title/not_unique");
    let forb = call_bin("card_create", &create_hash, good_blob.clone(), Some("http://evil.example"));
    check(forb.status == 403 && matches!(decode_err_blob(&forb.body), Some((2, _))), "wasm foreign origin: 403 binary error 2");
    let stale = call_bin("card_create", "0000000000000000", good_blob, None);
    check(stale.status == 409 && header(&stale, H::ContentType) == "application/vnd.cascabel.error"
        && String::from_utf8_lossy(&stale.to_bytes(false)).contains("X-Cascabel-Stale: 1\r\n"),
        "wasm stale: 409 binary error with X-Cascabel-Stale: 1");

    // Role & tenant refusals in binary wire format.
    let del_p = delete_proc();
    let del_h = String::from_utf8_lossy(del_p.sig().hash()).to_string();
    let del_blob = |id: i64| record_blob(del_p.sig().args(), &make_rec(del_p.sig().args(), vec![V::Int(id)]));
    let bob_del = call_bin_as("card_delete", &del_h, del_blob(1), None, &bob);
    check(bob_del.status == 403 && header(&bob_del, H::ContentType) == "application/vnd.cascabel.error"
        && matches!(decode_err_blob(&bob_del.body), Some((2, _))), "wasm member delete: 403 binary error 2");
    let carol_miss = call_bin_as("card_delete", &del_h, del_blob(999), None, &carol);
    let carol_other = call_bin_as("card_delete", &del_h, del_blob(1), None, &carol);
    check(carol_other.status == 404 && header(&carol_other, H::ContentType) == "application/vnd.cascabel.error"
        && matches!(decode_err_blob(&carol_other.body), Some((3, _)))
        && carol_other.body == carol_miss.body, "wasm other account delete: 404 binary error 3, identical to missing");

    // Move, update, delete binary round trips + hex events.
    let mv_p = move_proc();
    let mv_h = String::from_utf8_lossy(mv_p.sig().hash()).to_string();
    let mv_blob = |id: i64, lane: &[u8]| record_blob(mv_p.sig().args(), &make_rec(mv_p.sig().args(), vec![V::Int(id), V::Str(lane.to_vec())]));
    check(call_bin("card_move", &mv_h, mv_blob(99, b"done"), None).status == 404, "wasm card_move missing: 404");
    check(call_bin("card_move", &mv_h, mv_blob(1, b"doing"), None).status == 409, "wasm card_move same lane: 409");
    check(call_bin("card_move", &mv_h, mv_blob(1, b"done"), None).status == 200, "wasm card_move: 200");
    check(matches!(next_hex_event(&stream), Some((1, ref c)) if c == "moved"), "wasm events: hex {1, moved}");

    let up_p = update_proc(&ep);
    let up_h = String::from_utf8_lossy(up_p.sig().hash()).to_string();
    let up_rec = make_rec(up_p.sig().args(), vec![
        V::Int(1), V::Str(b"Write wasm".to_vec()), V::Str(b"b2".to_vec()),
        V::Str(b"5".to_vec()), V::Bool(false), V::Str(Vec::new()), V::Str(Vec::new()),
    ]);
    check(call_bin("card_update", &up_h, record_blob(up_p.sig().args(), &up_rec), None).status == 200, "wasm card_update: 200");
    check(matches!(next_hex_event(&stream), Some((1, ref c)) if c == "updated"), "wasm events: hex {1, updated}");
    check(String::from_utf8_lossy(&get("/cards").body).contains("Write wasm (p5)"), "wasm GET /cards: shows update");

    check(call_bin("card_delete", &del_h, del_blob(1), None).status == 200, "wasm card_delete: 200");
    check(matches!(next_hex_event(&stream), Some((1, ref c)) if c == "deleted"), "wasm events: hex {1, deleted}");
    check(!String::from_utf8_lossy(&get("/cards").body).contains("class=\"card\""), "wasm GET /cards: empty after delete");
    drop(check);
    failures
}

fn review() {
    let (p, ep) = plans_for_router();
    println!("## Policy\n\n{}", policy().table());
    let rows = registrations(access(Hmac::new(TEST_KEY), 60, false), &p, &ep, false);
    println!("## Registrations\n\n{}", registration_table(rows.table()));
    println!("## Configuration\n\n{}", config_decl().0.table());
}

fn main() {
    let args: Vec<String> = std::env::args().collect();
    let wasm_mode = args.iter().any(|a| a == "--wasm")
        || std::env::var("BOARD_WASM").map(|v| v == "1").unwrap_or(false);
    if args.iter().any(|a| a == "--self-check") {
        let failures = if wasm_mode { self_check_wasm() } else { self_check() };
        if failures.is_empty() {
            println!("{}", if wasm_mode { "board wasm self-check: all passed" } else { "board self-check: all passed" });
            std::process::exit(0);
        }
        for f in failures.iter() {
            println!("FAIL {}", f);
        }
        std::process::exit(1);
    }
    if args.iter().any(|a| a == "--review") {
        review();
        std::process::exit(0);
    }
    // Configuration first: a missing or invalid setting stops the board here, listing all.
    let (decl, keys) = config_decl();
    let mut config = decl.load_env("board");
    let key = Hmac::from_secret(config.take_secret(keys.session_key));
    let users = users(config.take_secret(keys.demo_password));
    let (p, ep) = plans_for_router();
    let router = router(access(key, config.int(keys.ttl) as u64, config.flag(keys.insecure)), &p, &ep, wasm_mode);
    let state = app(&router, users, wasm_mode);
    if args.iter().any(|a| a == "--page") {
        let state = RwLock::new(state);
        let page = router.handle(Request::new(Method::Get, "/login"), &state);
        print!("{}", String::from_utf8_lossy(&page.body));
        std::process::exit(0);
    }
    let (host, port) = (config.text(keys.host).to_string(), config.int(keys.port));
    let listener = match std::net::TcpListener::bind(format!("{}:{}", host, port)) {
        Ok(l) => l,
        Err(e) => {
            eprintln!("board: cannot listen on {}:{}: {}", host, port, e);
            std::process::exit(1);
        }
    };
    println!("board{}: http://{}:{}/", if wasm_mode { " (wasm)" } else { "" }, host, port);
    cascabel::serve(listener, router, state).unwrap();
}
