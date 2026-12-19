//! cascabel_oauth_shell: the IO half of the OAuth 2.0 / OpenID Connect client (Rust dialect).
//!
//! It moves bytes between the app, the OS random source and clock (cascabel_crypto), the
//! token endpoint (cascabel_fetch) and the pure core (cascabel_oauth), which decides
//! everything. What an app gets:
//!
//! - `OAuth::load` / `load_env`: the providers' client ids and secrets read from settings,
//!   every missing or malformed one listed by name (never by value);
//! - `begin`: the redirect to the provider and the flow cookie (a handler answers 303 with
//!   `Begin::location` and `Begin::set_cookie`);
//! - `finish`: the callback; the state is taken from the flow table (single use), the flow's
//!   browser binding, provider and expiry are checked, the code is exchanged with the PKCE
//!   verifier, and the tokens come back sealed (`SealedTokens`), never in the clear;
//! - `refresh`, `fresh` and `authorize`: keeping a connection alive and calling the provider's
//!   API with the access token, which this API never hands to the app in the clear (the
//!   lower-level codec in cascabel_oauth is public, so this is a convention: USAGE.md, "Do not").
//!
//! It has no contracts of its own and is tested, not proved (`tests/self_check.rs` runs every
//! path against a loopback fake provider).

pub mod log;

pub use crate::log::{MemoryLog, NoLog, OAuthEvent, OAuthLog, ToLog};
pub use cascabel_oauth::{
    ClientAuth, ClientIdSource, IdClaims, OAuthDecl, OAuthError, Owner, Provider, ProviderId, ProviderUrl, SecretSource,
};

use cascabel_core::HeaderValue;
use cascabel_crypto::{random, XKey};
use cascabel_fetch_shell::{Client, ContentType, FetchError, Method, OutboundDecl, RequestBuilder};
use cascabel_json::{Json, Member, Number};
use cascabel_oauth::decl::check_token_endpoint;
use cascabel_oauth::{
    authorize_url, basic_authorization, check_flow, check_id_token, code_request_body, decode_tokens, encode_tokens,
    needs_refresh, parse_callback, parse_token_response, refresh_request_body, Binding, ClientId, ClientSecret,
    FlowCookie, FlowTable, Nonce, State, TokenSet, Verifier, RANDOM_BYTES,
};
use std::sync::{Arc, Mutex};

// ---------------------------------------------------------------------------
// Settings
// ---------------------------------------------------------------------------

/// One problem found while loading: the setting's name and the error's code, never a value.
#[derive(Clone, Debug, PartialEq)]
pub struct SettingIssue {
    pub setting: String,
    pub code: &'static str,
}

/// A provider's client, loaded.
struct Creds {
    id: ClientId,
    secret: Option<ClientSecret>,
    post: bool,
}

fn text(bytes: &[u8]) -> String {
    String::from_utf8_lossy(bytes).to_string()
}

fn load_creds(p: &Provider, lookup: &dyn Fn(&str) -> Option<String>, issues: &mut Vec<SettingIssue>) -> Option<Creds> {
    let id = match p.client_id_source() {
        ClientIdSource::Literal(v) => ClientId::new(v.as_slice()).ok(),
        ClientIdSource::Setting(name) => match lookup(&text(name)) {
            Some(v) if !v.is_empty() => match ClientId::new(v.as_bytes()) {
                Ok(id) => Some(id),
                Err(e) => {
                    issues.push(SettingIssue { setting: text(name), code: e.code() });
                    None
                }
            },
            _ => {
                issues.push(SettingIssue { setting: text(name), code: OAuthError::MissingSetting.code() });
                None
            }
        },
    };
    let (secret, post) = match p.secret_source() {
        SecretSource::Public => (None, false),
        SecretSource::Setting(name, auth) => {
            let post = match auth {
                ClientAuth::Basic => false,
                ClientAuth::Post => true,
            };
            match lookup(&text(name)) {
                Some(v) if !v.is_empty() => match ClientSecret::new(v.as_bytes()) {
                    Ok(s) => (Some(s), post),
                    Err(e) => {
                        issues.push(SettingIssue { setting: text(name), code: e.code() });
                        return None;
                    }
                },
                _ => {
                    issues.push(SettingIssue { setting: text(name), code: OAuthError::MissingSetting.code() });
                    return None;
                }
            }
        }
    };
    match id {
        Some(id) => Some(Creds { id, secret, post }),
        None => None,
    }
}

// ---------------------------------------------------------------------------
// Sealed tokens
// ---------------------------------------------------------------------------

/// A provider's tokens, sealed with the app's at-rest key (XChaCha20-Poly1305, a context bound
/// to the provider's name): what the app stores. It has no accessor for the token and no
/// `Debug`/`Display`; this crate opens it to add a `Bearer` header or to refresh. An app that
/// holds the key could still open it with `cascabel_oauth::decode_tokens` (the context is the
/// fixed `cascabel-oauth-tokens/1:<name>`): not opening it elsewhere is a convention.
#[derive(Clone, PartialEq)]
pub struct SealedTokens {
    text: Vec<u8>,
}

impl SealedTokens {
    /// The stored form (base64url text): put it in a database column.
    pub fn as_text(&self) -> &[u8] {
        &self.text
    }

    /// From the stored form. Nothing is checked until it is opened (`Forged` then).
    pub fn from_stored(text: &[u8]) -> SealedTokens {
        SealedTokens { text: text.to_vec() }
    }
}

fn context(p: &Provider) -> Vec<u8> {
    let mut c = b"cascabel-oauth-tokens/1:".to_vec();
    c.extend_from_slice(p.name());
    c
}

// ---------------------------------------------------------------------------
// Results handed to the app
// ---------------------------------------------------------------------------

/// The flow cookie's `Set-Cookie` value: `__Host-oauth=VALUE; Max-Age=TTL; Path=/; Secure;
/// HttpOnly; SameSite=Lax`, the attributes fixed by cascabel_oauth. Only `begin` makes one.
/// The server writes it through a typed cookie slot (USAGE.md, "Wiring into the server"),
/// as it writes the session cookie; there is no way to set its attributes.
#[derive(Clone)]
pub struct FlowSetCookie {
    value: HeaderValue,
    token: String,
    max_age_seconds: u64,
}

impl FlowSetCookie {
    /// The canonical cookie name (`__Host-oauth`), matching `cascabel::OAUTH_COOKIE_NAME`.
    pub fn cookie_name(&self) -> &'static str {
        "__Host-oauth"
    }

    /// The opaque flow-cookie value to pass to `cascabel::Response::set_oauth_cookie`.
    pub fn cookie_value(&self) -> &str {
        &self.token
    }

    /// The declared flow lifetime in seconds to pass to `cascabel::Response::set_oauth_cookie`.
    pub fn max_age_seconds(&self) -> u64 {
        self.max_age_seconds
    }

    /// The value after `Set-Cookie: ` (no CR or LF: a `HeaderValue`).
    pub fn as_bytes(&self) -> &[u8] {
        self.value.as_bytes()
    }

    /// Appends the whole header line, `Set-Cookie: VALUE\r\n`.
    pub fn write_header(&self, out: &mut Vec<u8>) {
        out.extend_from_slice(b"Set-Cookie: ");
        out.extend_from_slice(self.value.as_bytes());
        out.extend_from_slice(b"\r\n");
    }
}

/// What `begin` gives a handler: answer `303 See Other` with `Location: location()` and the
/// flow cookie `set_cookie()`.
pub struct Begin {
    location: HeaderValue,
    set_cookie: FlowSetCookie,
}

impl Begin {
    pub fn location(&self) -> &HeaderValue {
        &self.location
    }

    pub fn set_cookie(&self) -> &FlowSetCookie {
        &self.set_cookie
    }
}

/// A finished connection: the provider, the sealed tokens to store, when the access token
/// expires, the granted scopes, and for an OpenID Connect provider the checked ID claims.
pub struct Connected {
    pub provider: ProviderId,
    pub tokens: SealedTokens,
    pub expires_at: u64,
    pub refreshable: bool,
    pub scope: Vec<u8>,
    pub claims: Option<IdClaims>,
}

// ---------------------------------------------------------------------------
// The client
// ---------------------------------------------------------------------------

/// The OAuth client of one process: the declaration, the loaded clients, the fetch client that
/// reaches the token endpoints, the at-rest key, the pending flows.
pub struct OAuth {
    decl: OAuthDecl,
    creds: Vec<Creds>,
    client: Client,
    key: XKey,
    flows: Mutex<FlowTable>,
    log: Arc<dyn OAuthLog>,
}

fn random_32() -> Result<[u8; 32], OAuthError> {
    let mut b = [0u8; 32];
    match random::fill(&mut b) {
        Ok(()) => Ok(b),
        Err(_) => Err(OAuthError::RandomUnavailable),
    }
}

/// Seconds since 1970, from the system clock.
pub fn unix_now() -> u64 {
    cascabel_fetch_shell::unix_now()
}

impl OAuth {
    /// Loads every provider's client id and secret through `lookup` (a setting name to its
    /// value), and checks every token endpoint against `client`'s declaration. All problems
    /// are reported at once, by setting name and code.
    pub fn load(decl: OAuthDecl, client: Client, key: XKey, lookup: &dyn Fn(&str) -> Option<String>) -> Result<OAuth, Vec<SettingIssue>> {
        let mut issues = Vec::new();
        let mut creds = Vec::new();
        for p in decl.providers() {
            if let Err(e) = check_token_endpoint(client.decl(), p.token_endpoint()) {
                issues.push(SettingIssue { setting: text(p.name()), code: e.code() });
                continue;
            }
            if let Some(c) = load_creds(p, lookup, &mut issues) {
                creds.push(c);
            }
        }
        if !issues.is_empty() {
            return Err(issues);
        }
        Ok(OAuth { decl, creds, client, key, flows: Mutex::new(FlowTable::new()), log: Arc::new(NoLog) })
    }

    /// `load` from the process environment.
    pub fn load_env(decl: OAuthDecl, client: Client, key: XKey) -> Result<OAuth, Vec<SettingIssue>> {
        OAuth::load(decl, client, key, &|name: &str| std::env::var(name).ok())
    }

    /// Sends one event per flow step and token call to `log`.
    pub fn logging(mut self, log: Arc<dyn OAuthLog>) -> OAuth {
        self.log = log;
        self
    }

    pub fn decl(&self) -> &OAuthDecl {
        &self.decl
    }

    /// How many flows are pending.
    pub fn pending(&self) -> usize {
        match self.flows.lock() {
            Ok(t) => t.len(),
            Err(_) => 0,
        }
    }

    fn refuse<T>(&self, provider: ProviderId, e: OAuthError) -> Result<T, OAuthError> {
        self.log.record(OAuthEvent::FlowRefused { provider: provider.index(), code: e.code() });
        Err(e)
    }

    /// Starts a flow for `provider` in the browser whose `Cookie` header is `cookie` (if any),
    /// owned by `owner`. The flow cookie already in the browser is kept, else a new one is made.
    pub fn begin(&self, provider: ProviderId, cookie: Option<&[u8]>, owner: &Owner, now: u64) -> Result<Begin, OAuthError> {
        let p = self.decl.provider(provider)?;
        let creds = match self.creds.get(provider.index()) {
            Some(c) => c,
            None => return self.refuse(provider, OAuthError::UnknownProvider),
        };
        let flow_cookie = match cookie.and_then(FlowCookie::from_header) {
            Some(c) => c,
            None => FlowCookie::from_random(&random_32()?)?,
        };
        let state = State::from_random(&random_32()?)?;
        let verifier = Verifier::from_random(&random_32()?)?;
        let nonce = Nonce::from_random(&random_32()?)?;
        let challenge = verifier.challenge()?;
        let url = authorize_url(p, &creds.id, &state, &challenge, &nonce)?;
        let binding = Binding::new(&flow_cookie, owner);
        let pending = {
            let mut table = match self.flows.lock() {
                Ok(t) => t,
                Err(_) => return self.refuse(provider, OAuthError::TooManyFlows),
            };
            if let Err(e) = table.begin(provider, p.ttl(), &state, verifier, &nonce, &binding, owner, now) {
                drop(table);
                return self.refuse(provider, e);
            }
            table.len()
        };
        let location = match HeaderValue::new(url.as_bytes()) {
            Some(v) => v,
            None => return self.refuse(provider, OAuthError::BadPath),
        };
        let raw_cookie = flow_cookie.set_cookie(p.ttl());
        let set_cookie = match HeaderValue::new(&raw_cookie) {
            Some(v) => v,
            None => return self.refuse(provider, OAuthError::BadRandom),
        };
        let token = match std::str::from_utf8(&raw_cookie) {
            Ok(s) => s
                .strip_prefix("__Host-oauth=")
                .and_then(|rest| rest.split(';').next())
                .unwrap_or("")
                .to_string(),
            Err(_) => return self.refuse(provider, OAuthError::BadRandom),
        };
        self.log.record(OAuthEvent::FlowStarted { provider: provider.index(), pending });
        Ok(Begin {
            location,
            set_cookie: FlowSetCookie { value: set_cookie, token, max_age_seconds: p.ttl() },
        })
    }

    /// Finishes a flow: `query` is the callback's query string, `cookie` its `Cookie` header,
    /// `owner` who the app says is signed in now. The state is removed from the table first,
    /// whatever happens next.
    pub fn finish(&self, provider: ProviderId, query: &[u8], cookie: Option<&[u8]>, owner: &Owner, now: u64) -> Result<Connected, OAuthError> {
        let p = self.decl.provider(provider)?;
        let callback = match parse_callback(query) {
            Ok(c) => c,
            Err(e) => return self.refuse(provider, e),
        };
        let pending = match self.flows.lock() {
            Ok(mut t) => t.take(callback.state()),
            Err(_) => None,
        };
        let pending = match pending {
            Some(f) => f,
            None => return self.refuse(provider, OAuthError::UnknownState),
        };
        let flow_cookie = match cookie.and_then(FlowCookie::from_header) {
            Some(c) => c,
            None => return self.refuse(provider, OAuthError::WrongBrowser),
        };
        if let Err(e) = check_flow(&pending, provider, &Binding::new(&flow_cookie, owner), now) {
            return self.refuse(provider, e);
        }
        // RFC 9207: an `iss` that names another issuer is always refused; a missing one only
        // when the provider was declared with `requires_iss` (it always sends one).
        if p.is_openid() {
            let wrong = if callback.iss().is_empty() { p.iss_required() } else { callback.iss() != p.issuer() };
            if wrong {
                return self.refuse(provider, OAuthError::WrongIssuer);
            }
        }
        let code = match callback.outcome() {
            Ok(c) => c,
            Err(e) => return self.refuse(provider, e),
        };
        let creds = match self.creds.get(provider.index()) {
            Some(c) => c,
            None => return self.refuse(provider, OAuthError::UnknownProvider),
        };
        let body = code_request_body(p, &creds.id, creds.secret.as_ref(), creds.post, code, pending.verifier());
        let (status, tokens) = self.exchange(provider, p, creds, body, now)?;
        let claims = if p.is_openid() {
            match check_id_token(&tokens, p.issuer(), &creds.id, pending.nonce(), now) {
                Ok(c) => Some(c),
                Err(e) => return self.token_failed(provider, e, ""),
            }
        } else {
            None
        };
        let lifetime = tokens.expires_at().saturating_sub(now);
        self.log.record(OAuthEvent::Connected { provider: provider.index(), status, refresh: tokens.has_refresh(), lifetime });
        let sealed = self.seal(p, &tokens)?;
        Ok(Connected {
            provider,
            tokens: sealed,
            expires_at: tokens.expires_at(),
            refreshable: tokens.has_refresh(),
            scope: tokens.scope().to_vec(),
            claims,
        })
    }

    fn token_failed<T>(&self, provider: ProviderId, e: OAuthError, fetch: &'static str) -> Result<T, OAuthError> {
        self.log.record(OAuthEvent::TokenFailed { provider: provider.index(), code: e.code(), fetch });
        Err(e)
    }

    /// POSTs `body` to the provider's token endpoint and parses the answer.
    fn exchange(&self, provider: ProviderId, p: &Provider, creds: &Creds, body: Vec<u8>, now: u64) -> Result<(u16, TokenSet), OAuthError> {
        let built = self.build_token_request(p, creds, body);
        let req = match built {
            Ok(r) => r,
            Err(e) => return self.token_failed(provider, OAuthError::Unreachable, e.code()),
        };
        let resp = match self.client.send(req) {
            Ok(r) => r,
            Err(FetchError::ResponseTooLarge) => return self.token_failed(provider, OAuthError::TooLarge, FetchError::ResponseTooLarge.code()),
            Err(e) => return self.token_failed(provider, OAuthError::Unreachable, e.code()),
        };
        let content_type = resp.header("content-type").unwrap_or(b"");
        match parse_token_response(resp.status, content_type, &resp.body, now) {
            Ok(t) => Ok((resp.status, t)),
            Err(e) => self.token_failed(provider, e, ""),
        }
    }

    fn build_token_request(&self, p: &Provider, creds: &Creds, body: Vec<u8>) -> Result<cascabel_fetch_shell::Request, FetchError> {
        let mut b = self.client.request(p.token_endpoint(), Method::Post)?.header(b"Accept", b"application/json")?;
        if let (Some(secret), false) = (creds.secret.as_ref(), creds.post) {
            b = b.header(b"Authorization", &basic_authorization(&creds.id, secret))?;
        }
        Ok(b.body(ContentType::Form, body)?.finish())
    }

    fn seal(&self, p: &Provider, tokens: &TokenSet) -> Result<SealedTokens, OAuthError> {
        let nonce = match random::nonce() {
            Ok(n) => n,
            Err(_) => return Err(OAuthError::RandomUnavailable),
        };
        let mut plain = encode_tokens(tokens);
        let sealed = self.key.seal_text(nonce, &context(p), &plain);
        for b in plain.iter_mut() {
            *b = 0;
        }
        match sealed {
            Ok(text) => Ok(SealedTokens { text }),
            Err(_) => Err(OAuthError::Forged),
        }
    }

    fn open(&self, p: &Provider, sealed: &SealedTokens) -> Result<TokenSet, OAuthError> {
        let mut plain = match self.key.open_text(&context(p), &sealed.text) {
            Ok(v) => v,
            Err(_) => return Err(OAuthError::Forged),
        };
        let tokens = decode_tokens(&plain);
        for b in plain.iter_mut() {
            *b = 0;
        }
        match tokens {
            Some(t) => Ok(t),
            None => Err(OAuthError::Forged),
        }
    }

    /// When the tokens in `sealed` expire (`Forged` if they do not open under this provider).
    pub fn expires_at(&self, provider: ProviderId, sealed: &SealedTokens) -> Result<u64, OAuthError> {
        let p = self.decl.provider(provider)?;
        Ok(self.open(p, sealed)?.expires_at())
    }

    /// Refreshes the tokens in `sealed` now (RFC 6749 §6). The new sealed tokens replace the
    /// old ones in storage; a provider that sends no new refresh token keeps the old one.
    pub fn refresh(&self, provider: ProviderId, sealed: &SealedTokens, now: u64) -> Result<Connected, OAuthError> {
        let p = self.decl.provider(provider)?;
        let old = self.open(p, sealed)?;
        let creds = match self.creds.get(provider.index()) {
            Some(c) => c,
            None => return Err(OAuthError::UnknownProvider),
        };
        let body = match refresh_request_body(&creds.id, creds.secret.as_ref(), creds.post, &old) {
            Ok(b) => b,
            Err(e) => return self.token_failed(provider, e, ""),
        };
        let (status, tokens) = self.exchange(provider, p, creds, body, now)?;
        let tokens = tokens.keep_refresh(&old);
        let lifetime = tokens.expires_at().saturating_sub(now);
        self.log.record(OAuthEvent::Refreshed { provider: provider.index(), status, lifetime });
        let sealed = self.seal(p, &tokens)?;
        Ok(Connected {
            provider,
            tokens: sealed,
            expires_at: tokens.expires_at(),
            refreshable: tokens.has_refresh(),
            scope: tokens.scope().to_vec(),
            claims: None,
        })
    }

    /// The tokens to use at `now`: `None` when `sealed` is still good for `REFRESH_SKEW`
    /// seconds, else the refreshed tokens (store them).
    pub fn fresh(&self, provider: ProviderId, sealed: &SealedTokens, now: u64) -> Result<Option<Connected>, OAuthError> {
        let p = self.decl.provider(provider)?;
        let t = self.open(p, sealed)?;
        if !needs_refresh(now, t.expires_at()) {
            return Ok(None);
        }
        Ok(Some(self.refresh(provider, sealed, now)?))
    }

    /// Adds `Authorization: Bearer <access token>` to a request to the provider's API. The app
    /// does not get the token back. `Expired` when the token has expired at `now` (call `fresh`).
    pub fn authorize(&self, provider: ProviderId, sealed: &SealedTokens, builder: RequestBuilder, now: u64) -> Result<RequestBuilder, OAuthError> {
        let p = self.decl.provider(provider)?;
        let t = self.open(p, sealed)?;
        if cascabel_oauth::is_expired(now, t.expires_at()) {
            return Err(OAuthError::Expired);
        }
        let mut value = t.bearer();
        let out = builder.header(b"Authorization", &value);
        for b in value.iter_mut() {
            *b = 0;
        }
        match out {
            Ok(b) => Ok(b),
            Err(_) => Err(OAuthError::Forged),
        }
    }
}

// ---------------------------------------------------------------------------
// Review
// ---------------------------------------------------------------------------

/// A declared value made safe for one Markdown table cell: `\`, `|` and `` ` `` are escaped,
/// so no value can add a column or close a code span (the values come from the developer,
/// but the table is what a reviewer trusts).
fn cell(bytes: &[u8]) -> String {
    let mut out = String::new();
    for ch in text(bytes).chars() {
        match ch {
            '\\' | '|' | '`' => {
                out.push('\\');
                out.push(ch);
            }
            '\r' | '\n' => out.push(' '),
            _ => out.push(ch),
        }
    }
    out
}

/// A setting name or literal in a code span, when it has no backtick; escaped plain text
/// otherwise. `|` is escaped either way (GFM tables split on it even inside code spans).
fn code(bytes: &[u8]) -> String {
    if bytes.contains(&b'`') {
        cell(bytes)
    } else {
        format!("`{}`", text(bytes).replace('|', "\\|"))
    }
}

fn url_text(u: &ProviderUrl) -> String {
    let t = cell(&u.text());
    if u.is_secure() { t } else { format!("{} **(plain HTTP loopback: tests only)**", t) }
}

fn client_id_text(p: &Provider) -> String {
    match p.client_id_source() {
        ClientIdSource::Literal(v) => code(v),
        ClientIdSource::Setting(name) => format!("setting {}", code(name)),
    }
}

fn secret_text(p: &Provider) -> String {
    match p.secret_source() {
        SecretSource::Public => String::from("none (public client, PKCE only)"),
        SecretSource::Setting(name, ClientAuth::Basic) => format!("setting {}, HTTP Basic", code(name)),
        SecretSource::Setting(name, ClientAuth::Post) => format!("setting {}, form body", code(name)),
    }
}

fn token_text(outbound: &OutboundDecl, p: &Provider) -> String {
    match outbound.endpoint(p.token_endpoint()) {
        Ok(e) => text(e.name()),
        Err(e) => String::from(e.code()),
    }
}

fn issuer_text(p: &Provider) -> String {
    if !p.is_openid() {
        String::from("-")
    } else if p.iss_required() {
        format!("{} (callback `iss` required)", cell(p.issuer()))
    } else {
        cell(p.issuer())
    }
}

fn scopes_text(p: &Provider) -> String {
    let s: Vec<String> = p.scopes().iter().map(|s| cell(s)).collect();
    if s.is_empty() { String::from("-") } else { s.join(" ") }
}

/// The declaration as Markdown, one row per provider. A reviewer reads this, not the code.
pub fn describe_markdown(decl: &OAuthDecl, outbound: &OutboundDecl) -> String {
    let mut s = String::new();
    s.push_str("### OAuth providers\n\n");
    s.push_str("| Provider | Authorize URL | Token endpoint | Redirect URI | Scopes | Client id | Client secret | PKCE | Flow lifetime | OpenID issuer |\n");
    s.push_str("|---|---|---|---|---|---|---|---|---|---|\n");
    for p in decl.providers() {
        s.push_str(&format!(
            "| {} | {} | {} | {} | {} | {} | {} | S256 | {} s | {} |\n",
            cell(p.name()),
            url_text(p.authorize()),
            cell(token_text(outbound, p).as_bytes()),
            url_text(p.redirect()),
            scopes_text(p),
            client_id_text(p),
            secret_text(p),
            p.ttl(),
            issuer_text(p),
        ));
    }
    s
}

fn jstr(s: &str) -> Json {
    Json::Str(s.as_bytes().to_vec())
}

fn member(key: &str, value: Json) -> Member {
    Member { key: key.as_bytes().to_vec(), value }
}

/// The same declaration as JSON, for tooling.
pub fn describe_json(decl: &OAuthDecl, outbound: &OutboundDecl) -> Vec<u8> {
    let mut rows = Vec::new();
    for p in decl.providers() {
        let scopes = p.scopes().iter().map(|s| Json::Str(s.clone())).collect();
        let (secret_setting, auth) = match p.secret_source() {
            SecretSource::Public => (Json::Null, "none"),
            SecretSource::Setting(name, ClientAuth::Basic) => (Json::Str(name.clone()), "client_secret_basic"),
            SecretSource::Setting(name, ClientAuth::Post) => (Json::Str(name.clone()), "client_secret_post"),
        };
        let (id_literal, id_setting) = match p.client_id_source() {
            ClientIdSource::Literal(v) => (Json::Str(v.clone()), Json::Null),
            ClientIdSource::Setting(name) => (Json::Null, Json::Str(name.clone())),
        };
        rows.push(Json::Object(vec![
            member("name", Json::Str(p.name().to_vec())),
            member("authorize_url", Json::Str(p.authorize().text())),
            member("authorize_loopback", Json::Bool(!p.authorize().is_secure())),
            member("token_endpoint", jstr(&token_text(outbound, p))),
            member("redirect_uri", Json::Str(p.redirect().text())),
            member("redirect_loopback", Json::Bool(!p.redirect().is_secure())),
            member("scopes", Json::Array(scopes)),
            member("client_id", id_literal),
            member("client_id_setting", id_setting),
            member("client_secret_setting", secret_setting),
            member("client_auth", jstr(auth)),
            member("pkce", jstr("S256")),
            member("flow_ttl_seconds", Json::Number(Number::from_u64(p.ttl()))),
            member("openid_issuer", if p.is_openid() { Json::Str(p.issuer().to_vec()) } else { Json::Null }),
            member("callback_iss_required", Json::Bool(p.iss_required())),
        ]));
    }
    cascabel_json::encode(&Json::Object(vec![member("oauth_providers", Json::Array(rows))]))
}

/// How many random bytes each flow value is made from (for tests of the pure core).
pub const FLOW_RANDOM_BYTES: usize = RANDOM_BYTES;
