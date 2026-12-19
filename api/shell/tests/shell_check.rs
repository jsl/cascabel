//! Self-checks for `cascabel_api_shell` (CORS adapters, Bearer authentication, OpenAPI HTTP response).

use cascabel::{HeaderName, Method, Request, Response};
use cascabel_api_shell::{
    apply_cors, authenticate_bearer, handle_preflight, openapi_response, try_openapi_response,
    ApiDecl, ApiError, CorsPolicy, EndpointDecl, FieldDecl, FieldType, HttpMethod,
    MemoryTokenStore, TokenRecord,
};
use cascabel_json::{decode, dispose, Json};

struct Runner {
    checks: usize,
    failed: usize,
}

impl Runner {
    fn new() -> Runner {
        Runner { checks: 0, failed: 0 }
    }

    fn check(&mut self, name: &str, ok: bool) {
        self.checks += 1;
        if !ok {
            self.failed += 1;
            eprintln!("FAIL: {}", name);
        }
    }
}

fn test_cors_shell(r: &mut Runner) {
    let policy = CorsPolicy::build(
        &[b"https://app.example.com".to_vec()],
        false,
        &[b"GET".to_vec(), b"POST".to_vec()],
        &[b"Authorization".to_vec(), b"Content-Type".to_vec()],
        &[b"X-Request-Id".to_vec()],
        true,
        600,
    )
    .ok()
    .unwrap();

    // Non-preflight request returns None from handle_preflight
    let get_req = Request::new(Method::Get, "/v1/items").with_header("Origin", "https://app.example.com");
    r.check("GET is not preflight", handle_preflight(&policy, &get_req).is_none());

    // apply_cors on trusted origin
    let resp = apply_cors(&policy, &get_req, Response::plain_text("ok"));
    r.check(
        "apply_cors sets exact origin",
        resp.header_named("Access-Control-Allow-Origin").as_deref() == Some("https://app.example.com"),
    );
    r.check(
        "apply_cors sets credentials",
        resp.header_named("Access-Control-Allow-Credentials").as_deref() == Some("true"),
    );
    r.check(
        "apply_cors sets expose-headers",
        resp.header_named("Access-Control-Expose-Headers").as_deref() == Some("X-Request-Id"),
    );
    r.check(
        "apply_cors sets Vary: Origin",
        resp.header_value(HeaderName::Vary).as_deref() == Some("Origin"),
    );

    // apply_cors on untrusted origin never reflects and still sets Vary: Origin
    let evil_req = Request::new(Method::Get, "/v1/items").with_header("Origin", "https://evil.example");
    let evil_resp = apply_cors(&policy, &evil_req, Response::plain_text("ok"));
    r.check(
        "apply_cors omits allow-origin for untrusted",
        evil_resp.header_named("Access-Control-Allow-Origin").is_none(),
    );
    r.check(
        "apply_cors sets Vary: Origin for untrusted",
        evil_resp.header_value(HeaderName::Vary).as_deref() == Some("Origin"),
    );

    // Allowed preflight -> 204 No Content
    let preflight_ok = Request::new(Method::Options, "/v1/items")
        .with_header("Origin", "https://app.example.com")
        .with_header("Access-Control-Request-Method", "POST")
        .with_header("Access-Control-Request-Headers", "authorization, content-type");
    let pre_resp = handle_preflight(&policy, &preflight_ok).unwrap();
    r.check("allowed preflight status 204", pre_resp.status == 204);
    r.check(
        "preflight Allow-Origin",
        pre_resp.header_named("Access-Control-Allow-Origin").as_deref() == Some("https://app.example.com"),
    );
    r.check(
        "preflight Allow-Methods",
        pre_resp.header_named("Access-Control-Allow-Methods").as_deref() == Some("GET, POST"),
    );
    r.check(
        "preflight Allow-Headers",
        pre_resp.header_named("Access-Control-Allow-Headers").as_deref()
            == Some("Authorization, Content-Type"),
    );
    r.check(
        "preflight Max-Age",
        pre_resp.header_named("Access-Control-Max-Age").as_deref() == Some("600"),
    );

    // Denied preflight (undeclared method) -> 403 Forbidden
    let preflight_bad_m = Request::new(Method::Options, "/v1/items")
        .with_header("Origin", "https://app.example.com")
        .with_header("Access-Control-Request-Method", "DELETE");
    let bad_m_resp = handle_preflight(&policy, &preflight_bad_m).unwrap();
    r.check("denied preflight status 403", bad_m_resp.status == 403);
    r.check(
        "denied preflight emits no Allow-Origin",
        bad_m_resp.header_named("Access-Control-Allow-Origin").is_none(),
    );

    // Denied preflight (duplicate Origin header fails closed) -> 403 Forbidden
    let preflight_dup_orig = Request::new(Method::Options, "/v1/items")
        .with_header("Origin", "https://app.example.com")
        .with_header("Origin", "https://evil.example")
        .with_header("Access-Control-Request-Method", "GET");
    let dup_orig_resp = handle_preflight(&policy, &preflight_dup_orig).unwrap();
    r.check("duplicate Origin preflight -> 403", dup_orig_resp.status == 403);
}

fn test_bearer_shell(r: &mut Runner) {
    const SCOPE_READ: u64 = 1 << 0;
    const SCOPE_WRITE: u64 = 1 << 1;

    let secret = b"0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef";
    let mut store = MemoryTokenStore::new();
    store.insert(TokenRecord::from_raw_secret(
        101,
        55,
        b"live",
        b"ab12cd34",
        secret,
        SCOPE_READ,
        50_000,
        false,
    ));

    let good_header =
        "Bearer csk_live_ab12cd34_0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef";
    let good_req = Request::new(Method::Get, "/v1/items").with_header("Authorization", good_header);

    let principal = authenticate_bearer(&good_req, &store, 10_000, SCOPE_READ).ok().unwrap();
    r.check("auth tenant_id 101", principal.tenant_id() == 101);
    r.check("auth token_id 55", principal.token_id() == 55);

    // Missing Authorization -> 401 + WWW-Authenticate: Bearer
    let missing_req = Request::new(Method::Get, "/v1/items");
    let missing_resp = authenticate_bearer(&missing_req, &store, 10_000, SCOPE_READ).err().unwrap();
    r.check("missing auth -> 401", missing_resp.status == 401);
    r.check(
        "missing auth -> WWW-Authenticate: Bearer",
        missing_resp.header_named("WWW-Authenticate").as_deref() == Some("Bearer"),
    );

    // Insufficient scope -> 403 Forbidden
    let scope_resp = authenticate_bearer(&good_req, &store, 10_000, SCOPE_READ | SCOPE_WRITE).err().unwrap();
    r.check("insufficient scope -> 403", scope_resp.status == 403);

    // Wrong secret -> 401, response body NEVER leaks secret
    let bad_secret =
        "Bearer csk_live_ab12cd34_deadbeefdeadbeefdeadbeefdeadbeefdeadbeefdeadbeefdeadbeefdeadbeef";
    let bad_req = Request::new(Method::Get, "/v1/items").with_header("Authorization", bad_secret);
    let bad_resp = authenticate_bearer(&bad_req, &store, 10_000, SCOPE_READ).err().unwrap();
    r.check("wrong secret -> 401", bad_resp.status == 401);
    let body_text = String::from_utf8_lossy(&bad_resp.body);
    r.check("wrong secret body does not leak secret", !body_text.contains("deadbeef"));

    // Revoked token -> 401
    r.check("revoke returns true", store.revoke(55));
    let rev_resp = authenticate_bearer(&good_req, &store, 10_000, SCOPE_READ).err().unwrap();
    r.check("revoked token -> 401", rev_resp.status == 401);
}

fn test_openapi_shell(r: &mut Runner) {
    let ep = EndpointDecl::new(
        HttpMethod::Get,
        b"/v1/items",
        b"List items",
        b"listItems",
        1,
        vec![],
        vec![FieldDecl::new(b"id", FieldType::Integer, true, b"Item ID")],
    );
    let decl = ApiDecl::new(b"Demo API", b"1.0.0", vec![ep]);
    let resp = openapi_response(&decl);
    r.check("openapi_response status 200", resp.status == 200);
    r.check(
        "openapi_response Content-Type application/json",
        resp.header_value(HeaderName::ContentType).as_deref() == Some("application/json"),
    );
    let decoded = decode(&resp.body).ok().unwrap();
    let is_obj = matches!(decoded, Json::Object(_));
    r.check("openapi_response body is valid JSON object", is_obj);
    dispose(decoded);

    r.check("try_openapi_response ok", try_openapi_response(&decl).is_ok());
    let bad_decl = ApiDecl::new(b"", b"1.0.0", vec![]);
    r.check("try_openapi_response rejects invalid", try_openapi_response(&bad_decl).err() == Some(ApiError::EmptyTitle));
}

fn main() {
    let mut r = Runner::new();
    test_cors_shell(&mut r);
    test_bearer_shell(&mut r);
    test_openapi_shell(&mut r);
    println!("api_shell self-check: {} checks, {} failed", r.checks, r.failed);
    if r.failed > 0 {
        std::process::exit(1);
    }
}
