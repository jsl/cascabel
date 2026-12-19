//! The hello example's shape, served over HTTPS by `cascabel_tls` (docs/tls.md).
//!
//!   hello_tls CERT_CHAIN_PEM KEY_PEM    serve on HOST:PORT (default 127.0.0.1:3443)
//!
//! TLS_HANDSHAKE_MS and TLS_IO_MS override the handshake and read/write limits (tests use
//! short ones). Plain HTTP is untouched: this binary only adds a listener whose sockets go
//! through `cascabel_tls::accept` first.

use cascabel::view::{attrs, el, fragment, link, post_form, submit, text};
use cascabel::{root, Cx, Error, Html, Json, PathText, Response, Route0, Route1, Router, StaticType, Tag};

struct Notes {
    titles: Vec<String>,
}

fn home_route() -> Route0 {
    root()
}

fn notes_route() -> Route0 {
    root().lit("notes")
}

fn hello_route() -> Route1<PathText> {
    root().lit("hello").param("name")
}

fn big_route() -> Route0 {
    root().lit("big")
}

fn notes_json_route() -> Route0 {
    root().lit("api").lit("notes")
}

/// The size of GET /big: a multi-megabyte body for the transfer test.
const BIG_BYTES: usize = 4 * 1024 * 1024 + 7;

/// Byte i of GET /big; the test script computes the same.
fn big_byte(i: usize) -> u8 {
    ((i * 31 + i / 4096) % 251) as u8
}

fn shell(_cx: &Cx, _notes: &Notes, slot: Html) -> Result<Html, Error> {
    Ok(cascabel::view::document("Notes over TLS", vec![], vec![el(Tag::Main, attrs(), vec![slot])]))
}

fn home(_cx: &Cx, notes: &Notes) -> Result<Html, Error> {
    let world = match PathText::new("world") {
        Some(name) => name,
        None => return Err(Error::internal("bad name")),
    };
    Ok(fragment(vec![
        el(Tag::H1, attrs(), vec![text("Notes over TLS")]),
        el(Tag::P, attrs(), vec![text(&format!("{} notes", notes.titles.len()))]),
        link(&hello_route().href(&world), "Hello"),
        post_form(&notes_route().href(), vec![submit("Add note")]),
    ]))
}

fn hello(cx: &Cx, _notes: &Notes) -> Result<Html, Error> {
    let name = hello_route().arg(cx)?;
    Ok(el(Tag::H1, attrs(), vec![text("Hello, "), text(name.as_str()), text("!")]))
}

fn create_note(_cx: &Cx, notes: &mut Notes) -> Result<Response, Error> {
    let title = format!("note {}", notes.titles.len() + 1);
    notes.titles.push(title);
    Ok(Response::see_other(&home_route().href()))
}

fn big(_cx: &Cx, _notes: &Notes) -> Result<Response, Error> {
    let mut bytes = Vec::with_capacity(BIG_BYTES);
    let mut i = 0;
    while i < BIG_BYTES {
        bytes.push(big_byte(i));
        i += 1;
    }
    Ok(Response::static_bytes(StaticType::PlainText, &bytes))
}

fn notes_json(_cx: &Cx, notes: &Notes) -> Result<Response, Error> {
    let mut items = Vec::new();
    for title in notes.titles.iter() {
        items.push(Json::str(title));
    }
    Ok(Response::json(&Json::object().field("notes", Json::Array(items))))
}

fn router() -> Router<Notes> {
    match Router::public()
        .layout(home_route(), shell)
        .public_page(home_route(), home)
        .public_page(hello_route(), hello)
        .public_post(notes_route(), create_note)
        .public_get(big_route(), big)
        .public_get(notes_json_route(), notes_json)
        .build()
    {
        Ok(router) => router,
        Err(issues) => panic!("router build failed: {:?}", issues),
    }
}

fn millis(name: &str, default: u64) -> std::time::Duration {
    let ms = match std::env::var(name) {
        Ok(text) => match text.parse::<u64>() {
            Ok(ms) => ms,
            Err(_) => default,
        },
        Err(_) => default,
    };
    std::time::Duration::from_millis(ms)
}

fn main() {
    let args: Vec<String> = std::env::args().collect();
    if args.len() != 3 {
        eprintln!("usage: hello_tls CERT_CHAIN_PEM KEY_PEM");
        std::process::exit(2);
    }
    let config = match cascabel_tls::ServerConfig::from_pem_files(&args[1], &args[2]) {
        Ok(config) => config,
        Err(error) => {
            eprintln!("{}", error);
            std::process::exit(1);
        }
    };
    let host = match std::env::var("HOST") {
        Ok(host) => host,
        Err(_) => "127.0.0.1".to_string(),
    };
    let port = match std::env::var("PORT") {
        Ok(port) => port,
        Err(_) => "3443".to_string(),
    };
    let address = format!("{}:{}", host, port);
    let listener = match std::net::TcpListener::bind(address.as_str()) {
        Ok(listener) => listener,
        Err(error) => {
            eprintln!("bind {}: {}", address, error);
            std::process::exit(1);
        }
    };
    let limits = cascabel_tls::Limits { handshake: millis("TLS_HANDSHAKE_MS", 10000), io: millis("TLS_IO_MS", 30000) };
    eprintln!("listening on https://{}", address);
    if let Err(error) = cascabel_tls::serve_https(listener, router(), Notes { titles: Vec::new() }, config, limits) {
        eprintln!("server error: {}", error);
        std::process::exit(1);
    }
}
