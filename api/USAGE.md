# cascabel_api: usage for agents

Public JSON API layer primitives: fail-closed CORS declarations and non-reflection
evaluation, scoped `csk_<env>_<prefix>_<secret>` Bearer API tokens, and single-source
`ApiDecl` -> OpenAPI 3.1.0 JSON rendering.

Crates:
- `cascabel_api` (pure plain Rattle, proved): `CorsPolicy`, `CorsDecision`, `AllowOrigin`,
  `CorsHeaders`, `eval_cors`, `parse_request_headers`, `ParsedBearer`, `TokenRecord`,
  `ApiPrincipal`, `parse_bearer`, `verify_token`, `verify_token_against_digest`,
  `hash_token_secret`, `ApiDecl`, `EndpointDecl`, `FieldDecl`, `FieldType`, `HttpMethod`,
  `render_openapi`, `ApiError`, `TokenError`.
- `cascabel_api_shell` (Rust dialect, proved safe): `apply_cors`, `handle_preflight`,
  `TokenStore`, `MemoryTokenStore`, `authenticate_bearer`, `openapi_response`,
  `try_openapi_response`.

## Key guarantees

| Primitive | Enforcement | Notes |
|---|---|---|
| `allow_credentials && allow_any_origin` refused | Proved (`CorsPolicy::build`) | Always returns `Err(ApiError::WildcardWithCredentials)`; ghost invariant on `CorsPolicy`. |
| Untrusted `Origin` never reflected | Proved (`eval_cors`) | Emits `AllowOrigin::Exact(orig)` iff `orig` is in `policy.allowed_origins`; `*` only when `allow_any_origin && !allow_credentials`. |
| `allow_credentials` always sets `Vary: Origin` | Proved (`eval_cors`) | And never emits `*`. |
| Preflight refuses undeclared methods/headers | Proved (`eval_cors`) | Returns `CorsDecision::PreflightDenied` (`403` in `handle_preflight`). |
| `ApiPrincipal` only from `verify_token` | Types + Proved (`verify_token`) | Private fields; `Ok` iff `!revoked`, `now_ms < expires_at_ms`, `(scopes & required) == required`, env/prefix match, and `ct_eq(sha256(secret), secret_hash)`. |
| `TokenError` leaks no secret | Types | Unit enum with static `code()` and `message()`. |
| `ApiDecl::validate` refuses invalid/duplicate APIs | Proved (`ApiDecl::validate`) | Refuses empty title/version, control bytes, paths not starting with `/`, duplicate fields, duplicate `(method, path)`. |
| OpenAPI 3.1.0 JSON safe by construction | Proved total + Tested (`cascabel_json::decode`) | Uses `cascabel_core::push_json_string` for all dynamic strings; groups endpoints by path. |

## A complete example

This is `examples/minimal.rs`; `check-with-rattle.sh` builds and runs it and checks this
block matches byte for byte.

```rust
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
```

Expected output:

```
preflight=204 denied_preflight=403 auth_ok=true scope_denied=403 openapi_paths=2
```
