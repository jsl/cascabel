//! `typed_routes`: the back office's typed routes (`Admin::route`, `Admin::row_route`,
//! `Admin::audit_route`) agree with the router `Admin::register` mounts.
//!
//! - every page the declaration gives an entity has a route, registered as a GET under that
//!   pattern and rule, that the router answers (no session: 303 to the login page, or 401 for the CSV export; alice: 200);
//! - every GET the back office registers is reached by one of those routes (nothing mounted
//!   that an app cannot link to, nothing linkable that is not mounted);
//! - a page an entity was not declared with, an undeclared entity and a `global` entity (no
//!   pages) give `None`; a tenant-scoped entity beside a global one gets its routes.

use std::sync::RwLock;

use cascabel::{HeaderName, Method, Request, Response, Router, SecureBuilder, SessionConfig};
use cascabel_admin_web::{audit_entity, Admin, AdminDecl, EntityPage, RowPage};
use cascabel_authz::{Hmac, Secret};
use db_query::MigratePolicy;
use db_runtime::{default_config, Db};
use db_schema::Schema;

use crate::{App, Store};

/// The GET registrations under `/admin` of `builder`: (pattern, rule).
fn admin_gets(builder: &SecureBuilder<App>) -> Vec<(String, String)> {
    builder.table().iter().filter(|r| r.method == "GET" && r.path.starts_with("/admin")).map(|r| (r.path.clone(), r.rule.clone())).collect()
}

fn text(href: &cascabel::pure::Href) -> String {
    String::from_utf8_lossy(href.as_bytes()).to_string()
}

/// Checks one admin against its router: every typed route the admin gives for `entities`
/// (and the audit page) is a registered GET with its rule, the router answers it, and every
/// registered admin GET is one of them. `expected` lists the (entity, page name) pairs the
/// declaration gives. Returns the patterns seen.
fn agree(admin: &Admin<Store>, gets: &[(String, String)], entities: &[&str], expected: &[(&str, &str)], check: &mut dyn FnMut(bool, &str)) -> Vec<String> {
    let mut seen: Vec<String> = Vec::new();
    let registered = |pattern: &str, rule: (&str, &str)| gets.iter().any(|(p, r)| p == pattern && *r == format!("{}.{}", rule.0, rule.1));
    for e in entities.iter() {
        for page in EntityPage::ALL.iter() {
            let name = format!("{:?}", page);
            let want = expected.contains(&(*e, name.as_str()));
            match admin.route(e, *page) {
                Some(r) => {
                    check(want, &format!("{} {}: a route only for a declared page (got {})", e, name, r.pattern()));
                    check(registered(&r.pattern(), r.rule()), &format!("{} {}: {} is a mounted GET under {}.{}", e, name, r.pattern(), r.rule().0, r.rule().1));
                    seen.push(r.pattern());
                }
                None => check(!want, &format!("{} {}: the declared page has a route", e, name)),
            }
        }
        for page in RowPage::ALL.iter() {
            let name = format!("{:?}", page);
            let want = expected.contains(&(*e, name.as_str()));
            match admin.row_route(e, *page) {
                Some(r) => {
                    check(want, &format!("{} {}: a row route only for a declared page (got {})", e, name, r.pattern()));
                    check(registered(&r.pattern(), r.rule()), &format!("{} {}: {} is a mounted GET under {}.{}", e, name, r.pattern(), r.rule().0, r.rule().1));
                    seen.push(r.pattern());
                }
                None => check(!want, &format!("{} {}: the declared row page has a route", e, name)),
            }
        }
    }
    match admin.audit_route() {
        Some(r) => {
            check(r.pattern() == "/admin/audit" && registered(&r.pattern(), r.rule()), &format!("the audit route {} is a mounted GET", r.pattern()));
            seen.push(r.pattern());
        }
        None => check(false, "the audit page has a route"),
    }
    for (p, _) in gets.iter() {
        check(seen.contains(p), &format!("the mounted GET {} has a typed route", p));
    }
    seen
}

fn router_of(builder: SecureBuilder<App>) -> Router<App> {
    match builder.build() {
        Ok(r) => r,
        Err(e) => panic!("{:?}", e),
    }
}

pub fn typed_routes() -> (usize, Vec<String>) {
    let mut failures = Vec::new();
    let mut n = 0;
    let mut check = |ok: bool, what: &str| {
        n += 1;
        if !ok {
            failures.push(what.to_string());
        }
    };

    // The example's back office: two tenant-scoped entities.
    let mut db = crate::open_db();
    let access = crate::access(Hmac::new(crate::TEST_KEY), 3600, false);
    let admin = crate::admin_or_exit(db.split(), &access);
    let builder = crate::registrations(&admin, access);
    let gets = admin_gets(&builder);
    let expected = [
        ("project", "Index"), ("project", "New"), ("project", "Export"), ("project", "Detail"), ("project", "Edit"), ("project", "ConfirmDelete"),
        ("task", "Index"), ("task", "New"), ("task", "Detail"), ("task", "Edit"), ("task", "ConfirmDelete"),
    ];
    let seen = agree(&admin, &gets, &["project", "task"], &expected, &mut check);
    check(seen.len() == expected.len() + 1, &format!("{} typed routes: every declared page and the audit page (got {})", expected.len() + 1, seen.len()));
    for e in ["invoice", "audit", "bulk", "", "project/new", AUDIT_NAME] {
        let none = EntityPage::ALL.iter().all(|p| admin.route(e, *p).is_none()) && RowPage::ALL.iter().all(|p| admin.row_route(e, *p).is_none());
        check(none, &format!("undeclared entity {:?}: no route", e));
    }
    let hrefs: Vec<String> = [
        admin.route("project", EntityPage::Index).map(|r| text(&r.href())),
        admin.route("project", EntityPage::New).map(|r| text(&r.href())),
        admin.route("project", EntityPage::Export).map(|r| text(&r.href())),
        admin.route("task", EntityPage::Index).map(|r| text(&r.href())),
        admin.row_route("project", RowPage::Detail).map(|r| text(&r.href(1))),
        admin.row_route("project", RowPage::Edit).map(|r| text(&r.href(1))),
        admin.row_route("project", RowPage::ConfirmDelete).map(|r| text(&r.href(1))),
        admin.row_route("task", RowPage::Edit).map(|r| text(&r.href(7))),
        admin.audit_route().map(|r| text(&r.href())),
    ]
    .iter()
    .map(|h| h.clone().unwrap_or_default())
    .collect();
    let want = ["/admin/project", "/admin/project/new", "/admin/project/export", "/admin/task", "/admin/project/1", "/admin/project/1/edit", "/admin/project/1/delete", "/admin/task/7/edit", "/admin/audit"];
    check(hrefs == want, &format!("the routes' links are the back office's paths (got {:?})", hrefs));
    let router = router_of(builder);
    let state = RwLock::new(App { admin, users: crate::users(Secret::new(crate::TEST_PASSWORD.to_vec())) });
    let get = |path: &str, cookie: &str| router.handle(Request::new(Method::Get, path).with_header("Host", "localhost").with_header("Cookie", cookie), &state);
    let loc = |r: &Response| r.header_value(HeaderName::Location).unwrap_or_default();
    for h in hrefs.iter() {
        let r = get(h, "");
        // A page sends the browser to sign in; the CSV export (a plain GET) says 401.
        let answered = (r.status == 303 && loc(&r) == "/login") || r.status == 401;
        check(answered, &format!("no session: the router answers GET {} (303 to /login, or 401; got {})", h, r.status));
    }
    let password = String::from_utf8_lossy(crate::TEST_PASSWORD).replace(' ', "+");
    let login = router.handle(
        Request::new(Method::Post, "/login").with_header("Host", "localhost").with_header("Content-Type", "application/x-www-form-urlencoded").with_body(format!("user=alice&password={}", password).as_bytes()),
        &state,
    );
    let alice = login.set_cookie().map(|c| c.split(';').next().unwrap_or("").to_string()).unwrap_or_default();
    for h in ["/admin/project", "/admin/project/new", "/admin/project/export", "/admin/task", "/admin/audit"] {
        let s = get(h, &alice).status;
        check(s == 200, &format!("alice: GET {} (a typed route's link) is 200 (got {})", h, s));
    }
    let home = get("/", &alice);
    check(String::from_utf8_lossy(&home.body).contains("href=\"/admin/project\""), "the app's home links to the project index through Admin::route");
    drop(state);
    db.shutdown();

    // A tenant-scoped entity beside global reference data: the global entity has no pages.
    let schema = match Schema::new(vec![crate::currency_def(), crate::price_def(), audit_entity()]) {
        Ok(s) => s,
        Err(_) => panic!("schema"),
    };
    let mut db = match Db::open(Store::new(), schema, Vec::new(), default_config()) {
        Ok(db) => db,
        Err(_) => panic!("open"),
    };
    let _ = db.migrate(MigratePolicy::Safe);
    let access = match cascabel::Access::new(crate::price_policy(crate::policy()), SessionConfig::new(Hmac::new(crate::TEST_KEY), 60).login_page(cascabel::view::href("/login"))) {
        Ok(a) => a,
        Err(_) => panic!("access"),
    };
    let admin = match Admin::new(AdminDecl::new().global("currency").entity(crate::price_decl()), db.split(), &access) {
        Ok(a) => a,
        Err(e) => panic!("{:?}", e.iter().map(|x| x.message()).collect::<Vec<_>>()),
    };
    let builder = admin.register(Router::secure(access).public_post_read("/login", crate::login));
    let gets = admin_gets(&builder);
    let expected = [("price", "Index"), ("price", "New"), ("price", "Detail"), ("price", "Edit")];
    let seen = agree(&admin, &gets, &["price", "currency"], &expected, &mut check);
    check(seen.len() == 5, &format!("price: index, new, detail and edit, plus the audit page (got {})", seen.len()));
    let router = router_of(builder);
    let state = RwLock::new(App { admin, users: crate::users(Secret::new(crate::TEST_PASSWORD.to_vec())) });
    let s = router.handle(Request::new(Method::Get, "/admin/currency").with_header("Host", "localhost"), &state).status;
    check(s == 404, &format!("the global entity has no page: GET /admin/currency is 404 (got {})", s));
    drop(state);
    db.shutdown();
    (n, failures)
}

/// The audit log's entity name, which is not a back-office entity.
const AUDIT_NAME: &str = cascabel_admin_web::AUDIT_ENTITY;
