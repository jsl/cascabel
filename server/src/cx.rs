//! The per-request context. Topcoat's `Cx` is a type-keyed map that also
//! carries app state; here app state is passed to handlers separately, as
//! `&S` to read handlers and `&mut S` to write handlers, so the type of a
//! handler says whether it may mutate.

use std::sync::{Arc, Mutex};

use crate::access::{now_seconds, Access, Guard, Identity, Object, RevokedSessions, SessionCookie, SessionId};
use crate::flashes::FlashSetup;
use crate::content::{Form, CSRF_FIELD};
use crate::error::Error;
use crate::http::{Method, Request, OAUTH_COOKIE_NAME};
use crate::pure::{AttrName, Attrs, Href, Html, InForm, Node, VoidTag};

/// The request header a client runtime sends to ask for a fragment: a page
/// without its layouts, or a write's answer as markup instead of a 303.
/// Its value must be `1`. Header names are compared without case.
pub const FRAGMENT_HEADER: &str = "X-Cascabel-Fragment";

pub struct Cx {
    request: Request,
    params: Vec<(String, String)>,
    cursor: String,
    access: Option<Arc<Access>>,
    identity: Option<Identity>,
    /// The router's flash catalogue and key, when it declared them.
    flashes: Option<Arc<FlashSetup>>,
    /// The flash this request carried (valid, unexpired, bound to this session).
    flash_in: Option<cascabel_flash::Flash>,
    /// Whether a handler read `flash_in` (so the router clears the cookie), and the flash a
    /// handler set for the next request. Handlers get `&Cx`, so these sit behind a lock.
    flash_out: Mutex<(bool, Option<cascabel_flash::Flash>)>,
    /// The client's address, after the router's trusted-proxy rule.
    client_ip: Option<std::net::IpAddr>,
    verified_sessions: bool,
    /// The router's second-factor gate binding (`SecureBuilder::second_factor_gate`), if any.
    second_factor_gate: Option<u64>,
    /// Matched route pattern template (e.g. `/items/{id}`), set by the router on match.
    /// Always `None` for hand-built contexts or unmatched paths.
    route: Option<String>,
    /// Decoded RFC 2046 multipart boundary parsed once by the router for unsafe-method
    /// `multipart/form-data` requests, shared between CSRF verification and handlers.
    multipart_boundary: Option<Vec<u8>>,
}

/// What a session start rests on. Only `Cx::mint` reads it, and only `Cx`'s entry points make
/// it: the rule for which evidence is enough on which router is in one place.
enum Evidence {
    /// `start_session`: the app's word (no session check, no gate).
    Plain,
    /// `start_session_verified`: the password was right (`Verified`), at this account epoch.
    Password(u64),
    /// `start_session_gated`: the second-factor step attested it with this router's key.
    Gated { gate: u64, epoch: u64 },
}

impl Cx {
    pub fn new(request: Request, params: Vec<(String, String)>) -> Cx {
        let client_ip = request.peer;
        Cx {
            request,
            params,
            cursor: "0.0".to_string(),
            access: None,
            identity: None,
            flashes: None,
            flash_in: None,
            flash_out: Mutex::new((false, None)),
            client_ip,
            verified_sessions: false,
            second_factor_gate: None,
            route: None,
            multipart_boundary: None,
        }
    }

    // ------------------------------------------------------------ flash messages

    /// Set by the router: its flash setup and the flash this request carried.
    pub(crate) fn set_flash(&mut self, setup: Arc<FlashSetup>, flash: Option<cascabel_flash::Flash>) {
        self.flashes = Some(setup);
        self.flash_in = flash;
    }

    /// The flash this request carried (set on the redirect before it), if any. Reading it
    /// makes the router clear the cookie on this response, so it is shown once.
    pub fn flash(&self) -> Option<cascabel_flash::Flash> {
        if let Ok(mut out) = self.flash_out.lock() {
            out.0 = true;
        }
        self.flash_in.clone()
    }

    /// The flash this request carried, rendered with the declared catalogue
    /// (`<div class="flashes">…</div>`), or nothing. Like `flash`, it marks the flash shown.
    pub fn flash_html(&self) -> crate::pure::Html {
        let flash = self.flash();
        match &self.flashes {
            Some(setup) => setup.catalogue.render(flash.as_ref()),
            None => crate::pure::Html::empty(),
        }
    }

    /// Adds a message for the next request (the page this response redirects to). At most
    /// `cascabel_flash::MAX_MESSAGES`; the router seals it into the flash cookie, bound to the
    /// session that will read it. 500 (logged) if the router declared no flash messages.
    pub fn flash_next(&self, key: cascabel_flash::MessageKey) -> Result<(), Error> {
        let setup = match &self.flashes {
            Some(setup) => setup,
            None => return Err(Error::internal("flash_next: no flash messages declared on the router (flash_messages)")),
        };
        let mut out = match self.flash_out.lock() {
            Ok(out) => out,
            Err(_) => return Err(Error::internal("flash_next: lock poisoned")),
        };
        if out.1.is_none() {
            match setup.catalogue.flash(now_seconds()) {
                Ok(f) => out.1 = Some(f),
                Err(e) => return Err(Error::internal(e.code())),
            }
        }
        match out.1.as_mut() {
            Some(f) => f.push(key).map_err(|e| Error::internal(e.code())),
            None => Err(Error::internal("flash_next: no flash")),
        }
    }

    /// The flash a handler set, and whether it read the incoming one (router only).
    pub(crate) fn take_flash_out(&mut self) -> (bool, Option<cascabel_flash::Flash>) {
        match self.flash_out.lock() {
            Ok(mut out) => (out.0, out.1.take()),
            Err(_) => (false, None),
        }
    }

    // ------------------------------------------------------------ the client's address

    /// Set by the router after its trusted-proxy rule.
    pub(crate) fn set_client_ip(&mut self, ip: Option<std::net::IpAddr>) {
        self.client_ip = ip;
    }

    /// The client's IP address: the socket's peer, or, when that peer is a proxy declared with
    /// `SecureBuilder::trusted_proxies`, the address that proxy reports in `X-Forwarded-For`.
    /// `X-Forwarded-For` is ignored unless a proxy is declared. `None` for a request built in
    /// memory without `Request::with_peer`.
    pub fn client_ip(&self) -> Option<std::net::IpAddr> {
        self.client_ip
    }

    /// The client's IP as the two halves of an IPv6 address (an IPv4 address mapped to
    /// `::ffff:a.b.c.d`; unknown is `(0, 0)`), the form rate limits and `Requester` take.
    pub fn client_ip_halves(&self) -> (u64, u64) {
        crate::http::ip_halves(self.client_ip)
    }

    /// Set by a secure router before any handler runs: the access layer and who this is.
    pub(crate) fn set_verified_sessions(&mut self, on: bool) {
        self.verified_sessions = on;
    }

    /// Set by a secure router that declared `second_factor_gate`: that gate's binding.
    pub(crate) fn set_second_factor_gate(&mut self, gate: Option<u64>) {
        self.second_factor_gate = gate;
    }

    /// Whether this router declared a second-factor gate (sessions start only through it).
    pub fn second_factor_gate(&self) -> bool {
        self.second_factor_gate.is_some()
    }

    /// Ends, in this process, every live session of `user` older than `epoch` (the epoch a
    /// password reset just stored) and returns an opaque receipt of the exact ended session
    /// ids for `Outbox::end_streams(EndStreams::of_revoked(&revoked))`.
    pub fn revoke_sessions_of_receipt(&self, user: u64, epoch: u64) -> RevokedSessions {
        match &self.access {
            Some(access) => access.revoke_principal_sessions(user, Some(epoch)),
            None => RevokedSessions::empty(),
        }
    }

    /// Ends, in this process, every live session of `user` older than `epoch` (the epoch a
    /// password reset just stored): `cascabel_accounts_shell::SessionRevoker`, implemented
    /// in `cascabel_accounts_web`. Other workers and later restarts refuse those sessions
    /// through the router's `session_check`. Returns how many were ended here.
    pub fn revoke_sessions_of(&self, user: u64, epoch: u64) -> usize {
        self.revoke_sessions_of_receipt(user, epoch).len()
    }

    /// Opaque monotonic id of this request's verified live session, if any.
    pub fn session_id(&self) -> Option<SessionId> {
        self.identity.as_ref().map(|i| i.session_id)
    }

    pub(crate) fn set_access(&mut self, access: Arc<Access>, identity: Option<Identity>) {
        self.access = Some(access);
        self.identity = identity;
    }

    /// The verified live session of this request, if any (router only).
    pub(crate) fn identity_cloned(&self) -> Option<Identity> {
        self.identity.clone()
    }

    /// Who sent the request: `Some` only on a secure router, for a verified, live session.
    pub fn subject(&self) -> Option<cascabel_authz::Subject> {
        self.identity.as_ref().map(|i| i.subject)
    }

    /// GAP-12: Secondary collection-level policy check inside a handler, using the router's
    /// single `Access` policy engine and the request's verified session. Returns `None` if
    /// unauthenticated, undeclared, or denied; never forges `Allowed`.
    pub fn allowed(&self, guard: &Guard) -> Option<cascabel_authz::Allowed> {
        let access = self.access.as_ref()?;
        let subject = self.subject()?;
        let grant = access.resolve(guard)?;
        let target = cascabel_authz::own_collection(&subject, grant.resource, grant.action);
        cascabel_authz::authorize(access.policy(), subject, target)
    }

    /// GAP-12: Secondary object-level policy check inside a handler, using the router's single
    /// `Access` policy engine and the request's verified session. Cross-tenant objects and
    /// denied roles/owners return `None`.
    pub fn allowed_on(&self, guard: &Guard, object: Object) -> Option<cascabel_authz::Allowed> {
        let access = self.access.as_ref()?;
        let subject = self.subject()?;
        let grant = access.resolve(guard)?;
        if object.account != subject.account() {
            return None;
        }
        let target = cascabel_authz::Target {
            resource: grant.resource,
            action: grant.action,
            object: object.id,
            account: object.account,
            owner: object.owner,
        };
        cascabel_authz::authorize(access.policy(), subject, target)
    }

    /// Secondary collection-level policy check returning `Result<Allowed, Error>`:
    /// 401 without a verified session, 403 when denied by policy.
    pub fn require_allowed(&self, guard: &Guard) -> Result<cascabel_authz::Allowed, Error> {
        if self.subject().is_none() {
            return Err(Error::new(401, "unauthenticated"));
        }
        self.allowed(guard).ok_or_else(Error::forbidden)
    }

    /// Secondary object-level policy check returning `Result<Allowed, Error>`:
    /// 401 without a verified session, 404 for cross-tenant objects, 403 when denied.
    pub fn require_allowed_on(&self, guard: &Guard, object: Object) -> Result<cascabel_authz::Allowed, Error> {
        let subject = match self.subject() {
            Some(s) => s,
            None => return Err(Error::new(401, "unauthenticated")),
        };
        if object.account != subject.account() {
            return Err(Error::not_found());
        }
        self.allowed_on(guard, object).ok_or_else(Error::forbidden)
    }

    /// Starts a session for a principal the app has just authenticated (a login handler,
    /// after `verify_password`): the one place an app mints a session. Revokes any session
    /// this request presented. Put the result on the response with `Response::with_session`.
    /// 500 on a router without access control, for an undeclared role, and on a router with
    /// a session check or a second-factor gate (which need evidence: `Cx::mint`).
    pub fn start_session(&self, principal: u64, account: u64, role: &str) -> Result<SessionCookie, Error> {
        self.mint(principal, account, role, Evidence::Plain)
    }

    /// Starts a session from the accounts library's evidence that the password was right
    /// and the account may sign in (`cascabel_accounts::Verified`, which only
    /// `Accounts::sign_in_request` makes). The session carries the account's epoch in its
    /// signed nonce, so a later password reset (which moves the epoch) ends it on every
    /// worker and after a restart (`SecureBuilder::session_check`). The principal is the
    /// user; `account` and `role` are the app's. Refused (500) on a router with a
    /// second-factor gate: there sessions start only through `start_session_gated`.
    pub fn start_session_verified(&self, verified: &cascabel_accounts::Verified, account: u64, role: &str) -> Result<SessionCookie, Error> {
        self.mint(verified.user(), account, role, Evidence::Password(verified.epoch()))
    }

    /// Starts a session from the second-factor step's attestation (`GateKey::attest`, made
    /// only with this router's key; `cascabel_mfa_web::Gate` holds it). Like
    /// `start_session_verified` the session carries the account's epoch. Refused (500) on a
    /// router without a second-factor gate, and for a key of another router.
    pub fn start_session_gated(&self, passed: crate::gate::GatePassed, account: u64, role: &str) -> Result<SessionCookie, Error> {
        self.mint(passed.user, account, role, Evidence::Gated { gate: passed.gate, epoch: passed.epoch })
    }

    /// The one session mint: every way to start a session ends here, and only here is it
    /// decided which evidence is enough. Without a session check or gate: any evidence. With
    /// a session check: evidence carrying an account epoch. With a second-factor gate: only
    /// the gate's attestation, for this router's key. A refusal registers no session.
    fn mint(&self, principal: u64, account: u64, role: &str, evidence: Evidence) -> Result<SessionCookie, Error> {
        let epoch = match evidence {
            Evidence::Plain if self.second_factor_gate.is_some() => {
                return Err(Error::internal("start_session on a router with a second-factor gate: sessions start only through start_session_gated"));
            }
            Evidence::Plain if self.verified_sessions => {
                return Err(Error::internal("start_session on a router with a session check: use start_session_verified"));
            }
            Evidence::Plain => None,
            Evidence::Password(_) if self.second_factor_gate.is_some() => {
                return Err(Error::internal("start_session_verified on a router with a second-factor gate: sessions start only through start_session_gated"));
            }
            Evidence::Password(epoch) => Some(epoch),
            Evidence::Gated { gate, epoch } => match self.second_factor_gate {
                Some(binding) if binding == gate => Some(epoch),
                Some(_) => return Err(Error::internal("start_session_gated: a gate key of another router")),
                None => return Err(Error::internal("start_session_gated on a router without a second-factor gate")),
            },
        };
        let access = match &self.access {
            Some(a) => a,
            None => return Err(Error::internal("start_session on a router without access control")),
        };
        let role = match access.role(role) {
            Some(r) => r,
            None => return Err(Error::internal("start_session: undeclared role")),
        };
        if principal == 0 {
            return Err(Error::internal("start_session: principal 0"));
        }
        Ok(access.start(self.identity.as_ref(), principal, account, role, now_seconds(), epoch))
    }

    /// Ends this request's session and clears its cookie.
    pub fn end_session(&self) -> Result<SessionCookie, Error> {
        match &self.access {
            Some(a) => Ok(a.end(self.identity.as_ref())),
            None => Err(Error::internal("end_session on a router without access control")),
        }
    }

    /// A session-bound CSRF token (`HMAC-SHA-256` over `"csrf:" || nonce`), if this
    /// request has a verified live session.
    pub fn csrf_token(&self) -> Option<String> {
        match (&self.access, &self.identity) {
            (Some(access), Some(identity)) => Some(access.csrf_token(identity)),
            _ => None,
        }
    }

    /// Structural hidden `<input type="hidden" name="_csrf" value="...">` for this session,
    /// or `None` when there is no verified session yet (e.g. a login form).
    pub fn csrf_hidden_input(&self) -> Option<Node<InForm>> {
        self.csrf_token().map(|token| CSRF_FIELD.hidden(&token))
    }

    /// Structural `<meta name="cascabel-csrf" content="...">` for `<head>`, or `None` when
    /// there is no verified session.
    pub fn csrf_meta(&self) -> Option<Html> {
        self.csrf_token().map(|token| {
            crate::view::void(
                VoidTag::Meta,
                Attrs::new().set(AttrName::Name, b"cascabel-csrf").set(AttrName::Content, token.as_bytes()),
            )
        })
    }

    /// Structural `<form method="post" action=...>`: embeds `cx.csrf_hidden_input()` as the
    /// first child when a session token is known and `fields` does not already contain a
    /// `_csrf` input (avoiding duplicate insertion).
    pub fn post_form(&self, action: &Href, mut fields: Vec<Node<InForm>>) -> Html {
        let already_present = fields.iter().any(|node| cascabel_csrf::has_csrf_in_form(node.as_bytes()));
        if !already_present {
            if let Some(hidden) = self.csrf_hidden_input() {
                fields.insert(0, hidden);
            }
        }
        crate::view::post_form(action, fields)
    }

    /// Value of the incoming `OAuthFlow` cookie (`__Host-oauth`) on this request, if any.
    pub fn oauth_cookie(&self) -> Option<&str> {
        let header = self.request.header("cookie")?;
        for part in header.split(';') {
            let part = part.trim();
            if let Some(rest) = part.strip_prefix(OAUTH_COOKIE_NAME) {
                if let Some(value) = rest.strip_prefix('=') {
                    return Some(value);
                }
            }
        }
        None
    }


    /// The event cursor `EPOCH.SEQ` of the state this handler sees: the router sets it
    /// after taking the state lock, so a page that embeds it (`cursor_meta`) and listens
    /// from it replays exactly the writes after its render. `"0.0"` for a hand-built `Cx`.
    pub fn event_cursor(&self) -> &str {
        &self.cursor
    }

    pub(crate) fn set_event_cursor(&mut self, cursor: String) {
        self.cursor = cursor;
    }

    pub fn request(&self) -> &Request {
        &self.request
    }

    pub fn method(&self) -> &Method {
        &self.request.method
    }

    /// Set by the router to the matched route's registered pattern template.
    pub(crate) fn set_route(&mut self, pattern: &str) {
        self.route = Some(pattern.to_string());
    }

    /// The registered route pattern template that matched this request (for example,
    /// `Some("/items/{id}")`), without raw path segments, query text, or identifiers.
    /// Returns `None` for unmatched paths (404/405) or hand-built `Cx` values.
    pub fn route(&self) -> Option<&str> {
        self.route.as_deref()
    }

    /// Set by the router after parsing `Content-Type` once for CSRF and multipart consumers.
    pub(crate) fn set_multipart_boundary(&mut self, boundary: Option<Vec<u8>>) {
        self.multipart_boundary = boundary;
    }

    /// The decoded RFC 2046 multipart boundary parsed once by the router for an
    /// unsafe-method `multipart/form-data` request (shared with CSRF verification).
    pub fn multipart_boundary(&self) -> Option<&[u8]> {
        self.multipart_boundary.as_deref()
    }

    /// The raw (encoded) path.
    pub fn path(&self) -> &str {
        &self.request.path
    }

    /// A path parameter by its name in the route pattern, decoded. Topcoat's
    /// `path_param!` panics on a name the route lacks; this gives `None`.
    pub fn param(&self, name: &str) -> Option<&str> {
        for (key, value) in self.params.iter() {
            if key == name {
                return Some(value.as_str());
            }
        }
        None
    }

    /// A path parameter as a number, or 404 (a bad id is a missing page).
    /// Reads any `u64`, as `route::PathParam for u64` writes them.
    pub fn param_u64(&self, name: &str) -> Result<u64, Error> {
        match self.param(name) {
            Some(text) => match crate::pure::parse_u64(text.as_bytes()) {
                Some(n) => Ok(n),
                None => Err(Error::not_found()),
            },
            None => Err(Error::not_found()),
        }
    }

    pub fn header(&self, name: &str) -> Option<&str> {
        self.request.header(name)
    }

    /// Whether the request carries `X-Cascabel-Fragment: 1`, the client
    /// runtime's request for markup without a document around it.
    pub fn wants_fragment(&self) -> bool {
        match self.request.header(FRAGMENT_HEADER) {
            Some(value) => value.trim() == "1",
            None => false,
        }
    }

    /// The query string, decoded.
    pub fn query(&self) -> Result<Form, Error> {
        Form::parse(self.request.query.as_bytes())
    }

    /// Topcoat's `Form`: the query on GET/HEAD, the urlencoded body otherwise
    /// (400 for malformed Content-Type, 415 for another content type).
    pub fn form(&self) -> Result<Form, Error> {
        if self.request.method.is_safe() {
            return self.query();
        }
        match crate::http::parse_request_content_type(self.request.header("content-type")) {
            crate::http::RequestContentType::Malformed => {
                Err(Error::bad_request("malformed Content-Type header"))
            }
            crate::http::RequestContentType::Valid(ct)
                if ct.is_essence("application", "x-www-form-urlencoded") =>
            {
                Form::parse(&self.request.body)
            }
            crate::http::RequestContentType::Missing
            | crate::http::RequestContentType::Wildcard
            | crate::http::RequestContentType::Valid(_) => {
                Err(Error::new(415, "expected application/x-www-form-urlencoded"))
            }
        }
    }

    /// The request body as JSON, decoded by `cascabel_json` with its default
    /// `Limits` (depth 64, 1 MiB, 64-byte numbers, 65 536 entries, duplicate
    /// keys refused). 400 for malformed Content-Type; 415 unless the content
    /// type is `application/json`; 400 with the error kind and byte offset if
    /// the decoder refuses the body (strictly UTF-8, regardless of `charset`).
    /// The decoder is iterative, so a deep document can't exhaust the stack.
    pub fn json(&self) -> Result<cascabel_json::Json, Error> {
        self.json_with(cascabel_json::Limits::new())
    }

    /// `json` with the caller's limits.
    pub fn json_with(&self, limits: cascabel_json::Limits) -> Result<cascabel_json::Json, Error> {
        match crate::http::parse_request_content_type(self.request.header("content-type")) {
            crate::http::RequestContentType::Malformed => {
                return Err(Error::bad_request("malformed Content-Type header"));
            }
            crate::http::RequestContentType::Valid(ct)
                if ct.is_essence("application", "json") => {}
            crate::http::RequestContentType::Missing
            | crate::http::RequestContentType::Wildcard
            | crate::http::RequestContentType::Valid(_) => {
                return Err(Error::new(415, "expected application/json"));
            }
        }
        match cascabel_json::decode_with(&self.request.body, limits) {
            Ok(value) => Ok(value),
            Err(e) => Err(Error::bad_request(&format!("invalid JSON: {} at byte {}", e.kind.name(), e.offset))),
        }
    }
}
