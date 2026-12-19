// The example in ../USAGE.md, built and run by ../check-with-rattle.sh (which also checks
// that USAGE.md shows exactly this file).
use cascabel::{Method, Request, Response};
use cascabel_api_shell::{
    apply_cors, authenticate_bearer, handle_preflight, openapi_response, ApiDecl, CorsPolicy,
    EndpointDecl, FieldDecl, FieldType, HttpMethod, MemoryTokenStore, TokenRecord,
};
use cascabel_json::{decode, dispose, Json};

fn count_openapi_paths(body: &[u8]) -> usize {
    let val = decode(body).ok().unwrap();
    let mut n = 0;
    if let Json::Object(top) = &val {
        for m in top {
            if m.key == b"paths" {
                if let Json::Object(ps) = &m.value {
                    n = ps.len();
                }
            }
        }
    }
    dispose(val);
    n
}

fn main() {
    // 1. Declare strict CORS policy (credentials + explicit origin, never wildcard).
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

    let pre_ok = Request::new(Method::Options, "/v1/items")
        .with_header("Origin", "https://app.example.com")
        .with_header("Access-Control-Request-Method", "POST")
        .with_header("Access-Control-Request-Headers", "Authorization");
    let preflight_status = handle_preflight(&policy, &pre_ok).unwrap().status;

    let pre_bad = Request::new(Method::Options, "/v1/items")
        .with_header("Origin", "https://evil.example.com")
        .with_header("Access-Control-Request-Method", "POST");
    let denied_preflight_status = handle_preflight(&policy, &pre_bad).unwrap().status;

    // 2. Register a scoped Bearer token and authenticate a request.
    const SCOPE_READ: u64 = 1 << 0;
    const SCOPE_WRITE: u64 = 1 << 1;

    let mut store = MemoryTokenStore::new();
    store.insert(TokenRecord::from_raw_secret(
        42,
        1,
        b"live",
        b"ab12cd34",
        b"0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef",
        SCOPE_READ,
        9_999_999,
        false,
    ));

    let api_req = Request::new(Method::Get, "/v1/items")
        .with_header("Origin", "https://app.example.com")
        .with_header(
            "Authorization",
            "Bearer csk_live_ab12cd34_0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef",
        );
    let auth_ok = authenticate_bearer(&api_req, &store, 1_000, SCOPE_READ).is_ok();
    let scope_denied_status = authenticate_bearer(&api_req, &store, 1_000, SCOPE_WRITE)
        .err()
        .unwrap()
        .status;
    let _cors_resp = apply_cors(&policy, &api_req, Response::plain_text("[]"));

    // 3. Declare the API once and derive OpenAPI 3.1.0 JSON.
    let decl = ApiDecl::new(
        b"Widgets API",
        b"1.0.0",
        vec![
            EndpointDecl::new(
                HttpMethod::Get,
                b"/v1/items",
                b"List items",
                b"listItems",
                SCOPE_READ,
                vec![],
                vec![FieldDecl::new(b"id", FieldType::Integer, true, b"Item ID")],
            ),
            EndpointDecl::new(
                HttpMethod::Post,
                b"/v1/items",
                b"Create item",
                b"createItem",
                SCOPE_WRITE,
                vec![FieldDecl::new(b"name", FieldType::String, true, b"Item name")],
                vec![FieldDecl::new(b"id", FieldType::Integer, true, b"Created ID")],
            ),
            EndpointDecl::new(
                HttpMethod::Get,
                b"/v1/health",
                b"Health check",
                b"health",
                0,
                vec![],
                vec![FieldDecl::new(b"ok", FieldType::Boolean, true, b"Healthy")],
            ),
        ],
    );
    decl.validate().ok().unwrap();
    let spec_resp = openapi_response(&decl);
    let openapi_paths = count_openapi_paths(&spec_resp.body);

    println!(
        "preflight={} denied_preflight={} auth_ok={} scope_denied={} openapi_paths={}",
        preflight_status, denied_preflight_status, auth_ok, scope_denied_status, openapi_paths
    );
}
