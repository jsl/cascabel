//! Joined and formatted columns, and an aggregate list: clients, projects (each with a client
//! and an hourly rate in cents) and time entries (a day number and minutes). USAGE.md quotes
//! the lines between `usage-columns:begin` and `usage-columns:end`, and check-with-rattle.sh
//! fails if the two differ.
//!
//!   lists_report                serve on HOST:PORT (default 127.0.0.1:3000), demo data in memory
//!   lists_report --self-check   request the pages and the CSV through the router, no socket
//!   lists_report --describe     print the declarations as Markdown

use std::sync::{Arc, Mutex, RwLock};

use cascabel::{root, Cx, Error, Method, Request, Response, Route0, Router};
use cascabel_authz::Hmac;
use db_query::{store, Backend, MigratePolicy, OpenMode};
use db_schema::{Changeset, EntityDef, FieldDef, FieldType, OnDelete, Schema, Value};
use db_sqlite::{MemBackend, MemConn};

const CLIENT: usize = 0;
const PROJECT: usize = 1;
const ENTRY: usize = 2;
const CLIENT_NAME: usize = 0;
const PROJECT_NAME: usize = 0;
const PROJECT_CLIENT: usize = 1;
const PROJECT_RATE: usize = 2;
const PROJECT_STATUS: usize = 3;
const ENTRY_PROJECT: usize = 0;
const ENTRY_DAY: usize = 1;
const ENTRY_MINUTES: usize = 2;

// usage-columns:begin
use cascabel_lists::{aggregate, list, AggDecl, Bucket, DurationUnit, Epoch, ListDecl};
use cascabel_lists_web::agg::{agg_query_from, agg_table, export_agg_csv, fetch_aggregate};

struct Lists {
    clients: ListDecl,
    projects: ListDecl,
    entries: ListDecl,
    weekly: AggDecl,
}

/// The declarations a person reviews (`--describe` prints them as tables).
fn lists(schema: &Schema) -> Result<Lists, Vec<cascabel_lists::DeclIssue>> {
    let clients = list("clients", CLIENT).sort(CLIENT_NAME).finish(schema)?;
    let projects = list("projects", PROJECT)
        .columns(&[PROJECT_NAME, PROJECT_RATE, PROJECT_STATUS]) // the client id is not shown...
        .join("client_name", PROJECT_CLIENT, &clients, CLIENT_NAME) // ...its name is, read through `clients`
        .money(PROJECT_RATE, "USD") // 15000 shows as "150.00 USD"
        .labels(PROJECT_STATUS, &["Active", "Archived"])
        .filter(PROJECT_CLIENT)
        .csv()
        .finish(schema)?;
    let entries = list("entries", ENTRY)
        .join("project_name", ENTRY_PROJECT, &projects, PROJECT_NAME)
        .date(ENTRY_DAY, Epoch::Unix) // days since 1970-01-01, shown 2024-01-31
        .duration(ENTRY_MINUTES, DurationUnit::Minutes) // shown 7:30
        .filter(ENTRY_DAY) // ?spent_day.min=..&spent_day.max=..
        .filter(ENTRY_PROJECT)
        .csv()
        .finish(schema)?;
    // Hours per project per week: same filters as `entries`, plus ?size= and ?page= of groups.
    let weekly = aggregate("weekly_hours")
        .group(ENTRY_PROJECT) // shown as the joined project name
        .group_by(ENTRY_DAY, Bucket::Week)
        .sum(ENTRY_MINUTES)
        .page_size(20, 100)
        .csv()
        .finish(&entries)?;
    Ok(Lists { clients, projects, entries, weekly })
}

fn weekly_page(cx: &Cx, app: &App) -> Result<Response, Error> {
    let q = match agg_query_from(&app.lists.weekly, cx) {
        Ok(q) => q,
        Err(e) => return Ok(cascabel_lists_web::error_response(&e)),
    };
    let mut conn = app.conn.lock().map_err(|_| Error::internal("lock"))?;
    let select = |s: &db_query::Select| store::select(&mut *conn, &app.schema, s);
    // Every row is read with `entries`' own statements; past 100000 rows the page is refused.
    match fetch_aggregate(&app.lists.weekly, &q, None, &app.cursor_key, 100_000, select) {
        Ok(page) => Ok(Response::html(agg_table(&app.lists.weekly, &q, &page, &|| weekly_route().path()))),
        Err(e) => Ok(cascabel_lists_web::error_response(&e)),
    }
}
// usage-columns:end

struct App {
    schema: Schema,
    lists: Lists,
    cursor_key: Hmac,
    conn: Mutex<MemConn>,
}

fn weekly_route() -> Route0 {
    root().lit("weekly")
}
fn weekly_csv_route() -> Route0 {
    root().lit("weekly.csv")
}
fn projects_route() -> Route0 {
    root().lit("projects")
}
fn projects_csv_route() -> Route0 {
    root().lit("projects.csv")
}

fn projects_page(cx: &Cx, app: &App) -> Result<Response, Error> {
    let q = match cascabel_lists_web::query_from(&app.lists.projects, cx) {
        Ok(q) => q,
        Err(e) => return Ok(cascabel_lists_web::error_response(&e)),
    };
    let mut conn = app.conn.lock().map_err(|_| Error::internal("lock"))?;
    let select = |s: &db_query::Select| store::select(&mut *conn, &app.schema, s);
    match cascabel_lists_web::fetch(&app.lists.projects, &q, None, &app.cursor_key, select) {
        Ok(page) => Ok(Response::html(cascabel_lists_web::table(&app.lists.projects, &q, &page, &|| projects_route().path()))),
        Err(e) => Ok(cascabel_lists_web::error_response(&e)),
    }
}

fn projects_csv(cx: &Cx, app: &App) -> Result<Response, Error> {
    let q = match cascabel_lists_web::query_from(&app.lists.projects, cx) {
        Ok(q) => q,
        Err(e) => return Ok(cascabel_lists_web::error_response(&e)),
    };
    let mut conn = app.conn.lock().map_err(|_| Error::internal("lock"))?;
    let select = |s: &db_query::Select| store::select(&mut *conn, &app.schema, s);
    match cascabel_lists_web::export_csv(&app.lists.projects, &q, None, &app.cursor_key, 10_000, select) {
        Ok(bytes) => Ok(cascabel_lists_web::csv_response(bytes)),
        Err(e) => Ok(cascabel_lists_web::error_response(&e)),
    }
}

fn weekly_csv(cx: &Cx, app: &App) -> Result<Response, Error> {
    let q = match agg_query_from(&app.lists.weekly, cx) {
        Ok(q) => q,
        Err(e) => return Ok(cascabel_lists_web::error_response(&e)),
    };
    let mut conn = app.conn.lock().map_err(|_| Error::internal("lock"))?;
    let select = |s: &db_query::Select| store::select(&mut *conn, &app.schema, s);
    match export_agg_csv(&app.lists.weekly, &q, None, &app.cursor_key, 100_000, select) {
        Ok(bytes) => Ok(cascabel_lists_web::csv_response(bytes)),
        Err(e) => Ok(cascabel_lists_web::error_response(&e)),
    }
}

fn router() -> Router<App> {
    Router::public()
        .public_get(weekly_route(), weekly_page)
        .public_get(weekly_csv_route(), weekly_csv)
        .public_get(projects_route(), projects_page)
        .public_get(projects_csv_route(), projects_csv)
        .build()
        .unwrap()
}

fn field(name: &str, ty: FieldType) -> FieldDef {
    FieldDef { name: name.to_string(), ty, nullable: false, default: None }
}

fn schema() -> Schema {
    let text = || FieldType::Text { min_len: 1, max_len: 80 };
    let reference = |e: &str| FieldType::Ref { entity: e.to_string(), on_delete: OnDelete::Restrict };
    let entity = |name: &str, fields: Vec<FieldDef>| EntityDef { name: name.to_string(), fields, uniques: Vec::new(), checks: Vec::new() };
    Schema::new(vec![
        entity("client", vec![field("name", text())]),
        entity(
            "project",
            vec![
                field("name", text()),
                field("client", reference("client")),
                field("hourly_rate_minor", FieldType::Int { min: 0, max: 100_000_000 }),
                field("status", FieldType::Enum { names: vec!["active".into(), "archived".into()] }),
            ],
        ),
        entity(
            "entry",
            vec![
                field("project", reference("project")),
                field("spent_day", FieldType::Int { min: 0, max: 100_000 }),
                field("minutes", FieldType::Int { min: 0, max: 1440 }),
            ],
        ),
    ])
    .ok()
    .unwrap()
}

fn declared(schema: &Schema) -> Lists {
    match lists(schema) {
        Ok(l) => l,
        Err(issues) => {
            for i in issues.iter() {
                eprintln!("declaration refused: {} (field {:?})", i.code.code(), i.field);
            }
            std::process::exit(2);
        }
    }
}

fn put(conn: &mut MemConn, schema: &Schema, entity: usize, values: Vec<Value>) -> i64 {
    let def = Arc::clone(schema.entity(entity).unwrap());
    let mut cs = Changeset::for_insert(&def);
    for (f, v) in values.into_iter().enumerate() {
        cs.put(f, v);
    }
    store::insert(conn, schema, &cs.validate().ok().unwrap()).ok().unwrap()
}

fn app() -> App {
    let schema = schema();
    let lists = declared(&schema);
    let mut conn = MemBackend::new().connect(OpenMode::ReadWrite).ok().unwrap();
    store::migrate(&mut conn, &schema, MigratePolicy::Safe).ok().unwrap();
    let acme = put(&mut conn, &schema, CLIENT, vec![Value::Text("Acme <Ltd>".into())]);
    let globex = put(&mut conn, &schema, CLIENT, vec![Value::Text("=Globex".into())]);
    let site = put(&mut conn, &schema, PROJECT, vec![Value::Text("Site".into()), Value::Int(acme), Value::Int(15000), Value::Text("active".into())]);
    let app_p = put(&mut conn, &schema, PROJECT, vec![Value::Text("App".into()), Value::Int(globex), Value::Int(9950), Value::Text("archived".into())]);
    // 2024-01-01 is day 19723 (a Monday). Two weeks of entries on two projects.
    for i in 0..14i64 {
        put(&mut conn, &schema, ENTRY, vec![Value::Int(if i % 2 == 0 { site } else { app_p }), Value::Int(19723 + i), Value::Int(30 + 15 * i)]);
    }
    App { schema, lists, cursor_key: Hmac::new(b"example key; use a configured Secret"), conn: Mutex::new(conn) }
}

fn get(r: &Router<App>, state: &RwLock<App>, target: &str) -> (u16, String) {
    let resp = r.handle(Request::new(Method::Get, target), state);
    (resp.status, String::from_utf8_lossy(&resp.body).to_string())
}

fn self_check() -> u32 {
    let r = router();
    let state = RwLock::new(app());
    let mut failures = 0;
    let mut checks = 0;
    let mut check = |ok: bool, what: &str| {
        checks += 1;
        if !ok {
            println!("FAIL {}", what);
            failures += 1;
        }
    };
    let (status, html) = get(&r, &state, "/projects");
    check(status == 200 && html.contains("<td>150.00 USD</td>") && html.contains("<td>99.50 USD</td>"), &format!("money column: {}", html));
    check(html.contains("<td>Acme &lt;Ltd&gt;</td>") && html.contains("<th>client_name</th>"), "joined client name, escaped");
    check(html.contains("<td>Archived</td>") && !html.contains(">archived<"), "enum labels");
    let (status, csv) = get(&r, &state, "/projects.csv");
    check(status == 200 && csv.starts_with("id,name,hourly_rate_minor,status,client_name\r\n"), &format!("projects CSV header: {}", csv));
    check(csv.contains("1,Site,150.00 USD,Active,Acme <Ltd>\r\n") && csv.contains(",'=Globex"), &format!("projects CSV cells: {}", csv));
    let (status, html) = get(&r, &state, "/weekly");
    check(status == 200 && html.contains("<th>project_name</th><th>spent_day (week)</th><th>sum of minutes</th><th>count</th>"), &format!("weekly header: {}", html));
    check(html.contains("<td>Site</td><td>2024-01-01</td><td>5:00</td><td>4</td>"), "site, first week: 30+60+90+120 minutes");
    check(html.contains("<tfoot><tr><th>Total</th><th></th><td>29:45</td><td>14</td></tr></tfoot>"), "totals row");
    let (status, html) = get(&r, &state, "/weekly?spent_day.min=19730&size=1&page=2");
    check(status == 200 && html.contains("<td>App</td><td>2024-01-08</td>") && !html.contains("page=1") && html.contains(">First<"), &format!("filtered second page: {}", html));
    let (status, body) = get(&r, &state, "/weekly?sort=minutes");
    check(status == 400 && body.contains("lists.query.unknown_param"), "aggregates refuse sort");
    let (status, csv) = get(&r, &state, "/weekly.csv");
    check(status == 200 && csv.starts_with("project_name,spent_day (week),sum of minutes,count\r\n") && csv.ends_with("Total,\"\",29:45,14\r\n") && csv.contains("App,2024-01-01,3:45,3\r\n"), &format!("weekly CSV: {}", csv));
    if failures == 0 {
        println!("lists report example: {} checks, 0 failed", checks);
    }
    failures
}

fn main() {
    let args: Vec<String> = std::env::args().collect();
    match args.get(1).map(|s| s.as_str()) {
        Some("--self-check") => {
            if self_check() > 0 {
                std::process::exit(1);
            }
        }
        Some("--describe") => {
            let l = declared(&schema());
            for d in [&l.clients, &l.projects, &l.entries] {
                println!("{}", cascabel_lists_web::describe_markdown(d));
            }
            println!("{}", cascabel_lists_web::agg::describe_agg_markdown(&l.weekly));
        }
        _ => {
            if let Err(e) = cascabel::start(router(), app()) {
                eprintln!("server error: {}", e);
                std::process::exit(1);
            }
        }
    }
}
