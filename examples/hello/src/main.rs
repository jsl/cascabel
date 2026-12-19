//! A tiny notes app: a layout, typed routes (links built from the same
//! values the router registers), a table and a form with typed nesting, a
//! POST that redirects or answers a fragment, a JSON endpoint and a static
//! script file.
//!
//!   hello                 serve on HOST:PORT (default 127.0.0.1:3000)
//!   hello --self-check    run the framework's and this app's checks, no socket

use cascabel::view::{attrs, class, el, fragment, group, link, post_form, script, submit, table, tbody, td, th, thead, tr, text};
use cascabel::{
    encode_form, AttrName, Attrs, Cx, Error, Flag, Form, Html, Json, Method, OptionExt, Request, Response, Router,
    StaticType, Tag,
};

/// App state. Pages get `&Notes`; only POST handlers get `&mut Notes`.
struct Notes {
    items: Vec<Note>,
}

struct Note {
    id: u64,
    title: String,
    body: String,
}

/// The note form's fields, defined once and used by both the view that
/// renders the form and the handler that parses it.
mod note_form {
    use cascabel::Field;
    pub const TITLE: Field = Field::new("title", "Title");
    pub const BODY: Field = Field::new("body", "Note");
    pub const MAX_TITLE: usize = 200;
    pub const MAX_BODY: usize = 4000;
}

/// The routes, each declared once. The router registers these values and
/// the views build links from the same values, so a link can't name a path
/// that has no route, or leave out or mistype a parameter.
mod routes {
    use cascabel::{root, PathText, Route0, Route1};

    pub fn home() -> Route0 {
        root()
    }

    pub fn notes() -> Route0 {
        root().lit("notes")
    }

    pub fn note() -> Route1<u64> {
        root().lit("notes").param("id")
    }

    pub fn hello() -> Route1<PathText> {
        root().lit("hello").param("name")
    }

    pub fn notes_json() -> Route0 {
        root().lit("api").lit("notes")
    }

    pub fn app_js() -> Route0 {
        root().lit("assets").lit("app.js")
    }
}

/// A placeholder client script, served as a static file with a fixed
/// content type. A client runtime would be served the same way.
const APP_JS: &[u8] = b"// Cascabel example: no client behaviour yet.\n";

/// The layout around every page.
fn shell(_cx: &Cx, notes: &Notes, slot: Html) -> Result<Html, Error> {
    let count = format!("{} notes", notes.items.len());
    let world = match cascabel::PathText::new("world") {
        Some(name) => name,
        None => return Err(Error::internal("bad name")),
    };
    Ok(cascabel::view::document(
        "Notes",
        vec![script(&routes::app_js().href())],
        vec![
            el(Tag::Header, attrs(), vec![
                el(Tag::Nav, attrs(), vec![
                    link(&routes::home().href(), "Home"),
                    text(" | "),
                    link(&routes::hello().href(&world), "Hello"),
                ]),
                el(Tag::Small, attrs(), vec![text(&count)]),
            ]),
            el(Tag::Main, attrs(), vec![slot]),
        ],
    ))
}

/// A component: the notes as a table. Rows can only go in the table's
/// sections and cells only in rows; the types refuse anything else.
fn notes_table(notes: &Notes) -> Html {
    if notes.items.is_empty() {
        return el(Tag::P, class("empty"), vec![text("No notes yet.")]);
    }
    let mut rows = Vec::new();
    for note in notes.items.iter() {
        rows.push(tr(attrs(), vec![
            td(attrs(), vec![text(&note.id.to_string())]),
            td(attrs(), vec![link(&routes::note().href(&note.id), &note.title)]),
        ]));
    }
    table(class("notes"), vec![
        thead(vec![tr(attrs(), vec![th(attrs(), vec![text("#")]), th(attrs(), vec![text("Title")])])]),
        tbody(rows),
    ])
}

fn new_note_form() -> Html {
    post_form(&routes::notes().href(), vec![
        group(Tag::P, attrs(), vec![
            note_form::TITLE.label(),
            note_form::TITLE.input(Attrs::new().set(AttrName::Type, b"text").flag(Flag::Required, true)),
        ]),
        group(Tag::P, attrs(), vec![note_form::BODY.label(), note_form::BODY.textarea(Attrs::new(), "")]),
        submit("Add note"),
    ])
}

fn home(_cx: &Cx, notes: &Notes) -> Result<Html, Error> {
    Ok(fragment(vec![
        el(Tag::H1, attrs(), vec![text("Notes")]),
        el(Tag::Div, Attrs::new().set(AttrName::Id, b"notes"), vec![notes_table(notes)]),
        new_note_form(),
    ]))
}

fn show_note(cx: &Cx, notes: &Notes) -> Result<Html, Error> {
    let id = routes::note().arg(cx)?;
    let mut found: Option<&Note> = None;
    for note in notes.items.iter() {
        if note.id == id {
            found = Some(note);
        }
    }
    let note = found.ok_or_not_found()?;
    Ok(fragment(vec![
        el(Tag::H1, attrs(), vec![text(&note.title)]),
        el(Tag::Pre, attrs(), vec![text(&note.body)]),
        link(&routes::home().href(), "Back"),
    ]))
}

fn hello(cx: &Cx, _notes: &Notes) -> Result<Html, Error> {
    let name = routes::hello().arg(cx)?;
    Ok(el(Tag::H1, attrs(), vec![text("Hello, "), text(name.as_str()), text("!")]))
}

/// POST /notes: parse with the same field constants. A normal form post
/// gets a 303 to the new note; a client runtime that sends
/// `X-Cascabel-Fragment: 1` gets the updated table instead.
fn create_note(cx: &Cx, notes: &mut Notes) -> Result<Response, Error> {
    let form: Form = cx.form()?;
    let title = form.require_text(note_form::TITLE, note_form::MAX_TITLE)?;
    let body = match form.get(note_form::BODY) {
        Some(body) => body.to_string(),
        None => String::new(),
    };
    if body.len() > note_form::MAX_BODY {
        return Err(Error::bad_request("note is too long"));
    }
    let id = notes.items.len() as u64 + 1;
    notes.items.push(Note { id, title, body });
    Ok(Response::see_other_or_fragment(cx, &routes::note().href(&id), notes_table(notes)))
}

fn notes_json(_cx: &Cx, notes: &Notes) -> Result<Response, Error> {
    let mut items = Vec::new();
    for note in notes.items.iter() {
        items.push(Json::object()
            .field("id", Json::UInt(note.id))
            .field("title", Json::str(&note.title))
            .field("body", Json::str(&note.body)));
    }
    Ok(Response::json(&Json::object().field("notes", Json::Array(items))))
}

fn app_js(_cx: &Cx, _notes: &Notes) -> Result<Response, Error> {
    Ok(Response::static_bytes(StaticType::JavaScript, APP_JS))
}

fn router() -> Router<Notes> {
    Router::public()
        .layout(routes::home(), shell)
        .public_page(routes::home(), home)
        .public_page(routes::note(), show_note)
        .public_page(routes::hello(), hello)
        .public_post(routes::notes(), create_note)
        .public_get(routes::notes_json(), notes_json)
        .public_get(routes::app_js(), app_js)
        .build()
        .expect("hello router")
}

fn app_checks() -> Vec<String> {
    let mut failures = Vec::new();
    let app = router();
    let state = std::sync::RwLock::new(Notes { items: Vec::new() });
    let body = encode_form(&[(note_form::TITLE, "<b>hi</b>"), (note_form::BODY, "a & b")]);
    let posted = app.handle(
        Request::new(Method::Post, "/notes")
            .with_header("Host", "localhost")
            .with_header("Content-Type", "application/x-www-form-urlencoded")
            .with_body(&body),
        &state,
    );
    if posted.status != 303 {
        failures.push(format!("app: post gave {}", posted.status));
    }
    let page = app.handle(Request::new(Method::Get, "/notes/1"), &state);
    let html = String::from_utf8_lossy(&page.body).to_string();
    if !html.contains("<h1>&lt;b&gt;hi&lt;/b&gt;</h1>") || !html.contains("a &amp; b") {
        failures.push("app: note page not escaped as expected".to_string());
    }
    let fragment_post = app.handle(
        Request::new(Method::Post, "/notes")
            .with_header("Host", "localhost")
            .with_header("Content-Type", "application/x-www-form-urlencoded")
            .with_header("X-Cascabel-Fragment", "1")
            .with_body(&encode_form(&[(note_form::TITLE, "second")])),
        &state,
    );
    let table = String::from_utf8_lossy(&fragment_post.body).to_string();
    if fragment_post.status != 200 || !table.starts_with("<table class=\"notes\">") || !table.contains("/notes/2") {
        failures.push(format!("app: fragment post gave {} {}", fragment_post.status, table));
    }
    let home = app.handle(Request::new(Method::Get, "/"), &state);
    let home_html = String::from_utf8_lossy(&home.body).to_string();
    if !home_html.starts_with("<!DOCTYPE html>") || !home_html.contains("<script src=\"/assets/app.js\" defer></script>")
        || !home_html.contains("href=\"/hello/world\"")
    {
        failures.push("app: home page lacks the document, script or typed link".to_string());
    }
    let script = app.handle(Request::new(Method::Get, "/assets/app.js"), &state);
    if script.status != 200 || script.body != APP_JS.to_vec() {
        failures.push("app: script not served".to_string());
    }
    let json = app.handle(Request::new(Method::Get, "/api/notes"), &state);
    let text = String::from_utf8_lossy(&json.body).to_string();
    if !text.starts_with("{\"notes\":[{\"id\":1,\"title\":\"\\u003Cb\\u003Ehi\\u003C/b\\u003E\",\"body\":\"a \\u0026 b\"},{\"id\":2,") {
        failures.push(format!("app: json was {}", text));
    }
    failures
}

fn main() {
    let args: Vec<String> = std::env::args().collect();
    if args.len() > 1 && args[1] == "--self-check" {
        let mut failures = cascabel::tests::self_check();
        for failure in app_checks() {
            failures.push(failure);
        }
        if failures.is_empty() {
            println!("self-check: all passed");
            return;
        }
        for failure in failures.iter() {
            println!("FAILED: {}", failure);
        }
        std::process::exit(1);
    }
    if let Err(error) = cascabel::start(router(), Notes { items: Vec::new() }) {
        eprintln!("server error: {}", error);
        std::process::exit(1);
    }
}
