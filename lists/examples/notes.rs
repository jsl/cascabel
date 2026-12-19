//! The smallest list app: db_schema's worked `note` entity, one list declaration, a page route
//! and a CSV route. USAGE.md quotes the lines between `usage:begin` and `usage:end`, and
//! check-with-rattle.sh fails if the two differ.
//!
//!   lists_example                serve on HOST:PORT (default 127.0.0.1:3000), 250 notes in memory
//!   lists_example --self-check   request pages and the CSV through the router, no socket
//!   lists_example --describe     print the declaration as Markdown and JSON

use std::sync::{Mutex, RwLock};

use cascabel::{root, Cx, Error, Html, Method, Request, Response, Route0, Router};
use cascabel_authz::Hmac;
use db_query::{store, Backend, MigratePolicy, OpenMode};
use db_schema::example::{NOTE, NOTE_AUTHOR, NOTE_BODY, NOTE_CREATED_DAY, NOTE_PRIORITY, NOTE_STATUS, NOTE_TITLE};
use db_schema::{Changeset, Schema, Value};
use db_sqlite::{MemBackend, MemConn};

// usage:begin
use cascabel_lists::{list, ListDecl, SortKey};
use cascabel_lists_web::{error_response, fetch, query_from, table};

/// The declaration a person reviews (`--describe` prints it as a table).
fn notes_list(schema: &Schema) -> Result<ListDecl, Vec<cascabel_lists::DeclIssue>> {
    list("notes", NOTE)
        .filter(NOTE_STATUS) // ?status=draft&status=published
        .filter(NOTE_PRIORITY) // ?priority=3  ?priority.min=2&priority.max=4
        .sort(NOTE_CREATED_DAY) // ?sort=created_day  ?sort=-created_day
        .sort(NOTE_TITLE)
        .search(NOTE_TITLE) // ?q=abc: titles starting with "abc"
        .hide(NOTE_BODY)
        .hide(NOTE_AUTHOR)
        .page_size(20, 100) // ?size=1..100; ?after=<sealed cursor> or ?page=n
        .default_sort(SortKey::Field(NOTE_CREATED_DAY), true)
        .csv()
        .finish(schema)
}

fn notes_page(cx: &Cx, app: &App) -> Result<Response, Error> {
    let q = match query_from(&app.notes, cx) {
        Ok(q) => q,
        Err(e) => return Ok(error_response(&e)), // 400 {"code":"lists.query_invalid","issues":[..]}
    };
    let mut conn = app.conn.lock().map_err(|_| Error::internal("lock"))?;
    // A list declared with `.tenant(FIELD)` needs `Some(&allowed.tenant())` instead of `None`.
    let select = |s: &db_query::Select| store::select(&mut *conn, &app.schema, s);
    match fetch(&app.notes, &q, None, &app.cursor_key, select) {
        Ok(page) => Ok(Response::html(table(&app.notes, &q, &page, &|| notes_route().path()))),
        Err(e) => Ok(error_response(&e)),
    }
}
// usage:end

use cascabel_lists_web::{csv_response, export_csv, MAX_EXPORT_ROWS};

struct App {
    schema: Schema,
    notes: ListDecl,
    cursor_key: Hmac, // from a configured Secret in a real app: Hmac::from_secret(secret)
    conn: Mutex<MemConn>,
}

fn notes_route() -> Route0 {
    root().lit("notes")
}

fn notes_csv_route() -> Route0 {
    root().lit("notes.csv")
}

fn notes_csv(cx: &Cx, app: &App) -> Result<Response, Error> {
    let q = match query_from(&app.notes, cx) {
        Ok(q) => q,
        Err(e) => return Ok(error_response(&e)),
    };
    let mut conn = app.conn.lock().map_err(|_| Error::internal("lock"))?;
    match export_csv(&app.notes, &q, None, &app.cursor_key, MAX_EXPORT_ROWS, |s| store::select(&mut *conn, &app.schema, s)) {
        Ok(bytes) => Ok(csv_response(bytes)),
        Err(e) => Ok(error_response(&e)),
    }
}

fn router() -> Router<App> {
    Router::public().public_get(notes_route(), notes_page).public_get(notes_csv_route(), notes_csv).build().unwrap()
}

/// The declaration, or exit 2 naming every issue (the app does not start with a bad list).
fn declared(schema: &Schema) -> ListDecl {
    match notes_list(schema) {
        Ok(decl) => decl,
        Err(issues) => {
            for i in issues.iter() {
                eprintln!("list declaration refused: {} (field {:?})", i.code.code(), i.field);
            }
            std::process::exit(2);
        }
    }
}

fn app() -> App {
    let schema = db_schema::example::schema();
    let notes = declared(&schema);
    let mut conn = match MemBackend::new().connect(OpenMode::ReadWrite) {
        Ok(c) => c,
        Err(_) => panic!("connect"),
    };
    if store::migrate(&mut conn, &schema, MigratePolicy::Safe).is_err() {
        panic!("migrate");
    }
    let def = std::sync::Arc::clone(schema.entity(NOTE).unwrap());
    let statuses = ["draft", "published", "archived"];
    for i in 0..250i64 {
        let mut cs = Changeset::for_insert(&def);
        let title = if i % 50 == 7 { format!("=HYPERLINK(\"x\") {}", i) } else { format!("note {:03} <b>", i) };
        cs.put(NOTE_TITLE, Value::Text(title));
        cs.put(NOTE_STATUS, Value::Text(statuses[(i % 3) as usize].to_string()));
        cs.put(NOTE_PRIORITY, Value::Int(1 + i % 5));
        cs.put(NOTE_CREATED_DAY, Value::Int(1000 + (i * 7) % 40));
        match cs.validate() {
            Ok(row) => {
                if store::insert(&mut conn, &schema, &row).is_err() {
                    panic!("insert");
                }
            }
            Err(_) => panic!("invalid note"),
        }
    }
    App { schema, notes, cursor_key: Hmac::new(b"example key; use a configured Secret"), conn: Mutex::new(conn) }
}

fn get(r: &Router<App>, state: &RwLock<App>, target: &str) -> (u16, String) {
    let resp = r.handle(Request::new(Method::Get, target), state);
    (resp.status, String::from_utf8_lossy(&resp.body).to_string())
}

/// The `href` of the link with `rel="next"`, unescaped.
fn next_link(html: &str) -> Option<String> {
    let at = html.find("rel=\"next\"")?;
    let start = html[..at].rfind("href=\"")? + 6;
    let end = start + html[start..].find('"')?;
    Some(html[start..end].replace("&amp;", "&"))
}

fn self_check() -> u32 {
    let r = router();
    let state = RwLock::new(app());
    let mut failures = 0;
    let mut fail = |what: &str| {
        println!("FAIL {}", what);
        failures += 1;
    };
    let (status, html) = get(&r, &state, "/notes?status=draft&size=7");
    if status != 200 || !html.starts_with("<table class=\"list\">") || html.contains("<b>") || !html.contains("&lt;b&gt;") {
        fail("first page");
    }
    // Follow the next links to the end: 84 drafts in pages of 7.
    let mut target = Some("/notes?status=draft&size=7".to_string());
    let mut rows = 0;
    let mut pages = 0;
    while let Some(t) = target {
        let (status, html) = get(&r, &state, &t);
        if status != 200 {
            fail(&format!("page {} gave {}", t, status));
            break;
        }
        rows += html.matches("<tr><td>").count();
        pages += 1;
        target = next_link(&html);
    }
    if rows != 84 || pages != 12 {
        fail(&format!("drafts: {} rows in {} pages", rows, pages));
    }
    let (status, body) = get(&r, &state, "/notes?colour=red&size=1000");
    if status != 400 || !body.contains("lists.query.unknown_param") || !body.contains("lists.query.out_of_range") {
        fail(&format!("bad query gave {} {}", status, body));
    }
    let (status, body) = get(&r, &state, "/notes?after=00ff");
    if status != 400 || !body.contains("lists.bad_cursor") {
        fail(&format!("forged cursor gave {} {}", status, body));
    }
    let (status, csv) = get(&r, &state, "/notes.csv?priority.min=5");
    let lines = csv.split("\r\n").filter(|l| !l.is_empty()).count();
    if status != 200 || !csv.starts_with("id,title,priority,pinned,status,created_day,due_day\r\n") || lines != 51 || csv.contains(",=HYPERLINK") {
        fail(&format!("csv gave {} with {} lines", status, lines));
    }
    if failures == 0 {
        println!("lists example: 5 checks, 0 failed ({} pages followed)", pages);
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
            let schema = db_schema::example::schema();
            let decl = declared(&schema);
            println!("{}", cascabel_lists_web::describe_markdown(&decl));
            println!("{}", String::from_utf8_lossy(&cascabel_lists_web::describe_json(&decl)));
        }
        _ => {
            if let Err(e) = cascabel::start(router(), app()) {
                eprintln!("server error: {}", e);
                std::process::exit(1);
            }
        }
    }
}
