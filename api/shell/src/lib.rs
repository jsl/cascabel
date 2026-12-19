//! cascabel_api_shell: Rust-dialect HTTP adapter shell over `cascabel_api`,
//! `cascabel_json`, and `cascabel` (`Request`, `Response`).
//!
//! - `apply_cors` & `handle_preflight`: enforce `CorsPolicy` and `eval_cors` on
//!   HTTP `Request` / `Response` without reflecting untrusted origins.
//! - `TokenStore`, `MemoryTokenStore`, & `authenticate_bearer`: parse Bearer
//!   `csk_<env>_<prefix>_<secret>` headers, look up `TokenRecord` by `(env, prefix)`,
//!   verify via `verify_token`, and return `401` (`WWW-Authenticate: Bearer`) or `403`
//!   JSON errors without leaking the token secret.
//! - `openapi_response` / `try_openapi_response`: serve `application/json` OpenAPI 3.1.0
//!   derived from `ApiDecl`.

pub use cascabel_api::*;

use cascabel::{HeaderName, HeaderValue, Method, Request, Response};
use cascabel_json::{encode, Json, Member};

fn header_val(bytes: &[u8]) -> HeaderValue {
    match HeaderValue::new(bytes) {
        Some(v) => v,
        None => panic!("invalid CORS/API header value"),
    }
}

fn json_text(s: &str) -> Json {
    Json::Str(s.as_bytes().to_vec())
}

fn json_error_response(status: u16, code: &str, message: &str) -> Response {
    let body_val = Json::Object(vec![
        Member { key: b"error".to_vec(), value: json_text(code) },
        Member { key: b"message".to_vec(), value: json_text(message) },
    ]);
    let body = encode(&body_val);
    cascabel_json::dispose(body_val);
    Response::new(status)
        .header(HeaderName::ContentType, header_val(b"application/json"))
        .cache_control("no-store")
        .body(body)
}

fn join_comma_space(items: &[Vec<u8>]) -> Vec<u8> {
    let mut out = Vec::new();
    for (i, item) in items.iter().enumerate() {
        if i > 0 {
            out.extend_from_slice(b", ");
        }
        out.extend_from_slice(item.as_slice());
    }
    out
}

fn add_vary_origin(mut resp: Response) -> Response {
    let vary_key = cascabel::pure::header_name(HeaderName::Vary);
    for (name, val) in resp.headers.iter_mut() {
        if cascabel::pure::header_name(*name) == vary_key {
            let s = String::from_utf8_lossy(val.as_bytes());
            let already = s.split(',').any(|p| p.trim().eq_ignore_ascii_case("origin"));
            if !already {
                let mut combined = val.as_bytes().to_vec();
                combined.extend_from_slice(b", Origin");
                *val = header_val(&combined);
            }
            return resp;
        }
    }
    resp.header(HeaderName::Vary, header_val(b"Origin"))
}

fn apply_cors_headers(mut resp: Response, hdrs: &CorsHeaders, is_preflight: bool) -> Response {
    match &hdrs.allow_origin {
        AllowOrigin::None => {}
        AllowOrigin::Any => {
            resp = resp.extra_header("Access-Control-Allow-Origin", header_val(b"*"));
        }
        AllowOrigin::Exact(orig) => {
            resp = resp.extra_header("Access-Control-Allow-Origin", header_val(orig.as_slice()));
        }
    }
    if hdrs.allow_credentials {
        resp = resp.extra_header("Access-Control-Allow-Credentials", header_val(b"true"));
    }
    if is_preflight {
        if !hdrs.allow_methods.is_empty() {
            let joined = join_comma_space(&hdrs.allow_methods);
            resp = resp.extra_header("Access-Control-Allow-Methods", header_val(&joined));
        }
        if !hdrs.allow_headers.is_empty() {
            let joined = join_comma_space(&hdrs.allow_headers);
            resp = resp.extra_header("Access-Control-Allow-Headers", header_val(&joined));
        }
        if let Some(max_age) = hdrs.max_age_secs {
            let text = max_age.to_string();
            resp = resp.extra_header("Access-Control-Max-Age", header_val(text.as_bytes()));
        }
    } else if !hdrs.expose_headers.is_empty() {
        let joined = join_comma_space(&hdrs.expose_headers);
        resp = resp.extra_header("Access-Control-Expose-Headers", header_val(&joined));
    }
    if hdrs.vary_origin {
        resp = add_vary_origin(resp);
    }
    resp
}

enum SingleHeader<'a> {
    Missing,
    Single(&'a str),
    Ambiguous,
}

fn single_header<'a>(req: &'a Request, target: &str) -> SingleHeader<'a> {
    let mut found: Option<&'a str> = None;
    for (k, v) in req.headers.iter() {
        if k.eq_ignore_ascii_case(target) {
            if found.is_some() {
                return SingleHeader::Ambiguous;
            }
            found = Some(v.as_str());
        }
    }
    match found {
        Some(v) => SingleHeader::Single(v),
        None => SingleHeader::Missing,
    }
}

fn collect_preflight_headers(req: &Request) -> Result<Option<Vec<Vec<u8>>>, ()> {
    let mut joined: Vec<u8> = Vec::new();
    let mut has_any = false;
    for (k, v) in req.headers.iter() {
        if k.eq_ignore_ascii_case("access-control-request-headers") {
            if has_any {
                if joined.len() + 1 + v.len() > MAX_PREFLIGHT_HEADERS_BYTES {
                    return Err(());
                }
                joined.push(b',');
                joined.extend_from_slice(v.as_bytes());
            } else {
                has_any = true;
                if v.len() > MAX_PREFLIGHT_HEADERS_BYTES {
                    return Err(());
                }
                joined.extend_from_slice(v.as_bytes());
            }
        }
    }
    if !has_any {
        return Ok(None);
    }
    match parse_request_headers(&joined) {
        Some(list) => Ok(Some(list)),
        None => Err(()),
    }
}

fn preflight_denied_response(policy: &CorsPolicy) -> Response {
    let mut resp = json_error_response(403, "cors_preflight_denied", "CORS preflight denied");
    if policy.allow_credentials() || !policy.allow_any_origin() {
        resp = add_vary_origin(resp);
    }
    resp
}

/// Handles a CORS preflight (`OPTIONS` + `Access-Control-Request-Method`).
///
/// Returns `None` for non-preflight requests, `Some(204 No Content)` with CORS
/// headers for an allowed preflight, and `Some(403 Forbidden)` for a denied preflight.
pub fn handle_preflight(policy: &CorsPolicy, req: &Request) -> Option<Response> {
    if req.method != Method::Options {
        return None;
    }
    let req_method = match single_header(req, "access-control-request-method") {
        SingleHeader::Missing => return None,
        SingleHeader::Ambiguous => return Some(preflight_denied_response(policy)),
        SingleHeader::Single(m) => m,
    };
    let origin_opt = match single_header(req, "origin") {
        SingleHeader::Single(o) => Some(o.as_bytes()),
        SingleHeader::Missing | SingleHeader::Ambiguous => None,
    };
    let req_headers = match collect_preflight_headers(req) {
        Ok(h) => h,
        Err(()) => return Some(preflight_denied_response(policy)),
    };
    let decision = eval_cors(
        policy,
        origin_opt,
        b"OPTIONS",
        Some(req_method.as_bytes()),
        req_headers.as_deref(),
    );
    match decision {
        CorsDecision::PreflightAllowed(hdrs) => {
            Some(apply_cors_headers(Response::new(204), &hdrs, true))
        }
        CorsDecision::PreflightDenied | CorsDecision::NoCors { .. } | CorsDecision::Allow(_) => {
            Some(preflight_denied_response(policy))
        }
    }
}

/// Applies `CorsPolicy` headers to a non-preflight `Response`.
pub fn apply_cors(policy: &CorsPolicy, req: &Request, resp: Response) -> Response {
    let origin_opt = match single_header(req, "origin") {
        SingleHeader::Single(o) => Some(o.as_bytes()),
        SingleHeader::Missing | SingleHeader::Ambiguous => None,
    };
    let decision = eval_cors(policy, origin_opt, req.method.as_str().as_bytes(), None, None);
    match decision {
        CorsDecision::Allow(hdrs) => apply_cors_headers(resp, &hdrs, false),
        CorsDecision::PreflightAllowed(hdrs) => apply_cors_headers(resp, &hdrs, true),
        CorsDecision::NoCors { vary_origin } => {
            if vary_origin {
                add_vary_origin(resp)
            } else {
                resp
            }
        }
        CorsDecision::PreflightDenied => {
            if policy.allow_credentials() || !policy.allow_any_origin() {
                add_vary_origin(resp)
            } else {
                resp
            }
        }
    }
}

// ---------------------------------------------------------------------------
// Bearer token store & HTTP authenticator
// ---------------------------------------------------------------------------

/// Lookup store for Bearer API token records indexed by `(env, prefix)`.
pub trait TokenStore {
    fn lookup_by_prefix(&self, env: &[u8], prefix: &[u8]) -> Option<TokenRecord>;
}

/// Simple in-memory `TokenStore` for applications and tests.
pub struct MemoryTokenStore {
    records: Vec<TokenRecord>,
}

impl MemoryTokenStore {
    pub fn new() -> MemoryTokenStore {
        MemoryTokenStore { records: Vec::new() }
    }

    pub fn insert(&mut self, record: TokenRecord) {
        self.records.push(record);
    }

    pub fn revoke(&mut self, token_id: u64) -> bool {
        let mut revoked_any = false;
        for rec in self.records.iter_mut() {
            if rec.token_id == token_id {
                rec.revoked = true;
                revoked_any = true;
            }
        }
        revoked_any
    }
}

impl TokenStore for MemoryTokenStore {
    fn lookup_by_prefix(&self, env: &[u8], prefix: &[u8]) -> Option<TokenRecord> {
        for rec in self.records.iter() {
            if rec.env.as_slice() == env && rec.prefix.as_slice() == prefix {
                return Some(rec.clone());
            }
        }
        None
    }
}

fn unauthorized_response(code: &str, message: &str) -> Response {
    json_error_response(401, code, message)
        .extra_header("WWW-Authenticate", header_val(b"Bearer"))
}

fn insufficient_scope_response() -> Response {
    json_error_response(403, "insufficient_scope", "insufficient token scope")
        .extra_header("WWW-Authenticate", header_val(b"Bearer error=\"insufficient_scope\""))
}

/// Authenticates an HTTP request using `Authorization: Bearer csk_<env>_<prefix>_<secret>`.
///
/// Returns `Ok(ApiPrincipal)` only when `verify_token` succeeds for `now_ms` and
/// `required_scopes`. Otherwise returns `401 Unauthorized` (with `WWW-Authenticate: Bearer`)
/// or `403 Forbidden` (on `TokenError::InsufficientScope`), never leaking the secret.
pub fn authenticate_bearer<S: TokenStore>(
    req: &Request,
    store: &S,
    now_ms: u64,
    required_scopes: u64,
) -> Result<ApiPrincipal, Response> {
    let auth_raw = match single_header(req, "authorization") {
        SingleHeader::Missing => {
            return Err(unauthorized_response(
                TokenError::MissingHeader.code(),
                TokenError::MissingHeader.message(),
            ));
        }
        SingleHeader::Ambiguous => {
            return Err(unauthorized_response(
                "ambiguous_authorization",
                "multiple Authorization headers",
            ));
        }
        SingleHeader::Single(v) => v,
    };

    let parsed = match parse_bearer(auth_raw.as_bytes()) {
        Ok(p) => p,
        Err(err) => return Err(unauthorized_response(err.code(), err.message())),
    };

    let record = match store.lookup_by_prefix(parsed.env(), parsed.prefix()) {
        Some(rec) => rec,
        None => {
            return Err(unauthorized_response(
                TokenError::InvalidSecret.code(),
                TokenError::InvalidSecret.message(),
            ));
        }
    };

    match verify_token(&parsed, &record, now_ms, required_scopes) {
        Ok(principal) => Ok(principal),
        Err(TokenError::InsufficientScope) => Err(insufficient_scope_response()),
        Err(err) => Err(unauthorized_response(err.code(), err.message())),
    }
}

// ---------------------------------------------------------------------------
// OpenAPI 3.1 HTTP response
// ---------------------------------------------------------------------------

/// Serves the OpenAPI 3.1.0 JSON document derived from `decl`.
pub fn openapi_response(decl: &ApiDecl) -> Response {
    let body = render_openapi(decl);
    Response::new(200)
        .header(HeaderName::ContentType, header_val(b"application/json"))
        .body(body)
}

/// Validates `decl` and serves the OpenAPI 3.1.0 JSON document on success.
pub fn try_openapi_response(decl: &ApiDecl) -> Result<Response, ApiError> {
    decl.validate()?;
    Ok(openapi_response(decl))
}
