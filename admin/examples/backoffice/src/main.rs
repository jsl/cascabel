//! Example: a back office derived from a schema, a policy and one `AdminDecl`.
//!
//! Two entities (`project`, `task`), two roles (`member`, `admin`), two accounts. Every admin
//! page is guarded by an `admin_*` rule only admins hold; members see only the app's home.
//! The whole admin surface comes from `admin_decl()` below; `backoffice --review` prints it.
//!
//!   backoffice                 serve on HOST:PORT (default 127.0.0.1:4950)
//!   backoffice --self-check    every page and refusal through `router.handle` (no socket)
//!   backoffice --review        the policy, the back office and the configuration, as tables
//!   backoffice --review-json   the back office as JSON
//!
//! Demo users (password: the DEMO_PASSWORD secret): alice (admin, account 1), bob (member,
//! account 1), carol (admin, account 2).

use std::sync::RwLock;

mod typed_routes;

use cascabel::view::{el, group, link, post_form, submit, text};
use cascabel::{
    registration_table, Access, Allowed, AttrName, Attrs, Cx, Error, Guard, HeaderName, Html, Method, PolicyDecl, Request,
    Response, Router, SecureBuilder, SessionConfig, Tag, Who,
};
use cascabel_admin_web::{audit_entity, Admin, AdminDecl, AdminError, EntityDecl, EntityPage, HasAdmin};
use cascabel_authz::{verify_password, Hmac, Secret, SALT_LEN};
use cascabel_config::{ConfigDecl, FlagKey, IntKey, SecretKey, TextKey};
use db_query::{describe, Col, Dir, Filter, MigratePolicy, Select};
use db_runtime::{default_config, Db, DbReader};
use db_schema::{Changeset, EntityDef, FieldDef, FieldType, OnDelete, Row, Schema, UniqueDef, Value};
use db_sqlite::MemBackend as Store;

const MAX_ID: i64 = 9007199254740991;

// ---------------------------------------------------------------- the declarations

fn field(name: &str, ty: FieldType, nullable: bool, default: Option<Value>) -> FieldDef {
    FieldDef { name: name.to_string(), ty, nullable, default }
}

fn text_default(s: &str) -> Option<Value> {
    Some(Value::Text(s.to_string()))
}

fn project_def() -> EntityDef {
    EntityDef {
        name: "project".to_string(),
        fields: vec![
            field("name", FieldType::Text { min_len: 1, max_len: 80 }, false, None),
            field("status", FieldType::Enum { names: vec!["active".to_string(), "paused".to_string(), "done".to_string()] }, false, text_default("active")),
            field("budget", FieldType::Int { min: 0, max: 1000000 }, false, Some(Value::Int(0))),
            field("client_email", FieldType::Text { min_len: 0, max_len: 120 }, false, text_default("")),
            field("api_token", FieldType::Text { min_len: 0, max_len: 64 }, false, text_default("")),
            field("created_day", FieldType::Int { min: 0, max: 100000 }, false, Some(Value::Int(0))),
            field("account", FieldType::Int { min: 1, max: MAX_ID }, false, None),
            field("owner", FieldType::Int { min: 1, max: MAX_ID }, false, None),
        ],
        uniques: vec![UniqueDef { name: "name_in_account".to_string(), fields: vec![6, 0] }],
        checks: Vec::new(),
    }
}

fn task_def() -> EntityDef {
    EntityDef {
        name: "task".to_string(),
        fields: vec![
            field("title", FieldType::Text { min_len: 1, max_len: 120 }, false, None),
            field("hours", FieldType::Int { min: 0, max: 1000 }, false, Some(Value::Int(0))),
            field("done", FieldType::Bool, false, Some(Value::Int(0))),
            field("note", FieldType::Text { min_len: 0, max_len: 500 }, false, text_default("")),
            field("account", FieldType::Int { min: 1, max: MAX_ID }, false, None),
            // A box that starts checked, an enum, a reference (deleting a referenced project
            // is refused), an optional number and an optional (three-valued) Bool.
            field("billable", FieldType::Bool, false, Some(Value::Int(1))),
            field("priority", FieldType::Enum { names: vec!["low".to_string(), "normal".to_string(), "high".to_string()] }, false, text_default("normal")),
            field("project", FieldType::Ref { entity: "project".to_string(), on_delete: OnDelete::Restrict }, true, None),
            field("estimate", FieldType::Int { min: 0, max: 100 }, true, None),
            field("flagged", FieldType::Bool, true, None),
        ],
        uniques: Vec::new(),
        checks: Vec::new(),
    }
}

/// Who may do what. Admin pages need the `admin_*` rules (and the bulk actions' rules), which
/// only admins hold; members may only `view` (the app's own home page).
fn policy() -> PolicyDecl {
    let admin_actions: &[&'static str] = &["view", "admin_view", "admin_create", "admin_edit", "admin_delete"];
    let mut d = PolicyDecl::new()
        .roles(&["member", "admin"])
        .resource("project", &["view", "admin_view", "admin_create", "admin_edit", "admin_delete", "admin_export", "pause"])
        .resource("task", &["view", "admin_view", "admin_create", "admin_edit", "admin_delete", "purge"])
        .resource("audit", &["view"])
        .allow("project", "view", Who::Member)
        .allow("task", "view", Who::Member);
    for r in ["project", "task"] {
        for a in admin_actions.iter().skip(1) {
            d = d.allow(r, a, Who::Role("admin"));
        }
    }
    d.allow("project", "pause", Who::Role("admin"))
        .allow("project", "admin_export", Who::Role("admin"))
        .allow("task", "purge", Who::Role("admin"))
        .allow("audit", "view", Who::Role("admin"))
}

/// The back office: the whole admin surface of this app.
fn admin_decl() -> AdminDecl {
    AdminDecl::new()
        .entity(
            EntityDecl::tenant_scoped("project", "account")
                .owner("owner")
                .list(&["name", "status", "budget"])
                .filter(&["status"])
                .sort(&["name", "budget"])
                .detail(&["created_day"])
                .editable(&["name", "status", "budget", "client_email"])
                .personal(&["client_email"])
                .secret(&["api_token"])
                .derived(&["created_day"])
                .audit_values(&["status", "budget"])
                .creatable()
                .deletable()
                .exportable()
                .bulk_set("pause", "status", "paused"),
        )
        .entity(
            EntityDecl::tenant_scoped("task", "account")
                .list(&["title", "hours", "done"])
                .filter(&["done"])
                .sort(&["hours"])
                .editable(&["title", "hours", "done", "note", "billable", "priority", "project", "estimate", "flagged"])
                .creatable()
                .deletable()
                .bulk_delete("purge"),
        )
}

struct Keys {
    host: TextKey,
    port: IntKey,
    ttl: IntKey,
    insecure: FlagKey,
    session_key: SecretKey,
    cursor_key: SecretKey,
    demo_password: SecretKey,
}

fn config_decl() -> (ConfigDecl, Keys) {
    let mut d = ConfigDecl::new();
    let keys = Keys {
        host: d.text("HOST", Some("127.0.0.1"), 64, "address to listen on"),
        port: d.int("PORT", 1, 65535, Some(4950), "TCP port"),
        ttl: d.int("SESSION_TTL_SECONDS", 1, 86400, Some(3600), "how long a sign-in lasts"),
        insecure: d.flag("DANGEROUSLY_INSECURE_COOKIES", false, "drop Secure and __Host- (plain-http development only)"),
        session_key: d.secret("SESSION_KEY", 32, "HMAC-SHA-256 key that signs session cookies"),
        cursor_key: d.secret("CURSOR_KEY", 32, "HMAC-SHA-256 key that seals the admin lists' page cursors"),
        demo_password: d.secret("DEMO_PASSWORD", 8, "the demo users' password (hex of its bytes)"),
    };
    (d, keys)
}

// ---------------------------------------------------------------- state

struct User {
    name: &'static str,
    principal: u64,
    account: u64,
    role: &'static str,
    stored: Vec<u8>,
}

fn users(password: Secret) -> Vec<User> {
    let people: [(&'static str, u64, u64, &'static str); 3] = [("alice", 1, 1, "admin"), ("bob", 2, 1, "member"), ("carol", 3, 2, "admin")];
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

struct App {
    admin: Admin<Store>,
    users: Vec<User>,
}

impl HasAdmin for App {
    type Store = Store;
    fn admin(&self) -> &Admin<Store> {
        &self.admin
    }
    fn admin_mut(&mut self) -> &mut Admin<Store> {
        &mut self.admin
    }
}

fn access(key: Hmac, ttl: u64, insecure: bool) -> Access {
    let mut sessions = SessionConfig::new(key, ttl).login_page(cascabel::view::href("/login"));
    if insecure {
        sessions = sessions.dangerously_insecure_cookies();
    }
    match Access::new(policy(), sessions) {
        Ok(a) => a,
        Err(issues) => {
            for i in issues.iter() {
                eprintln!("backoffice: {}", i);
            }
            std::process::exit(1);
        }
    }
}

fn schema() -> Schema {
    match Schema::new(vec![project_def(), task_def(), audit_entity()]) {
        Ok(s) => s,
        Err(_) => panic!("schema"),
    }
}

fn open_db() -> Db<Store> {
    let mut db = match Db::open(Store::new(), schema(), Vec::new(), default_config()) {
        Ok(db) => db,
        Err(e) => panic!("open: {}", describe(&e)),
    };
    if let Err(e) = db.migrate(MigratePolicy::Safe) {
        panic!("migrate: {}", describe(&e));
    }
    db
}

fn admin_or_exit(db: Db<Store>, access: &Access) -> Admin<Store> {
    match Admin::new(admin_decl(), db, access) {
        Ok(a) => a,
        Err(errors) => {
            for e in errors.iter() {
                eprintln!("backoffice: {}", e.message());
            }
            std::process::exit(1);
        }
    }
}

// ---------------------------------------------------------------- the app's own pages

fn login_page(_cx: &Cx, _app: &App) -> Result<Html, Error> {
    use cascabel::Field;
    const USER: Field = Field::new("user", "User");
    const PASSWORD: Field = Field::new("password", "Password");
    Ok(cascabel::view::document("Sign in", vec![], vec![el(Tag::Main, Attrs::new(), vec![
        el(Tag::H1, Attrs::new(), vec![text("Sign in")]),
        post_form(&cascabel::view::href("/login"), vec![
            group(Tag::P, Attrs::new(), vec![USER.label(), USER.input(Attrs::new().set(AttrName::Type, b"text"))]),
            group(Tag::P, Attrs::new(), vec![PASSWORD.label(), PASSWORD.input(Attrs::new().set(AttrName::Type, b"password"))]),
            submit("Sign in"),
        ]),
    ])]))
}

fn login(cx: &Cx, app: &App) -> Result<Response, Error> {
    let form = cx.form()?;
    let name = form.get_named("user").unwrap_or("");
    let password = form.get_named("password").unwrap_or("");
    let user = app.users.iter().find(|u| u.name == name);
    let stored = match user {
        Some(u) => u.stored.as_slice(),
        None => app.users[0].stored.as_slice(),
    };
    let matched = verify_password(stored, password.as_bytes());
    match user {
        Some(u) if matched => {
            let cookie = cx.start_session(u.principal, u.account, u.role)?;
            Ok(Response::see_other(&cascabel::view::href("/")).with_session(cookie))
        }
        _ => Ok(Response::see_other(&cascabel::view::href("/login"))),
    }
}

fn home(_cx: &Cx, app: &App, allowed: &Allowed) -> Result<Html, Error> {
    let who = allowed.subject();
    let name = app.users.iter().find(|u| u.principal == who.principal()).map(|u| u.name).unwrap_or("");
    let mut main = vec![
        el(Tag::H1, Attrs::new(), vec![text("Home")]),
        el(Tag::P, Attrs::new().set(AttrName::Class, b"who"), vec![text(&format!("signed in as {}", name))]),
    ];
    // A link into the back office: a typed route the admin mounts, or nothing.
    if let Some(projects) = app.admin.route("project", EntityPage::Index) {
        main.push(el(Tag::P, Attrs::new(), vec![link(&projects.href(), "Projects (back office)")]));
    }
    Ok(cascabel::view::document("Home", vec![], vec![el(Tag::Main, Attrs::new(), main)]))
}

fn registrations(admin: &Admin<Store>, access: Access) -> SecureBuilder<App> {
    let b = Router::secure(access)
        .public_page("/login", login_page)
        .public_post_read("/login", login)
        .page_for("/", Guard::new("project", "view"), home);
    admin.register(b)
}

fn build_router(admin: &Admin<Store>, access: Access) -> Router<App> {
    match registrations(admin, access).build() {
        Ok(r) => r,
        Err(issues) => {
            for i in issues.iter() {
                eprintln!("backoffice: {}", i);
            }
            std::process::exit(1);
        }
    }
}

// ---------------------------------------------------------------- self-check

const TEST_KEY: &[u8] = b"backoffice self-check key 32 by!";
const TEST_PASSWORD: &[u8] = b"self-check password";

fn rows_of(db: &DbReader<Store>, entity: usize) -> Vec<Row> {
    let q = Select { entity, filter: Filter::All, order: vec![(Col::Id, Dir::Asc)], limit: None, offset: 0 };
    db.read(move |tx| tx.select(&q)).unwrap_or_default()
}

/// An entity only the refusal checks use: fields the lists library refuses to filter or sort
/// on, and one named like the index page's selection keys.
fn ticket_def() -> EntityDef {
    EntityDef {
        name: "ticket".to_string(),
        fields: vec![
            field("title", FieldType::Text { min_len: 1, max_len: 80 }, false, None),
            field("ids", FieldType::Int { min: 0, max: 9 }, false, None),
            field("score", FieldType::Real, false, None),
            field("due", FieldType::Int { min: 0, max: 9 }, true, None),
            field("size", FieldType::Int { min: 0, max: 9 }, false, None),
            field("account", FieldType::Int { min: 1, max: MAX_ID }, false, None),
        ],
        uniques: Vec::new(),
        checks: Vec::new(),
    }
}

/// Global reference data (`AdminDecl::global`): no account column.
fn currency_def() -> EntityDef {
    EntityDef {
        name: "currency".to_string(),
        fields: vec![field("code", FieldType::Text { min_len: 3, max_len: 3 }, false, None)],
        uniques: Vec::new(),
        checks: Vec::new(),
    }
}

/// An account's entity with an editable reference to the global `currency`.
fn price_def() -> EntityDef {
    EntityDef {
        name: "price".to_string(),
        fields: vec![
            field("title", FieldType::Text { min_len: 1, max_len: 80 }, false, None),
            field("currency", FieldType::Ref { entity: "currency".to_string(), on_delete: OnDelete::Restrict }, false, None),
            field("account", FieldType::Int { min: 1, max: MAX_ID }, false, None),
        ],
        uniques: Vec::new(),
        checks: Vec::new(),
    }
}

fn price_policy(base: PolicyDecl) -> PolicyDecl {
    let mut d = base.resource("price", &["admin_view", "admin_create", "admin_edit", "admin_delete"]);
    for a in ["admin_view", "admin_create", "admin_edit", "admin_delete"] {
        d = d.allow("price", a, Who::Role("admin"));
    }
    d
}

fn price_decl() -> EntityDecl {
    EntityDecl::tenant_scoped("price", "account").list(&["title"]).editable(&["title", "currency"]).creatable()
}

/// `AdminDecl::global`: a reference to global data is accepted and checked for existence;
/// the declaration is refused for an entity with an account column, a back-office entity, or
/// an unknown one. (count, failures)
fn global_refs() -> (usize, Vec<String>) {
    let mut failures = Vec::new();
    let mut n = 0;
    let mut check = |ok: bool, what: &str| {
        n += 1;
        if !ok {
            failures.push(what.to_string());
        }
    };
    let codes = |decl: AdminDecl| errors_of(decl, price_policy(policy()), true).iter().map(|e| e.code()).collect::<Vec<_>>();
    check(codes(AdminDecl::new().entity(price_decl())).contains(&"admin.unscoped_ref"), "a Ref to currency without .global: admin.unscoped_ref");
    let accepted = codes(AdminDecl::new().global("currency").entity(price_decl()));
    check(accepted.is_empty(), &format!("with .global(\"currency\"): accepted ({:?})", accepted));
    check(codes(AdminDecl::new().global("ticket").entity(price_decl())).contains(&"admin.global_has_tenant"), ".global on an entity with an account column: admin.global_has_tenant");
    check(codes(AdminDecl::new().global("currency").global("price").entity(price_decl())).contains(&"admin.global_scoped"), ".global on a back-office entity: admin.global_scoped");
    check(codes(AdminDecl::new().global("planet").entity(price_decl())).contains(&"admin.unknown_entity"), ".global on an unknown entity: admin.unknown_entity");

    // Writes: an existing currency row is accepted from any account; a missing one is
    // missing_ref.
    let schema = match Schema::new(vec![currency_def(), price_def(), audit_entity()]) {
        Ok(s) => s,
        Err(_) => panic!("schema"),
    };
    let mut db = match Db::open(Store::new(), schema, Vec::new(), default_config()) {
        Ok(db) => db,
        Err(_) => panic!("open"),
    };
    let _ = db.migrate(MigratePolicy::Safe);
    let usd = {
        let def = db.schema().entity(0).cloned();
        db.transaction(move |tx| {
            let def = match &def {
                Some(d) => d,
                None => return Ok(0),
            };
            let mut cs = Changeset::for_insert(def);
            cs.put(0, Value::Text("USD".to_string()));
            let row = cs.validate().map_err(db_query::DbError::Invalid)?;
            tx.insert(&row)
        })
        .unwrap_or(0)
    };
    let access = match Access::new(price_policy(policy()), SessionConfig::new(Hmac::new(TEST_KEY), 60).login_page(cascabel::view::href("/login"))) {
        Ok(a) => a,
        Err(_) => panic!("access"),
    };
    let admin = match Admin::new(AdminDecl::new().global("currency").entity(price_decl()), db.split(), &access) {
        Ok(a) => a,
        Err(e) => panic!("{:?}", e.iter().map(|x| x.message()).collect::<Vec<_>>()),
    };
    let router = match admin.register(Router::secure(access).public_post_read("/login", login)).build() {
        Ok(r) => r,
        Err(e) => panic!("{:?}", e),
    };
    let state = RwLock::new(App { admin, users: users(Secret::new(TEST_PASSWORD.to_vec())) });
    let send = |r: Request, cookie: &str| router.handle(router.with_csrf(r.with_header("Host", "localhost").with_header("Cookie", cookie)), &state);
    let sign_in = |user: &str| {
        let form = format!("user={}&password={}", user, String::from_utf8_lossy(TEST_PASSWORD).replace(' ', "+"));
        let r = router.handle(Request::new(Method::Post, "/login").with_header("Host", "localhost").with_header("Content-Type", "application/x-www-form-urlencoded").with_body(form.as_bytes()), &state);
        r.set_cookie().and_then(|v| v.split(';').next().map(|x| x.to_string())).unwrap_or_default()
    };
    let (alice, carol) = (sign_in("alice"), sign_in("carol"));
    let create = |cookie: &str, body: &str| send(Request::new(Method::Post, "/admin/price/new").with_header("Content-Type", "application/x-www-form-urlencoded").with_body(body.as_bytes()), cookie);
    let r = create(&alice, &format!("title=Basic&currency={}", usd));
    check(usd > 0 && r.status == 303, &format!("account 1 refers to the global USD row: 303 (got {})", r.status));
    let r = create(&carol, &format!("title=Pro&currency={}", usd));
    check(r.status == 303, &format!("account 2 refers to the same global row: 303 (got {})", r.status));
    let r = create(&alice, "title=Ghost&currency=999");
    check(r.status == 422 && String::from_utf8_lossy(&r.body).contains("missing_ref"), &format!("a missing currency: 422 missing_ref (got {})", r.status));
    db.shutdown();
    (n, failures)
}

fn errors_of(decl: AdminDecl, policy: PolicyDecl, with_audit: bool) -> Vec<AdminError> {
    let policy = policy.resource("ticket", &["admin_view"]).allow("ticket", "admin_view", Who::Role("admin"));
    let mut entities = vec![project_def(), task_def(), ticket_def(), currency_def(), price_def()];
    if with_audit {
        entities.push(audit_entity());
    }
    let schema = match Schema::new(entities) {
        Ok(s) => s,
        Err(_) => panic!("schema"),
    };
    let mut db = match Db::open(Store::new(), schema, Vec::new(), default_config()) {
        Ok(db) => db,
        Err(_) => panic!("open"),
    };
    let access = match Access::new(policy, SessionConfig::new(Hmac::new(TEST_KEY), 60)) {
        Ok(a) => a,
        Err(_) => panic!("access"),
    };
    let out = match Admin::new(decl, db.split(), &access) {
        Ok(_) => Vec::new(),
        Err(e) => e,
    };
    db.shutdown();
    out
}

/// The `rel="next"` link of a page, unescaped.
fn next_link(page: &str) -> Option<String> {
    let at = page.find("rel=\"next\"")?;
    let start = page[..at].rfind("href=\"")? + 6;
    let end = start + page[start..].find('"')?;
    Some(page[start..end].replace("&amp;", "&"))
}

// ---------------------------------------------------------------- forms, as a browser submits them

/// One control of a rendered form, as HTML's form submission rules read it.
#[derive(Clone, Debug)]
enum Control {
    /// `<input>`: type, name, value (`None` without the attribute), checked.
    Input { ty: String, name: String, value: Option<String>, checked: bool },
    /// `<select>`: name and options (value, selected).
    Select { name: String, options: Vec<(String, bool)> },
    /// `<button>`: name and value; sent only as the submitter.
    Button { name: String, value: String },
}

/// One `<form>`: method, action and controls in document order.
#[derive(Clone, Debug, Default)]
struct Form {
    method: String,
    action: String,
    controls: Vec<Control>,
}

fn unescape(s: &str) -> String {
    s.replace("&quot;", "\"").replace("&#39;", "'").replace("&lt;", "<").replace("&gt;", ">").replace("&amp;", "&")
}

/// A start or end tag's name (lower case) and attributes (value `None` for a bare flag).
/// Written for the library's own typed output: double-quoted, `core`-escaped values.
fn parse_tag(tag: &str) -> (String, Vec<(String, Option<String>)>) {
    let b = tag.as_bytes();
    let mut i = 0;
    while i < b.len() && b[i] != b' ' {
        i += 1;
    }
    let name = tag[..i].to_ascii_lowercase();
    let mut attrs = Vec::new();
    loop {
        while i < b.len() && b[i] == b' ' {
            i += 1;
        }
        if i >= b.len() || b[i] == b'/' {
            break;
        }
        let start = i;
        while i < b.len() && b[i] != b'=' && b[i] != b' ' {
            i += 1;
        }
        let key = tag[start..i].to_ascii_lowercase();
        if i + 1 < b.len() && b[i] == b'=' && b[i + 1] == b'"' {
            let vstart = i + 2;
            let mut j = vstart;
            while j < b.len() && b[j] != b'"' {
                j += 1;
            }
            attrs.push((key, Some(unescape(&tag[vstart..j.min(b.len())]))));
            i = j + 1;
        } else {
            attrs.push((key, None));
        }
    }
    (name, attrs)
}

fn attr(attrs: &[(String, Option<String>)], key: &str) -> Option<String> {
    attrs.iter().find(|(k, _)| k == key).map(|(_, v)| v.clone().unwrap_or_default())
}

fn has_attr(attrs: &[(String, Option<String>)], key: &str) -> bool {
    attrs.iter().any(|(k, _)| k == key)
}

/// Every form of a page, with its controls (disabled ones left out, as a browser does).
fn scan_forms(page: &str) -> Vec<Form> {
    let mut forms = Vec::new();
    let mut current: Option<Form> = None;
    let mut select: Option<(String, Vec<(String, bool)>)> = None;
    let mut at = 0;
    while let Some(off) = page[at..].find('<') {
        let start = at + off;
        let end = match page[start..].find('>') {
            Some(e) => start + e,
            None => break,
        };
        let (name, attrs) = parse_tag(&page[start + 1..end]);
        at = end + 1;
        let disabled = has_attr(&attrs, "disabled");
        match name.as_str() {
            "form" => {
                current = Some(Form {
                    method: attr(&attrs, "method").unwrap_or_else(|| "get".to_string()).to_ascii_lowercase(),
                    action: attr(&attrs, "action").unwrap_or_default(),
                    controls: Vec::new(),
                })
            }
            "/form" => {
                if let Some(f) = current.take() {
                    forms.push(f);
                }
            }
            "input" if !disabled => {
                if let Some(f) = current.as_mut() {
                    f.controls.push(Control::Input {
                        ty: attr(&attrs, "type").unwrap_or_else(|| "text".to_string()).to_ascii_lowercase(),
                        name: attr(&attrs, "name").unwrap_or_default(),
                        value: attrs.iter().find(|(k, _)| k == "value").map(|(_, v)| v.clone().unwrap_or_default()),
                        checked: has_attr(&attrs, "checked"),
                    });
                }
            }
            "select" if !disabled => select = Some((attr(&attrs, "name").unwrap_or_default(), Vec::new())),
            "option" => {
                if let Some((_, options)) = select.as_mut() {
                    let text_end = page[at..].find('<').map(|e| at + e).unwrap_or(page.len());
                    let value = match attrs.iter().find(|(k, _)| k == "value") {
                        Some((_, v)) => v.clone().unwrap_or_default(),
                        None => unescape(&page[at..text_end]),
                    };
                    options.push((value, has_attr(&attrs, "selected")));
                }
            }
            "/select" => {
                if let (Some((name, options)), Some(f)) = (select.take(), current.as_mut()) {
                    f.controls.push(Control::Select { name, options });
                }
            }
            "button" if !disabled => {
                if let Some(f) = current.as_mut() {
                    f.controls.push(Control::Button { name: attr(&attrs, "name").unwrap_or_default(), value: attr(&attrs, "value").unwrap_or_default() });
                }
            }
            _ => {}
        }
    }
    forms
}

/// `application/x-www-form-urlencoded`, as a browser writes it.
fn urlencode(s: &str) -> String {
    let mut out = String::new();
    for &c in s.as_bytes() {
        if c.is_ascii_alphanumeric() || c == b'*' || c == b'-' || c == b'.' || c == b'_' {
            out.push(c as char);
        } else if c == b' ' {
            out.push('+');
        } else {
            out.push_str(&format!("%{:02X}", c));
        }
    }
    out
}

impl Form {
    /// Types `value` into the text input `name` (false if there is none).
    fn set(&mut self, name: &str, value: &str) -> bool {
        for c in self.controls.iter_mut() {
            if let Control::Input { ty, name: n, value: v, .. } = c {
                if n == name && ty != "checkbox" && ty != "radio" && ty != "hidden" {
                    *v = Some(value.to_string());
                    return true;
                }
            }
        }
        false
    }
    /// Ticks or unticks the checkbox `name` whose value is `value` (any value if empty).
    fn tick(&mut self, name: &str, value: &str, on: bool) -> bool {
        for c in self.controls.iter_mut() {
            if let Control::Input { ty, name: n, value: v, checked } = c {
                if n == name && ty == "checkbox" && (value.is_empty() || v.as_deref() == Some(value)) {
                    *checked = on;
                    return true;
                }
            }
        }
        false
    }
    /// Picks the option `value` of the select `name`.
    fn choose(&mut self, name: &str, value: &str) -> bool {
        for c in self.controls.iter_mut() {
            if let Control::Select { name: n, options } = c {
                if n == name && options.iter().any(|(v, _)| v == value) {
                    for o in options.iter_mut() {
                        o.1 = o.0 == value;
                    }
                    return true;
                }
            }
        }
        false
    }
    /// The form data set (HTML §4.10.21.4): in document order, each named input (a checkbox
    /// or radio only when checked, its value or "on"), each select's selected options (none
    /// selected: its first, as a single-select shows it), the submitter button if named.
    fn pairs(&self, submitter: Option<&str>) -> Vec<(String, String)> {
        let mut out = Vec::new();
        for c in self.controls.iter() {
            match c {
                Control::Input { ty, name, value, checked } => {
                    if name.is_empty() || ["submit", "button", "reset", "image", "file"].contains(&ty.as_str()) {
                        continue;
                    }
                    if ty == "checkbox" || ty == "radio" {
                        if *checked {
                            out.push((name.clone(), value.clone().unwrap_or_else(|| "on".to_string())));
                        }
                    } else {
                        out.push((name.clone(), value.clone().unwrap_or_default()));
                    }
                }
                Control::Select { name, options } => {
                    if name.is_empty() {
                        continue;
                    }
                    let chosen: Vec<&(String, bool)> = options.iter().filter(|o| o.1).collect();
                    if chosen.is_empty() {
                        if let Some(first) = options.first() {
                            out.push((name.clone(), first.0.clone()));
                        }
                    }
                    for o in chosen.iter() {
                        out.push((name.clone(), o.0.clone()));
                    }
                }
                Control::Button { name, value } => {
                    if !name.is_empty() && submitter == Some(value.as_str()) {
                        out.push((name.clone(), value.clone()));
                    }
                }
            }
        }
        out
    }
    fn body(&self, submitter: Option<&str>) -> String {
        self.pairs(submitter).iter().map(|(k, v)| format!("{}={}", urlencode(k), urlencode(v))).collect::<Vec<_>>().join("&")
    }
    /// Whether no control name but `ids` (the list's row selection) appears twice: a form
    /// whose controls share a name sends that key twice, which the changeset refuses.
    fn one_control_per_name(&self) -> bool {
        let mut names: Vec<&str> = Vec::new();
        for c in self.controls.iter() {
            let n = match c {
                Control::Input { name, .. } | Control::Select { name, .. } => name.as_str(),
                Control::Button { .. } => continue,
            };
            if n.is_empty() || n == "ids" {
                continue;
            }
            if names.contains(&n) {
                return false;
            }
            names.push(n);
        }
        true
    }
}

fn self_check() -> (usize, Vec<String>) {
    let mut failures: Vec<String> = Vec::new();
    let mut count = 0usize;
    let mut check = |ok: bool, what: &str| {
        count += 1;
        if !ok {
            failures.push(what.to_string());
        }
    };
    let mut db = open_db();
    let access = access(Hmac::new(TEST_KEY), 3600, false);
    let admin = admin_or_exit(db.split(), &access);
    let router = build_router(&admin, access);
    let state = RwLock::new(App { admin, users: users(Secret::new(TEST_PASSWORD.to_vec())) });
    let body = |r: &Response| String::from_utf8_lossy(&r.body).to_string();
    let send = |r: Request, cookie: &str| {
        let r = r.with_header("Host", "localhost");
        // A session's writes carry its CSRF token (the router's `with_csrf`, as a page's form
        // and the client runtime send it); a test that wants it missing builds its own request.
        let r = if cookie.is_empty() { r } else { router.with_csrf(r.with_header("Cookie", cookie)) };
        router.handle(r, &state)
    };
    let get = |path: &str, cookie: &str| send(Request::new(Method::Get, path), cookie);
    let post = |path: &str, form: &str, cookie: &str| {
        send(Request::new(Method::Post, path).with_header("Content-Type", "application/x-www-form-urlencoded").with_body(form.as_bytes()), cookie)
    };
    let password = String::from_utf8_lossy(TEST_PASSWORD).replace(' ', "+");
    let sign_in = |user: &str| -> String {
        let r = post("/login", &format!("user={}&password={}", user, password), "");
        r.set_cookie().map(|c| c.split(';').next().unwrap_or("").to_string()).unwrap_or_default()
    };
    let (alice, bob, carol) = (sign_in("alice"), sign_in("bob"), sign_in("carol"));
    check(!alice.is_empty() && !bob.is_empty() && !carol.is_empty(), "three users sign in");
    let loc = |r: &Response| r.header_value(HeaderName::Location).unwrap_or_default();
    let reader = db.reader();
    let audit_rows = || rows_of(&reader, 2);

    // No session; a member.
    let r = get("/admin/project", "");
    check(r.status == 303 && loc(&r) == "/login", &format!("no session: GET /admin/project is 303 to /login (got {})", r.status));
    check(get("/", &bob).status == 200, "bob (member) sees the app's home");
    for path in ["/admin/project", "/admin/task", "/admin/project/new", "/admin/audit", "/admin/project/1", "/admin/task/1/edit"] {
        let s = get(path, &bob).status;
        check(s == 403, &format!("bob (member) GET {}: 403 (got {})", path, s));
    }
    let r = post("/admin/project/new", "name=Sneaky", &bob);
    check(r.status == 403 && rows_of(&reader, 0).is_empty(), &format!("bob POST /admin/project/new: 403, nothing written (got {})", r.status));

    // Alice: index and the create form.
    let r = get("/admin/project", &alice);
    check(r.status == 200 && body(&r).contains("<table class=\"admin-list\">"), &format!("alice GET /admin/project: 200 with the list (got {})", r.status));
    let form = body(&get("/admin/project/new", &alice));
    for name in ["name", "status", "budget", "client_email"] {
        check(form.contains(&format!("name=\"{}\"", name)), &format!("create form has {}", name));
    }
    for name in ["api_token", "created_day", "account", "owner"] {
        check(!form.contains(&format!("name=\"{}\"", name)), &format!("create form has no {} (secret, derived or tenant)", name));
    }
    // Create.
    let r = post("/admin/project/new", "name=Apollo&status=active&budget=100&client_email=ann%40example.com", &alice);
    check(r.status == 303 && loc(&r) == "/admin/project/1", &format!("alice creates project 1: 303 (got {} {})", r.status, loc(&r)));
    let rows = rows_of(&reader, 0);
    check(rows.len() == 1 && rows[0].int(6) == 1 && rows[0].int(7) == 1, "project 1 is in account 1, owned by alice");
    let audit = audit_rows();
    check(audit.len() == 1 && audit[0].text(5) == "create" && audit[0].int(1) == 1 && audit[0].int(4) == 1, "audit: alice created project 1");
    check(audit.len() == 1 && audit[0].text(6).contains("client_email") && audit[0].text(8) == "{\"status\":\"active\",\"budget\":\"100\"}",
        &format!("audit create: changed names include client_email, values only status and budget ({:?})", audit.get(0).map(|a| a.text(8).to_string())));
    check(!audit.iter().any(|a| a.text(7).contains("ann@") || a.text(8).contains("ann@")), "audit: the personal email value is not logged");
    // Invalid and forbidden fields.
    let r = post("/admin/project/new", "name=&status=active&budget=5&client_email=", &alice);
    check(r.status == 422 && body(&r).contains("too_short"), &format!("empty name: 422 too_short (got {})", r.status));
    let r = post("/admin/project/new", "name=Leak&status=active&budget=5&client_email=&api_token=abc", &alice);
    check(r.status == 422 && body(&r).contains("not_allowed"), &format!("a secret field in the form: 422 not_allowed (got {})", r.status));
    let r = post("/admin/project/new", "name=Mine&status=active&budget=5&client_email=&account=2", &alice);
    check(r.status == 422 && rows_of(&reader, 0).len() == 1, &format!("the account column in the form: 422, nothing written (got {})", r.status));
    check(audit_rows().len() == 1, "refused writes leave no audit row");
    // A secret value set outside the admin never appears in it.
    let token = "tok-sEcReT-42";
    let seeded = {
        let def = db.schema().entity(0).cloned();
        let token = token.to_string();
        db.transaction(move |tx| {
            let def = match &def {
                Some(d) => d,
                None => return Ok(0),
            };
            let mut cs = Changeset::for_insert(def);
            for (i, v) in [(0usize, Value::Text("Zeus".to_string())), (4, Value::Text(token.clone())), (6, Value::Int(1)), (7, Value::Int(1))] {
                cs.put(i, v);
            }
            let row = cs.validate().map_err(db_query::DbError::Invalid)?;
            tx.insert(&row)
        })
        .unwrap_or(0)
    };
    check(seeded == 2, "seeded project 2 with a secret token");
    for path in ["/admin/project", "/admin/project/2", "/admin/project/2/edit", "/admin/audit"] {
        let r = get(path, &alice);
        check(r.status == 200 && !body(&r).contains(token), &format!("GET {}: 200 and the secret is not shown", path));
    }
    // Edit.
    let r = post("/admin/project/1/edit", "name=Apollo&status=active&budget=250&client_email=bob%40example.com", &alice);
    check(r.status == 303 && loc(&r) == "/admin/project/1", &format!("alice edits project 1: 303 (got {})", r.status));
    let audit = audit_rows();
    check(audit.len() == 2 && audit[1].text(5) == "update" && audit[1].text(6) == "budget,client_email", &format!("audit update: changed names budget,client_email ({:?})", audit.get(1).map(|a| a.text(6).to_string())));
    check(audit.len() == 2 && audit[1].text(7) == "{\"status\":\"active\",\"budget\":\"100\"}" && audit[1].text(8) == "{\"status\":\"active\",\"budget\":\"250\"}", "audit update: before and after of the audited fields");
    let r = post("/admin/project/1/edit", "name=Apollo&status=active&budget=250&client_email=bob%40example.com", &alice);
    check(r.status == 303 && audit_rows().len() == 2, "an edit that changes nothing writes no audit row");
    let r = post("/admin/project/1/edit", "name=Apollo&status=stalled&budget=250&client_email=", &alice);
    check(r.status == 422 && body(&r).contains("not_in_enum"), "edit with a value outside the enum: 422 not_in_enum");
    // Cross-site writes.
    let r = send(Request::new(Method::Post, "/admin/project/1/delete").with_header("Origin", "http://evil.example"), &alice);
    check(r.status == 403 && rows_of(&reader, 0).len() == 2, &format!("cross-site POST delete: 403, nothing deleted (got {})", r.status));
    let r = send(Request::new(Method::Post, "/admin/project/1/delete").with_header("Sec-Fetch-Site", "cross-site"), &alice);
    check(r.status == 403, "Sec-Fetch-Site: cross-site POST: 403");
    // Carol, admin of account 2: account 1's rows do not exist for her.
    let missing = get("/admin/project/999", &carol);
    check(missing.status == 404, "carol GET a missing project: 404");
    for path in ["/admin/project/1", "/admin/project/1/edit", "/admin/project/1/delete"] {
        let r = get(path, &carol);
        check(r.status == 404 && body(&r) == body(&missing), &format!("carol GET {}: the bytes of a missing row", path));
    }
    let r = post("/admin/project/1/edit", "name=Hijack&status=done&budget=1&client_email=", &carol);
    check(r.status == 404, "carol POST edit on account 1's project: 404");
    let r = post("/admin/project/1/delete", "", &carol);
    check(r.status == 404 && rows_of(&reader, 0).len() == 2, "carol POST delete on account 1's project: 404, nothing deleted");
    check(!body(&get("/admin/project", &carol)).contains("Apollo"), "carol's list has no account 1 rows");
    let r = post("/admin/project/bulk/pause", "ids=1", &carol);
    check(r.status == 404, "carol bulk pause of account 1's project: 404");
    // Carol creates in her account; alice's bulk naming carol's row is refused as a whole.
    let r = post("/admin/project/new", "name=Apollo&status=active&budget=1&client_email=", &carol);
    check(r.status == 303 && loc(&r) == "/admin/project/3", "carol may reuse a name taken in account 1 (unique per account)");
    let r = post("/admin/project/bulk/pause", "ids=1&ids=3", &alice);
    check(r.status == 404 && rows_of(&reader, 0)[0].text(1) == "active", "bulk with another account's id: 404 and nothing changed");
    // Bulk.
    let r = get("/admin/project?bulk=pause&ids=1&ids=2", &alice);
    check(r.status == 200 && body(&r).contains("action=\"/admin/project/bulk/pause\"") && body(&r).contains("Apply pause to 2 selected rows?"), "the list confirms a bulk action before posting it");
    let r = post("/admin/project/bulk/pause", "ids=1&ids=2", &alice);
    check(r.status == 303, &format!("alice bulk pause: 303 (got {})", r.status));
    let rows = rows_of(&reader, 0);
    check(rows[0].text(1) == "paused" && rows[1].text(1) == "paused" && rows[2].text(1) == "active", "bulk pause set status on 1 and 2 only");
    let audit = audit_rows();
    check(audit.iter().filter(|a| a.text(5) == "bulk:pause").count() == 2, "audit: one bulk:pause row per changed project");
    // Lists: filter, sort, refusals.
    let r = get("/admin/project?status=paused&sort=-budget", &alice);
    check(r.status == 200 && body(&r).contains("Apollo") && body(&r).contains("2 rows"), &format!("filter status=paused and sort -budget: 200 ({})", r.status));
    let r = post("/admin/project/new", "name=Gemini&status=active&budget=5&client_email=", &alice);
    check(r.status == 303 && loc(&r) == "/admin/project/4", "alice creates project 4 (Gemini)");
    // Every list key and value is `cascabel_lists::parse`'s: 400 with the lists codes.
    for (q, code) in [("sort=api_token", "lists.query.malformed"), ("api_token=x", "lists.query.unknown_param"), ("owner=1", "lists.query.unknown_param"),
        ("account=1", "lists.query.unknown_param"), ("nope=1", "lists.query.unknown_param"), ("client_email=x", "lists.query.unknown_param"),
        ("size=1000", "lists.query.out_of_range"), ("page=0", "lists.query.out_of_range"), ("status=nope", "lists.query.not_allowed"),
        ("sort=name&sort=budget", "lists.query.duplicate_param"), ("after=00ff", "lists.bad_cursor"), ("bulk=pause&bulk=pause", "admin.bad_selection"),
        ("bulk=pause&ids=abc", "admin.bad_selection")] {
        let r = get(&format!("/admin/project?{}", q), &alice);
        check(r.status == 400 && body(&r).contains(code), &format!("?{}: 400 {} (got {} {})", q, code, r.status, body(&r)));
    }
    let r = get("/admin/project?status=paused&status=done", &alice);
    check(r.status == 200 && body(&r).contains("2 rows"), &format!("status=paused&status=done (any of): 200 with 2 rows (got {})", r.status));
    let r = get("/admin/project?sort=name", &alice);
    let b = body(&r);
    check(r.status == 200 && b.find(">Apollo<").zip(b.find(">Zeus<")).map(|(a, z)| a < z).unwrap_or(false), "sort=name: Apollo before Zeus");
    check(b.contains("href=\"/admin/project?sort=-name\""), "the sorted column's header links to the other direction");
    // Keyset pages: follow `Next` one row at a time; every row once, then no `Next`.
    let mut seen: Vec<String> = Vec::new();
    let mut at = "/admin/project?size=1".to_string();
    for _ in 0..10 {
        let r = get(&at, &alice);
        let b = body(&r);
        if r.status != 200 {
            break;
        }
        for name in ["Apollo", "Zeus", "Gemini"] {
            if b.contains(&format!(">{}<", name)) {
                seen.push(name.to_string());
            }
        }
        match next_link(&b) {
            Some(next) => at = next,
            None => break,
        }
    }
    check(seen == vec!["Apollo", "Zeus", "Gemini"], &format!("keyset pages of one row: each project once, in id order ({:?})", seen));
    // The CSV export: the list's columns only, the account's rows only, admins only.
    let r = get("/admin/project/export?sort=name", &alice);
    let csv = body(&r);
    check(r.status == 200 && r.header_value(HeaderName::ContentType).unwrap_or_default().starts_with("text/csv"), &format!("alice exports projects: 200 text/csv (got {})", r.status));
    check(csv.starts_with("id,name,status,budget\r\n") && csv.contains(",Apollo,paused,250\r\n") && csv.lines().count() == 4, &format!("export: header and three rows ({:?})", csv));
    check(!csv.contains("tok-sEcReT") && !csv.contains("example.com"), "export: no secret and no unlisted personal value");
    let r = get("/admin/project/export?status=active", &alice);
    check(r.status == 200 && body(&r).lines().count() == 2, "export keeps the list's filters");
    check(get("/admin/project/export", &bob).status == 403, "bob (member) may not export");
    let theirs = body(&get("/admin/project/export", &carol));
    check(!theirs.contains("Zeus") && theirs.contains("Apollo"), "carol's export holds only account 2's rows");
    check(get("/admin/task/export", &alice).status != 200, "task is not exportable: no export route");
    check(get("/admin/project/export?nope=1", &alice).status == 400, "export refuses an unknown key");
    // Tasks: create, bulk purge, delete with confirmation.
    for t in ["Write", "Test", "Ship"] {
        let r = post("/admin/task/new", &format!("title={}&hours=2&done=false&note=", t), &alice);
        check(r.status == 303, &format!("create task {}", t));
    }
    // A key sent twice is still refused, for a box as for any field (no rendered form sends it).
    for twice in ["title=Checked&hours=1&done=false&done=true&note=", "title=Checked&done=true&done=true", "title=A&title=B"] {
        let r = post("/admin/task/new", twice, &alice);
        check(r.status == 422 && body(&r).contains("duplicate"), &format!("a field given twice ({}): 422 duplicate", twice));
    }
    let r = get("/admin/task/1/delete", &alice);
    check(r.status == 200 && body(&r).contains("action=\"/admin/task/1/delete\""), "delete asks for confirmation");
    let r = post("/admin/task/1/delete", "", &alice);
    check(r.status == 303 && rows_of(&reader, 1).len() == 2, "delete task 1: 303");
    let r = post("/admin/task/1/delete", "", &alice);
    check(r.status == 404, "delete it again: 404");
    let r = post("/admin/task/bulk/purge", "ids=2&ids=3", &alice);
    check(r.status == 303 && rows_of(&reader, 1).is_empty(), "bulk purge: both tasks gone");
    let audit = audit_rows();
    check(audit.iter().any(|a| a.text(3) == "task" && a.text(5) == "delete") && audit.iter().filter(|a| a.text(5) == "bulk:purge").count() == 2, "audit: delete and two bulk:purge rows");
    let r = post("/admin/task/bulk/purge", "ids=abc", &alice);
    check(r.status == 400, "bulk with a malformed id: 400");
    // The audit page is per account.
    let mine = body(&get("/admin/audit", &alice));
    let theirs = body(&get("/admin/audit", &carol));
    check(mine.contains("bulk:pause") && !theirs.contains("bulk:pause") && theirs.contains("create"), "the audit page shows only the account's own entries");
    // Every generated form, submitted as a browser would: the page's own HTML, scanned for its
    // successful controls (scan_forms), encoded in document order. Rendering and decoding must
    // agree, so each body built from a page is accepted, and an edit form sent back unchanged
    // changes nothing.
    let form_on = |page: &str, action: &str, method: &str| scan_forms(page).into_iter().find(|f| f.action == action && f.method == method);
    let task_row = |id: i64| rows_of(&reader, 1).into_iter().find(|r| r.id() == id);
    let int_at = |r: &Option<Row>, i: usize| match r.as_ref().and_then(|r| r.get(i)) {
        Some(Value::Int(v)) => Some(*v),
        _ => None,
    };
    let text_at = |r: &Option<Row>, i: usize| match r.as_ref().and_then(|r| r.get(i)) {
        Some(Value::Text(v)) => v.clone(),
        _ => String::new(),
    };
    let same_row = |a: &Option<Row>, b: &Option<Row>| match (a, b) {
        (Some(a), Some(b)) => a.values().len() == b.values().len() && a.values().iter().zip(b.values().iter()).all(|(x, y)| db_schema::value_eq(x, y)),
        _ => false,
    };
    let id_of = |r: &Response| loc(r).rsplit('/').next().and_then(|t| t.parse::<i64>().ok()).unwrap_or(0);
    // The create form as rendered: `billable` starts checked, `done` unchecked.
    let page = body(&get("/admin/task/new", &alice));
    let mut f = form_on(&page, "/admin/task/new", "post").unwrap_or_default();
    check(!f.controls.is_empty() && f.one_control_per_name(), "task create form: scanned, one control per name (no hidden twin)");
    check(f.set("title", "Browser default"), "task create form: type a title");
    let full = f.body(None);
    let token = router.csrf_token_for_cookie(&alice).unwrap_or_default();
    let prefix = format!("_csrf={}&", token);
    check(token.len() == 64 && full.starts_with(&prefix), "task create form: the router put alice's CSRF token in as the first field");
    let sent = full.strip_prefix(&prefix).unwrap_or(&full).to_string();
    check(sent == "title=Browser+default&hours=0&note=&billable=true&priority=normal&project=&estimate=&flagged=", &format!("task create form, as rendered: the browser's body ({})", sent));
    let r = post("/admin/task/new", &sent, &alice);
    let t1 = id_of(&r);
    check(r.status == 303 && t1 > 0, &format!("task create form, a checked box: 303, not 422 duplicate (got {} {})", r.status, body(&r)));
    let row = task_row(t1);
    check(int_at(&row, 2) == Some(0) && int_at(&row, 5) == Some(1) && text_at(&row, 6) == "normal", "created: done false (unchecked), billable true (checked), priority normal");
    check(row.as_ref().map(|r| matches!(r.get(7), Some(Value::Null)) && matches!(r.get(8), Some(Value::Null)) && matches!(r.get(9), Some(Value::Null))).unwrap_or(false), "created: empty project, estimate and flagged are null");
    // Every control changed.
    let mut f = form_on(&page, "/admin/task/new", "post").unwrap_or_default();
    let changed = f.set("title", "Browser all") && f.tick("done", "", true) && f.tick("billable", "", false) && f.choose("priority", "high")
        && f.set("project", "1") && f.set("estimate", "7") && f.choose("flagged", "true");
    let sent = { let full = f.body(None); full.strip_prefix(&prefix).unwrap_or(&full).to_string() };
    check(changed && sent == "title=Browser+all&hours=0&done=true&note=&priority=high&project=1&estimate=7&flagged=true", &format!("task create form, every control changed: the browser's body ({})", sent));
    let r = post("/admin/task/new", &sent, &alice);
    let t2 = id_of(&r);
    check(r.status == 303 && t2 > 0, &format!("task create form, every control changed: 303 (got {} {})", r.status, body(&r)));
    let row = task_row(t2);
    check(int_at(&row, 2) == Some(1) && int_at(&row, 5) == Some(0) && text_at(&row, 6) == "high" && int_at(&row, 7) == Some(1) && int_at(&row, 8) == Some(7) && int_at(&row, 9) == Some(1),
        "created: done true, billable false (unticked: absent), priority high, project 1, estimate 7, flagged true");
    // The edit form, sent back unchanged: accepted, and nothing changes (no audit row).
    let edit_path = format!("/admin/task/{}/edit", t2);
    let audits = audit_rows().len();
    let page = body(&get(&edit_path, &alice));
    let f = form_on(&page, &edit_path, "post").unwrap_or_default();
    let sent = { let full = f.body(None); full.strip_prefix(&prefix).unwrap_or(&full).to_string() };
    check(f.one_control_per_name() && sent == "title=Browser+all&hours=0&done=true&note=&priority=high&project=1&estimate=7&flagged=true", &format!("task edit form: renders the row back ({})", sent));
    let r = post(&edit_path, &sent, &alice);
    check(r.status == 303 && audit_rows().len() == audits && same_row(&task_row(t2), &row),
        &format!("task edit form sent back unchanged: 303, the row and the audit log unchanged (got {})", r.status));
    // Untick a box: the browser leaves the key out, the row reads false.
    let mut f = form_on(&page, &edit_path, "post").unwrap_or_default();
    let r = post(&edit_path, &if f.tick("done", "", false) { f.body(None) } else { String::new() }, &alice);
    let audit = audit_rows();
    check(r.status == 303 && int_at(&task_row(t2), 2) == Some(0) && audit.last().map(|a| a.text(6) == "done").unwrap_or(false), &format!("edit: untick done: 303, done false, audit names done only (got {})", r.status));
    // Tick a box, empty the optional number and pick "(none)" for the optional Bool.
    let page = body(&get(&edit_path, &alice));
    let mut f = form_on(&page, &edit_path, "post").unwrap_or_default();
    let ok = f.tick("billable", "", true) && f.set("project", "") && f.set("estimate", "") && f.choose("flagged", "");
    let r = post(&edit_path, &f.body(None), &alice);
    let row = task_row(t2);
    check(ok && r.status == 303 && int_at(&row, 5) == Some(1) && row.as_ref().map(|r| matches!(r.get(7), Some(Value::Null)) && matches!(r.get(8), Some(Value::Null)) && matches!(r.get(9), Some(Value::Null))).unwrap_or(false),
        &format!("edit: tick billable, empty project and estimate, flagged (none): 303, true and nulls (got {} {})", r.status, body(&r)));
    // A reference to another account's project reads exactly like a missing one.
    let page = body(&get(&edit_path, &alice));
    let mut f = form_on(&page, &edit_path, "post").unwrap_or_default();
    f.set("project", "3");
    let foreign = post(&edit_path, &f.body(None), &alice);
    f.set("project", "999");
    let missing = post(&edit_path, &f.body(None), &alice);
    check(foreign.status == 422 && body(&foreign).contains("missing_ref") && missing.status == 422 && body(&missing).replace("value=\"999\"", "value=\"3\"") == body(&foreign),
        &format!("edit: project 3 (account 2) is refused like project 999 (missing): 422 missing_ref, the same page ({} {})", foreign.status, missing.status));
    // The refused form, as re-rendered, is a form too: fix the field and send it.
    let mut f = form_on(&body(&missing), &edit_path, "post").unwrap_or_default();
    f.set("project", "1");
    let r = post(&edit_path, &f.body(None), &alice);
    check(r.status == 303 && int_at(&task_row(t2), 7) == Some(1), &format!("the 422 page's form, corrected: 303, project 1 (got {})", r.status));
    let r = post("/admin/task/new", "title=Theirs&project=3", &alice);
    check(r.status == 422 && body(&r).contains("missing_ref"), "create with another account's project: 422 missing_ref");
    // The project forms (no box).
    let page = body(&get("/admin/project/new", &alice));
    let mut f = form_on(&page, "/admin/project/new", "post").unwrap_or_default();
    f.set("name", "Browser & co");
    let sent = { let full = f.body(None); full.strip_prefix(&prefix).unwrap_or(&full).to_string() };
    let r = post("/admin/project/new", &sent, &alice);
    let p5 = id_of(&r);
    check(sent == "name=Browser+%26+co&status=active&budget=0&client_email=" && r.status == 303 && p5 > 0, &format!("project create form as rendered: 303 ({} {})", sent, r.status));
    let edit_path = format!("/admin/project/{}/edit", p5);
    let audits = audit_rows().len();
    let f = form_on(&body(&get(&edit_path, &alice)), &edit_path, "post").unwrap_or_default();
    let r = post(&edit_path, &f.body(None), &alice);
    check(f.one_control_per_name() && r.status == 303 && audit_rows().len() == audits, "project edit form sent back unchanged: 303, no audit row");
    // Deleting a referenced project: the confirmation form answers 409 with the reason.
    let audits = audit_rows().len();
    let f = form_on(&body(&get("/admin/project/1/delete", &alice)), "/admin/project/1/delete", "post").unwrap_or_default();
    let r = post("/admin/project/1/delete", &f.body(None), &alice);
    check(r.status == 409 && body(&r).contains("still_referenced") && body(&r).contains("action=\"/admin/project/1/delete\""),
        &format!("delete a project a task refers to: 409 still_referenced on the confirmation page, not 500 (got {} {})", r.status, body(&r)));
    check(rows_of(&reader, 0).iter().any(|r| r.id() == 1) && audit_rows().len() == audits, "the refused delete changed nothing and wrote no audit row");
    // The index page's filter form (GET) and its bulk selection.
    let page = body(&get("/admin/task", &alice));
    let mut f = scan_forms(&page).into_iter().find(|f| f.action == "/admin/task" && f.method == "get" && f.controls.iter().any(|c| matches!(c, Control::Select { .. }))).unwrap_or_default();
    let q = f.body(None);
    let r = get(&format!("/admin/task?{}", q), &alice);
    check(q == "done=" && r.status == 200 && body(&r).contains("2 rows"), &format!("the filter form as rendered (any): 200 with every row ({} {})", q, r.status));
    f.choose("done", "true");
    let r = get(&format!("/admin/task?{}", f.body(None)), &alice);
    check(r.status == 200 && body(&r).contains("0 rows"), "the filter form, done = true: 200, no row");
    let mut f = scan_forms(&page).into_iter().find(|f| f.action == "/admin/task" && f.method == "get" && f.controls.iter().any(|c| matches!(c, Control::Button { name, .. } if name == "bulk"))).unwrap_or_default();
    let r = get(&format!("/admin/task?{}", f.body(Some("purge"))), &alice);
    check(r.status == 200 && body(&r).contains("Select the rows to purge first.") && !body(&r).contains("/admin/task/bulk/purge"), "bulk button with no row ticked: asks to select rows, offers nothing to post");
    let ticked = f.tick("ids", &t1.to_string(), true);
    let r = get(&format!("/admin/task?{}", f.body(Some("purge"))), &alice);
    let confirm = form_on(&body(&r), "/admin/task/bulk/purge", "post").unwrap_or_default();
    check(ticked && r.status == 200 && confirm.body(None) == format!("{}ids={}", prefix, t1), &format!("bulk: tick one row, press purge: the confirmation names it ({})", confirm.body(None)));
    let r = post("/admin/task/bulk/purge", &confirm.body(None), &alice);
    check(r.status == 303 && task_row(t1).is_none() && task_row(t2).is_some(), &format!("bulk confirmation form: 303, the ticked task only is gone (got {})", r.status));
    let f = form_on(&body(&get(&format!("/admin/task/{}/delete", t2), &alice)), &format!("/admin/task/{}/delete", t2), "post").unwrap_or_default();
    let r = post(&format!("/admin/task/{}/delete", t2), &f.body(None), &alice);
    check(r.status == 303 && task_row(t2).is_none(), "task delete confirmation form: 303, gone");
    let r = post("/admin/project/1/delete", "", &alice);
    check(r.status == 303, &format!("project 1, no longer referenced, deletes: 303 (got {})", r.status));

    // describe().
    let admin = &state.read().map(|s| s.admin.describe()).unwrap_or_default();
    check(admin.contains("| project | index | GET | `/admin/project` | project.admin_view | admin |"), "describe: project index row with its rule and who");
    check(admin.contains("| project | bulk | POST | `/admin/project/bulk/pause` | project.pause | admin |"), "describe: the bulk action's route");
    check(admin.contains("| project | export | GET | `/admin/project/export` | project.admin_export | admin |"), "describe: the export's route and rule");
    check(admin.contains("the `cascabel_lists` list `project`: columns name, status, budget; filters status; sort by id or name, budget"), &format!("describe: the index page's list ({})", admin));
    check(admin.contains("| api_token | text 0..=64 | secret |  |  |  |  |  |  |"), "describe: the secret field does nothing");
    check(admin.contains("| client_email | text 0..=120 | personal |  |  |  | yes | yes |  |"), "describe: the personal field is shown and editable, never audited");
    let json = state.read().map(|s| s.admin.describe_json()).unwrap_or_default();
    check(cascabel_json::decode(&json).is_ok() && String::from_utf8_lossy(&json).contains("\"rule\":\"task.purge\""), "describe_json: valid JSON with the rules");
    drop(check);

    // Declarations the plan refuses, each with its code.
    let mut refusals = 0usize;
    let mut refused = |decl: AdminDecl, policy: PolicyDecl, audit: bool, code: &str| {
        let errors = errors_of(decl, policy, audit);
        refusals += 1;
        if !errors.iter().any(|e| e.code() == code) {
            failures.push(format!("expected {} (got {:?})", code, errors.iter().map(|e| e.message()).collect::<Vec<_>>()));
        }
    };
    let p = || EntityDecl::tenant_scoped("project", "account").owner("owner").secret(&["api_token"]).derived(&["created_day"]).personal(&["client_email"]);
    refused(AdminDecl::new().entity(p().editable(&["api_token"])), policy(), true, "admin.not_editable");
    refused(AdminDecl::new().entity(p().editable(&["created_day"])), policy(), true, "admin.not_editable");
    refused(AdminDecl::new().entity(p().editable(&["owner"])), policy(), true, "admin.not_editable");
    refused(AdminDecl::new().entity(p().list(&["api_token"])), policy(), true, "admin.hidden_field");
    refused(AdminDecl::new().entity(p().sort(&["account"])), policy(), true, "admin.hidden_field");
    refused(AdminDecl::new().entity(p().audit_values(&["client_email"])), policy(), true, "admin.audit_value");
    refused(AdminDecl::new().entity(p().bulk_set("leak", "api_token", "x")), policy(), true, "admin.undeclared_rule");
    refused(AdminDecl::new().entity(p().bulk_set("pause", "api_token", "x")), policy(), true, "admin.bad_bulk_field");
    refused(AdminDecl::new().entity(p().bulk_delete("pause").bulk_delete("pause")), policy(), true, "admin.duplicate_op");
    refused(AdminDecl::new().entity(p().list(&["nme"])), policy(), true, "admin.unknown_field");
    refused(AdminDecl::new().entity(EntityDecl::tenant_scoped("project", "name")), policy(), true, "admin.bad_tenant_field");
    refused(AdminDecl::new().entity(EntityDecl::tenant_scoped("invoice", "account")), policy(), true, "admin.unknown_entity");
    refused(AdminDecl::new().entity(p().secret(&["client_email"])), policy(), true, "admin.conflicting_kind");
    refused(AdminDecl::new().entity(p().editable(&["budget"]).creatable()), policy(), true, "admin.create_missing_field");
    refused(AdminDecl::new().entity(p().bulk_set("pause", "status", "stalled")), policy(), true, "admin.bad_bulk_value");
    refused(AdminDecl::new().entity(p()), policy(), false, "admin.no_audit_entity");
    refused(AdminDecl::new().entity(p()), policy(), true, "lists.decl.no_columns");
    refused(AdminDecl::new().entity(EntityDecl::tenant_scoped("task", "account").list(&["title"]).exportable()), policy(), true, "admin.undeclared_rule");
    let t = || EntityDecl::tenant_scoped("ticket", "account").list(&["title"]);
    refused(AdminDecl::new().entity(t().filter(&["ids"])), policy(), true, "admin.reserved_name");
    refused(AdminDecl::new().entity(t().filter(&["score"])), policy(), true, "lists.decl.not_filterable");
    refused(AdminDecl::new().entity(t().sort(&["due"])), policy(), true, "lists.decl.not_sortable");
    refused(AdminDecl::new().entity(t().filter(&["size"])), policy(), true, "lists.decl.reserved_name");
    refused(AdminDecl::new().entity(p()).audit_rule("audit", "read"), policy(), true, "admin.undeclared_audit_rule");
    refused(AdminDecl::new().entity(EntityDecl::tenant_scoped("task", "account").list(&["title"]).editable(&["title", "project"])), policy(), true, "admin.unscoped_ref");
    refused(
        AdminDecl::new().entity(p()),
        PolicyDecl::new().roles(&["admin"]).resource("project", &["view"]).resource("audit", &["view"]),
        true,
        "admin.undeclared_rule",
    );
    let ok = errors_of(admin_decl(), policy(), true);
    count += refusals + 1;
    let (global_count, global_failures) = global_refs();
    count += global_count;
    failures.extend(global_failures);
    let (routes_count, routes_failures) = typed_routes::typed_routes();
    count += routes_count;
    failures.extend(routes_failures);
    if !ok.is_empty() {
        failures.push(format!("the example's own declaration is accepted (got {:?})", ok.iter().map(|e| e.message()).collect::<Vec<_>>()));
    }
    (count, failures)
}

fn review() {
    let mut db = open_db();
    let access = access(Hmac::new(TEST_KEY), 60, false);
    let admin = admin_or_exit(db.split(), &access);
    println!("## Policy\n\n{}", access.policy_table());
    let rows = registrations(&admin, access);
    println!("## Registrations\n\n{}", registration_table(rows.table()));
    println!("{}", admin.describe());
    println!("## Configuration\n\n{}", config_decl().0.table());
    db.shutdown();
}

fn main() {
    let args: Vec<String> = std::env::args().collect();
    if args.iter().any(|a| a == "--self-check") {
        let (count, failures) = self_check();
        for f in failures.iter() {
            println!("FAIL {}", f);
        }
        println!("backoffice self-check: {} checks, {} failed", count, failures.len());
        std::process::exit(if failures.is_empty() { 0 } else { 1 });
    }
    if args.iter().any(|a| a == "--review") {
        review();
        return;
    }
    if args.iter().any(|a| a == "--review-json") {
        let mut db = open_db();
        let access = access(Hmac::new(TEST_KEY), 60, false);
        let admin = admin_or_exit(db.split(), &access);
        println!("{}", String::from_utf8_lossy(&admin.describe_json()));
        db.shutdown();
        return;
    }
    let (decl, keys) = config_decl();
    let mut config = decl.load_env("backoffice");
    let key = Hmac::from_secret(config.take_secret(keys.session_key));
    let people = users(config.take_secret(keys.demo_password));
    let cursors = Hmac::from_secret(config.take_secret(keys.cursor_key));
    let access = access(key, config.int(keys.ttl) as u64, config.flag(keys.insecure));
    let admin = admin_or_exit(open_db(), &access).with_cursor_key(cursors);
    let router = build_router(&admin, access);
    let state = App { admin, users: people };
    let (host, port) = (config.text(keys.host).to_string(), config.int(keys.port));
    let listener = match std::net::TcpListener::bind(format!("{}:{}", host, port)) {
        Ok(l) => l,
        Err(e) => {
            eprintln!("backoffice: cannot listen on {}:{}: {}", host, port, e);
            std::process::exit(1);
        }
    };
    println!("backoffice: http://{}:{}/", host, port);
    cascabel::serve(listener, router, state).unwrap();
}
