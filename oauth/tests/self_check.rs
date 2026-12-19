//! Self-check of cascabel_oauth and cascabel_oauth_shell (Rust dialect; built as `oauth_check`).
//!
//! Pure checks: error codes and statuses, declarations (names, URLs, scopes, settings, token
//! endpoints), the PKCE S256 known answer of RFC 7636 Appendix B, the authorize URL, callback
//! parsing (duplicates, bounds, refusals), the flow table (single use, binding, expiry,
//! capacity), token responses (success, every bound, error mapping), expiry arithmetic, the
//! sealed plaintext codec, client authentication, ID token claims, and the review table.
//!
//! Live checks ("live ..." lines): a fake provider on 127.0.0.1 (a port in OAUTH_TEST_PORTS,
//! default 4880-4889) runs a token endpoint that checks PKCE, client authentication and
//! single-use codes, and an API that checks the bearer token. Flows run end to end through
//! `OAuth::begin` / `finish` / `refresh` / `fresh` / `authorize`: success, wrong state,
//! replayed state, wrong browser, wrong session, PKCE mismatch, provider errors, oversized and
//! malformed token responses, flow expiry, token expiry and refresh, forged sealed tokens, and
//! a log that carries no secret.

use std::io::{Read, Write};
use std::net::{TcpListener, TcpStream};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use cascabel_core::percent_decode;
use cascabel_crypto::{base64url_encode, sha256, Key, XKey};
use cascabel_fetch::{Endpoint, Method, OutboundDecl, Scheme};
use cascabel_fetch_shell::Client;
use cascabel_oauth::flow::is_random_text;
use cascabel_oauth::{
    authorize_url, basic_authorization, check_flow, check_id_token, code_request_body, decode_tokens, encode_tokens,
    expiry, is_expired, needs_refresh, parse_callback, parse_token_response, refresh_request_body, Binding, ClientId,
    ClientSecret, FlowCookie, FlowTable, Nonce, OAuthDecl, OAuthError, Owner, Provider, ProviderUrl, State, Verifier,
    MAX_ANONYMOUS_PENDING, MAX_PENDING, MAX_PENDING_PER_OWNER, MAX_SIGNED_IN_PENDING,
};
use cascabel_oauth_shell::{describe_json, describe_markdown, ClientAuth, MemoryLog, OAuth, OAuthEvent, SealedTokens};

struct Checks {
    passed: u64,
    failed: u64,
}

impl Checks {
    fn check(&mut self, ok: bool, what: &str) {
        if ok {
            self.passed += 1;
        } else {
            self.failed += 1;
            println!("FAIL {}", what);
        }
    }
    fn live(&mut self, ok: bool, what: &str) {
        self.check(ok, what);
        println!("live {} {}", if ok { "ok  " } else { "FAIL" }, what);
    }
}

fn code_of<T>(r: &Result<T, OAuthError>) -> &'static str {
    match r {
        Ok(_) => "ok",
        Err(e) => e.code(),
    }
}

fn s(b: &[u8]) -> String {
    String::from_utf8_lossy(b).to_string()
}

const NOW: u64 = 1_800_000_000;

/// RFC 7636 Appendix B: the 32 octets of the example verifier.
const RFC_OCTETS: [u8; 32] = [
    116, 24, 223, 180, 151, 153, 224, 37, 79, 250, 96, 125, 216, 173, 187, 186, 22, 212, 37, 77, 105, 214, 191, 240, 91, 88,
    5, 88, 83, 132, 141, 121,
];

/// 32 bytes that differ for every `i` (flow-table capacity checks).
fn big_rnd(i: usize) -> [u8; 32] {
    let mut b = rnd(77);
    b[0] = (i % 256) as u8;
    b[1] = ((i / 256) % 256) as u8;
    b[2] = (i / 65536) as u8;
    b
}

fn rnd(seed: u8) -> [u8; 32] {
    let mut b = [0u8; 32];
    for (i, x) in b.iter_mut().enumerate() {
        *x = seed.wrapping_mul(31).wrapping_add(i as u8).wrapping_mul(7).wrapping_add(seed);
    }
    b
}

// ---------------------------------------------------------------------------
// Declarations used throughout
// ---------------------------------------------------------------------------

struct Decls {
    outbound: OutboundDecl,
    oauth: OAuthDecl,
    demo: cascabel_oauth::ProviderId,
    plain: cascabel_oauth::ProviderId,
    strict: cascabel_oauth::ProviderId,
    api: cascabel_fetch::EndpointId,
}

fn decls(port: u16) -> Decls {
    let mut outbound = OutboundDecl::new();
    let token = outbound
        .add(
            Endpoint::new(b"fake_token", Scheme::Http, b"127.0.0.1", b"/token").ok().unwrap().port(port).ok().unwrap()
                .allow(Method::Post).internal().timeout_ms(2000).ok().unwrap(),
        )
        .ok()
        .unwrap();
    let api = outbound
        .add(Endpoint::new(b"fake_api", Scheme::Http, b"127.0.0.1", b"/api").ok().unwrap().port(port).ok().unwrap().internal().timeout_ms(2000).ok().unwrap())
        .ok()
        .unwrap();
    let mut oauth = OAuthDecl::new();
    let demo = oauth
        .add(
            Provider::new(
                b"demo",
                ProviderUrl::https(b"id.example", b"/authorize").ok().unwrap(),
                token,
                ProviderUrl::https(b"app.example", b"/oauth/demo/callback").ok().unwrap(),
            )
            .ok().unwrap()
            .scope(b"profile").ok().unwrap()
            .scope(b"read:items").ok().unwrap()
            .openid(b"https://id.example").ok().unwrap(),
            &outbound,
        )
        .ok()
        .unwrap();
    let plain = oauth
        .add(
            Provider::new(
                b"plain",
                ProviderUrl::https(b"git.example", b"/login/oauth/authorize").ok().unwrap(),
                token,
                ProviderUrl::https(b"app.example", b"/oauth/plain/callback").ok().unwrap(),
            )
            .ok().unwrap()
            .client_id(b"plain-client").ok().unwrap()
            .client_secret_setting(b"PLAIN_SECRET", ClientAuth::Post).ok().unwrap()
            .scope(b"repo").ok().unwrap()
            .flow_ttl(120).ok().unwrap(),
            &outbound,
        )
        .ok()
        .unwrap();
    let strict = oauth
        .add(
            Provider::new(
                b"strict",
                ProviderUrl::https(b"id.example", b"/authorize").ok().unwrap(),
                token,
                ProviderUrl::https(b"app.example", b"/oauth/strict/callback").ok().unwrap(),
            )
            .ok().unwrap()
            .client_id(b"strict-client").ok().unwrap()
            .public_client()
            .openid(b"https://id.example").ok().unwrap()
            .requires_iss().ok().unwrap(),
            &outbound,
        )
        .ok()
        .unwrap();
    Decls { outbound, oauth, demo, plain, strict, api }
}

fn settings(name: &str) -> Option<String> {
    match name {
        "OAUTH_DEMO_CLIENT_ID" => Some(String::from("demo-client")),
        "OAUTH_DEMO_CLIENT_SECRET" => Some(String::from("demo-secret")),
        "PLAIN_SECRET" => Some(String::from("plain secret is not visible")),
        _ => None,
    }
}

fn good_settings(name: &str) -> Option<String> {
    match name {
        "PLAIN_SECRET" => Some(String::from("plain-secret")),
        other => settings(other),
    }
}

fn xkey(b: u8) -> XKey {
    XKey::new(Key::from_slice(&[b; 32]).ok().unwrap())
}

// ---------------------------------------------------------------------------
// Pure checks
// ---------------------------------------------------------------------------

fn check_codes(c: &mut Checks) {
    let all = [
        OAuthError::BadName, OAuthError::BadHost, OAuthError::BadPath, OAuthError::BadPort, OAuthError::BadScope,
        OAuthError::TooManyScopes, OAuthError::BadClientId, OAuthError::BadSetting, OAuthError::BadIssuer,
        OAuthError::BadTtl, OAuthError::DuplicateProvider, OAuthError::TooManyProviders, OAuthError::UnknownEndpoint,
        OAuthError::InsecureEndpoint, OAuthError::PostNotAllowed, OAuthError::UnknownProvider, OAuthError::BadRandom,
        OAuthError::TooManyFlows, OAuthError::MissingSetting, OAuthError::BadClientSecret, OAuthError::RandomUnavailable,
        OAuthError::MalformedCallback, OAuthError::UnknownState, OAuthError::WrongBrowser, OAuthError::WrongProvider,
        OAuthError::FlowExpired, OAuthError::WrongIssuer, OAuthError::AccessDenied, OAuthError::ProviderError,
        OAuthError::Unreachable, OAuthError::BadStatus, OAuthError::TooLarge, OAuthError::Malformed,
        OAuthError::BadTokenType, OAuthError::BadExpiry, OAuthError::InvalidGrant, OAuthError::InvalidClient,
        OAuthError::TokenError, OAuthError::IdTokenMissing, OAuthError::IdTokenMalformed, OAuthError::IdTokenIssuer,
        OAuthError::IdTokenAudience, OAuthError::IdTokenExpired, OAuthError::IdTokenNonce, OAuthError::Forged,
        OAuthError::Expired, OAuthError::NoRefreshToken,
    ];
    let mut codes: Vec<&str> = all.iter().map(|e| e.code()).collect();
    for e in all.iter() {
        c.check(e.code().starts_with("oauth.") && e.status() >= 400 && e.status() <= 503, &format!("{} is oauth.* with a 4xx/5xx status", e.code()));
    }
    codes.sort();
    let n = codes.len();
    codes.dedup();
    c.check(codes.len() == n && n == 47, "47 distinct error codes");
    c.check(OAuthError::AccessDenied.status() == 403 && OAuthError::UnknownState.status() == 400 && OAuthError::InvalidGrant.status() == 502 && OAuthError::TooManyFlows.status() == 503, "statuses");
}

fn check_decls(c: &mut Checks) {
    let d = decls(4880);
    let token = d.oauth.provider(d.demo).ok().unwrap().token_endpoint();
    let auth = || ProviderUrl::https(b"id.example", b"/authorize").ok().unwrap();
    let redir = || ProviderUrl::https(b"app.example", b"/cb").ok().unwrap();
    let long41 = [b'a'; 41];
    let long40 = [b'a'; 40];
    let names: [(&[u8], bool); 7] = [(b"demo", true), (b"a_1", true), (b"", false), (b"Demo", false), (b"de-mo", false), (&long41, false), (&long40, true)];
    for (name, ok) in names.iter() {
        c.check(Provider::new(name, auth(), token, redir()).is_ok() == *ok, &format!("provider name {:?} ok={}", s(name), ok));
    }
    let urls: [(&[u8], &[u8], bool); 9] = [
        (b"id.example", b"/authorize", true),
        (b"ID.example", b"/a", false),
        (b"id.example:443", b"/a", false),
        (b"id.example", b"a", false),
        (b"id.example", b"/a/../b", false),
        (b"id.example", b"/a?x=1", false),
        (b"id.example", b"/a#f", false),
        (b"2130706433", b"/a", false),
        (b"id.example", b"/", true),
    ];
    for (host, path, ok) in urls.iter() {
        c.check(ProviderUrl::https(host, path).is_ok() == *ok, &format!("url https://{}{} ok={}", s(host), s(path), ok));
    }
    c.check(ProviderUrl::loopback(0, b"/cb").is_err(), "loopback port 0 refused");
    c.check(s(&ProviderUrl::loopback(4881, b"/cb").ok().unwrap().text()) == "http://127.0.0.1:4881/cb", "loopback URL text");
    c.check(s(&ProviderUrl::https(b"id.example", b"/a").ok().unwrap().port(8443).ok().unwrap().text()) == "https://id.example:8443/a", "https URL with port");
    c.check(ProviderUrl::loopback(4881, b"/cb").ok().unwrap().port(80).is_err(), "loopback URL port cannot change");
    let p = || Provider::new(b"x", auth(), token, redir()).ok().unwrap();
    let long65 = [b'a'; 65];
    let scopes: [(&[u8], bool); 8] = [(b"read", true), (b"a:b/c", true), (b"", false), (b"a b", false), (b"a\"b", false), (b"a\\b", false), (b"\x7f", false), (&long65, false)];
    for (scope, ok) in scopes.iter() {
        c.check(p().scope(scope).is_ok() == *ok, &format!("scope {:?} ok={}", s(scope), ok));
    }
    let mut many = p();
    for i in 0..16 {
        many = many.scope(format!("s{}", i).as_bytes()).ok().unwrap();
    }
    c.check(code_of(&many.clone().scope(b"one_more")) == "oauth.decl.too_many_scopes", "17th scope refused");
    c.check(many.clone().scope(b"s3").is_ok() && many.scopes().len() == 16, "duplicate scope ignored");
    c.check(code_of(&p().client_id(b"has space")) == "oauth.decl.bad_client_id", "client id with a space refused");
    c.check(code_of(&p().client_id_setting(b"lower")) == "oauth.decl.bad_setting", "lower-case setting name refused");
    c.check(code_of(&p().client_secret_setting(b"1ABC", ClientAuth::Basic)) == "oauth.decl.bad_setting", "setting starting with a digit refused");
    c.check(code_of(&p().flow_ttl(29)) == "oauth.decl.bad_ttl" && code_of(&p().flow_ttl(3601)) == "oauth.decl.bad_ttl" && p().flow_ttl(30).is_ok(), "flow ttl bounds 30..3600");
    c.check(code_of(&p().openid(b"")) == "oauth.decl.bad_issuer" && code_of(&p().openid(b"https://a b")) == "oauth.decl.bad_issuer", "bad issuers refused");
    let oid = p().openid(b"https://id.example").ok().unwrap();
    c.check(oid.is_openid() && oid.scopes().iter().any(|s| s.as_slice() == b"openid"), "openid adds the openid scope");
    match p().client_id_source() {
        cascabel_oauth::ClientIdSource::Setting(n) => c.check(n.as_slice() == b"OAUTH_X_CLIENT_ID", "default client id setting derived from the name"),
        _ => c.check(false, "default client id source is a setting"),
    }
    match p().secret_source() {
        cascabel_oauth::SecretSource::Setting(n, ClientAuth::Basic) => c.check(n.as_slice() == b"OAUTH_X_CLIENT_SECRET", "default secret setting derived, HTTP Basic"),
        _ => c.check(false, "default secret source is a setting with Basic"),
    }
    // Token endpoints.
    let mut ob = OutboundDecl::new();
    let public_http = ob.add(Endpoint::new(b"public_http", Scheme::Http, b"idp.example", b"/token").ok().unwrap().allow(Method::Post)).ok().unwrap();
    let get_only = ob.add(Endpoint::https(b"get_only", b"idp.example", b"/token").ok().unwrap()).ok().unwrap();
    let internal_name = ob.add(Endpoint::new(b"internal_name", Scheme::Http, b"idp.internal", b"/token").ok().unwrap().allow(Method::Post).internal()).ok().unwrap();
    let good = ob.add(Endpoint::https(b"good", b"idp.example", b"/token").ok().unwrap().allow(Method::Post)).ok().unwrap();
    let mut od = OAuthDecl::new();
    let mk = |name: &[u8], t| Provider::new(name, auth(), t, redir()).ok().unwrap();
    c.check(code_of(&od.add(mk(b"a", public_http), &ob)) == "oauth.decl.insecure_endpoint", "plain-http public token endpoint refused");
    c.check(code_of(&od.add(mk(b"b", get_only), &ob)) == "oauth.decl.post_not_allowed", "token endpoint without POST refused");
    c.check(code_of(&od.add(mk(b"c", internal_name), &ob)) == "oauth.decl.insecure_endpoint", "plain-http internal endpoint not on 127.0.0.1 refused");
    c.check(code_of(&od.add(mk(b"d", token), &OutboundDecl::new())) == "oauth.decl.unknown_endpoint", "token endpoint of another declaration refused");
    c.check(od.add(mk(b"e", good), &ob).is_ok(), "https token endpoint with POST accepted");
    c.check(code_of(&od.add(mk(b"e", good), &ob)) == "oauth.decl.duplicate_provider", "duplicate provider name refused");
    for i in 0..31 {
        let _ = od.add(mk(format!("p{}", i).as_bytes(), good), &ob);
    }
    c.check(od.providers().len() == 32 && code_of(&od.add(mk(b"zz", good), &ob)) == "oauth.decl.too_many_providers", "33rd provider refused");
    c.check(d.oauth.find(b"plain").map(|i| i.index()) == Some(1) && d.oauth.find(b"none").is_none(), "find by name");
    c.check(code_of(&OAuthDecl::new().provider(d.demo)) == "oauth.flow.unknown_provider", "handle from another declaration refused");
    // A handle from another declaration, in range here, names another provider: refused
    // (it used to resolve silently to this declaration's provider at the same position).
    let mut od2 = OAuthDecl::new();
    let gamma = od2.add(Provider::new(b"gamma", auth(), good, redir()).ok().unwrap(), &ob).ok().unwrap();
    c.check(gamma.index() == 0 && code_of(&d.oauth.provider(gamma)) == "oauth.flow.unknown_provider", "in-range handle of another declaration's provider refused");
    let mut od3 = OAuthDecl::new();
    let demo3 = od3.add(Provider::new(b"demo", auth(), good, redir()).ok().unwrap(), &ob).ok().unwrap();
    c.check(d.oauth.provider(demo3).map(|p| p.name() == b"demo").unwrap_or(false), "a handle resolves only to a provider of the same name");
    c.check(d.oauth.provider(d.plain).map(|p| p.name() == b"plain").unwrap_or(false) && d.oauth.find(b"strict").map(|i| d.oauth.provider(i).is_ok()).unwrap_or(false), "own and found handles resolve");
    // RFC 9207 `iss` required.
    c.check(code_of(&p().requires_iss()) == "oauth.decl.bad_issuer", "requires_iss without openid refused");
    c.check(!oid.iss_required() && oid.clone().requires_iss().map(|q| q.iss_required()).unwrap_or(false), "requires_iss is recorded");
}

fn check_pkce(c: &mut Checks) {
    let v = Verifier::from_random(&RFC_OCTETS).ok().unwrap();
    let ch = v.challenge().ok().unwrap();
    c.check(ch.as_bytes() == b"E9Melhoa2OwvFrEMTJguCHaoeK1t8URWbuGJSstw-cM", "RFC 7636 Appendix B: S256 challenge");
    let st = State::from_random(&RFC_OCTETS).ok().unwrap();
    c.check(st.as_bytes() == b"dBjftJeZ4CVP-mB92K27uhbUJU1p1r_wW1gFWFOEjXk", "RFC 7636 Appendix B: verifier text");
    for n in [0usize, 16, 31, 33, 64] {
        c.check(code_of(&State::from_random(&vec![1u8; n])) == "oauth.flow.bad_random", &format!("{} random bytes refused", n));
    }
    for seed in 0..50u8 {
        let st = State::from_random(&rnd(seed)).ok().unwrap();
        c.check(is_random_text(st.as_bytes()), &format!("state {} is 43 base64url bytes", seed));
    }
    c.check(!is_random_text(b"dBjftJeZ4CVP-mB92K27uhbUJU1p1r_wW1gFWFOEjX") && !is_random_text(b"dBjftJeZ4CVP-mB92K27uhbUJU1p1r_wW1gFWFOEjX+"), "42 bytes or a '+' is not random text");
}

fn check_authorize_url(c: &mut Checks) {
    let d = decls(4880);
    let p = d.oauth.provider(d.demo).ok().unwrap();
    c.check(code_of(&ClientId::new(b"demo client")) == "oauth.decl.bad_client_id", "client id with a space refused at run time");
    let id = ClientId::new(b"demo-client").ok().unwrap();
    let st = State::from_random(&rnd(1)).ok().unwrap();
    let v = Verifier::from_random(&rnd(2)).ok().unwrap();
    let n = Nonce::from_random(&rnd(3)).ok().unwrap();
    let url = authorize_url(p, &id, &st, &v.challenge().ok().unwrap(), &n).ok().unwrap();
    let text = s(url.as_bytes());
    let want = format!(
        "https://id.example/authorize?response_type=code&client_id=demo-client&redirect_uri=https%3A%2F%2Fapp.example%2Foauth%2Fdemo%2Fcallback&scope=profile%20read%3Aitems%20openid&state={}&code_challenge={}&code_challenge_method=S256&nonce={}",
        s(st.as_bytes()), s(v.challenge().ok().unwrap().as_bytes()), s(n.as_bytes())
    );
    c.check(text == want, &format!("authorize URL exact: {}", text));
    let pp = d.oauth.provider(d.plain).ok().unwrap();
    let url2 = s(authorize_url(pp, &ClientId::new(b"plain-client").ok().unwrap(), &st, &v.challenge().ok().unwrap(), &n).ok().unwrap().as_bytes());
    c.check(!url2.contains("nonce=") && url2.contains("scope=repo&"), "no nonce for a plain OAuth provider");
}

fn st_text(seed: u8) -> String {
    s(State::from_random(&rnd(seed)).ok().unwrap().as_bytes())
}

fn check_callback(c: &mut Checks) {
    let st = st_text(9);
    let ok = parse_callback(format!("code=abc%2Fdef&state={}", st).as_bytes());
    match &ok {
        Ok(cb) => c.check(cb.state() == st.as_bytes() && cb.outcome().is_ok() && cb.iss().is_empty(), "callback with code and state"),
        Err(e) => c.check(false, &format!("callback refused: {}", e.code())),
    }
    let with_iss = parse_callback(format!("state={}&code=x&iss=https%3A%2F%2Fid.example&scope=a+b&session_state=zz", st).as_bytes());
    c.check(with_iss.as_ref().map(|cb| cb.iss() == b"https://id.example").unwrap_or(false), "iss decoded, unknown parameters ignored");
    let denied = parse_callback(format!("error=access_denied&error_description=No+thanks&state={}", st).as_bytes());
    c.check(denied.as_ref().map(|cb| code_of(&cb.outcome().map(|_| ())) == "oauth.callback.access_denied").unwrap_or(false), "error=access_denied");
    let other = parse_callback(format!("error=server_error&state={}", st).as_bytes());
    c.check(other.as_ref().map(|cb| code_of(&cb.outcome().map(|_| ())) == "oauth.callback.provider_error").unwrap_or(false), "other error codes are provider_error");
    let long_code = "c".repeat(1025);
    let bad = [
        (format!("code=a&code=b&state={}", st), "duplicate code"),
        (format!("code=a&state={}&state={}", st, st), "duplicate state"),
        (format!("error=a&error=b&state={}", st), "duplicate error"),
        (format!("code=a&state={}&iss=a&iss=a", st), "duplicate iss"),
        (String::from("code=a"), "no state"),
        (format!("code=a&state={}x", st), "state of 44 bytes"),
        (String::from("code=a&state=short"), "short state"),
        (format!("code=a&state={}", st.replace('A', "+").replace('a', "+").replace('b', "+")), "state with spaces"),
        (format!("state={}", st), "neither code nor error"),
        (format!("code=a&error=b&state={}", st), "both code and error"),
        (format!("code=&state={}", st), "empty code"),
        (format!("code={}&state={}", long_code, st), "code over MAX_CODE"),
        (format!("code=a%0Db&state={}", st), "code with CR"),
        (format!("code=a+b&state={}", st), "code with a space"),
        (format!("code=a&state={}&iss=", st), "empty iss"),
        (format!("code=a&state={}&pad={}", st, "x".repeat(4096)), "query over MAX_QUERY"),
        ((0..300).map(|i| format!("k{}=v", i)).collect::<Vec<_>>().join("&"), "over MAX_PAIRS pairs"),
    ];
    for (q, what) in bad.iter() {
        c.check(code_of(&parse_callback(q.as_bytes()).map(|_| ())) == "oauth.callback.malformed", &format!("callback refused: {}", what));
    }
    c.check(parse_callback(format!("code={}&state={}", "c".repeat(1024), st).as_bytes()).is_ok(), "code of exactly MAX_CODE accepted");
}

fn cookie_value(set_cookie: &str) -> Vec<u8> {
    let v = set_cookie.trim_start_matches("__Host-oauth=");
    v.split(';').next().unwrap_or("").as_bytes().to_vec()
}

fn check_flow_table(c: &mut Checks) {
    let d = decls(4880);
    let cookie = FlowCookie::from_random(&rnd(20)).ok().unwrap();
    let other_cookie = FlowCookie::from_random(&rnd(21)).ok().unwrap();
    let alice = Owner::session(b"session-alice");
    let binding = Binding::new(&cookie, &alice);
    let mut t = FlowTable::new();
    let st = State::from_random(&rnd(22)).ok().unwrap();
    let n = Nonce::from_random(&rnd(23)).ok().unwrap();
    c.check(t.begin(d.demo, 600, &st, Verifier::from_random(&rnd(24)).ok().unwrap(), &n, &binding, &alice, NOW).is_ok() && t.len() == 1, "begin records a flow");
    c.check(code_of(&t.begin(d.demo, 600, &st, Verifier::from_random(&rnd(25)).ok().unwrap(), &n, &binding, &alice, NOW)) == "oauth.flow.bad_random", "a state already pending is refused");
    c.check(code_of(&t.begin(d.demo, 3601, &State::from_random(&rnd(26)).ok().unwrap(), Verifier::from_random(&rnd(25)).ok().unwrap(), &n, &binding, &alice, NOW)) == "oauth.token.bad_expiry", "ttl over the maximum refused");
    c.check(t.take(State::from_random(&rnd(99)).ok().unwrap().as_bytes()).is_none() && t.len() == 1, "unknown state takes nothing");
    let p = t.take(st.as_bytes());
    c.check(p.is_some() && t.len() == 0, "take hands the flow back and removes it");
    c.check(t.take(st.as_bytes()).is_none(), "a second take of the same state finds nothing (single use)");
    if let Some(p) = p {
        c.check(check_flow(&p, d.demo, &binding, NOW + 10).is_ok(), "check_flow: right provider, binding, time");
        c.check(code_of(&check_flow(&p, d.plain, &binding, NOW + 10)) == "oauth.callback.wrong_provider", "check_flow: wrong provider");
        c.check(code_of(&check_flow(&p, d.demo, &Binding::new(&other_cookie, &alice), NOW + 10)) == "oauth.callback.wrong_browser", "check_flow: other browser");
        c.check(code_of(&check_flow(&p, d.demo, &Binding::new(&cookie, &Owner::session(b"session-bob")), NOW + 10)) == "oauth.callback.wrong_browser", "check_flow: same browser, other session");
        c.check(code_of(&check_flow(&p, d.demo, &Binding::new(&cookie, &Owner::anonymous()), NOW + 10)) == "oauth.callback.wrong_browser", "check_flow: signed out since");
        c.check(code_of(&check_flow(&p, d.demo, &binding, NOW + 600)) == "oauth.callback.expired", "check_flow: expired at exactly ttl");
        c.check(check_flow(&p, d.demo, &binding, NOW + 599).is_ok(), "check_flow: one second before expiry");
    }
    // Capacity, eviction and purge (the flow-table exhaustion finding).
    let fresh = |i: usize| State::from_random(&big_rnd(i)).ok().unwrap();
    let v = || Verifier::from_random(&rnd(1)).ok().unwrap();
    let anon = Owner::anonymous();
    let anon_binding = Binding::new(&cookie, &anon);
    // One session: at most MAX_PENDING_PER_OWNER, its own oldest evicted.
    let mut own = FlowTable::new();
    let mut ok = true;
    for i in 0..(MAX_PENDING_PER_OWNER + 1) {
        ok = ok && own.begin(d.demo, 60, &fresh(i), v(), &n, &binding, &alice, NOW + i as u64).is_ok();
    }
    c.check(ok && own.len() == MAX_PENDING_PER_OWNER, "a session's 9th flow is accepted and the table keeps 8 of its flows");
    c.check(own.take(fresh(0).as_bytes()).is_none() && own.take(fresh(MAX_PENDING_PER_OWNER).as_bytes()).is_some(), "the session's flow that expires soonest was evicted, the newest kept");
    // Anonymous: at most MAX_ANONYMOUS_PENDING, never refused, soonest-expiring evicted.
    let mut full = FlowTable::new();
    ok = true;
    for i in 0..(MAX_ANONYMOUS_PENDING + 10) {
        ok = ok && full.begin(d.demo, 600, &fresh(1000 + i), v(), &n, &anon_binding, &anon, NOW + i as u64).is_ok();
    }
    c.check(ok && full.len() == MAX_ANONYMOUS_PENDING, "anonymous flows past MAX_ANONYMOUS_PENDING evict, never refuse");
    c.check(full.take(fresh(1000).as_bytes()).is_none() && full.take(fresh(1000 + MAX_ANONYMOUS_PENDING + 9).as_bytes()).is_some(), "the anonymous flow that expires soonest was evicted");
    // Refill the anonymous share, then fill the signed-in share with 64 sessions of 8.
    let _ = full.begin(d.demo, 600, &fresh(1000), v(), &n, &anon_binding, &anon, NOW + 9);
    ok = full.len() == MAX_ANONYMOUS_PENDING;
    for o in 0..(MAX_SIGNED_IN_PENDING / MAX_PENDING_PER_OWNER) {
        let who = Owner::session(format!("session-{}", o).as_bytes());
        let b = Binding::new(&cookie, &who);
        for i in 0..MAX_PENDING_PER_OWNER {
            ok = ok && full.begin(d.demo, 60, &fresh(5000 + o * 16 + i), v(), &n, &b, &who, NOW + 10).is_ok();
        }
    }
    c.check(ok && full.len() == MAX_PENDING, "512 anonymous and 64 sessions of 8 fill MAX_PENDING");
    let late = Owner::session(b"session-late");
    c.check(code_of(&full.begin(d.demo, 60, &fresh(9000), v(), &n, &Binding::new(&cookie, &late), &late, NOW + 11)) == "oauth.flow.too_many", "a new session past MAX_SIGNED_IN_PENDING is refused (503)");
    c.check(full.begin(d.demo, 60, &fresh(9001), v(), &n, &anon_binding, &anon, NOW + 11).is_ok() && full.len() == MAX_PENDING, "with the signed-in share full, an anonymous flow still begins (evicts an anonymous one)");
    let s0 = Owner::session(b"session-0");
    c.check(full.begin(d.demo, 60, &fresh(9002), v(), &n, &Binding::new(&cookie, &s0), &s0, NOW + 11).is_ok() && full.len() == MAX_PENDING, "a session at its own limit still begins (evicts its own)");
    c.check(full.begin(d.demo, 60, &fresh(9003), v(), &n, &binding, &alice, NOW + 2000).is_ok() && full.len() == 1, "expired flows are purged when a flow begins");
    // Cookies.
    let set = s(&cookie.set_cookie(600));
    c.check(set == format!("__Host-oauth={}; Max-Age=600; Path=/; Secure; HttpOnly; SameSite=Lax", s(&cookie_value(&set))) && cookie_value(&set).len() == 43, &format!("Set-Cookie value: {}", set));
    let header = format!("theme=dark; __Host-oauth={}; other=1", s(&cookie_value(&set)));
    c.check(FlowCookie::from_header(header.as_bytes()).map(|k| k.set_cookie(600) == cookie.set_cookie(600)).unwrap_or(false), "flow cookie found in a Cookie header");
    c.check(FlowCookie::from_header(b"__Host-oauth=short").is_none() && FlowCookie::from_header(b"x__Host-oauth=AAAA").is_none() && FlowCookie::from_header(b"").is_none(), "bad or absent flow cookie");
}

fn check_tokens(c: &mut Checks) {
    let j: &[u8] = b"application/json";
    let ok = parse_token_response(200, b"application/json; charset=utf-8", br#"{"access_token":"at-1","token_type":"Bearer","expires_in":3600,"refresh_token":"rt-1","scope":"read write","x":{"y":[1,2]}}"#, NOW);
    match &ok {
        Ok(t) => c.check(t.expires_at() == NOW + 3600 && t.has_refresh() && t.scope() == b"read write" && t.bearer() == b"Bearer at-1", "token response accepted with its fields"),
        Err(e) => c.check(false, &format!("token response refused: {}", e.code())),
    }
    let tok = br#"{"access_token":"at","token_type":"Bearer"}"#;
    c.check(code_of(&parse_token_response(200, b"application/jsonp", tok, NOW)) == "oauth.token.malformed" && code_of(&parse_token_response(200, b"application/json-seq", tok, NOW)) == "oauth.token.malformed", "application/jsonp and json-seq are not JSON");
    c.check(parse_token_response(200, b"APPLICATION/JSON", tok, NOW).is_ok() && parse_token_response(200, b"application/json;charset=UTF-8", tok, NOW).is_ok() && parse_token_response(200, b"application/json ; charset=utf-8", tok, NOW).is_ok(), "application/json with any case and parameters accepted");
    let no_expiry = parse_token_response(200, j, br#"{"access_token":"at","token_type":"bearer"}"#, NOW);
    c.check(no_expiry.as_ref().map(|t| t.expires_at() == NOW + 3600 && !t.has_refresh()).unwrap_or(false), "no expires_in: DEFAULT_LIFETIME, no refresh token");
    let big_token = format!("{{\"access_token\":\"{}\",\"token_type\":\"Bearer\"}}", "a".repeat(4097));
    let max_token = format!("{{\"access_token\":\"{}\",\"token_type\":\"Bearer\"}}", "a".repeat(4096));
    c.check(parse_token_response(200, j, max_token.as_bytes(), NOW).is_ok(), "access token of exactly MAX_TOKEN accepted");
    let oversized = format!("{{\"access_token\":\"at\",\"token_type\":\"Bearer\",\"pad\":\"{}\"}}", "p".repeat(16400));
    let cases: Vec<(u16, &[u8], Vec<u8>, &str, &str)> = vec![
        (200, j, oversized.into_bytes(), "oauth.token.too_large", "body over MAX_TOKEN_RESPONSE"),
        (200, j, big_token.into_bytes(), "oauth.token.malformed", "access token over MAX_TOKEN"),
        (200, j, br#"{"access_token":"a b","token_type":"Bearer"}"#.to_vec(), "oauth.token.malformed", "access token with a space"),
        (200, j, br#"{"access_token":"","token_type":"Bearer"}"#.to_vec(), "oauth.token.malformed", "empty access token"),
        (200, j, br#"{"access_token":12,"token_type":"Bearer"}"#.to_vec(), "oauth.token.malformed", "access token not a string"),
        (200, j, br#"{"token_type":"Bearer"}"#.to_vec(), "oauth.token.malformed", "no access token"),
        (200, j, br#"{"access_token":"a"}"#.to_vec(), "oauth.token.bad_token_type", "no token type"),
        (200, j, br#"{"access_token":"a","token_type":"mac"}"#.to_vec(), "oauth.token.bad_token_type", "token type mac"),
        (200, j, br#"{"access_token":"a","token_type":"Bearer","expires_in":0}"#.to_vec(), "oauth.token.bad_expiry", "expires_in 0"),
        (200, j, br#"{"access_token":"a","token_type":"Bearer","expires_in":31536001}"#.to_vec(), "oauth.token.bad_expiry", "expires_in over a year"),
        (200, j, br#"{"access_token":"a","token_type":"Bearer","expires_in":-5}"#.to_vec(), "oauth.token.bad_expiry", "negative expires_in"),
        (200, j, br#"{"access_token":"a","token_type":"Bearer","expires_in":1.5}"#.to_vec(), "oauth.token.bad_expiry", "fractional expires_in"),
        (200, j, br#"{"access_token":"a","token_type":"Bearer","expires_in":"3600"}"#.to_vec(), "oauth.token.bad_expiry", "expires_in as a string"),
        (200, j, br#"{"access_token":"a","token_type":"Bearer","expires_in":99999999999999999999999}"#.to_vec(), "oauth.token.malformed", "expires_in over the number length"),
        (200, j, br#"{"access_token":"a","token_type":"Bearer","refresh_token":"r\u0000"}"#.to_vec(), "oauth.token.malformed", "refresh token with NUL"),
        (200, j, br#"{"access_token":"a","token_type":"Bearer","scope":"a\"b"}"#.to_vec(), "oauth.token.malformed", "scope with a quote"),
        (200, j, br#"{"access_token":"a","token_type":"Bearer","id_token":"a b.c"}"#.to_vec(), "oauth.token.malformed", "id token with a space"),
        (200, j, br#"{"access_token":"a","access_token":"b","token_type":"Bearer"}"#.to_vec(), "oauth.token.malformed", "duplicate keys"),
        (200, j, br#"{"access_token":"a","token_type":"Bearer""#.to_vec(), "oauth.token.malformed", "truncated JSON"),
        (200, j, br#"["access_token"]"#.to_vec(), "oauth.token.malformed", "not an object"),
        (200, j, b"access_token=a&token_type=bearer".to_vec(), "oauth.token.malformed", "form-encoded body"),
        (200, b"text/plain", br#"{"access_token":"a","token_type":"Bearer"}"#.to_vec(), "oauth.token.malformed", "content type not JSON"),
        (200, b"", br#"{"access_token":"a","token_type":"Bearer"}"#.to_vec(), "oauth.token.malformed", "no content type"),
        (200, j, br#"{"error":"bad_verification_code"}"#.to_vec(), "oauth.token.error", "200 with an error member"),
        (200, j, br#"{"access_token":"a","token_type":"Bearer","error":"invalid_grant"}"#.to_vec(), "oauth.token.invalid_grant", "200 with a token and an error"),
        (400, j, br#"{"error":"invalid_grant","error_description":"code used"}"#.to_vec(), "oauth.token.invalid_grant", "400 invalid_grant"),
        (401, j, br#"{"error":"invalid_client"}"#.to_vec(), "oauth.token.invalid_client", "401 invalid_client"),
        (400, j, br#"{"error":"unsupported_grant_type"}"#.to_vec(), "oauth.token.error", "400 other error"),
        (400, j, b"<html>".to_vec(), "oauth.token.bad_status", "400 without JSON"),
        (500, j, br#"{"access_token":"a","token_type":"Bearer"}"#.to_vec(), "oauth.token.bad_status", "500"),
        (302, j, b"".to_vec(), "oauth.token.bad_status", "302"),
    ];
    for (status, ct, body, want, what) in cases.iter() {
        let got = code_of(&parse_token_response(*status, ct, body, NOW));
        c.check(got == *want, &format!("token response {}: {} (want {})", what, got, want));
    }
    let nested = format!("{{\"access_token\":\"a\",\"token_type\":\"Bearer\",\"x\":{}1{}}}", "[".repeat(9), "]".repeat(9));
    c.check(code_of(&parse_token_response(200, j, nested.as_bytes(), NOW)) == "oauth.token.malformed", "nesting over depth 8 refused");
    c.check(code_of(&parse_token_response(200, j, br#"{"access_token":"a","token_type":"Bearer"}"#, 253402300801)) == "oauth.token.bad_expiry", "received_at after MAX_TIME refused");
    // Expiry arithmetic.
    c.check(expiry(NOW, 60) == NOW + 60 && expiry(253402300800, 31536000) == 253402300800 + 31536000, "expiry adds without overflow at the bounds");
    c.check(is_expired(100, 100) && !is_expired(99, 100) && is_expired(101, 100), "is_expired at the edge");
    c.check(needs_refresh(40, 100) && !needs_refresh(39, 100) && needs_refresh(0, 60) && needs_refresh(0, 0) && !needs_refresh(0, 61) && needs_refresh(u64::MAX, 1000), "needs_refresh with the 60 s skew");
    // Sealed plaintext.
    let t = ok.ok().unwrap();
    let enc = encode_tokens(&t);
    c.check(decode_tokens(&enc).map(|u| u.same_as(&t)).unwrap_or(false), "encode/decode round trip");
    let mut all_ok = true;
    for cut in 0..enc.len() {
        all_ok = all_ok && decode_tokens(&enc[..cut]).is_none();
    }
    c.check(all_ok, "every truncation of the plaintext refused");
    let mut extra = enc.clone();
    extra.push(0);
    c.check(decode_tokens(&extra).is_none(), "trailing byte refused");
    let mut v2 = enc.clone();
    v2[0] = 2;
    c.check(decode_tokens(&v2).is_none(), "unknown version refused");
    let mut ctl = enc.clone();
    ctl[12] = 10;
    c.check(decode_tokens(&ctl).is_none(), "control byte in the stored access token refused");
    let mut late = enc.clone();
    for b in late[1..9].iter_mut() {
        *b = 0xff;
    }
    c.check(decode_tokens(&late).is_none(), "stored expiry beyond the bound refused");
    // Refresh body and client authentication.
    let id = ClientId::new(b"demo-client").ok().unwrap();
    let secret = ClientSecret::new(b"demo-secret").ok().unwrap();
    c.check(s(&basic_authorization(&id, &secret)) == "Basic ZGVtby1jbGllbnQ6ZGVtby1zZWNyZXQ=", "Basic authorization known answer");
    let odd_id = ClientId::new(b"a:b%").ok().unwrap();
    c.check(s(&basic_authorization(&odd_id, &secret)) == "Basic YSUzQWIlMjU6ZGVtby1zZWNyZXQ=", "Basic form-encodes the id first (RFC 6749 §2.3.1)");
    c.check(code_of(&ClientSecret::new(b"")) == "oauth.config.bad_client_secret" && code_of(&ClientSecret::new(b"a\nb")) == "oauth.config.bad_client_secret", "bad client secrets refused");
    c.check(refresh_request_body(&id, Some(&secret), false, &t).map(|b| s(&b)).unwrap_or_default() == "grant_type=refresh_token&refresh_token=rt-1", "refresh body with Basic auth");
    c.check(refresh_request_body(&id, Some(&secret), true, &t).map(|b| s(&b)).unwrap_or_default() == "grant_type=refresh_token&refresh_token=rt-1&client_id=demo-client&client_secret=demo-secret", "refresh body with posted secret");
    c.check(refresh_request_body(&id, None, false, &t).map(|b| s(&b)).unwrap_or_default() == "grant_type=refresh_token&refresh_token=rt-1&client_id=demo-client", "refresh body of a public client");
    c.check(code_of(&refresh_request_body(&id, None, false, &no_expiry.ok().unwrap())) == "oauth.tokens.no_refresh_token", "refresh without a refresh token refused");
    let d = decls(4880);
    let p = d.oauth.provider(d.demo).ok().unwrap();
    let cb = parse_callback(format!("code=c%2B1&state={}", st_text(5)).as_bytes()).ok().unwrap();
    let v = Verifier::from_random(&RFC_OCTETS).ok().unwrap();
    let body = s(&code_request_body(p, &id, Some(&secret), false, cb.outcome().ok().unwrap(), &v));
    c.check(body == "grant_type=authorization_code&code=c%2B1&redirect_uri=https%3A%2F%2Fapp.example%2Foauth%2Fdemo%2Fcallback&code_verifier=dBjftJeZ4CVP-mB92K27uhbUJU1p1r_wW1gFWFOEjXk", &format!("code request body: {}", body));
}

fn jwt(payload: &str) -> String {
    format!("eyJhbGciOiJSUzI1NiJ9.{}.c2ln", s(&base64url_encode(payload.as_bytes())))
}

fn token_with_id(id_token: &str) -> cascabel_oauth::TokenSet {
    let body = format!("{{\"access_token\":\"a\",\"token_type\":\"Bearer\",\"id_token\":\"{}\"}}", id_token);
    parse_token_response(200, b"application/json", body.as_bytes(), NOW).ok().unwrap()
}

fn token_without_id() -> cascabel_oauth::TokenSet {
    parse_token_response(200, b"application/json", br#"{"access_token":"a","token_type":"Bearer"}"#, NOW).ok().unwrap()
}

fn check_id_tokens(c: &mut Checks) {
    let id = ClientId::new(b"demo-client").ok().unwrap();
    let iss: &[u8] = b"https://id.example";
    let nonce: &[u8] = b"n-0S6_WzA2Mj";
    let good = r#"{"iss":"https://id.example","aud":"demo-client","exp":1800003600,"iat":1800000000,"nonce":"n-0S6_WzA2Mj","sub":"user-42","email":"u@example.org","email_verified":true}"#;
    match check_id_token(&token_with_id(&jwt(good)), iss, &id, nonce, NOW) {
        Ok(claims) => c.check(claims.subject() == b"user-42" && claims.email() == b"u@example.org" && claims.email_verified(), "ID token claims"),
        Err(e) => c.check(false, &format!("ID token refused: {}", e.code())),
    }
    let multi = r#"{"iss":"https://id.example","aud":["other","demo-client"],"exp":1800003600,"nonce":"n-0S6_WzA2Mj","sub":"u"}"#;
    c.check(check_id_token(&token_with_id(&jwt(multi)), iss, &id, nonce, NOW).map(|c| !c.email_verified() && c.email().is_empty()).unwrap_or(false), "audience array containing the client id");
    let cases = [
        (r#"{"iss":"https://evil.example","aud":"demo-client","exp":1800003600,"nonce":"n-0S6_WzA2Mj","sub":"u"}"#, "oauth.id_token.issuer", "wrong issuer"),
        (r#"{"iss":"https://id.example/","aud":"demo-client","exp":1800003600,"nonce":"n-0S6_WzA2Mj","sub":"u"}"#, "oauth.id_token.issuer", "issuer with a trailing slash"),
        (r#"{"aud":"demo-client","exp":1800003600,"nonce":"n-0S6_WzA2Mj","sub":"u"}"#, "oauth.id_token.issuer", "no issuer"),
        (r#"{"iss":"https://id.example","aud":"other","exp":1800003600,"nonce":"n-0S6_WzA2Mj","sub":"u"}"#, "oauth.id_token.audience", "wrong audience"),
        (r#"{"iss":"https://id.example","aud":["other"],"exp":1800003600,"nonce":"n-0S6_WzA2Mj","sub":"u"}"#, "oauth.id_token.audience", "audience array without the client"),
        (r#"{"iss":"https://id.example","aud":"demo-client","exp":1800000000,"nonce":"n-0S6_WzA2Mj","sub":"u"}"#, "oauth.id_token.expired", "exp equal to now"),
        (r#"{"iss":"https://id.example","aud":"demo-client","nonce":"n-0S6_WzA2Mj","sub":"u"}"#, "oauth.id_token.expired", "no exp"),
        (r#"{"iss":"https://id.example","aud":"demo-client","exp":1800003600,"nonce":"other","sub":"u"}"#, "oauth.id_token.nonce", "wrong nonce"),
        (r#"{"iss":"https://id.example","aud":"demo-client","exp":1800003600,"sub":"u"}"#, "oauth.id_token.nonce", "no nonce"),
        (r#"{"iss":"https://id.example","aud":"demo-client","exp":1800003600,"nonce":"n-0S6_WzA2Mj"}"#, "oauth.id_token.malformed", "no sub"),
        (r#"{"iss":"https://id.example","aud":"demo-client","exp":1800003600,"nonce":"n-0S6_WzA2Mj","sub":"a b"}"#, "oauth.id_token.malformed", "sub with a space"),
        (r#"{"iss":"https://id.example","iss":"https://id.example","aud":"demo-client","exp":1800003600,"nonce":"n-0S6_WzA2Mj","sub":"u"}"#, "oauth.id_token.malformed", "duplicate claim"),
        (r#"{"iss":"https://id.example","aud":"demo-client","exp":"1800003600","nonce":"n-0S6_WzA2Mj","sub":"u"}"#, "oauth.id_token.malformed", "exp as a string"),
        (r#"{"iss":"https://id.example","aud":"demo-client","exp":1800003600,"nonce":"n-0S6_WzA2Mj","sub":"u","email_verified":"true"}"#, "oauth.id_token.malformed", "email_verified as a string"),
    ];
    for (payload, want, what) in cases.iter() {
        let got = code_of(&check_id_token(&token_with_id(&jwt(payload)), iss, &id, nonce, NOW));
        c.check(got == *want, &format!("ID token {}: {}", what, got));
    }
    for (tok, what) in [("abc", "one part"), ("a.b", "two parts"), ("a.b.c.d", "four parts"), (".YQ.c", "empty header"), ("a..c", "empty payload"), ("a.YQ.", "empty signature"), ("a.YR.c", "payload not canonical base64url")] {
        let got = code_of(&check_id_token(&token_with_id(tok), iss, &id, nonce, NOW));
        c.check(got == "oauth.id_token.malformed", &format!("ID token {}: {}", what, got));
    }
    c.check(code_of(&check_id_token(&token_without_id(), iss, &id, nonce, NOW)) == "oauth.id_token.missing", "no ID token");
}

fn check_describe(c: &mut Checks) {
    let d = decls(4880);
    let md = describe_markdown(&d.oauth, &d.outbound);
    c.check(md.contains("| demo | https://id.example/authorize | fake_token | https://app.example/oauth/demo/callback | profile read:items openid | setting `OAUTH_DEMO_CLIENT_ID` | setting `OAUTH_DEMO_CLIENT_SECRET`, HTTP Basic | S256 | 600 s | https://id.example |"), &format!("review row for demo:\n{}", md));
    c.check(md.contains("| plain | https://git.example/login/oauth/authorize | fake_token | https://app.example/oauth/plain/callback | repo | `plain-client` | setting `PLAIN_SECRET`, form body | S256 | 120 s | - |"), "review row for plain");
    let mut ob = OutboundDecl::new();
    let t = ob.add(Endpoint::new(b"t", Scheme::Http, b"127.0.0.1", b"/token").ok().unwrap().port(4881).ok().unwrap().allow(Method::Post).internal()).ok().unwrap();
    let mut od = OAuthDecl::new();
    let _ = od.add(Provider::new(b"local", ProviderUrl::loopback(4881, b"/authorize").ok().unwrap(), t, ProviderUrl::loopback(4882, b"/cb").ok().unwrap()).ok().unwrap().public_client(), &ob);
    let md2 = describe_markdown(&od, &ob);
    c.check(md2.contains("http://127.0.0.1:4881/authorize **(plain HTTP loopback: tests only)**") && md2.contains("none (public client, PKCE only)"), "loopback and public client are marked");
    let j = describe_json(&d.oauth, &d.outbound);
    c.check(cascabel_json::decode(&j).is_ok() && s(&j).contains("\"pkce\":\"S256\"") && s(&j).contains("\"client_id_setting\":\"OAUTH_DEMO_CLIENT_ID\""), "describe_json decodes and names the settings");
    c.check(!md.contains("demo-secret") && !s(&j).contains("demo-secret"), "no secret value in the review");
    c.check(md.contains("| https://id.example (callback `iss` required) |") && s(&j).contains("\"callback_iss_required\":true"), "required callback iss shown in the review");
    // Declared values cannot add columns to the review table.
    let mut od3 = OAuthDecl::new();
    let _ = od3.add(
        Provider::new(b"idp", ProviderUrl::https(b"id.example", b"/authorize").ok().unwrap(), d.oauth.provider(d.demo).ok().unwrap().token_endpoint(), ProviderUrl::https(b"app.example", b"/cb").ok().unwrap())
            .ok().unwrap()
            .scope(b"read|PKCE|plain").ok().unwrap()
            .client_id(b"x`|`fake-col").ok().unwrap()
            .openid(b"https://a|b`c").ok().unwrap(),
        &d.outbound,
    );
    let md3 = describe_markdown(&od3, &d.outbound);
    let row = md3.lines().find(|l| l.starts_with("| idp |")).unwrap_or("");
    let bytes = row.as_bytes();
    let mut pipes = 0;
    for (i, &b) in bytes.iter().enumerate() {
        if b == b'|' && (i == 0 || bytes[i - 1] != b'\\') {
            pipes += 1;
        }
    }
    c.check(pipes == 11 && row.contains("read\\|PKCE\\|plain") && row.contains("x\\`\\|\\`fake-col"), &format!("hostile scope, client id and issuer stay in their cells: {}", row));
}

// ---------------------------------------------------------------------------
// The fake provider
// ---------------------------------------------------------------------------

struct Issued {
    code: String,
    challenge: String,
    nonce: String,
    behaviour: String,
}

struct Fake {
    issued: Vec<Issued>,
    token_calls: u32,
    last_auth: String,
    last_body: String,
}

fn read_request(st: &mut TcpStream) -> Vec<u8> {
    let mut buf = Vec::new();
    let mut chunk = [0u8; 4096];
    let _ = st.set_read_timeout(Some(Duration::from_millis(2000)));
    loop {
        if let Some(end) = cascabel_fetch::head_end(&buf) {
            let head = String::from_utf8_lossy(&buf[..end]).to_ascii_lowercase();
            let mut len = 0;
            for line in head.split("\r\n") {
                if let Some(v) = line.strip_prefix("content-length: ") {
                    len = v.trim().parse::<usize>().unwrap_or(0);
                }
            }
            if buf.len() >= end + len {
                return buf;
            }
        }
        match st.read(&mut chunk) {
            Ok(0) | Err(_) => return buf,
            Ok(n) => buf.extend_from_slice(&chunk[..n]),
        }
    }
}

fn form(body: &str) -> Vec<(String, String)> {
    body.split('&')
        .filter(|p| !p.is_empty())
        .map(|p| {
            let mut kv = p.splitn(2, '=');
            let k = kv.next().unwrap_or("");
            let v = kv.next().unwrap_or("");
            (s(&percent_decode(k.as_bytes(), true)), s(&percent_decode(v.as_bytes(), true)))
        })
        .collect()
}

fn get<'a>(f: &'a [(String, String)], k: &str) -> &'a str {
    for (a, b) in f {
        if a == k {
            return b;
        }
    }
    ""
}

fn respond(st: &mut TcpStream, status: &str, ct: &str, body: &[u8]) {
    let head = format!("HTTP/1.1 {}\r\nContent-Type: {}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n", status, ct, body.len());
    let _ = st.write_all(head.as_bytes());
    let _ = st.write_all(body);
}

fn id_token_for(nonce: &str) -> String {
    jwt(&format!(r#"{{"iss":"https://id.example","aud":"demo-client","exp":4000000000,"nonce":"{}","sub":"user-42","email":"u@example.org","email_verified":true}}"#, nonce))
}

fn serve(mut st: TcpStream, fake: Arc<Mutex<Fake>>) {
    let req = read_request(&mut st);
    let text = s(&req);
    let line = text.split("\r\n").next().unwrap_or("").to_string();
    let end = cascabel_fetch::head_end(&req).unwrap_or(req.len());
    let body = s(&req[end.min(req.len())..]);
    let auth = text
        .split("\r\n")
        .find(|l| l.to_ascii_lowercase().starts_with("authorization: "))
        .map(|l| l[15..].to_string())
        .unwrap_or_default();
    if line.starts_with("GET /api/me ") {
        if auth == "Bearer at-1" || auth == "Bearer at-2" {
            respond(&mut st, "200 OK", "application/json", br#"{"id":42}"#);
        } else {
            respond(&mut st, "401 Unauthorized", "application/json", br#"{"error":"invalid_token"}"#);
        }
        return;
    }
    if !line.starts_with("POST /token ") {
        respond(&mut st, "404 Not Found", "text/plain", b"no");
        return;
    }
    let f = form(&body);
    let issued = {
        let mut fk = match fake.lock() {
            Ok(f) => f,
            Err(_) => return,
        };
        fk.token_calls += 1;
        fk.last_auth = auth.clone();
        fk.last_body = body.clone();
        let code = get(&f, "code").to_string();
        match fk.issued.iter().position(|i| i.code == code) {
            Some(p) => Some(fk.issued.remove(p)),
            None => None,
        }
    };
    // Client authentication: demo uses Basic, plain posts its secret.
    let basic_ok = auth == "Basic ZGVtby1jbGllbnQ6ZGVtby1zZWNyZXQ=";
    let post_ok = get(&f, "client_id") == "plain-client" && get(&f, "client_secret") == "plain-secret";
    if !basic_ok && !post_ok {
        respond(&mut st, "401 Unauthorized", "application/json", br#"{"error":"invalid_client"}"#);
        return;
    }
    if get(&f, "grant_type") == "refresh_token" {
        if get(&f, "refresh_token") == "rt-1" {
            respond(&mut st, "200 OK", "application/json", br#"{"access_token":"at-2","token_type":"Bearer","expires_in":3600}"#);
        } else {
            respond(&mut st, "400 Bad Request", "application/json", br#"{"error":"invalid_grant"}"#);
        }
        return;
    }
    if get(&f, "grant_type") != "authorization_code" {
        respond(&mut st, "400 Bad Request", "application/json", br#"{"error":"unsupported_grant_type"}"#);
        return;
    }
    let issued = match issued {
        Some(i) => i,
        None => {
            respond(&mut st, "400 Bad Request", "application/json", br#"{"error":"invalid_grant"}"#);
            return;
        }
    };
    let verifier = get(&f, "code_verifier");
    let computed = s(&base64url_encode(&sha256(verifier.as_bytes())));
    if computed != issued.challenge {
        respond(&mut st, "400 Bad Request", "application/json", br#"{"error":"invalid_grant","error_description":"PKCE"}"#);
        return;
    }
    let redirect = get(&f, "redirect_uri");
    if redirect != "https://app.example/oauth/demo/callback" && redirect != "https://app.example/oauth/plain/callback" {
        respond(&mut st, "400 Bad Request", "application/json", br#"{"error":"invalid_grant"}"#);
        return;
    }
    match issued.behaviour.as_str() {
        "big" => {
            let pad = "p".repeat(20000);
            respond(&mut st, "200 OK", "application/json", format!(r#"{{"access_token":"at-1","token_type":"Bearer","pad":"{}"}}"#, pad).as_bytes());
        }
        "garbage" => respond(&mut st, "200 OK", "application/json", br#"{"access_token":"at-1","token_type":"#),
        "html" => respond(&mut st, "200 OK", "text/html", b"<html>login</html>"),
        "fail" => respond(&mut st, "503 Service Unavailable", "application/json", br#"{"error":"temporarily_unavailable"}"#),
        "badnonce" => {
            let body = format!(r#"{{"access_token":"at-1","token_type":"Bearer","expires_in":3600,"id_token":"{}"}}"#, id_token_for("wrong"));
            respond(&mut st, "200 OK", "application/json", body.as_bytes());
        }
        "short" => respond(&mut st, "200 OK", "application/json", br#"{"access_token":"at-1","token_type":"Bearer","expires_in":30,"refresh_token":"rt-1"}"#),
        _ => {
            let body = format!(
                r#"{{"access_token":"at-1","token_type":"Bearer","expires_in":3600,"refresh_token":"rt-1","scope":"profile read:items openid","id_token":"{}"}}"#,
                id_token_for(&issued.nonce)
            );
            respond(&mut st, "200 OK", "application/json", body.as_bytes());
        }
    }
}

fn port_range() -> (u16, u16) {
    let text = std::env::var("OAUTH_TEST_PORTS").unwrap_or_default();
    let mut parts = text.split('-');
    let a = parts.next().and_then(|p| p.trim().parse::<u16>().ok());
    let b = parts.next().and_then(|p| p.trim().parse::<u16>().ok());
    match (a, b) {
        (Some(a), Some(b)) if a <= b => (a, b),
        _ => (4880, 4889),
    }
}

fn start_fake(fake: Arc<Mutex<Fake>>) -> Option<u16> {
    let (lo, hi) = port_range();
    let mut port = lo;
    let listener = loop {
        match TcpListener::bind(("127.0.0.1", port)) {
            Ok(l) => break l,
            Err(_) => {
                if port >= hi {
                    return None;
                }
                port += 1;
            }
        }
    };
    std::thread::spawn(move || {
        for st in listener.incoming() {
            if let Ok(st) = st {
                let f = fake.clone();
                std::thread::spawn(move || serve(st, f));
            }
        }
    });
    Some(port)
}

fn query_of(location: &[u8]) -> Vec<(String, String)> {
    let url = s(location);
    form(url.splitn(2, '?').nth(1).unwrap_or(""))
}

/// What the browser and the provider's consent page do: read the authorize URL, register a
/// code bound to its challenge and nonce, and give the callback query.
fn approve(fake: &Arc<Mutex<Fake>>, location: &[u8], code: &str, behaviour: &str) -> String {
    let f = query_of(location);
    if let Ok(mut fk) = fake.lock() {
        fk.issued.push(Issued {
            code: code.to_string(),
            challenge: get(&f, "code_challenge").to_string(),
            nonce: get(&f, "nonce").to_string(),
            behaviour: behaviour.to_string(),
        });
    }
    format!("code={}&state={}", code, get(&f, "state"))
}

fn state_of(location: &[u8]) -> String {
    get(&query_of(location), "state").to_string()
}

fn cookie_header(b: &cascabel_oauth_shell::Begin) -> String {
    let set = s(b.set_cookie().as_bytes());
    format!("__Host-oauth={}", s(&cookie_value(&set)))
}

fn check_live(c: &mut Checks) {
    let fake = Arc::new(Mutex::new(Fake { issued: Vec::new(), token_calls: 0, last_auth: String::new(), last_body: String::new() }));
    let port = match start_fake(fake.clone()) {
        Some(p) => p,
        None => {
            c.live(false, "no free port for the fake provider (OAUTH_TEST_PORTS)");
            return;
        }
    };
    println!("live fake provider on 127.0.0.1:{}", port);
    let d = decls(port);
    // Loading settings: every problem listed by name, never by value.
    match OAuth::load(d.oauth.clone(), Client::new(d.outbound.clone()), xkey(1), &|_: &str| None) {
        Ok(_) => c.live(false, "load without settings must fail"),
        Err(issues) => c.live(
            issues.len() == 3 && issues.iter().all(|i| i.code == "oauth.config.missing_setting") && issues.iter().any(|i| i.setting == "PLAIN_SECRET"),
            &format!("missing settings listed by name: {:?}", issues),
        ),
    }
    match OAuth::load(d.oauth.clone(), Client::new(d.outbound.clone()), xkey(1), &settings) {
        Ok(_) => c.live(false, "a secret with spaces must be refused"),
        Err(issues) => c.live(issues.len() == 1 && issues[0].setting == "PLAIN_SECRET" && issues[0].code == "oauth.config.bad_client_secret" && !format!("{:?}", issues).contains("visible"), "bad secret reported without its value"),
    }
    match OAuth::load(d.oauth.clone(), Client::new(OutboundDecl::new()), xkey(1), &good_settings) {
        Ok(_) => c.live(false, "a client without the token endpoints must be refused"),
        Err(issues) => c.live(issues.len() == 3 && issues[0].code == "oauth.decl.unknown_endpoint", "token endpoints checked against the fetch client's declaration"),
    }
    let log = Arc::new(MemoryLog::new());
    let oauth = match OAuth::load(d.oauth.clone(), Client::new(d.outbound.clone()), xkey(1), &good_settings) {
        Ok(o) => o.logging(log.clone()),
        Err(issues) => {
            c.live(false, &format!("load: {:?}", issues));
            return;
        }
    };
    let alice = Owner::session(b"session-alice");

    // 1. Success, OpenID Connect, HTTP Basic.
    let b = oauth.begin(d.demo, None, &alice, NOW).ok().unwrap();
    let loc = s(b.location().as_bytes());
    c.live(loc.starts_with("https://id.example/authorize?response_type=code&client_id=demo-client&redirect_uri=https%3A%2F%2Fapp.example%2Foauth%2Fdemo%2Fcallback&") && loc.contains("&code_challenge_method=S256&nonce="), "begin: authorize URL from the declaration");
    c.live(s(b.set_cookie().as_bytes()).starts_with("__Host-oauth=") && s(b.set_cookie().as_bytes()).ends_with("; Max-Age=600; Path=/; Secure; HttpOnly; SameSite=Lax"), "begin: flow cookie");
    let cookie = cookie_header(&b);
    let query = approve(&fake, b.location().as_bytes(), "code-good", "good");
    match &oauth.finish(d.demo, query.as_bytes(), Some(cookie.as_bytes()), &alice, NOW + 5) {
        Ok(conn) => {
            let claims_ok = conn.claims.as_ref().map(|c| c.subject() == b"user-42" && c.email_verified()).unwrap_or(false);
            c.live(claims_ok && conn.expires_at == NOW + 5 + 3600 && conn.refreshable && conn.scope == b"profile read:items openid", "finish: connected with ID claims, expiry, scopes");
            let stored = s(conn.tokens.as_text());
            c.live(!stored.contains("at-1") && !stored.contains("rt-1") && stored.len() > 60, "tokens handed over sealed (no plaintext token in the stored form)");
        }
        Err(e) => c.live(false, &format!("finish: {}", e.code())),
    }
    let auth_seen = fake.lock().map(|f| f.last_auth.clone()).unwrap_or_default();
    let body_seen = fake.lock().map(|f| f.last_body.clone()).unwrap_or_default();
    c.live(auth_seen == "Basic ZGVtby1jbGllbnQ6ZGVtby1zZWNyZXQ=" && !body_seen.contains("client_secret") && body_seen.contains("code_verifier="), "token request: Basic auth, verifier in the body, no secret in the body");
    c.live(oauth.pending() == 0, "the finished flow left the table");

    // 2. Replayed state: the same callback again.
    let calls = fake.lock().map(|f| f.token_calls).unwrap_or(0);
    c.live(code_of(&oauth.finish(d.demo, query.as_bytes(), Some(cookie.as_bytes()), &alice, NOW + 6)) == "oauth.callback.unknown_state", "replayed callback refused");
    c.live(fake.lock().map(|f| f.token_calls).unwrap_or(0) == calls, "a replay never reaches the token endpoint");

    // 3. Wrong state.
    let b = oauth.begin(d.demo, Some(cookie.as_bytes()), &alice, NOW).ok().unwrap();
    c.live(cookie_header(&b) == cookie, "begin keeps the browser's flow cookie (two tabs can run flows)");
    let _ = approve(&fake, b.location().as_bytes(), "code-wrong-state", "good");
    let forged = format!("code=code-wrong-state&state={}", st_text(77));
    c.live(code_of(&oauth.finish(d.demo, forged.as_bytes(), Some(cookie.as_bytes()), &alice, NOW + 5)) == "oauth.callback.unknown_state", "callback with a state never issued refused");
    let real = format!("code=code-wrong-state&state={}", state_of(b.location().as_bytes()));
    c.live(oauth.finish(d.demo, real.as_bytes(), Some(cookie.as_bytes()), &alice, NOW + 5).is_ok(), "the real state still works after a forged one");

    // 4. Wrong browser, wrong session, no cookie: the state is spent anyway.
    let cases: [(&str, Option<String>, Owner); 3] = [
        ("another browser", Some(format!("__Host-oauth={}", st_text(80))), alice.clone()),
        ("another session", Some(cookie.clone()), Owner::session(b"session-mallory")),
        ("no flow cookie", None, alice.clone()),
    ];
    for (what, ck, owner) in cases.iter() {
        let b = oauth.begin(d.demo, Some(cookie.as_bytes()), &alice, NOW).ok().unwrap();
        let q = approve(&fake, b.location().as_bytes(), &format!("code-{}", what.replace(' ', "-")), "good");
        let got = code_of(&oauth.finish(d.demo, q.as_bytes(), ck.as_ref().map(|s| s.as_bytes()), owner, NOW + 5));
        c.live(got == "oauth.callback.wrong_browser", &format!("callback from {}: {}", what, got));
        let again = code_of(&oauth.finish(d.demo, q.as_bytes(), Some(cookie.as_bytes()), &alice, NOW + 5));
        c.live(again == "oauth.callback.unknown_state", &format!("after {}, the state is spent: {}", what, again));
    }

    // 5. Wrong provider: a demo flow finished at plain's callback.
    let b = oauth.begin(d.demo, Some(cookie.as_bytes()), &alice, NOW).ok().unwrap();
    let q = approve(&fake, b.location().as_bytes(), "code-xprov", "good");
    c.live(code_of(&oauth.finish(d.plain, q.as_bytes(), Some(cookie.as_bytes()), &alice, NOW + 5)) == "oauth.callback.wrong_provider", "flow finished at another provider's callback refused");

    // 6. PKCE mismatch: the provider bound the code to another challenge.
    let b = oauth.begin(d.demo, Some(cookie.as_bytes()), &alice, NOW).ok().unwrap();
    let q = approve(&fake, b.location().as_bytes(), "code-pkce", "good");
    if let Ok(mut fk) = fake.lock() {
        if let Some(i) = fk.issued.iter_mut().find(|i| i.code == "code-pkce") {
            i.challenge = String::from("E9Melhoa2OwvFrEMTJguCHaoeK1t8URWbuGJSstw-cM");
        }
    }
    c.live(code_of(&oauth.finish(d.demo, q.as_bytes(), Some(cookie.as_bytes()), &alice, NOW + 5)) == "oauth.token.invalid_grant", "PKCE mismatch: the provider refuses, invalid_grant");

    // 7. Provider errors.
    let b = oauth.begin(d.demo, Some(cookie.as_bytes()), &alice, NOW).ok().unwrap();
    let q = format!("error=access_denied&state={}", state_of(b.location().as_bytes()));
    c.live(code_of(&oauth.finish(d.demo, q.as_bytes(), Some(cookie.as_bytes()), &alice, NOW + 5)) == "oauth.callback.access_denied", "user said no: access_denied (403)");
    let b = oauth.begin(d.demo, Some(cookie.as_bytes()), &alice, NOW).ok().unwrap();
    let q = format!("code=never-issued&state={}", state_of(b.location().as_bytes()));
    c.live(code_of(&oauth.finish(d.demo, q.as_bytes(), Some(cookie.as_bytes()), &alice, NOW + 5)) == "oauth.token.invalid_grant", "unknown code: invalid_grant");
    let behaviours = [
        ("code-big", "big", "oauth.token.too_large", "oversized token response"),
        ("code-garbage", "garbage", "oauth.token.malformed", "malformed token response"),
        ("code-html", "html", "oauth.token.malformed", "HTML instead of JSON"),
        ("code-fail", "fail", "oauth.token.bad_status", "503 from the token endpoint"),
        ("code-nonce", "badnonce", "oauth.id_token.nonce", "ID token with another flow's nonce"),
    ];
    for (code, behaviour, want, what) in behaviours.iter() {
        let b = oauth.begin(d.demo, Some(cookie.as_bytes()), &alice, NOW).ok().unwrap();
        let q = approve(&fake, b.location().as_bytes(), code, behaviour);
        let got = code_of(&oauth.finish(d.demo, q.as_bytes(), Some(cookie.as_bytes()), &alice, NOW + 5));
        c.live(got == *want, &format!("{}: {}", what, got));
    }
    let b = oauth.begin(d.demo, Some(cookie.as_bytes()), &alice, NOW).ok().unwrap();
    let q = approve(&fake, b.location().as_bytes(), "code-iss", "good") + "&iss=https%3A%2F%2Fevil.example";
    c.live(code_of(&oauth.finish(d.demo, q.as_bytes(), Some(cookie.as_bytes()), &alice, NOW + 5)) == "oauth.callback.wrong_issuer", "callback naming another issuer refused (RFC 9207)");

    // 8. Flow expiry.
    let b = oauth.begin(d.demo, Some(cookie.as_bytes()), &alice, NOW).ok().unwrap();
    let q = approve(&fake, b.location().as_bytes(), "code-late", "good");
    c.live(code_of(&oauth.finish(d.demo, q.as_bytes(), Some(cookie.as_bytes()), &alice, NOW + 600)) == "oauth.callback.expired", "callback after the flow lifetime refused");

    // 9. Plain OAuth provider, client_secret_post, refresh and expiry.
    let b = oauth.begin(d.plain, None, &Owner::anonymous(), NOW).ok().unwrap();
    c.live(s(b.set_cookie().as_bytes()).contains("Max-Age=120"), "cookie lifetime follows the provider's flow lifetime");
    let ck = cookie_header(&b);
    let q = approve(&fake, b.location().as_bytes(), "code-short", "short");
    let conn = oauth.finish(d.plain, q.as_bytes(), Some(ck.as_bytes()), &Owner::anonymous(), NOW + 1);
    let body_seen = fake.lock().map(|f| f.last_body.clone()).unwrap_or_default();
    c.live(body_seen.contains("client_id=plain-client&client_secret=plain-secret") && fake.lock().map(|f| f.last_auth.is_empty()).unwrap_or(false), "client_secret_post: credentials in the body, no Authorization header");
    let conn = match conn {
        Ok(c) => c,
        Err(e) => {
            c.live(false, &format!("plain finish: {}", e.code()));
            return;
        }
    };
    c.live(conn.claims.is_none() && conn.expires_at == NOW + 31, "plain provider: no claims, 30 s token");
    let sealed = conn.tokens.clone();
    let api_client = Client::new(d.outbound.clone());
    let api = |t: &SealedTokens, now: u64| -> Result<u16, OAuthError> {
        let b = api_client.request(d.api, Method::Get).ok().unwrap().segment(b"me").ok().unwrap();
        let b = oauth.authorize(d.plain, t, b, now)?;
        match api_client.send(b.finish()) {
            Ok(r) => Ok(r.status),
            Err(_) => Err(OAuthError::Unreachable),
        }
    };
    c.live(api(&sealed, NOW + 2).ok() == Some(200), "authorize adds the bearer token; the API accepts it");
    c.live(code_of(&api(&sealed, NOW + 31)) == "oauth.tokens.expired", "an expired access token is not sent");
    c.live(oauth.fresh(d.plain, &sealed, NOW + 2).map(|o| o.is_some()).unwrap_or(false), "fresh within the 60 s skew refreshes");
    match &oauth.refresh(d.plain, &sealed, NOW + 40) {
        Ok(r) => {
            c.live(r.expires_at == NOW + 40 + 3600 && r.refreshable, "refresh: new expiry, old refresh token kept");
            c.live(api(&r.tokens, NOW + 41).ok() == Some(200), "the refreshed token works");
            c.live(oauth.fresh(d.plain, &r.tokens, NOW + 41).map(|o| o.is_none()).unwrap_or(false), "fresh leaves a token that is good for an hour");
            c.live(oauth.refresh(d.plain, &r.tokens, NOW + 50).is_ok(), "the kept refresh token refreshes again");
        }
        Err(e) => c.live(false, &format!("refresh: {}", e.code())),
    }

    // 10. Forged and misplaced sealed tokens.
    c.live(code_of(&oauth.expires_at(d.demo, &sealed)) == "oauth.tokens.forged", "tokens of one provider do not open as another's");
    let mut bad = sealed.as_text().to_vec();
    let mid = bad.len() / 2;
    bad[mid] = if bad[mid] == b'A' { b'B' } else { b'A' };
    c.live(code_of(&oauth.expires_at(d.plain, &SealedTokens::from_stored(&bad))) == "oauth.tokens.forged", "tampered sealed tokens refused");
    let other_key = OAuth::load(d.oauth.clone(), Client::new(d.outbound.clone()), xkey(2), &good_settings).ok().unwrap();
    c.live(code_of(&other_key.expires_at(d.plain, &sealed)) == "oauth.tokens.forged", "sealed tokens do not open under another key");

    // 11. The log: codes and numbers only.
    let events = log.events();
    let text = format!("{:?}", events);
    c.live(events.iter().any(|e| matches!(e, OAuthEvent::Connected { .. })) && events.iter().any(|e| matches!(e, OAuthEvent::Refreshed { .. })), "log has connected and refreshed events");
    c.live(events.iter().any(|e| matches!(e, OAuthEvent::FlowRefused { code: "oauth.callback.unknown_state", .. })), "log has the refusals by code");
    c.live(!text.contains("at-1") && !text.contains("rt-1") && !text.contains("code-good") && !text.contains("secret") && !text.contains("__Host"), "no token, code, secret or cookie in the log");
}

/// Regression for the flow-table exhaustion finding: anonymous visitors (no cookie, no
/// session) must not be able to fill the table and lock every signed-in user out of `begin`.
fn check_flood(c: &mut Checks) {
    let d = decls(4880);
    let oauth = match OAuth::load(d.oauth.clone(), Client::new(d.outbound.clone()), xkey(1), &good_settings) {
        Ok(o) => o,
        Err(issues) => {
            c.check(false, &format!("load: {:?}", issues));
            return;
        }
    };
    let mut all_ok = true;
    for _ in 0..MAX_PENDING {
        all_ok = all_ok && oauth.begin(d.demo, None, &Owner::anonymous(), NOW).is_ok();
    }
    c.check(all_ok, "1024 anonymous begins (an attacker without cookies) all answer");
    c.check(oauth.pending() <= MAX_PENDING, "the table stays bounded under an anonymous flood");
    let alice = Owner::session(b"session-alice");
    c.check(oauth.begin(d.demo, None, &alice, NOW + 1).is_ok(), "after an anonymous flood a signed-in user can still begin");
    c.check(oauth.begin(d.demo, None, &Owner::anonymous(), NOW + 2).is_ok(), "after an anonymous flood a new anonymous visitor can still begin");
    // RFC 9207: a provider declared with requires_iss refuses a callback without `iss`.
    let b = oauth.begin(d.strict, None, &alice, NOW).ok().unwrap();
    let cookie = cookie_header(&b);
    let q = format!("code=c1&state={}", state_of(b.location().as_bytes()));
    c.check(code_of(&oauth.finish(d.strict, q.as_bytes(), Some(cookie.as_bytes()), &alice, NOW + 5)) == "oauth.callback.wrong_issuer", "requires_iss: callback without iss refused");
    let b = oauth.begin(d.strict, None, &alice, NOW).ok().unwrap();
    let cookie = cookie_header(&b);
    let q = format!("code=c1&state={}&iss=https%3A%2F%2Fid.example", state_of(b.location().as_bytes()));
    let got = code_of(&oauth.finish(d.strict, q.as_bytes(), Some(cookie.as_bytes()), &alice, NOW + 5));
    c.check(got != "oauth.callback.wrong_issuer" && got != "oauth.callback.unknown_state", &format!("requires_iss: callback with the right iss passes the iss check (then {})", got));
}

fn main() {
    let mut c = Checks { passed: 0, failed: 0 };
    check_codes(&mut c);
    check_decls(&mut c);
    check_pkce(&mut c);
    check_authorize_url(&mut c);
    check_callback(&mut c);
    check_flow_table(&mut c);
    check_tokens(&mut c);
    check_id_tokens(&mut c);
    check_describe(&mut c);
    check_flood(&mut c);
    check_live(&mut c);
    println!("oauth self-check: {} checks, {} failed", c.passed + c.failed, c.failed);
    if c.failed > 0 {
        std::process::exit(1);
    }
}
