//! Self-checks for `cascabel_api` (pure crate), including decoding rendered
//! OpenAPI 3.1.0 JSON via `cascabel_json::decode`.

use cascabel_api::{
    eval_cors, hash_token_secret, is_valid_api_path, is_valid_header_name, is_valid_method,
    is_valid_origin, parse_bearer, parse_request_headers, render_openapi, verify_token,
    verify_token_against_digest, AllowOrigin, ApiDecl, ApiError, CorsDecision, CorsPolicy,
    EndpointDecl, FieldDecl, FieldType, HttpMethod, TokenError, TokenRecord,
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

fn bvec(s: &[u8]) -> Vec<u8> {
    s.to_vec()
}

fn json_field<'a>(val: &'a Json, key: &[u8]) -> Option<&'a Json> {
    match val {
        Json::Object(members) => {
            for m in members {
                if m.key.as_slice() == key {
                    return Some(&m.value);
                }
            }
            None
        }
        _ => None,
    }
}

fn json_str_eq(val: &Json, expected: &[u8]) -> bool {
    match val {
        Json::Str(bytes) => bytes.as_slice() == expected,
        _ => false,
    }
}

fn test_cors(r: &mut Runner) {
    let origins = vec![bvec(b"https://app.example.com"), bvec(b"http://localhost:3000")];
    let methods = vec![bvec(b"GET"), bvec(b"POST")];
    let allow_hdrs = vec![bvec(b"Authorization"), bvec(b"Content-Type")];
    let expose_hdrs = vec![bvec(b"X-Request-Id")];

    // Fail-closed startup: wildcard + credentials MUST be refused.
    let bad_wc = CorsPolicy::build(&[], true, &methods, &allow_hdrs, &expose_hdrs, true, 600);
    r.check("wildcard+credentials refused", bad_wc == Err(ApiError::WildcardWithCredentials));

    // Wildcard without credentials is allowed.
    let wc_ok = CorsPolicy::build(&[], true, &methods, &allow_hdrs, &expose_hdrs, false, 600);
    r.check("wildcard without credentials ok", wc_ok.is_ok());

    // Origin syntax checks.
    r.check("valid https origin", is_valid_origin(b"https://app.example.com"));
    r.check("valid http port origin", is_valid_origin(b"http://127.0.0.1:8080"));
    r.check("valid ipv6 origin", is_valid_origin(b"http://[::1]:3000"));
    r.check("reject ftp scheme", !is_valid_origin(b"ftp://example.com"));
    r.check("reject bare wildcard", !is_valid_origin(b"*"));
    r.check("reject wildcard subdomain", !is_valid_origin(b"https://*.example.com"));
    r.check("reject trailing slash", !is_valid_origin(b"https://example.com/"));
    r.check("reject path", !is_valid_origin(b"https://example.com/api"));
    r.check("reject query", !is_valid_origin(b"https://example.com?x=1"));
    r.check("reject fragment", !is_valid_origin(b"https://example.com#top"));
    r.check("reject userinfo", !is_valid_origin(b"https://user@example.com"));
    r.check("reject CR/LF", !is_valid_origin(b"https://example.com\r\n"));
    r.check("reject space", !is_valid_origin(b"https://example.com "));
    r.check("reject port 0", !is_valid_origin(b"https://example.com:0"));
    r.check("reject port >65535", !is_valid_origin(b"https://example.com:70000"));
    r.check("reject empty port", !is_valid_origin(b"https://example.com:"));
    r.check("reject unclosed ipv6", !is_valid_origin(b"http://[::1:3000"));

    r.check(
        "build rejects bad origin",
        CorsPolicy::build(&[bvec(b"https://evil.com/path")], false, &methods, &allow_hdrs, &[], false, 0)
            == Err(ApiError::InvalidOrigin),
    );
    r.check(
        "build rejects lowercase method",
        CorsPolicy::build(&origins, false, &[bvec(b"get")], &allow_hdrs, &[], false, 0)
            == Err(ApiError::InvalidCorsMethod),
    );
    r.check(
        "build rejects wildcard header",
        CorsPolicy::build(&origins, false, &methods, &[bvec(b"*")], &[], false, 0)
            == Err(ApiError::InvalidCorsHeader),
    );
    r.check("valid method GET", is_valid_method(b"GET"));
    r.check("valid header X-Request-Id", is_valid_header_name(b"X-Request-Id"));

    // Build strict credentials policy.
    let policy = CorsPolicy::build(&origins, false, &methods, &allow_hdrs, &expose_hdrs, true, 300).ok().unwrap();

    // Untrusted origin is NEVER reflected.
    let untrusted = eval_cors(&policy, Some(b"https://evil.example.com"), b"GET", None, None);
    r.check("untrusted origin -> NoCors vary=true", untrusted == CorsDecision::NoCors { vary_origin: true });

    // No origin -> NoCors vary=true (credentials policy).
    let no_orig = eval_cors(&policy, None, b"GET", None, None);
    r.check("no origin -> NoCors vary=true", no_orig == CorsDecision::NoCors { vary_origin: true });

    // Trusted origin -> Allow(Exact, credentials=true, vary_origin=true).
    let allowed = eval_cors(&policy, Some(b"https://app.example.com"), b"GET", None, None);
    match allowed {
        CorsDecision::Allow(h) => {
            r.check("allowed exact origin", h.allow_origin == AllowOrigin::Exact(bvec(b"https://app.example.com")));
            r.check("allowed credentials true", h.allow_credentials);
            r.check("allowed vary_origin true", h.vary_origin);
            r.check("allowed expose headers", h.expose_headers == expose_hdrs);
        }
        _ => r.check("allowed returns Allow", false),
    }

    // Wildcard policy emits literal Any, never credentials.
    let wc_policy = wc_ok.ok().unwrap();
    match eval_cors(&wc_policy, Some(b"https://random.example"), b"GET", None, None) {
        CorsDecision::Allow(h) => {
            r.check("wildcard emits Any", h.allow_origin == AllowOrigin::Any);
            r.check("wildcard credentials false", !h.allow_credentials);
        }
        _ => r.check("wildcard returns Allow", false),
    }

    // Preflight allowed (case-insensitive requested header names).
    let req_hdrs = parse_request_headers(b" authorization , Content-Type ").unwrap();
    match eval_cors(&policy, Some(b"http://localhost:3000"), b"OPTIONS", Some(b"POST"), Some(&req_hdrs)) {
        CorsDecision::PreflightAllowed(h) => {
            r.check("preflight origin exact", h.allow_origin == AllowOrigin::Exact(bvec(b"http://localhost:3000")));
            r.check("preflight max_age 300", h.max_age_secs == Some(300));
            r.check("preflight vary true", h.vary_origin);
        }
        _ => r.check("preflight allowed", false),
    }

    // Preflight denied on undeclared method, undeclared header, untrusted origin, missing origin.
    r.check(
        "preflight denies DELETE",
        eval_cors(&policy, Some(b"https://app.example.com"), b"OPTIONS", Some(b"DELETE"), None)
            == CorsDecision::PreflightDenied,
    );
    let bad_req_hdrs = vec![bvec(b"X-Evil-Header")];
    r.check(
        "preflight denies undeclared header",
        eval_cors(&policy, Some(b"https://app.example.com"), b"OPTIONS", Some(b"POST"), Some(&bad_req_hdrs))
            == CorsDecision::PreflightDenied,
    );
    r.check(
        "preflight denies untrusted origin",
        eval_cors(&policy, Some(b"https://evil.com"), b"OPTIONS", Some(b"GET"), None)
            == CorsDecision::PreflightDenied,
    );
    r.check(
        "preflight denies missing origin",
        eval_cors(&policy, None, b"OPTIONS", Some(b"GET"), None) == CorsDecision::PreflightDenied,
    );
    // OPTIONS without Access-Control-Request-Method is NOT a preflight.
    match eval_cors(&policy, Some(b"https://app.example.com"), b"OPTIONS", None, None) {
        CorsDecision::Allow(_) => r.check("plain OPTIONS not preflight", true),
        _ => r.check("plain OPTIONS not preflight", false),
    }

    // parse_request_headers rejections
    r.check("parse_request_headers rejects empty", parse_request_headers(b"").is_none());
    r.check("parse_request_headers rejects empty seg", parse_request_headers(b"a, , b").is_none());
    r.check("parse_request_headers rejects newline", parse_request_headers(b"Authorization\r\n").is_none());
}

fn test_tokens(r: &mut Runner) {
    let secret_hex = b"0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef";
    let hdr = b"Bearer csk_live_ab12cd34_0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef";

    let parsed = parse_bearer(hdr).ok().unwrap();
    r.check("parsed env", parsed.env() == b"live");
    r.check("parsed prefix", parsed.prefix() == b"ab12cd34");

    // Case-insensitive Bearer scheme
    let hdr_ci = b"bearer csk_test_1234abcd_0123456789abcdef0123456789abcdef";
    r.check("bearer case-insensitive", parse_bearer(hdr_ci).is_ok());

    // Malformed / invalid headers
    r.check("empty header -> MissingHeader", parse_bearer(b"").err() == Some(TokenError::MissingHeader));
    r.check("basic scheme -> NotBearer", parse_bearer(b"Basic dXNlcjpwYXNz").err() == Some(TokenError::NotBearer));
    r.check("wrong tag -> MalformedToken", parse_bearer(b"Bearer tok_live_ab12cd34_0123456789abcdef0123456789abcdef").err() == Some(TokenError::MalformedToken));
    r.check("short env -> MalformedToken", parse_bearer(b"Bearer csk_a_ab12cd34_0123456789abcdef0123456789abcdef").err() == Some(TokenError::MalformedToken));
    r.check("short prefix -> MalformedToken", parse_bearer(b"Bearer csk_live_abc_0123456789abcdef0123456789abcdef").err() == Some(TokenError::MalformedToken));
    r.check("short secret -> MalformedToken", parse_bearer(b"Bearer csk_live_ab12cd34_0123456789abcdef").err() == Some(TokenError::MalformedToken));
    r.check("non-hex secret -> MalformedToken", parse_bearer(b"Bearer csk_live_ab12cd34_zzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzz").err() == Some(TokenError::MalformedToken));
    r.check("extra underscore in secret -> MalformedToken", parse_bearer(b"Bearer csk_live_ab12cd34_0123456789abcdef_0123456789abcdef").err() == Some(TokenError::MalformedToken));
    r.check("double space -> MalformedToken", parse_bearer(b"Bearer  csk_live_ab12cd34_0123456789abcdef0123456789abcdef").err() == Some(TokenError::MalformedToken));

    // Errors never leak secret bytes
    let err_msg = TokenError::MalformedToken.message();
    r.check("error message has no secret", !err_msg.contains("0123456789abcdef"));

    const SCOPE_READ: u64 = 1 << 0;
    const SCOPE_WRITE: u64 = 1 << 1;
    const SCOPE_ADMIN: u64 = 1 << 2;

    let record = TokenRecord::from_raw_secret(
        42,
        7,
        b"live",
        b"ab12cd34",
        secret_hex,
        SCOPE_READ | SCOPE_WRITE,
        10_000,
        false,
    );

    // Valid token before expiry
    let p = verify_token(&parsed, &record, 9_999, SCOPE_READ).ok().unwrap();
    r.check("principal tenant_id", p.tenant_id() == 42);
    r.check("principal token_id", p.token_id() == 7);
    r.check("principal granted_scopes", p.granted_scopes() == (SCOPE_READ | SCOPE_WRITE));
    r.check("principal required_scopes", p.required_scopes() == SCOPE_READ);
    r.check("principal has_scope read+write", p.has_scope(SCOPE_READ | SCOPE_WRITE));
    r.check("principal !has_scope admin", !p.has_scope(SCOPE_ADMIN));

    // Strict expiry: now_ms == expires_at_ms MUST fail
    r.check(
        "strict expiry at == expires_at_ms",
        verify_token(&parsed, &record, 10_000, SCOPE_READ) == Err(TokenError::Expired),
    );
    r.check(
        "strict expiry at > expires_at_ms",
        verify_token(&parsed, &record, 10_001, SCOPE_READ) == Err(TokenError::Expired),
    );

    // Revoked token refused
    let mut rev_record = record.clone();
    rev_record.revoked = true;
    r.check(
        "revoked token refused",
        verify_token(&parsed, &rev_record, 5_000, SCOPE_READ) == Err(TokenError::Revoked),
    );

    // Insufficient scope refused
    r.check(
        "missing scope refused",
        verify_token(&parsed, &record, 5_000, SCOPE_READ | SCOPE_ADMIN)
            == Err(TokenError::InsufficientScope),
    );

    // Wrong secret refused even if record is revoked or expired (no revocation/expiry oracle)
    let wrong_hdr = b"Bearer csk_live_ab12cd34_ffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffff";
    let wrong_parsed = parse_bearer(wrong_hdr).ok().unwrap();
    r.check(
        "wrong secret refused on active record",
        verify_token(&wrong_parsed, &record, 5_000, SCOPE_READ) == Err(TokenError::InvalidSecret),
    );
    r.check(
        "wrong secret refused on revoked record",
        verify_token(&wrong_parsed, &rev_record, 5_000, SCOPE_READ) == Err(TokenError::InvalidSecret),
    );

    // Prefix / env mismatch refused
    let test_env_hdr = b"Bearer csk_test_ab12cd34_0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef";
    let test_env_parsed = parse_bearer(test_env_hdr).ok().unwrap();
    r.check(
        "env mismatch refused",
        verify_token(&test_env_parsed, &record, 5_000, SCOPE_READ) == Err(TokenError::PrefixMismatch),
    );

    // Bad stored hash length refused
    let mut bad_hash_rec = record.clone();
    bad_hash_rec.secret_hash = vec![1, 2, 3];
    r.check(
        "bad secret_hash length refused",
        verify_token(&parsed, &bad_hash_rec, 5_000, SCOPE_READ) == Err(TokenError::InvalidRecord),
    );

    // Direct digest check
    let digest = hash_token_secret(secret_hex);
    r.check("sha256 digest 32 bytes", digest.len() == 32);
    r.check(
        "verify_token_against_digest ok",
        verify_token_against_digest(&parsed, &record, 1_000, SCOPE_WRITE, &digest).is_ok(),
    );
    let mut bad_digest = digest.clone();
    bad_digest[0] ^= 0xff;
    r.check(
        "verify_token_against_digest rejects flipped bit",
        verify_token_against_digest(&parsed, &record, 1_000, SCOPE_WRITE, &bad_digest)
            == Err(TokenError::InvalidSecret),
    );
}

fn test_openapi(r: &mut Runner) {
    let list_ep = EndpointDecl::new(
        HttpMethod::Get,
        b"/v1/items",
        b"List \"items\" <safe&sound>",
        b"listItems",
        1 << 0,
        vec![],
        vec![
            FieldDecl::new(b"id", FieldType::Integer, true, b"Item ID"),
            FieldDecl::new(b"name", FieldType::String, true, b"Item name"),
            FieldDecl::new(b"active", FieldType::Boolean, false, b"Active flag"),
        ],
    );
    let create_ep = EndpointDecl::new(
        HttpMethod::Post,
        b"/v1/items",
        b"Create an item",
        b"createItem",
        1 << 1,
        vec![
            FieldDecl::new(b"name", FieldType::String, true, b"Name"),
            FieldDecl::new(b"price", FieldType::Number, false, b"Optional price"),
        ],
        vec![FieldDecl::new(b"id", FieldType::Integer, true, b"Created ID")],
    );
    let health_ep = EndpointDecl::new(
        HttpMethod::Get,
        b"/v1/health",
        b"Health check",
        b"health",
        0,
        vec![],
        vec![FieldDecl::new(b"ok", FieldType::Boolean, true, b"Status")],
    );

    let decl = ApiDecl::new(b"Widgets \"API\"", b"1.2.3", vec![list_ep.clone(), create_ep.clone(), health_ep]);
    r.check("valid ApiDecl passes validate", decl.validate() == Ok(()));

    // Validation refusals
    let empty_title = ApiDecl::new(b"", b"1.0", vec![]);
    r.check("empty title refused", empty_title.validate() == Err(ApiError::EmptyTitle));

    let empty_ver = ApiDecl::new(b"API", b"", vec![]);
    r.check("empty version refused", empty_ver.validate() == Err(ApiError::EmptyVersion));

    let ctrl_title = ApiDecl::new(b"API\nEvil", b"1.0", vec![]);
    r.check("control char title refused", ctrl_title.validate() == Err(ApiError::InvalidText));

    let bad_path = EndpointDecl::new(HttpMethod::Get, b"v1/items", b"no slash", b"", 0, vec![], vec![]);
    r.check(
        "path without leading / refused",
        ApiDecl::new(b"API", b"1.0", vec![bad_path]).validate() == Err(ApiError::InvalidPath),
    );
    r.check("is_valid_api_path rejects query", !is_valid_api_path(b"/items?x=1"));
    r.check("is_valid_api_path rejects space", !is_valid_api_path(b"/items 1"));

    let dup_decl = ApiDecl::new(b"API", b"1.0", vec![list_ep.clone(), list_ep]);
    r.check("duplicate (method, path) refused", dup_decl.validate() == Err(ApiError::DuplicateEndpoint));

    let dup_field_ep = EndpointDecl::new(
        HttpMethod::Post,
        b"/dup",
        b"dup",
        b"",
        0,
        vec![
            FieldDecl::new(b"x", FieldType::String, true, b""),
            FieldDecl::new(b"x", FieldType::Integer, false, b""),
        ],
        vec![],
    );
    r.check(
        "duplicate field refused",
        ApiDecl::new(b"API", b"1.0", vec![dup_field_ep]).validate() == Err(ApiError::DuplicateField),
    );

    // Deterministic rendering + JSON decode with cascabel_json (DuplicateKeys::Reject default)
    let json_bytes = render_openapi(&decl);
    let json_bytes_again = render_openapi(&decl);
    r.check("render_openapi deterministic", json_bytes == json_bytes_again);

    let decoded = match decode(&json_bytes) {
        Ok(v) => v,
        Err(e) => {
            eprintln!("OpenAPI decode error at {}", e.offset);
            r.check("OpenAPI decodes cleanly with cascabel_json", false);
            return;
        }
    };
    r.check("OpenAPI decodes cleanly with cascabel_json", true);

    r.check(
        "openapi == 3.1.0",
        json_field(&decoded, b"openapi").map_or(false, |v| json_str_eq(v, b"3.1.0")),
    );
    let info = json_field(&decoded, b"info").unwrap();
    r.check(
        "info.title roundtrips escaped quotes",
        json_field(info, b"title").map_or(false, |v| json_str_eq(v, b"Widgets \"API\"")),
    );
    r.check(
        "info.version == 1.2.3",
        json_field(info, b"version").map_or(false, |v| json_str_eq(v, b"1.2.3")),
    );
    let paths = json_field(&decoded, b"paths").unwrap();
    let items_path = json_field(paths, b"/v1/items").unwrap();
    r.check("paths./v1/items.get present", json_field(items_path, b"get").is_some());
    r.check("paths./v1/items.post present", json_field(items_path, b"post").is_some());
    let get_op = json_field(items_path, b"get").unwrap();
    r.check(
        "get summary roundtrips quotes & HTML chars",
        json_field(get_op, b"summary").map_or(false, |v| json_str_eq(v, b"List \"items\" <safe&sound>")),
    );
    r.check("post has requestBody", json_field(json_field(items_path, b"post").unwrap(), b"requestBody").is_some());
    r.check("paths./v1/health.get present", json_field(paths, b"/v1/health").is_some());

    dispose(decoded);
}

fn main() {
    let mut r = Runner::new();
    test_cors(&mut r);
    test_tokens(&mut r);
    test_openapi(&mut r);
    println!("api self-check: {} checks, {} failed", r.checks, r.failed);
    if r.failed > 0 {
        std::process::exit(1);
    }
}
