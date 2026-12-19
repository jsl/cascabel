# cascabel_oauth: connecting users to an external provider (for agents)

Crates: `cascabel_oauth` (pure, plain Rattle with contracts), `cascabel_oauth_shell` (settings,
random numbers, the token call through `cascabel_fetch`, sealing through `cascabel_crypto`;
Rust dialect; import everything from here). What it does: the OAuth 2.0 authorization-code flow
with PKCE (RFC 6749 §4.1, RFC 7636, S256 only), refresh tokens (RFC 6749 §6), and for OpenID
Connect providers the `nonce` and the ID token's claims. What it does not: act as a provider,
implicit or password grants, dynamic client registration, discovery documents, or checking an
ID token's signature (see "Proved, tested, trusted").

## A complete example

This is `examples/minimal.rs` verbatim (`bin oauth_example` in `crates.txt`), built and run by
`oauth/check-with-rattle.sh`; it runs offline and ends with `example: ok`.

```rust
use cascabel_crypto::{random, XKey};
use cascabel_fetch::{Endpoint, Method, OutboundDecl};
use cascabel_fetch_shell::Client;
use cascabel_oauth_shell::{describe_markdown, OAuth, OAuthDecl, OAuthError, Owner, Provider, ProviderUrl};

fn run() -> Result<(), OAuthError> {
    // 1. Declare: the token endpoint is a fetch endpoint (https, POST, small responses);
    //    the provider names its authorize URL, that endpoint, and the app's callback URL.
    let mut outbound = OutboundDecl::new();
    let token = outbound
        .add(Endpoint::https(b"idp_token", b"idp.example", b"/oauth/token").ok().unwrap()
            .allow(Method::Post).max_response(16384).ok().unwrap())
        .ok().unwrap();
    let mut providers = OAuthDecl::new();
    let idp = providers.add(
        Provider::new(
            b"idp",
            ProviderUrl::https(b"idp.example", b"/oauth/authorize")?,
            token,
            ProviderUrl::https(b"app.example", b"/oauth/idp/callback")?,
        )?
        .scope(b"profile")?
        .openid(b"https://idp.example")?,   // adds `openid`, a nonce, and ID token checks
        &outbound,
    )?;

    // 2. Review: one row per provider (client id and secret come from settings by default).
    print!("{}", describe_markdown(&providers, &outbound));

    // 3. Load at start-up: every missing or malformed setting is listed by name.
    //    In an app: OAuth::load_env(providers, client, key), with the key from
    //    random::load_xkey(&KeyDecl::encrypt_at_rest("oauth tokens", "OAUTH_TOKEN_KEY")).
    let key = XKey::new(random::random_key().map_err(|_| OAuthError::RandomUnavailable)?);
    let settings = |name: &str| match name {
        "OAUTH_IDP_CLIENT_ID" => Some(String::from("app-client-id")),
        "OAUTH_IDP_CLIENT_SECRET" => Some(String::from("from-the-environment")),
        _ => None,
    };
    let oauth = match OAuth::load(providers, Client::new(outbound), key, &settings) {
        Ok(o) => o,
        Err(issues) => {
            for i in issues { eprintln!("{}: {}", i.setting, i.code); }
            return Err(OAuthError::MissingSetting);
        }
    };

    // 4. The "connect" handler: 303 to the provider, with the flow cookie.
    let now = cascabel_oauth_shell::unix_now();
    let cookie_header: Option<&[u8]> = None;            // the request's Cookie header
    let owner = Owner::session(b"session nonce");       // or Owner::anonymous() to sign in
    let begin = oauth.begin(idp, cookie_header, &owner, now)?;
    println!("303 Location: {}", String::from_utf8_lossy(begin.location().as_bytes()));
    println!("Set-Cookie: {}", String::from_utf8_lossy(begin.set_cookie().as_bytes()));

    // 5. The callback handler (at the declared redirect URI): the query string, the Cookie
    //    header, the same owner. On success store `connected.tokens.as_text()` (sealed).
    let query = b"code=abc&state=dBjftJeZ4CVP-mB92K27uhbUJU1p1r_wW1gFWFOEjXk";
    match oauth.finish(idp, query, Some(b"__Host-oauth=x"), &owner, now) {
        Ok(connected) => println!("connected; store {} bytes", connected.tokens.as_text().len()),
        Err(e) => println!("answer {} ({})", e.status(), e.code()),   // here: 400, state never issued
    }

    // 6. Calling the provider's API later: oauth.fresh(idp, &sealed, now)? refreshes when the
    //    token is within 60 s of expiry; oauth.authorize(idp, &sealed, builder, now)? adds
    //    the Bearer header to a fetch request. The app never holds the token itself.
    Ok(())
}

fn main() {
    match run() {
        Ok(()) => println!("example: ok"),
        Err(e) => {
            eprintln!("{}", e.code());
            std::process::exit(1);
        }
    }
}
```

What it prints: the review table, `303 Location: https://idp.example/oauth/authorize?response_type=code&client_id=app-client-id&redirect_uri=...&scope=profile%20openid&state=...&code_challenge=...&code_challenge_method=S256&nonce=...`,
the `Set-Cookie: __Host-oauth=...; Max-Age=600; Path=/; Secure; HttpOnly; SameSite=Lax` line,
`answer 400 (oauth.callback.unknown_state)` and `example: ok`.

## What you declare

| Value | Says | Defaults you get by not saying anything |
|---|---|---|
| `Endpoint::https(name, host, path).allow(Method::Post)` in the app's `OutboundDecl` | the token endpoint, under fetch's address rules | GET only (so add POST), 1 MiB (declare `max_response(16384)`) |
| `Provider::new(name, authorize, token, redirect)` | the provider | client id from setting `OAUTH_<NAME>_CLIENT_ID`, secret from `OAUTH_<NAME>_CLIENT_SECRET` sent with HTTP Basic, no scopes, flows expire after 600 s, PKCE S256 |
| `.scope(b"..")` | a scope token (RFC 6749 §3.3 bytes, at most 64, at most 16 scopes) | none |
| `.client_id(b"..")` / `.client_id_setting(b"NAME")` | a literal (public) id, or another setting | the derived setting |
| `.client_secret_setting(b"NAME", ClientAuth::Post)` / `.public_client()` | another setting or `client_secret_post`; or no secret (PKCE only) | the derived setting, Basic |
| `.flow_ttl(seconds)` | how long the user may take at the provider (30 s to 1 h) | 600 s |
| `.openid(b"https://issuer")` | an OpenID Connect provider: adds `openid`, a nonce, ID token checks; a callback `iss` naming another issuer is refused (RFC 9207) | plain OAuth 2.0 |
| `.requires_iss()` (after `.openid`) | the provider always sends `iss` (it advertises `authorization_response_iss_parameter_supported`): a callback without one is refused too | a missing `iss` is accepted |
| `ProviderUrl::https(host, path)` | the authorize URL and the redirect URI (the app's own callback) | port 443 (`.port(p)` to change) |
| `ProviderUrl::loopback(port, path)` | `http://127.0.0.1:PORT/PATH`, for tests only (the review marks it) | - |

`OAuthDecl::add(provider, &outbound)` refuses a token endpoint that is not in `outbound`, does not
allow POST, or is plain `http` (allowed only for an `.internal()` endpoint on 127.0.0.1, a test
provider). The redirect URI is declared, never read from a request.

## The handlers an app registers

Two routes per provider, both written by the app with its own router and guards:

- **connect** (any route, typically a POST from a signed-in page): `oauth.begin(provider,
  cookie_header, &owner, now)` gives a `Begin`; answer `303` with `Location: begin.location()`
  and the flow cookie `begin.set_cookie()` (see "Wiring into the server").
- **callback** (exactly the declared redirect URI, GET): `oauth.finish(provider, query,
  cookie_header, &owner, now)`. `Ok(connected)`: store `connected.tokens.as_text()` (sealed) with
  `connected.expires_at`; for OpenID Connect, `connected.claims` holds the checked `sub` (key
  accounts by issuer and `sub`, never by email unless `email_verified`). `Err(e)`: answer
  `e.status()` (400 bad callback, 403 the user said no, 502 the provider failed, 503 table full).

`owner` is `Owner::session(nonce)` for a signed-in user (the session's secret identifier) or
`Owner::anonymous()` for sign-in. The flow is bound to the browser's `__Host-oauth` cookie and to
the owner: a callback from another browser or under another session is `wrong_browser`.

Capacity: pending flows live in a table of at most 1024 (`MAX_PENDING`), split so that nobody
without a session can refuse anyone. Anonymous flows share 512 slots
(`MAX_ANONYMOUS_PENDING`); when they are full, a new anonymous flow evicts the anonymous flow
that expires soonest, so an anonymous `begin` is never refused. Signed-in sessions share the
other 512 (`MAX_SIGNED_IN_PENDING`), at most 8 per session (`MAX_PENDING_PER_OWNER`; a ninth
evicts that session's own soonest-expiring flow); past 512 a signed-in `begin` is
`oauth.flow.too_many` (503). What remains: someone sending anonymous `begin`s faster than 512
per flow round trip evicts other visitors' sign-in flows (their callback gets `unknown_state`),
and someone with many signed-in sessions can fill the signed-in share. So **rate-limit the
connect route** (by client address for anonymous visitors, by account for signed-in ones, e.g.
with `ratelimit/`), and pass `Owner::session` only for a session that has signed in: a session
anyone can mint without credentials belongs in `Owner::anonymous()`.
Calling the provider's API later: `oauth.fresh(provider, &sealed, now)?` (refreshes within 60 s
of expiry; store the new tokens when it returns `Some`), then
`oauth.authorize(provider, &sealed, request_builder, now)?` adds `Authorization: Bearer ...`.

## Wiring into the server (for the integrator)

`server/` is not changed by this crate. The server has no typed slot for a library's cookie yet
(flash's cookie needs the same; that wiring is being reshaped on another lane), and a handler
cannot write `Set-Cookie` by design. Until a typed slot exists, the lines to add, as flash
proposes for its own cookie:

```rust
// server/src/http.rs: a cookie slot written like the session's.
pub struct Response { /* ... */ pub oauth_flow: Option<cascabel_oauth_shell::FlowSetCookie> }
//   in Response::new:  oauth_flow: None,
//   in push_status_and_headers, after the session cookie:
if let Some(cookie) = &self.oauth_flow { cookie.write_header(out); }   // "Set-Cookie: __Host-oauth=...\r\n"
//   and a builder: pub fn with_oauth_flow(mut self, c: FlowSetCookie) -> Response
//       { self.oauth_flow = Some(c); self.cache_control("no-store") }
```

`FlowSetCookie` is made only by `begin`; its attributes are literals in `cascabel_oauth`.

## Errors

`OAuthError`, each with `code()` (`oauth.<area>.<reason>`) and `status()`. The callback ones:
`oauth.callback.malformed`, `unknown_state` (never issued, already used, or expired and purged),
`wrong_browser`, `wrong_provider`, `expired`, `wrong_issuer`, `access_denied`,
`provider_error`. The token ones: `oauth.token.unreachable`, `bad_status`, `too_large`,
`malformed`, `bad_token_type`, `bad_expiry`, `invalid_grant` (also a PKCE mismatch),
`invalid_client`, `error`; `oauth.id_token.*`; `oauth.tokens.forged`, `expired`,
`no_refresh_token`. Start-up: `OAuth::load` returns every `SettingIssue { setting, code }`,
by name, never by value. Log `code()`; never log a token, code, state or setting value.

## Logging

`.logging(Arc::new(ToLog(observe_log)))` writes `oauth_flow_started`, `oauth_flow_refused`
(code), `oauth_connected` (status, refresh, lifetime), `oauth_refreshed`, `oauth_token_failed`
(code and fetch's code). Every `OAuthEvent` field is a number, a flag or a `&'static str` code,
and the shell fills the code fields only with `OAuthError::code()` / `FetchError::code()`
literals, so its own events carry no token (tested: `oauth_check` greps the log). This is a
convention of the shell, not a type-level exclusion: `broken/log_token.rs` is refused only
because a `String` borrowed for a `&'static str` field does not live long enough; a leaked
`&'static str` holding a token would compile. Fetch's own events (`ToLog` of
`cascabel_fetch_shell`) carry no URL, header or body either.

## What the compiler refuses (`oauth/broken/`)

| You write | Rattle says |
|---|---|
| `State { bytes: .. }` (a chosen state) | ``error: `State` has no visible field `bytes` `` |
| `verifier.clone()` | ``error: `Verifier` has no method `clone` in scope`` |
| `println!("{}", client_secret)` | ``error: `ClientSecret` doesn't implement `Display` `` |
| `TokenSet { access: .., .. }` (a made-up token) | ``error: `TokenSet` has no visible field `access` `` |
| `sealed.access_token()` | ``error: `SealedTokens` has no method `access_token` in scope`` |
| `OAuthEvent::FlowRefused { code: &token, .. }` (a borrowed `String`) | ``error: a value is dropped while it is borrowed`` (a lifetime error, not a ban on tokens: see "Logging") |
| `ProviderId { index: 7 }` | ``error: `ProviderId` has no visible field `index` `` |

A real `ProviderId` from another `OAuthDecl` compiles, but `OAuthDecl::provider` (which every
`OAuth` method calls first) refuses it with `oauth.flow.unknown_provider` unless the provider at
its position has the same name (the handle carries a 64-bit FNV-1a tag of the name; tested).

## Proved, tested, trusted

See `PROOF-STATUS.md` for the exact state and commands; in short: `bazel build
//oauth:cascabel_oauth` passes (153 of 153 goals, no axioms, no unproved module), so the pure
crate's contracts are proved: the byte classes, the shape of every random value, the flow
table's single use (`take` leaves no flow with that state), `check_flow` (Ok only for the same
provider, the same binding, before expiry), the expiry and refresh arithmetic, and the bounds
`TokenSet` carries, and that the flow table never holds more than 1024 flows. Everything else
(callback parsing, token response parsing including `token_type` Bearer, the ID token checks
including the nonce, the flow table's anonymous / per-session shares and eviction, the sealed
round trip, the shell, the token exchange) is tested by `oauth_check`, not proved (348 checks,
47 of them against a loopback fake provider). In particular a verified build still passes if
the nonce check or the Bearer check is removed: those security checks rest on the tests. Trusted: the Rattle compiler,
`cascabel_crypto`'s SHA-256, base64url and XChaCha20-Poly1305 (tested there against published
vectors), fetch's sockets, the OS random source, and TLS when the token endpoint is `https`.
The ID token's JWS signature is **not** checked: OpenID Connect Core §3.1.3.7 allows that only
for an ID token received directly from the token endpoint over a TLS connection the client
verified. Use `.openid()` only with an `https` token endpoint and a verifying TLS connector.

## Do not

- Do not build an authorize URL or a redirect URI from a request; declare them.
- Do not store `Connected` tokens anywhere but `SealedTokens::as_text()`; do not open them
  yourself. The shell's API never returns a token in the clear, but this is not enforced
  against the app: `decode_tokens`, `TokenSet::bearer` and the codec are public (the shell is a
  separate crate and needs them), the app holds the at-rest key, and the sealing context is the
  fixed text `cascabel-oauth-tokens/1:<provider name>`, so app code could open `SealedTokens`
  itself. Keep token handling to `authorize`, `fresh` and `refresh`; a review should flag any
  other use of `cascabel_oauth::decode_tokens` or `bearer`.
- Do not share one `OAuth` between processes behind a load balancer without sticky sessions:
  pending flows live in this process's memory (a callback that reaches another process is
  `unknown_state`). One process, or sticky routing, until a shared flow store exists.
- Do not treat `claims.email()` as identity unless `email_verified()`; key on issuer and `sub`.
- Do not mark a token endpoint `.internal()` to reach a provider; that is for test fixtures.
