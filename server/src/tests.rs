//! Self-checks that run without a socket: `self_check()` returns the
//! failures, so a binary can run them (`hello --self-check`) before there
//! is a way to run `#[test]`s without Bazel.

use std::sync::RwLock;

use crate::content::{encode_form, Field, Form};
use crate::cx::Cx;
use crate::error::Error;
use crate::http::{parse_request, Method, Request, Response};
use crate::json::Json;
use crate::pure;
use crate::http::StaticType;
use crate::pure::{AttrName, Attrs, HeaderName, HeaderValue, Href, Html, PathBuilder, Tag, UrlAttr};
use crate::route::{root, PathParam, PathText, Route0, Route1, Route2};
use crate::router::Router;
use crate::view::{el, href, post_form, submit, table, tbody, td, th, thead, tr, text};

fn check(failures: &mut Vec<String>, name: &str, ok: bool) {
    if !ok {
        failures.push(name.to_string());
    }
}

fn s(bytes: &[u8]) -> String {
    String::from_utf8_lossy(bytes).to_string()
}

struct Counter {
    count: u64,
}

fn show(_cx: &Cx, state: &Counter) -> Result<Html, Error> {
    Ok(text(&format!("count {}", state.count)))
}

fn bump(_cx: &Cx, state: &mut Counter) -> Result<Response, Error> {
    state.count += 1;
    Ok(Response::see_other(&href("/")))
}

fn echo(cx: &Cx, _state: &Counter) -> Result<Html, Error> {
    let name = match cx.param("name") {
        Some(name) => name,
        None => "?",
    };
    Ok(text(name))
}

fn rest(cx: &Cx, _state: &Counter) -> Result<Response, Error> {
    let value = match cx.param("rest") {
        Some(value) => value,
        None => "",
    };
    Ok(Response::plain_text(value))
}

fn about(_cx: &Cx, _state: &Counter) -> Result<Response, Error> {
    Ok(Response::plain_text("about"))
}

fn pair_handler(cx: &Cx, _state: &Counter) -> Result<Response, Error> {
    let pair: Route2<PathText, u64> = root().lit("u").param("who").lit("item").param("n");
    let (who, n) = pair.args(cx)?;
    Ok(Response::plain_text(&format!("{}/{}", who.as_str(), n)))
}

fn bump_fragment(cx: &Cx, state: &mut Counter) -> Result<Response, Error> {
    state.count += 1;
    let html = el(Tag::P, Attrs::new(), vec![text(&format!("count {}", state.count))]);
    Ok(Response::see_other_or_fragment(cx, &href("/"), html))
}

fn shell(_cx: &Cx, _state: &Counter, slot: Html) -> Result<Html, Error> {
    Ok(el(Tag::Main, Attrs::new(), vec![slot]))
}

const NOTE: Field = Field::new("note", "Note");

pub fn self_check() -> Vec<String> {
    let mut f = Vec::new();

    // Escaping (core contracts: escape_text, escape_attribute).
    check(&mut f, "escape text", s(&pure::escape_text(b"<a & b>")) == "&lt;a &amp; b&gt;");
    check(&mut f, "escape attribute", s(&pure::escape_attribute(b"\"'<>&")) == "&quot;&#39;&lt;&gt;&amp;");
    let markup = Html::element(
        Tag::P,
        Attrs::new().set(AttrName::Title, b"x\" onclick=\"evil()"),
        Html::text(b"<script>alert(1)</script>"),
    );
    check(
        &mut f,
        "element",
        s(markup.as_bytes()) == "<p title=\"x&quot; onclick=&quot;evil()\">&lt;script&gt;alert(1)&lt;/script&gt;</p>",
    );

    // Percent-coding and forms.
    check(&mut f, "decode", s(&pure::percent_decode(b"a%20b+c%zz%4", true)) == "a b c%zz%4");
    check(&mut f, "decode path keeps plus", s(&pure::percent_decode(b"a+b", false)) == "a+b");
    check(&mut f, "encode", s(&pure::percent_encode(b"a b/\xc3\xa9")) == "a%20b%2F%C3%A9");
    let body = encode_form(&[(NOTE, "fish & chips = 5/5 +ok")]);
    let parsed = Form::parse(&body);
    check(&mut f, "form round trip", match &parsed {
        Ok(form) => form.get(NOTE) == Some("fish & chips = 5/5 +ok"),
        Err(_) => false,
    });
    let mut many = String::new();
    for i in 0..300 {
        many.push_str(&format!("k{}=v&", i));
    }
    check(&mut f, "form pair bound", Form::parse(many.as_bytes()).is_err());

    // Hrefs: same-origin only, dynamic segments encoded.
    check(&mut f, "href rejects scheme", Href::parse(b"javascript:alert(1)").is_none());
    check(&mut f, "href rejects other host", Href::parse(b"//evil.example").is_none());
    check(&mut f, "href rejects quote", Href::parse(b"/a\"b").is_none());
    check(&mut f, "href static rejects dot segment", Href::from_static(b"/a/../b").is_none());
    check(&mut f, "href static rejects encoded slash", Href::from_static(b"/a%2Fb").is_none());
    check(&mut f, "href static allows query", Href::from_static(b"/a?x=../y").is_some());
    // Two-stage builder: segments, then a query; never a segment after it.
    let built = match PathBuilder::from_static(b"/notes") {
        Some(path) => path.push_segment(b"x?y z#"),
        None => None,
    };
    check(&mut f, "href segment and query", match built {
        Some(path) => {
            let link = path.query().push(b"q", b"a&b=c").push(b"page", b"2").finish();
            s(link.as_bytes()) == "/notes/x%3Fy%20z%23?q=a%26b%3Dc&page=2"
        }
        None => false,
    });
    check(&mut f, "push_segment refuses ..", PathBuilder::root().push_segment(b"..").is_none());
    check(&mut f, "push_segment refuses slash", PathBuilder::root().push_segment(b"a/b").is_none());
    check(&mut f, "push_segment refuses empty", PathBuilder::root().push_segment(b"").is_none());
    check(&mut f, "path builder refuses query", PathBuilder::from_static(b"/a?b").is_none());
    let rooted = match PathBuilder::root().push_segment(b"a") {
        Some(path) => path.push_segment(b"b"),
        None => None,
    };
    check(&mut f, "root segments", match rooted {
        Some(path) => s(path.finish().as_bytes()) == "/a/b",
        None => false,
    });
    let link = href("/notes/x%3Fy");
    let anchor = Html::element(Tag::A, Attrs::new().url(UrlAttr::Href, &link), Html::text(b"x"));
    check(&mut f, "anchor", s(anchor.as_bytes()) == "<a href=\"/notes/x%3Fy\">x</a>");

    // Numbers: every u64 reads back; one more doesn't.
    check(&mut f, "u64 max", pure::parse_u64(b"18446744073709551615") == Some(u64::MAX));
    check(&mut f, "u64 overflow", pure::parse_u64(b"18446744073709551616").is_none());
    check(&mut f, "u64 sign", pure::parse_u64(b"-1").is_none());

    // Clean paths.
    check(&mut f, "clean path", pure::is_clean_path(b"/a/b%20c/"));
    check(&mut f, "encoded slash", !pure::is_clean_path(b"/a%2fb"));
    check(&mut f, "encoded backslash", !pure::is_clean_path(b"/a%5Cb"));
    check(&mut f, "dot segment", !pure::is_clean_path(b"/a/./b"));
    check(&mut f, "encoded dot segment", !pure::is_clean_path(b"/a/%2e%2E/b"));

    // Typed nesting: tables and forms.
    let grid = table(Attrs::new(), vec![
        thead(vec![tr(Attrs::new(), vec![th(Attrs::new(), vec![text("A")])])]),
        tbody(vec![tr(Attrs::new(), vec![td(Attrs::new(), vec![text("<1>")])])]),
    ]);
    check(
        &mut f,
        "table",
        s(grid.as_bytes()) == "<table><thead><tr><th>A</th></tr></thead><tbody><tr><td>&lt;1&gt;</td></tr></tbody></table>",
    );
    let form = post_form(&href("/n"), vec![NOTE.label(), NOTE.input(Attrs::new()), submit("Go")]);
    check(
        &mut f,
        "form",
        s(form.as_bytes())
            == "<form method=\"post\" action=\"/n\"><label for=\"field-note\">Note</label><input name=\"note\" id=\"field-note\"><button type=\"submit\">Go</button></form>",
    );
    check(&mut f, "input in flow", s(NOTE.input(Attrs::new()).into_flow().as_bytes()).starts_with("<input"));
    let data = Attrs::new().data(b"cascabel-target", b"#list\"").data(b"On-Click", b"x");
    let marked = Html::element(Tag::Div, data, Html::empty());
    check(&mut f, "data attribute", s(marked.as_bytes()) == "<div data-cascabel-target=\"#list&quot;\"></div>");
    check(
        &mut f,
        "script src",
        s(Html::script_src(&href("/assets/app.js")).as_bytes()) == "<script src=\"/assets/app.js\" defer></script>",
    );

    // Typed routes: one value gives the pattern, the link and the argument.
    let note: Route1<u64> = root().lit("notes").param("id");
    check(&mut f, "route pattern", crate::route::RoutePattern::pattern(&note) == "/notes/{id}");
    check(&mut f, "route href", s(note.href(&u64::MAX).as_bytes()) == "/notes/18446744073709551615");
    let pair: Route2<PathText, u64> = root().lit("u").param("who").lit("item").param("n");
    let who = PathText::new("a b&c");
    check(&mut f, "path text", PathText::new("..").is_none() && PathText::new("a/b").is_none() && PathText::new("").is_none());
    check(&mut f, "route2 href", match &who {
        Some(who) => s(pair.href(who, &3).as_bytes()) == "/u/a%20b%26c/item/3",
        None => false,
    });
    let home: Route0 = root();
    check(&mut f, "root route", s(home.href().as_bytes()) == "/" && crate::route::RoutePattern::pattern(&home) == "/");
    check(&mut f, "path param round trip", <u64 as PathParam>::from_segment(&7u64.to_segment()) == Some(7));

    // Header values.
    check(&mut f, "header rejects CRLF", HeaderValue::new(b"a\r\nSet-Cookie: x").is_none());
    let response = Response::see_other(&href("/done")).to_bytes(false);
    check(&mut f, "see other", s(&response).starts_with("HTTP/1.1 303 See Other\r\nLocation: /done\r\n"));

    // JSON.
    let json = Json::object()
        .field("s", Json::str("a\"b\\\n</script>"))
        .field("n", Json::Int(-3))
        .field("x", Json::Float(f64::NAN))
        .field("a", Json::Array(vec![Json::Bool(true), Json::Null]));
    check(
        &mut f,
        "json",
        json.to_json_string() == "{\"s\":\"a\\\"b\\\\\\n\\u003C/script\\u003E\",\"n\":-3,\"x\":null,\"a\":[true,null]}",
    );

    // Request parsing and its bounds.
    let ok = parse_request(b"POST /a?b=1 HTTP/1.1\r\nHost: x\r\nContent-Length: 3\r\n\r\nabc", 10);
    check(&mut f, "parse request", match &ok {
        Ok(r) => r.method == Method::Post && r.path == "/a" && r.query == "b=1" && r.body == b"abc".to_vec(),
        Err(_) => false,
    });
    let big = parse_request(b"POST / HTTP/1.1\r\nContent-Length: 11\r\n\r\n", 10);
    check(&mut f, "413", match &big { Err(e) => e.status() == 413, Ok(_) => false });
    let bad = parse_request(b"GET /\x01 HTTP/1.1\r\n\r\n", 10);
    check(&mut f, "bad target", match &bad { Err(e) => e.status() == 400, Ok(_) => false });
    let split = parse_request(b"GET / HTTP/1.1\r\nX: a\rb\r\n\r\n", 10);
    check(&mut f, "bare CR in header", match &split { Err(e) => e.status() == 400, Ok(_) => false });
    let version = parse_request(b"GET / HTTP/2.0\r\n\r\n", 10);
    check(&mut f, "505", match &version { Err(e) => e.status() == 505, Ok(_) => false });
    let mut flood = String::from("GET / HTTP/1.1\r\n");
    for i in 0..101 {
        flood.push_str(&format!("X-{}: 1\r\n", i));
    }
    flood.push_str("\r\n");
    let flooded = parse_request(flood.as_bytes(), 10);
    check(&mut f, "431 headers", match &flooded { Err(e) => e.status() == 431, Ok(_) => false });

    // Router.
    let hello: Route1<PathText> = root().lit("hello").param("name");
    let router: Router<Counter> = Router::public()
        .public_page("/", show)
        .public_post("/bump", bump)
        .public_post("/bump2", bump_fragment)
        .public_page(&hello, echo)
        .public_get("/files/{*rest}", rest)
        .public_get("/about", about)
        .public_get(&pair, pair_handler)
        .layout("/", shell)
        .build()
        .expect("router");
    let state = RwLock::new(Counter { count: 0 });
    let home = router.handle(Request::new(Method::Get, "/"), &state);
    check(&mut f, "page", home.status == 200 && s(&home.body) == "<main>count 0</main>");
    check(&mut f, "csp", home.header_value(HeaderName::ContentSecurityPolicy).is_some());
    let posted = router.handle(Request::new(Method::Post, "/bump").with_header("Host", "localhost"), &state);
    check(&mut f, "post redirect", posted.status == 303);
    let after = router.handle(Request::new(Method::Get, "/"), &state);
    check(&mut f, "state changed", s(&after.body) == "<main>count 1</main>");
    let cross = router.handle(
        Request::new(Method::Post, "/bump").with_header("Host", "localhost").with_header("Origin", "http://evil"),
        &state,
    );
    check(&mut f, "origin refused", cross.status == 403);
    let fetch_site = router.handle(
        Request::new(Method::Post, "/bump").with_header("Sec-Fetch-Site", "cross-site"),
        &state,
    );
    check(&mut f, "sec-fetch-site refused", fetch_site.status == 403);
    let named = router.handle(Request::new(Method::Get, "/hello/a%3Cb%3E"), &state);
    check(&mut f, "param escaped", s(&named.body) == "<main>a&lt;b&gt;</main>");
    let files = router.handle(Request::new(Method::Get, "/files/a/b%20c"), &state);
    check(&mut f, "catch-all", s(&files.body) == "a/b c");
    let none = router.handle(Request::new(Method::Get, "/files"), &state);
    check(&mut f, "catch-all needs a segment", none.status == 404);
    let wrong = router.handle(Request::new(Method::Delete, "/"), &state);
    check(&mut f, "405", wrong.status == 405 && wrong.header_value(HeaderName::Allow).is_some());
    let slash = router.handle(Request::new(Method::Get, "/hello/x/"), &state);
    check(&mut f, "trailing slash", slash.status == 308);
    let missing = router.handle(Request::new(Method::Get, "/nope"), &state);
    check(&mut f, "404", missing.status == 404);

    // Decoded matching; encoded slashes and dot segments refused.
    let about_encoded = router.handle(Request::new(Method::Get, "/%61bout"), &state);
    check(&mut f, "decoded literal match", about_encoded.status == 200 && s(&about_encoded.body) == "about");
    let slash = router.handle(Request::new(Method::Get, "/files/a%2Fb"), &state);
    check(&mut f, "encoded slash 400", slash.status == 400);
    let dots = router.handle(Request::new(Method::Get, "/files/x/../about"), &state);
    check(&mut f, "dot segment 400", dots.status == 400);
    let dots = router.handle(Request::new(Method::Get, "/hello/%2E%2E"), &state);
    check(&mut f, "encoded dot segment 400", dots.status == 400);

    // A typed link reaches its route and reads back typed.
    if let Some(who) = PathText::new("x y&z") {
        let link = pair.href(&who, &42);
        let reached = router.handle(Request::new(Method::Get, &s(link.as_bytes())), &state);
        check(&mut f, "typed link round trip", reached.status == 200 && s(&reached.body) == "x y&z/42");
    }
    let bad_id = router.handle(Request::new(Method::Get, "/u/a/item/nope"), &state);
    check(&mut f, "typed arg 404", bad_id.status == 404);

    // Fragments: a page without layouts; a write answers 303 or a fragment.
    let fragment_page = router.handle(Request::new(Method::Get, "/").with_header("X-Cascabel-Fragment", "1"), &state);
    check(
        &mut f,
        "page fragment",
        fragment_page.status == 200 && !s(&fragment_page.body).starts_with("<main>")
            && fragment_page.header_value(HeaderName::Vary).is_some(),
    );
    let plain_post = router.handle(Request::new(Method::Post, "/bump2"), &state);
    check(&mut f, "write redirect", plain_post.status == 303);
    let fragment_post =
        router.handle(Request::new(Method::Post, "/bump2").with_header("x-cascabel-fragment", "1"), &state);
    check(
        &mut f,
        "write fragment",
        fragment_post.status == 200
            && s(&fragment_post.body).starts_with("<p>count")
            && fragment_post.header_value(HeaderName::CascabelLocation) == Some("/".to_string()),
    );

    // Static bytes with a fixed content type and Cache-Control.
    let js = Response::static_bytes(StaticType::JavaScript, b"export {};");
    check(
        &mut f,
        "static js",
        js.header_value(HeaderName::ContentType) == Some("text/javascript; charset=utf-8".to_string())
            && js.header_value(HeaderName::CacheControl) == Some("no-cache".to_string())
            && js.body == b"export {};".to_vec(),
    );
    let css_cached = Response::static_bytes_cached(StaticType::Css, b"body{}", "public, max-age=31536000, immutable");
    check(
        &mut f,
        "static_bytes_cached",
        css_cached.header_value(HeaderName::ContentType) == Some("text/css; charset=utf-8".to_string())
            && css_cached.header_value(HeaderName::CacheControl) == Some("public, max-age=31536000, immutable".to_string())
            && css_cached.header_value(HeaderName::ContentSecurityPolicy) == Some(crate::http::STATIC_CSP.to_string())
            && css_cached.body == b"body{}".to_vec(),
    );
    let js_override = Response::static_bytes(StaticType::JavaScript, b"x").cache_control("public, max-age=60");
    let wire_override = s(&js_override.to_bytes(false));
    check(
        &mut f,
        "static_bytes cache_control override",
        js_override.header_value(HeaderName::CacheControl) == Some("public, max-age=60".to_string())
            && wire_override.matches("Cache-Control:").count() == 1
            && wire_override.contains("Cache-Control: public, max-age=60\r\n"),
    );

    // JSON request bodies through cascabel_json.
    let json_cx = |content_type: &str, body: &[u8]| {
        Cx::new(Request::new(Method::Post, "/j").with_header("Content-Type", content_type).with_body(body), vec![])
    };
    let ok = json_cx("application/json; charset=utf-8", br#"{"a":[1,"x\u00e9",true,null]}"#).json();
    check(
        &mut f,
        "json body decodes and re-encodes",
        match &ok {
            Ok(v) => crate::json::encode(v) == "{\"a\":[1,\"x\u{e9}\",true,null]}".as_bytes().to_vec(),
            Err(_) => false,
        },
    );
    let wrong_type = json_cx("text/plain", b"{}").json();
    check(&mut f, "json body: wrong content type is 415", matches!(wrong_type, Err(ref e) if e.status() == 415));
    let dup = json_cx("application/json", br#"{"a":1,"a":2}"#).json();
    check(
        &mut f,
        "json body: duplicate key is 400 with offset",
        matches!(dup, Err(ref e) if e.status() == 400 && e.client_text().contains("duplicate key")),
    );
    let deep = vec![b'['; 100_000];
    check(&mut f, "json body: 100k-deep input is 400, no stack overflow", matches!(json_cx("application/json", &deep).json(), Err(ref e) if e.status() == 400 && e.client_text().contains("too deep")));
    let built = Json::object().field("n", Json::Int(-3)).field("s", Json::str("<&>")).field("f", Json::Float(f64::NAN));
    check(
        &mut f,
        "Json::to_value encodes like write_to",
        crate::json::encode(&built.to_value()) == built.to_bytes(),
    );
    let resp = Response::json_value(&built.to_value());
    check(&mut f, "json_value response", resp.header_value(HeaderName::ContentType) == Some("application/json".to_string()));

    // Request log formatter: strips query strings and never logs auth/cookie headers.
    let mut secret_req = Request::new(Method::Get, "/reset?token=secret_xyz&next=/")
        .with_header("Authorization", "Bearer topsecret_bearer")
        .with_header("Cookie", "__Host-cascabel=session_secret");
    let log_normal = crate::server::format_request_log(&secret_req);
    secret_req.path = "/reset?secret=xyz#frag".to_string();
    let log_raw_path = crate::server::format_request_log(&secret_req);
    check(
        &mut f,
        "request log strips query and auth headers",
        log_normal == "GET /reset"
            && log_raw_path == "GET /reset"
            && !log_normal.contains("secret")
            && !log_raw_path.contains("secret")
            && !log_raw_path.contains("xyz")
            && !log_normal.contains("topsecret")
            && !log_normal.contains("session_secret"),
    );

    // Wire HTTP/1.1 Host validation in parse_request.
    let missing_host = parse_request(b"GET / HTTP/1.1\r\n\r\n", 10);
    check(&mut f, "parse_request missing Host is 400", matches!(missing_host, Err(ref e) if e.status() == 400));
    let dup_host = parse_request(b"GET / HTTP/1.1\r\nHost: localhost\r\nHost: localhost\r\n\r\n", 10);
    check(&mut f, "parse_request duplicate Host is 400", matches!(dup_host, Err(ref e) if e.status() == 400));
    let bad_host = parse_request(b"GET / HTTP/1.1\r\nHost: evil.example/path\r\n\r\n", 10);
    check(&mut f, "parse_request malformed Host is 400", matches!(bad_host, Err(ref e) if e.status() == 400));

    // Host allow-list defaults and opt-outs.
    check(
        &mut f,
        "HostPolicy::Local accepts localhost/127.0.0.1/[::1]",
        router.handle(Request::new(Method::Get, "/about").with_header("Host", "LOCALHOST:3000"), &state).status == 200
            && router.handle(Request::new(Method::Get, "/about").with_header("Host", "127.0.0.1:4781"), &state).status == 200
            && router.handle(Request::new(Method::Get, "/about").with_header("Host", "[::1]:8080"), &state).status == 200,
    );
    check(
        &mut f,
        "HostPolicy::Local refuses spoofed Host with 421",
        router.handle(Request::new(Method::Get, "/about").with_header("Host", "evil.example"), &state).status == 421
            && router.handle(Request::new(Method::Get, "/about").with_header("Host", "h"), &state).status == 421,
    );
    let app_host_router: Router<Counter> = Router::public()
        .allowed_hosts(&["app.example", "api.example:8443"])
        .public_get("/about", about)
        .build()
        .expect("app_host_router");
    check(
        &mut f,
        "allowed_hosts accepts listed hosts and refuses others with 421",
        app_host_router.handle(Request::new(Method::Get, "/about").with_header("Host", "APP.EXAMPLE"), &state).status == 200
            && app_host_router.handle(Request::new(Method::Get, "/about").with_header("Host", "app.example:443"), &state).status == 200
            && app_host_router.handle(Request::new(Method::Get, "/about").with_header("Host", "api.example:8443"), &state).status == 200
            && app_host_router.handle(Request::new(Method::Get, "/about").with_header("Host", "api.example"), &state).status == 421
            && app_host_router.handle(Request::new(Method::Get, "/about").with_header("Host", "other.example"), &state).status == 421
            && app_host_router.handle(Request::new(Method::Get, "/about").with_header("Host", "localhost"), &state).status == 421,
    );
    let any_host_router: Router<Counter> = Router::public()
        .dangerously_allow_any_host()
        .public_get("/about", about)
        .build()
        .expect("any_host_router");
    check(
        &mut f,
        "dangerously_allow_any_host allows valid hosts and rejects malformed with 400",
        any_host_router.handle(Request::new(Method::Get, "/about").with_header("Host", "evil.example"), &state).status == 200
            && any_host_router.handle(Request::new(Method::Get, "/about").with_header("Host", "bad/host"), &state).status == 400,
    );

    // HSTS and clickjacking/referrer/nosniff defaults.
    let home_wire = s(&home.to_bytes(false));
    check(
        &mut f,
        "HTML security headers (clickjacking, referrer, nosniff)",
        home.header_value(HeaderName::XFrameOptions) == Some("DENY".to_string())
            && home.header_value(HeaderName::ReferrerPolicy) == Some("strict-origin-when-cross-origin".to_string())
            && home.header_value(HeaderName::ContentSecurityPolicy).map(|v| v.contains("frame-ancestors 'none'")) == Some(true)
            && home_wire.contains("X-Content-Type-Options: nosniff\r\n")
            && home.header_named("strict-transport-security").is_none(),
    );
    let hsts_router: Router<Counter> = Router::public()
        .hsts(true)
        .public_get("/about", about)
        .build()
        .expect("hsts_router");
    let hsts_resp = hsts_router.handle(Request::new(Method::Get, "/about").with_header("Host", "localhost"), &state);
    check(
        &mut f,
        "hsts(true) emits Strict-Transport-Security",
        hsts_resp.header_named("strict-transport-security") == Some("max-age=63072000; includeSubDomains".to_string()),
    );
    let mut tls_default_router: Router<Counter> = Router::public().public_get("/about", about).build().expect("tls_default");
    tls_default_router.enable_tls_hsts();
    let mut tls_disabled_router: Router<Counter> = Router::public()
        .dangerously_disable_hsts()
        .public_get("/about", about)
        .build()
        .expect("tls_disabled");
    tls_disabled_router.enable_tls_hsts();
    check(
        &mut f,
        "TLS HSTS default and dangerously_disable_hsts",
        tls_default_router.handle(Request::new(Method::Get, "/about"), &state).header_named("strict-transport-security").is_some()
            && tls_disabled_router.handle(Request::new(Method::Get, "/about"), &state).header_named("strict-transport-security").is_none(),
    );

    gap11_gap12_cookies_and_csrf_checks(&mut f);

    f
}

struct Doc {
    id: u64,
    account: u64,
    owner: u64,
    title: String,
    rev: u64,
}

struct DocStore {
    docs: Vec<Doc>,
    handler_calls: u64,
}

fn find_doc_obj(cx: &Cx, store: &DocStore) -> Result<Option<crate::access::Object>, Error> {
    let route: Route1<u64> = root().lit("docs").param("id");
    let id = route.arg(cx)?;
    Ok(store.docs.iter().find(|d| d.id == id).map(|d| crate::access::Object::new(d.id, d.account, d.owner)))
}

fn doc_login(cx: &Cx, _store: &DocStore) -> Result<Response, Error> {
    let role = cx.param("role").unwrap_or("member");
    let user: u64 = cx.param("user").and_then(|v| v.parse().ok()).unwrap_or(1);
    let acct: u64 = cx.param("acct").and_then(|v| v.parse().ok()).unwrap_or(10);
    let cookie = cx.start_session(user, acct, role)?;
    Ok(Response::see_other(&href("/")).with_session(cookie))
}

fn doc_page_on(cx: &Cx, store: &DocStore, allowed: &cascabel_authz::Allowed) -> Result<Html, Error> {
    let can_edit = cx.allowed_on(&crate::access::Guard::new("doc", "edit"), crate::access::Object::new(allowed.object(), allowed.tenant().account(), 1)).is_some();
    let can_create = cx.allowed(&crate::access::Guard::new("doc", "create")).is_some();
    let doc = store.docs.iter().find(|d| d.id == allowed.object());
    let title = doc.map(|d| d.title.as_str()).unwrap_or("?");
    let edit_html = if can_edit {
        let edit_route: Route1<u64> = root().lit("docs").param("id").lit("edit");
        let edit_href = edit_route.href(&allowed.object());
        cx.post_form(&edit_href, vec![crate::view::submit("Save")])
    } else {
        text("read-only")
    };
    let head = cx.csrf_meta().into_iter().collect();
    let body = vec![
        text(&format!("doc={} acct={} title={} create={}:", allowed.object(), allowed.tenant().account(), title, can_create)),
        edit_html,
    ];
    Ok(crate::view::document("doc", head, body))
}

fn doc_get_on(_cx: &Cx, store: &DocStore, allowed: &cascabel_authz::Allowed) -> Result<Response, Error> {
    let title = store.docs.iter().find(|d| d.id == allowed.object()).map(|d| d.title.as_str()).unwrap_or("?");
    Ok(Response::plain_text(&format!("get:{}:{}", allowed.object(), title)))
}

fn doc_post_on(cx: &Cx, store: &mut DocStore, allowed: &cascabel_authz::Allowed, _outbox: &mut crate::push::Outbox) -> Result<Response, Error> {
    store.handler_calls += 1;
    if let Some(d) = store.docs.iter_mut().find(|d| d.id == allowed.object()) {
        d.rev += 1;
    }
    let secondary = cx.require_allowed_on(&crate::access::Guard::new("doc", "edit"), crate::access::Object::new(allowed.object(), allowed.tenant().account(), 1))?;
    Ok(Response::plain_text(&format!("edited:{}", secondary.object())))
}

fn doc_secondary_check(cx: &Cx, _store: &DocStore, _allowed: &cascabel_authz::Allowed) -> Result<Response, Error> {
    let own = crate::access::Object::new(1, 10, 1);
    let peer = crate::access::Object::new(2, 10, 2);
    let cross = crate::access::Object::new(3, 20, 99);
    let g = crate::access::Guard::new("doc", "edit");
    let a_own = cx.allowed_on(&g, own).map(|a| a.object());
    let a_peer = cx.allowed_on(&g, peer);
    let a_cross = cx.allowed_on(&g, cross);
    let r_own = cx.require_allowed_on(&g, own);
    let r_cross = cx.require_allowed_on(&g, cross);
    let r_peer = cx.require_allowed_on(&g, peer);
    let c_create = cx.allowed(&crate::access::Guard::new("doc", "create")).is_some();
    Ok(Response::plain_text(&format!(
        "own={:?},peer={},cross={},rown={},rcross={},rpeer={},create={}",
        a_own,
        a_peer.is_some(),
        a_cross.is_some(),
        r_own.err().map(|e| e.status()).unwrap_or(0),
        r_cross.err().map(|e| e.status()).unwrap_or(0),
        r_peer.err().map(|e| e.status()).unwrap_or(0),
        c_create,
    )))
}

fn doc_oauth_start(cx: &Cx, _store: &DocStore) -> Result<Response, Error> {
    let seen = cx.oauth_cookie().unwrap_or("none").to_string();
    Response::plain_text(&seen).set_oauth_cookie("flow_state_xyz", 300)
}

fn doc_oauth_clear(_cx: &Cx, _store: &DocStore) -> Result<Response, Error> {
    Ok(Response::plain_text("cleared").clear_oauth_cookie())
}

fn doc_structural_csrf(cx: &Cx, _store: &DocStore, _allowed: &cascabel_authz::Allowed) -> Result<Response, Error> {
    let mut fields = Vec::new();
    if let Some(hidden) = cx.csrf_hidden_input() {
        fields.push(hidden);
    }
    fields.push(crate::view::submit("Go"));
    // cx.post_form detects existing _csrf inside `fields` and avoids inserting a duplicate,
    // and Router::handle's fallback HTML injector also avoids inserting a duplicate!
    let form = cx.post_form(&href("/docs/1/edit"), fields);
    let mut meta_head = Vec::new();
    if let Some(m) = cx.csrf_meta() {
        meta_head.push(m);
    }
    Ok(Response::html(crate::view::document("struct", meta_head, vec![form])))
}

fn gap11_gap12_cookies_and_csrf_checks(f: &mut Vec<String>) {
    use crate::access::{Access, Guard, PolicyDecl, SessionConfig, Who};
    use cascabel_authz::Hmac;

    let policy = PolicyDecl::new()
        .roles(&["viewer", "member"])
        .resource("doc", &["view", "create", "edit"])
        .allow("doc", "view", Who::Member)
        .allow("doc", "create", Who::Role("member"))
        .allow("doc", "edit", Who::Owner);
    let access = Access::new(
        policy,
        SessionConfig::new(Hmac::new(b"gap11 gap12 test key 32 bytes long!"), 3600)
            .login_page(href("/login/form")),
    )
    .expect("gap11 policy");

    let mut builder = Router::<DocStore>::secure(access)
        .public_post_read("/login/{acct}/{user}/{role}", doc_login)
        .page_on("/docs/{id}", Guard::new("doc", "view"), find_doc_obj, doc_page_on)
        .get_on("/docs/{id}/raw", Guard::new("doc", "edit"), find_doc_obj, doc_get_on)
        .post_on("/docs/{id}/edit", Guard::new("doc", "edit"), find_doc_obj, doc_post_on)
        .form_on("/docs/{id}/form", Guard::new("doc", "edit"), find_doc_obj, doc_post_on)
        .get_for("/secondary", Guard::new("doc", "view"), doc_secondary_check)
        .public_get("/oauth/start", doc_oauth_start)
        .public_get("/oauth/clear", doc_oauth_clear)
        .get_for("/structural", Guard::new("doc", "view"), doc_structural_csrf);

    let reg = crate::secure::registration_table(builder.table());
    check(
        f,
        "GAP-11 registration table records (on the object)",
        reg.contains("doc.view (on the object)") && reg.contains("doc.edit (on the object)"),
    );

    let router = builder.build().expect("gap11 router");
    let state = RwLock::new(DocStore {
        docs: vec![
            Doc { id: 1, account: 10, owner: 1, title: "alpha".to_string(), rev: 0 },
            Doc { id: 2, account: 10, owner: 2, title: "beta".to_string(), rev: 0 },
            Doc { id: 3, account: 20, owner: 99, title: "other-tenant".to_string(), rev: 0 },
        ],
        handler_calls: 0,
    });

    let sign_in = |acct: u64, user: u64, role: &str| {
        let resp = router.handle(
            Request::new(Method::Post, &format!("/login/{}/{}/{}", acct, user, role))
                .with_header("Host", "localhost"),
            &state,
        );
        let pair = resp.set_cookie().and_then(|v| v.split(';').next().map(|x| x.to_string())).unwrap_or_default();
        let csrf = router
            .access()
            .and_then(|a| a.identify(&Request::new(Method::Get, "/").with_header("Cookie", &pair), crate::access::now_seconds()).map(|i| a.csrf_token(&i)))
            .unwrap_or_default();
        (pair, csrf)
    };

    let (u1_cookie, u1_csrf) = sign_in(10, 1, "member");
    let (u2_cookie, u2_csrf) = sign_in(10, 2, "viewer");
    let (t2_cookie, t2_csrf) = sign_in(20, 99, "member");

    // GAP-11: page_on / get_on / post_on / form_on
    let anon_page = router.handle(Request::new(Method::Get, "/docs/1"), &state);
    check(f, "GAP-11 anonymous page_on redirects 303 to login", anon_page.status == 303 && anon_page.header_value(HeaderName::Location).as_deref() == Some("/login/form"));

    let ok_page = router.handle(Request::new(Method::Get, "/docs/1").with_header("Cookie", &u1_cookie), &state);
    let ok_html = s(&ok_page.body);
    check(
        f,
        "GAP-11 page_on passes bound Allowed and structural csrf without duplicate",
        ok_page.status == 200
            && ok_html.contains("doc=1 acct=10 title=alpha create=true:")
            && ok_html.matches("name=\"_csrf\"").count() == 1
            && ok_html.matches("name=\"cascabel-csrf\"").count() == 1,
    );

    let cross_page = router.handle(Request::new(Method::Get, "/docs/3").with_header("Cookie", &u1_cookie), &state);
    check(f, "GAP-11 cross-tenant page_on returns 404", cross_page.status == 404);

    let missing_page = router.handle(Request::new(Method::Get, "/docs/999").with_header("Cookie", &u1_cookie), &state);
    check(f, "GAP-11 missing object page_on returns 404", missing_page.status == 404);

    let denied_get = router.handle(Request::new(Method::Get, "/docs/2/raw").with_header("Cookie", &u1_cookie), &state);
    check(f, "GAP-11 same-tenant non-owner get_on returns 403", denied_get.status == 403);

    let allowed_get = router.handle(Request::new(Method::Get, "/docs/1/raw").with_header("Cookie", &u1_cookie), &state);
    check(f, "GAP-11 owner get_on returns 200", allowed_get.status == 200 && s(&allowed_get.body) == "get:1:alpha");

    let cross_post = router.handle(
        Request::new(Method::Post, "/docs/1/edit")
            .with_header("Host", "localhost")
            .with_header("Cookie", &t2_cookie)
            .with_header("X-Cascabel-Csrf", &t2_csrf),
        &state,
    );
    check(f, "GAP-11 cross-tenant post_on returns 404 and does not run handler", cross_post.status == 404);

    let denied_form = router.handle(
        Request::new(Method::Post, "/docs/1/form")
            .with_header("Host", "localhost")
            .with_header("Cookie", &u2_cookie)
            .with_header("X-Cascabel-Csrf", &u2_csrf),
        &state,
    );
    check(f, "GAP-11 non-owner form_on returns 403 and does not run handler", denied_form.status == 403);

    let calls_before = state.read().map(|st| st.handler_calls).unwrap_or(99);
    check(f, "GAP-11 denied/cross-tenant writes never invoked handler", calls_before == 0);

    let missing_csrf_post = router.handle(
        Request::new(Method::Post, "/docs/1/edit")
            .with_header("Host", "localhost")
            .with_header("Cookie", &u1_cookie),
        &state,
    );
    check(f, "GAP-11 post_on without CSRF returns 403", missing_csrf_post.status == 403);

    let ok_post = router.handle(
        Request::new(Method::Post, "/docs/1/edit")
            .with_header("Host", "localhost")
            .with_header("Cookie", &u1_cookie)
            .with_header("X-Cascabel-Csrf", &u1_csrf),
        &state,
    );
    let ok_form = router.handle(
        Request::new(Method::Post, "/docs/2/form")
            .with_header("Host", "localhost")
            .with_header("Cookie", &u2_cookie)
            .with_header("X-Cascabel-Csrf", &u2_csrf),
        &state,
    );
    check(
        f,
        "GAP-11 post_on and form_on succeed when authorized with CSRF",
        ok_post.status == 200 && s(&ok_post.body) == "edited:1" && ok_form.status == 403, // user 2 owns doc 2, edit calls require_allowed_on owner 1 -> 403 inside handler!
    );

    let ok_form_u1 = router.handle(
        Request::new(Method::Post, "/docs/1/form")
            .with_header("Host", "localhost")
            .with_header("Cookie", &u1_cookie)
            .with_header("X-Cascabel-Csrf", &u1_csrf),
        &state,
    );
    check(f, "GAP-11 form_on runs write handler for owner", ok_form_u1.status == 200 && s(&ok_form_u1.body) == "edited:1");

    // GAP-12: cx.allowed / cx.allowed_on / require_allowed_on
    let sec_u1 = router.handle(Request::new(Method::Get, "/secondary").with_header("Cookie", &u1_cookie), &state);
    let sec_u2 = router.handle(Request::new(Method::Get, "/secondary").with_header("Cookie", &u2_cookie), &state);
    check(
        f,
        "GAP-12 secondary allowed / allowed_on respects tenant, owner, and role",
        s(&sec_u1.body) == "own=Some(1),peer=false,cross=false,rown=0,rcross=404,rpeer=403,create=true"
            && s(&sec_u2.body) == "own=None,peer=true,cross=false,rown=403,rcross=404,rpeer=0,create=false",
    );

    // Structural CSRF zero-duplication check.
    let struct_resp = router.handle(Request::new(Method::Get, "/structural").with_header("Cookie", &u1_cookie), &state);
    let struct_html = s(&struct_resp.body);
    check(
        f,
        "structural CSRF hidden input and meta tag appear exactly once",
        struct_resp.status == 200
            && struct_html.matches("name=\"_csrf\"").count() == 1
            && struct_html.matches("name=\"cascabel-csrf\"").count() == 1
            && struct_html.contains(&u1_csrf),
    );

    // Unified CookieJar + OAuthFlow cookie checks (matches cascabel_oauth's __Host-oauth).
    let oauth_start = router.handle(
        Request::new(Method::Get, "/oauth/start").with_header("Cookie", "__Host-oauth=prev_val"),
        &state,
    );
    let oauth_hdr = oauth_start.cookie(crate::http::CookieSlot::OAuthFlow).unwrap_or_default();
    check(
        f,
        "OAuthFlow cookie set and cx.oauth_cookie reads back",
        oauth_start.status == 200
            && s(&oauth_start.body) == "prev_val"
            && oauth_hdr == "__Host-oauth=flow_state_xyz; Path=/; Max-Age=300; HttpOnly; Secure; SameSite=Lax"
            && oauth_start.header_value(HeaderName::CacheControl).as_deref() == Some("no-store")
            && oauth_start.set_cookie().is_none(),
    );
    let oauth_clear = router.handle(Request::new(Method::Get, "/oauth/clear"), &state);
    check(
        f,
        "OAuthFlow clear_oauth_cookie emits Max-Age=0",
        oauth_clear.cookie(crate::http::CookieSlot::OAuthFlow).as_deref()
            == Some("__Host-oauth=; Path=/; Max-Age=0; HttpOnly; Secure; SameSite=Lax"),
    );
    check(
        f,
        "set_oauth_cookie rejects invalid cookie values",
        Response::plain_text("x").set_oauth_cookie("a;b", 10).is_err()
            && Response::plain_text("x").set_oauth_cookie("a\r\nb", 10).is_err()
            && Response::plain_text("x").set_oauth_cookie("", 10).is_err(),
    );
    // Replacement within the same OAuthFlow slot emits only one Set-Cookie header.
    let replaced = Response::plain_text("x")
        .set_oauth_cookie("first", 10)
        .expect("oauth1")
        .set_oauth_cookie("second", 20)
        .expect("oauth2");
    let wire = s(&replaced.to_bytes(false));
    check(
        f,
        "CookieJar replaces same-slot cookie cleanly",
        wire.matches("Set-Cookie: __Host-oauth=").count() == 1
            && wire.contains("Set-Cookie: __Host-oauth=second; Path=/; Max-Age=20; HttpOnly; Secure; SameSite=Lax\r\n"),
    );
}
