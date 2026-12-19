use cascabel::cascabel_authz::{Allowed, Hmac};
use cascabel::view::href;
use cascabel::{
    root, Access, Cx, Error, Guard, Method, Object, PolicyDecl, Request,
    Response, Route1, Router, SessionConfig, Who,
};
use cascabel_endpoints::Endpoints;
use std::sync::RwLock;

fn item() -> Route1<u64> { root().lit("moved").param("id") }
fn show(cx: &Cx, _: &()) -> Result<Response, Error> {
    Ok(Response::new(200).body(item().arg(cx)?.to_string().into_bytes()))
}
fn locate_doc(cx: &Cx, _: &()) -> Result<Option<Object>, Error> {
    let id = root().lit("docs").param("id").arg(cx)?;
    match id {
        1 => Ok(Some(Object::new(1, 10, 1))),
        2 => Ok(Some(Object::new(2, 20, 99))),
        _ => Ok(None),
    }
}
fn sign_in_doc(cx: &Cx, _: &()) -> Result<Response, Error> {
    let cookie = cx.start_session(1, 10, "member")?;
    Ok(Response::see_other(&href("/")).with_session(cookie))
}
fn read_doc(_cx: &Cx, _: &(), allowed: &Allowed) -> Result<Response, Error> {
    Ok(Response::plain_text(&format!("read:{}", allowed.object())))
}
fn write_doc(_cx: &Cx, _: &mut (), allowed: &Allowed, _o: &mut cascabel::Outbox) -> Result<Response, Error> {
    Ok(Response::new(201).body(format!("wrote:{}", allowed.object()).into_bytes()))
}
fn render_edit_form(cx: &Cx, _: &(), _allowed: &Allowed) -> Result<Response, Error> {
    let form = cx.post_form(&href("/docs/1/edit"), vec![]);
    Ok(Response::html(form))
}

fn main() {
    let endpoints = Endpoints::new(Router::<()>::public());
    let (endpoints, view) = endpoints.get("view", item(), show).unwrap();
    let (endpoints, update) = endpoints.post("edit", item(), |_, _| Ok(Response::new(201))).unwrap();
    let (endpoints, inspect) = endpoints.inspect("preview", root().lit("preview"), |_, _| Ok(Response::new(200))).unwrap();
    let endpoints = endpoints.external("docs", "https://example.org/docs").unwrap();
    let (app, manifest) = endpoints.finish().unwrap();
    assert!(manifest[1] == "edit POST write /moved/{id} public");
    assert!(manifest[2] == "preview POST read /preview public");
    assert!(inspect.action(()).as_bytes() == b"/preview");
    let href_link = view.href(42);
    let path = String::from_utf8_lossy(href_link.as_bytes());
    let req = Request::new(Method::Get, &path).with_header("Host", "localhost");
    let result = app.router().handle(req, &RwLock::new(()));
    assert!(result.status == 200 && result.body == b"42");
    let cx = Cx::new(Request::new(Method::Get, "/"), vec![]);
    let form = update.form(&cx, 42, vec![]);
    assert!(String::from_utf8_lossy(form.as_bytes()).contains("/moved/42"));
    let endpoints = Endpoints::new(Router::<()>::public());
    let (endpoints, _) = endpoints.get("view", item(), show).unwrap();
    assert!(endpoints.get("duplicate", item(), show).is_err());

    // GAP-11 on Endpoints (`read_on`, `write_on`, `form_on`) and structural CSRF in Destination::form.
    let policy = PolicyDecl::new()
        .roles(&["member"])
        .resource("doc", &["view", "edit"])
        .allow("doc", "view", Who::Owner)
        .allow("doc", "edit", Who::Owner);
    let access = Access::new(
        policy,
        SessionConfig::new(Hmac::new(b"endpoints gap11 test key 32 bytes!!"), 3600),
    )
    .unwrap();
    let doc_route: Route1<u64> = root().lit("docs").param("id");
    let doc_edit: Route1<u64> = root().lit("docs").param("id").lit("edit");
    let doc_form_route: Route1<u64> = root().lit("docs").param("id").lit("form");
    let doc_page_route: Route1<u64> = root().lit("docs").param("id").lit("page");
    let ep = Endpoints::new(Router::<()>::secure(access));
    let (ep, _) = ep.inspect("login", root().lit("login"), sign_in_doc).unwrap();
    let (ep, _doc_read) = ep.read_on("doc_read", doc_route, Guard::new("doc", "view"), locate_doc, read_doc).unwrap();
    let (ep, doc_save) = ep.write_on("doc_write", doc_edit, Guard::new("doc", "edit"), locate_doc, write_doc).unwrap();
    let (ep, doc_form_ep) = ep.form_on("doc_form", doc_form_route, Guard::new("doc", "edit"), locate_doc, write_doc).unwrap();
    let (ep, _) = ep.read_on("doc_edit_page", doc_page_route, Guard::new("doc", "view"), locate_doc, render_edit_form).unwrap();
    let (secured, sec_manifest) = ep.finish().unwrap();
    assert!(sec_manifest.iter().any(|r| r == "doc_write POST write /docs/{id}/edit doc.edit (on the object)"));
    assert!(sec_manifest.iter().any(|r| r == "doc_form POST write /docs/{id}/form doc.edit (on the object)"));

    let state = RwLock::new(());
    let login_resp = secured.router().handle(Request::new(Method::Post, "/login").with_header("Host", "localhost"), &state);
    let sess = login_resp.set_cookie().and_then(|v| v.split(';').next().map(|s| s.to_string())).unwrap();
    let csrf = secured
        .router()
        .access()
        .and_then(|a| a.identify(&Request::new(Method::Get, "/").with_header("Cookie", &sess), cascabel::access::now_seconds()).map(|i| a.csrf_token(&i)))
        .unwrap();

    let ok_read = secured.router().handle(Request::new(Method::Get, "/docs/1").with_header("Cookie", &sess), &state);
    assert!(ok_read.status == 200 && ok_read.body == b"read:1");
    let cross_read = secured.router().handle(Request::new(Method::Get, "/docs/2").with_header("Cookie", &sess), &state);
    assert!(cross_read.status == 404);
    let ok_write = secured.router().handle(
        Request::new(Method::Post, &String::from_utf8_lossy(doc_save.route().href(&1).as_bytes()))
            .with_header("Host", "localhost")
            .with_header("Cookie", &sess)
            .with_header("X-Cascabel-Csrf", &csrf),
        &state,
    );
    assert!(ok_write.status == 201 && ok_write.body == b"wrote:1");
    let ok_form = secured.router().handle(
        Request::new(Method::Post, &String::from_utf8_lossy(doc_form_ep.route().href(&1).as_bytes()))
            .with_header("Host", "localhost")
            .with_header("Cookie", &sess)
            .with_header("X-Cascabel-Csrf", &csrf),
        &state,
    );
    assert!(ok_form.status == 201 && ok_form.body == b"wrote:1");
    let page = secured.router().handle(Request::new(Method::Get, "/docs/1/page").with_header("Cookie", &sess), &state);
    let page_html = String::from_utf8_lossy(&page.body);
    assert!(page.status == 200 && page_html.matches("name=\"_csrf\"").count() == 1);

    let access_ref = secured.router().access().unwrap().clone();
    let ident = access_ref.identify(&Request::new(Method::Get, "/").with_header("Cookie", &sess), cascabel::access::now_seconds()).unwrap();
    let expected_token = access_ref.csrf_token(&ident);
    assert!(page_html.contains(&expected_token));

    let anon_cx = Cx::new(Request::new(Method::Get, "/"), vec![]);
    let anon_form = doc_save.form(&anon_cx, 1, vec![]);
    assert!(!String::from_utf8_lossy(anon_form.as_bytes()).contains("_csrf"));

    for entry in manifest { println!("{}", entry); }
}
