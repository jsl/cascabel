//! `Router::secure(access)`: the registration API where every entry names its rule.
//!
//! `SecureBuilder` has no `page`, `get`, `post`, `procedure` or `channel`. Its guarded
//! methods take a `Guard` (a rule by name) and a handler whose signature includes
//! `&Allowed`, the evidence that `cascabel_authz::authorize` (proved) said yes for this
//! subject and target. Its public methods say `public` in their names. Rule names are
//! resolved at `build`, which lists every unknown one instead of building.
//!
//! What a handler cannot do without an `Allowed`: reach a `TenantTable` (`cascabel_scope`),
//! publish to a partitioned channel (`Outbox::publish_to` takes a `Tenant`), or learn which
//! account it serves. Nothing here is proved; the decision it calls is.

use std::sync::{Arc, RwLock};

use cascabel_concurrency::{acquire_app, release_app, Level0};

use cascabel_authz::{authorize, Allowed, Target};

use crate::access::{Access, Audience, Grant, Guard, Object, ObjectGuard};
use crate::cx::Cx;
use crate::error::Error;
use crate::http::{parse_host_header, Method, Response};
use crate::proc::{Codec, ProcError, ProcFormat, ProcReadFn, ProcSig, ProcWriteFn, ReadProc, Record, WriteProc};
use crate::pure::Html;
use crate::push::{Channel, Hub, Outbox, PushConfig};
use crate::route::RoutePattern;
use crate::router::{
    encode_reply, format_response, internal_reply, malformed, AllowFn, ChanEntry, Endpoint, HostPolicy, LayoutFn,
    OriginPolicy, PageFn, ProcEntry, ProcRun, PubWriteFn, ReadFn, Router, RouterBuilder, WriteFn,
};

pub type GuardedPageFn<S> = fn(&Cx, &S, &Allowed) -> Result<Html, Error>;
pub type GuardedReadFn<S> = fn(&Cx, &S, &Allowed) -> Result<Response, Error>;
pub type GuardedWriteFn<S> = fn(&Cx, &mut S, &Allowed, &mut Outbox) -> Result<Response, Error>;
pub type GuardedProcReadFn<S, A, R> = fn(&Cx, &S, A, &Allowed) -> Result<R, ProcError>;
pub type GuardedProcWriteFn<S, A, R> = fn(&Cx, &mut S, A, &Allowed, &mut Outbox) -> Result<R, ProcError>;
/// Object loader for `page_on`, `get_on`, `post_on`, `form_on` (GAP-11): runs inside the
/// state lock before the handler so missing / cross-tenant objects return 404 and denied
/// objects return 403.
pub type ObjectLoader<S> = fn(&Cx, &S) -> Result<Option<Object>, Error>;

/// One row of the registration table: method, path, and its rule or `public`.
#[derive(Clone, Debug)]
pub struct Registration {
    pub method: String,
    pub path: String,
    pub rule: String,
    /// Declared with `dangerously_skip_csrf`: no CSRF token is required here.
    pub skip_csrf: bool,
}

pub struct SecureBuilder<S> {
    inner: RouterBuilder<S>,
    access: Option<Arc<Access>>,
    issues: Vec<String>,
    table: Vec<Registration>,
}

impl<S> Router<S> {
    /// A router whose every registration names a rule of `access`'s policy, or says
    /// `public` (docs/access-control.md §3).
    pub fn secure(access: Access) -> SecureBuilder<S> {
        let access = Arc::new(access);
        let mut inner = Router::builder();
        inner.access = Some(access.clone());
        SecureBuilder { inner, access: Some(access), issues: Vec::new(), table: Vec::new() }
    }

    /// A router with no policy: only `public_*` registrations succeed; any guarded
    /// registration fails `build()`.
    pub fn public() -> SecureBuilder<S> {
        SecureBuilder { inner: Router::builder(), access: None, issues: Vec::new(), table: Vec::new() }
    }
}

/// Decides on one object: locate it, then `authorize`. A missing object and one in another
/// account give the same answer (`NotFound`), so ids do not leak across accounts.
fn decide_object<S>(access: &Option<Arc<Access>>, cx: &Cx, state: &S, grant: Grant, id: i64, locate: fn(&S, i64) -> Option<crate::access::Located>) -> Result<Allowed, ProcError> {
    let access = match access {
        Some(a) => a,
        None => return Err(ProcError::Forbidden),
    };
    let subject = match cx.subject() {
        Some(s) => s,
        None => return Err(ProcError::Forbidden),
    };
    if id <= 0 {
        return Err(ProcError::NotFound);
    }
    let located = match locate(state, id) {
        Some(l) => l,
        None => return Err(ProcError::NotFound),
    };
    if located.account != subject.account() {
        return Err(ProcError::NotFound);
    }
    let target = Target { resource: grant.resource, action: grant.action, object: id as u64, account: located.account, owner: located.owner };
    match authorize(access.policy(), subject, target) {
        Some(allowed) => Ok(allowed),
        None => Err(ProcError::Forbidden),
    }
}

fn decide_collection(access: &Option<Arc<Access>>, cx: &Cx, grant: Grant) -> Result<Allowed, ProcError> {
    let access = match access {
        Some(a) => a,
        None => return Err(ProcError::Forbidden),
    };
    let subject = match cx.subject() {
        Some(s) => s,
        None => return Err(ProcError::Forbidden),
    };
    let target = cascabel_authz::own_collection(&subject, grant.resource, grant.action);
    match authorize(access.policy(), subject, target) {
        Some(allowed) => Ok(allowed),
        None => Err(ProcError::Forbidden),
    }
}

fn reply<R>(codec: &Codec<R>, outcome: Result<R, ProcError>, format: ProcFormat) -> Response {
    match outcome {
        Ok(value) => encode_reply(codec, &value, format),
        Err(e) => format_response(Err(&e), codec.shape(), format),
    }
}

impl<S> SecureBuilder<S> {
    fn resolve(&mut self, method: &str, path: &str, guard: Guard) -> Grant {
        self.table.push(Registration { method: method.to_string(), path: path.to_string(), rule: guard.label(), skip_csrf: false });
        match &self.access {
            Some(access) => match access.resolve(&guard) {
                Some(grant) => grant,
                None => {
                    self.issues.push(format!("{} {}: rule {} is not declared in the policy", method, path, guard.label()));
                    Grant { resource: 255, action: 255 }
                }
            },
            None => {
                self.issues.push(format!("{} {}: rule {} requires Router::secure(access), not Router::public()", method, path, guard.label()));
                Grant { resource: 255, action: 255 }
            }
        }
    }

    fn public(&mut self, method: &str, path: &str) {
        self.table.push(Registration { method: method.to_string(), path: path.to_string(), rule: "public".to_string(), skip_csrf: false });
    }

    fn with(mut self, f: impl FnOnce(RouterBuilder<S>) -> RouterBuilder<S>) -> SecureBuilder<S> {
        let inner = std::mem::replace(&mut self.inner, Router::builder());
        self.inner = f(inner);
        self
    }

    /// A page for subjects the rule allows on the collection (their own account).
    pub fn page_for<P: RoutePattern>(mut self, path: P, guard: Guard, page: GuardedPageFn<S>) -> SecureBuilder<S> {
        let path = path.pattern();
        let grant = self.resolve("GET", &path, guard);
        self.with(|b| b.add(Method::Get, path, Endpoint::GuardedPage(grant, page, false)))
    }

    /// A Wasm-enabled page (`WASM_HTML_CSP`) for subjects the rule allows on the collection.
    pub fn page_wasm_for<P: RoutePattern>(mut self, path: P, guard: Guard, page: GuardedPageFn<S>) -> SecureBuilder<S> {
        let path = path.pattern();
        let grant = self.resolve("GET", &path, guard);
        self.with(|b| b.add(Method::Get, path, Endpoint::GuardedPage(grant, page, true)))
    }

    pub fn get_for<P: RoutePattern>(mut self, path: P, guard: Guard, handler: GuardedReadFn<S>) -> SecureBuilder<S> {
        let path = path.pattern();
        let grant = self.resolve("GET", &path, guard);
        self.with(|b| b.add(Method::Get, path, Endpoint::GuardedRead(grant, handler)))
    }

    pub fn post_for<P: RoutePattern>(mut self, path: P, guard: Guard, handler: GuardedWriteFn<S>) -> SecureBuilder<S> {
        let path = path.pattern();
        let grant = self.resolve("POST", &path, guard);
        self.with(|b| b.add(Method::Post, path, Endpoint::GuardedWrite(grant, handler)))
    }

    /// GAP-11: A page guarded on one located object (`locate` runs under the read lock
    /// before the handler; missing or cross-tenant objects get 404, policy refusals 403).
    pub fn page_on<P: RoutePattern>(
        mut self,
        path: P,
        guard: Guard,
        locate: ObjectLoader<S>,
        page: GuardedPageFn<S>,
    ) -> SecureBuilder<S> {
        let path = path.pattern();
        let grant = self.resolve("GET", &path, guard);
        if let Some(row) = self.table.last_mut() {
            row.rule.push_str(" (on the object)");
        }
        self.with(|b| b.add(Method::Get, path, Endpoint::GuardedPageOn(grant, locate, page, false)))
    }

    /// GAP-11: A Wasm-enabled page (`WASM_HTML_CSP`) guarded on one located object.
    pub fn page_wasm_on<P: RoutePattern>(
        mut self,
        path: P,
        guard: Guard,
        locate: ObjectLoader<S>,
        page: GuardedPageFn<S>,
    ) -> SecureBuilder<S> {
        let path = path.pattern();
        let grant = self.resolve("GET", &path, guard);
        if let Some(row) = self.table.last_mut() {
            row.rule.push_str(" (on the object)");
        }
        self.with(|b| b.add(Method::Get, path, Endpoint::GuardedPageOn(grant, locate, page, true)))
    }

    /// GAP-11: A GET handler guarded on one located object (`locate` runs under the read lock).
    pub fn get_on<P: RoutePattern>(
        mut self,
        path: P,
        guard: Guard,
        locate: ObjectLoader<S>,
        handler: GuardedReadFn<S>,
    ) -> SecureBuilder<S> {
        let path = path.pattern();
        let grant = self.resolve("GET", &path, guard);
        if let Some(row) = self.table.last_mut() {
            row.rule.push_str(" (on the object)");
        }
        self.with(|b| b.add(Method::Get, path, Endpoint::GuardedReadOn(grant, locate, handler)))
    }

    /// GAP-11: A POST / form handler guarded on one located object (`locate` runs under the
    /// write lock before the handler; missing or cross-tenant objects get 404, refusals 403).
    pub fn post_on<P: RoutePattern>(
        mut self,
        path: P,
        guard: Guard,
        locate: ObjectLoader<S>,
        handler: GuardedWriteFn<S>,
    ) -> SecureBuilder<S> {
        let path = path.pattern();
        let grant = self.resolve("POST", &path, guard);
        if let Some(row) = self.table.last_mut() {
            row.rule.push_str(" (on the object)");
        }
        self.with(|b| b.add(Method::Post, path, Endpoint::GuardedWriteOn(grant, locate, handler)))
    }

    /// GAP-11: Alias of `post_on` for classic form POST routes guarded on one located object.
    pub fn form_on<P: RoutePattern>(
        self,
        path: P,
        guard: Guard,
        locate: ObjectLoader<S>,
        handler: GuardedWriteFn<S>,
    ) -> SecureBuilder<S> {
        self.post_on(path, guard, locate, handler)
    }

    /// A page anyone may see (a login page, a landing page).
    pub fn public_page<P: RoutePattern>(mut self, path: P, page: PageFn<S>) -> SecureBuilder<S> {
        let path = path.pattern();
        self.public("GET", &path);
        self.with(|b| b.page(path.as_str(), page))
    }

    /// A Wasm-enabled page (`WASM_HTML_CSP`) anyone may see.
    pub fn public_page_wasm<P: RoutePattern>(mut self, path: P, page: PageFn<S>) -> SecureBuilder<S> {
        let path = path.pattern();
        self.public("GET", &path);
        self.with(|b| b.page_wasm(path.as_str(), page))
    }

    /// Opt in to a reactor WebSocket. A same-origin browser may attempt
    /// admission. Only the typed first message can establish peer evidence.
    pub fn duplex<P: RoutePattern>(
        mut self, path: P, open: fn(&Cx, &S) -> Result<crate::duplex::Session, Error>,
    ) -> SecureBuilder<S> {
        let path = path.pattern();
        self.table.push(Registration { method: "GET".to_string(), path: path.clone(),
            rule: "duplex, first-message admission".to_string(), skip_csrf: false });
        self.with(|b| b.add(Method::Get, path, Endpoint::Duplex(open)))
    }

    pub fn public_get<P: RoutePattern>(mut self, path: P, handler: ReadFn<S>) -> SecureBuilder<S> {
        let path = path.pattern();
        self.public("GET", &path);
        self.with(|b| b.get(path.as_str(), handler))
    }

    /// A public POST (a login or logout form). Still under the same-origin check.
    pub fn public_post<P: RoutePattern>(mut self, path: P, handler: WriteFn<S>) -> SecureBuilder<S> {
        let path = path.pattern();
        self.public("POST", &path);
        self.with(|b| b.post(path.as_str(), handler))
    }

    /// A public POST whose handler only reads state (a login form: the password check
    /// does not hold the write lock). Under the same-origin check like every POST.
    pub fn public_post_read<P: RoutePattern>(mut self, path: P, handler: ReadFn<S>) -> SecureBuilder<S> {
        let path = path.pattern();
        self.public("POST", &path);
        self.with(|b| b.add(Method::Post, path, Endpoint::Read(handler)))
    }

    /// A public POST that may publish to channels (under the same-origin check).
    pub fn public_post_pub<P: RoutePattern>(mut self, path: P, handler: PubWriteFn<S>) -> SecureBuilder<S> {
        let path = path.pattern();
        self.public("POST", &path);
        self.with(|b| b.post_pub(path.as_str(), handler))
    }

    pub fn public_put<P: RoutePattern>(mut self, path: P, handler: WriteFn<S>) -> SecureBuilder<S> {
        let path = path.pattern();
        self.public("PUT", &path);
        self.with(|b| b.put(path.as_str(), handler))
    }

    pub fn public_patch<P: RoutePattern>(mut self, path: P, handler: WriteFn<S>) -> SecureBuilder<S> {
        let path = path.pattern();
        self.public("PATCH", &path);
        self.with(|b| b.patch(path.as_str(), handler))
    }

    pub fn public_delete<P: RoutePattern>(mut self, path: P, handler: WriteFn<S>) -> SecureBuilder<S> {
        let path = path.pattern();
        self.public("DELETE", &path);
        self.with(|b| b.delete(path.as_str(), handler))
    }

    /// A public channel whose listeners are checked only by `allow`.
    pub fn public_channel<T: 'static>(mut self, chan: &Channel<T>, allow: AllowFn<S>) -> SecureBuilder<S> {
        let name = String::from_utf8_lossy(chan.sig().name().as_bytes()).to_string();
        self.public("STREAM", &name);
        self.with(|b| b.channel(chan, allow))
    }

    /// Applies a helper that registers public routes on this builder (such as
    /// `client_runtime::routes` or `client_shim::routes`).
    pub fn public_routes(self, f: fn(SecureBuilder<S>) -> SecureBuilder<S>) -> SecureBuilder<S> {
        f(self)
    }

    /// A layout for every page whose pattern starts with `prefix`.
    pub fn layout<P: RoutePattern>(self, prefix: P, layout: LayoutFn<S>) -> SecureBuilder<S> {
        self.with(|b| b.layout(prefix, layout))
    }

    /// Omit all request paths from built-in access and error summaries.
    /// Use when a path segment may carry private data. Application logs
    /// and error detail supplied by the caller remain its responsibility.
    pub fn omit_log_paths(self) -> SecureBuilder<S> {
        self.with(|mut b| {
            b.omit_log_paths = true;
            b
        })
    }

    /// The most bytes a request body may have (default 2 MiB). Larger requests are refused
    /// before their body is read; an app taking uploads sets the declared upload total here
    /// (files/USAGE.md: `uploads.limits().max_total()`).
    pub fn body_limit(self, bytes: usize) -> SecureBuilder<S> {
        self.with(|b| b.body_limit(bytes))
    }

    pub fn origin_policy(self, policy: OriginPolicy) -> SecureBuilder<S> {
        self.with(|b| b.origin_policy(policy))
    }

    /// Restricts accepted `Host` headers to `hosts` (each entry `host` or `host:port`,
    /// case-insensitive). Replaces the default `HostPolicy::Local`.
    pub fn allowed_hosts(mut self, hosts: &[&str]) -> SecureBuilder<S> {
        let mut normalized = Vec::with_capacity(hosts.len());
        for entry in hosts.iter() {
            match parse_host_header(entry) {
                Some((host, Some(port))) => normalized.push(format!("{}:{}", host, port)),
                Some((host, None)) => normalized.push(host),
                None => self.issues.push(format!("allowed_hosts: invalid host pattern {:?}", entry)),
            }
        }
        self.with(|mut b| {
            b.host_policy = HostPolicy::AllowList(normalized);
            b
        })
    }

    /// Opts out of the `Host` header allow-list (accepts any syntactically valid `Host`).
    pub fn dangerously_allow_any_host(self) -> SecureBuilder<S> {
        self.with(|mut b| {
            b.host_policy = HostPolicy::DangerousAllowAny;
            b
        })
    }

    /// Explicitly enables or disables `Strict-Transport-Security` (`max-age=63072000; includeSubDomains`).
    pub fn hsts(self, enabled: bool) -> SecureBuilder<S> {
        self.with(|mut b| {
            b.hsts = Some(enabled);
            b
        })
    }

    /// Opts out of `Strict-Transport-Security` even when secure cookies or TLS are enabled.
    pub fn dangerously_disable_hsts(self) -> SecureBuilder<S> {
        self.hsts(false)
    }

    /// Takes requests with an unsafe method at `path` from a live session without the
    /// session's CSRF token: only for an endpoint that a third party calls and that also
    /// receives the app's cookies (a webhook on the app's own host). Everything else gets the
    /// token automatically (forms, procedures, islands). Declare it after the route; a path
    /// with no POST/PUT/PATCH/DELETE route stops `build()`. Shown in the registration table.
    pub fn dangerously_skip_csrf<P: RoutePattern>(mut self, path: P) -> SecureBuilder<S> {
        let path = path.pattern();
        if !self.inner.skip_csrf(&path) {
            self.issues.push(format!("dangerously_skip_csrf: no POST/PUT/PATCH/DELETE route at {}", path));
        }
        for row in self.table.iter_mut() {
            if row.path == path && row.method != "GET" {
                row.skip_csrf = true;
            }
        }
        self
    }

    /// Declares the app's flash messages and the key that signs the flash cookie
    /// (flash/USAGE.md). Handlers then call `cx.flash_next(key)` before a redirect and
    /// `cx.flash_html()` on the page after it; the router reads, binds to the session, sets
    /// and clears the cookie. Resolve each `MessageKey` with `catalogue.key(name)` before.
    pub fn flash_messages(self, catalogue: cascabel_flash::Catalogue, key: cascabel_flash::FlashKey) -> SecureBuilder<S> {
        self.with(|mut b| {
            b.flash = Some(Arc::new(crate::flashes::FlashSetup::new(catalogue, key)));
            b
        })
    }

    /// Replaces the default page of one error kind (`cascabel_flash::ErrorPages::with`). The
    /// page is a whole document of the app's own `Html`; the status comes from the kind.
    pub fn error_page(self, kind: cascabel_flash::ErrorKind, page: Html) -> SecureBuilder<S> {
        self.with(|mut b| {
            let pages = std::mem::replace(&mut b.error_pages, cascabel_flash::ErrorPages::defaults());
            b.error_pages = pages.with(kind, page);
            b
        })
    }

    /// Replaces every error page at once.
    pub fn error_pages(self, pages: cascabel_flash::ErrorPages) -> SecureBuilder<S> {
        self.with(|mut b| {
            b.error_pages = pages;
            b
        })
    }

    /// Registers an opt-in typed HTTP error formatter for router error responses.
    ///
    /// Returning `Some(FormattedError)` replaces only `Content-Type` and `body`; the router
    /// preserves status, `Allow`, `WWW-Authenticate`, `Cache-Control`, `Vary`, security
    /// headers, HSTS, and `HEAD` semantics. Returning `None` keeps Cascabel's default error
    /// response. Does not intercept `303` login redirects, RPC procedure replies, SSE/WS
    /// in-band stream refusals, or unparsed wire-level rejections.
    pub fn error_formatter(self, formatter: crate::router::ErrorFormatter) -> SecureBuilder<S> {
        self.with(|b| b.error_formatter(formatter))
    }

    /// The reverse proxies in front of the server, by IP address. Only a request whose TCP
    /// peer is one of them has its `X-Forwarded-For` read, and only the hops these proxies
    /// appended are skipped: `Cx::client_ip` is the first address from the right that a
    /// declared proxy did not add. Without this, `X-Forwarded-For` is ignored. A value that
    /// is not an IP address stops `build()`.
    pub fn trusted_proxies(mut self, proxies: &[&str]) -> SecureBuilder<S> {
        let (ips, issues) = crate::client_ip::parse_trusted(proxies);
        self.issues.extend(issues);
        self.with(|mut b| {
            b.trusted_proxies.extend(ips);
            b
        })
    }

    /// Checks every live session against the app's state: `check(state, principal, epoch)`
    /// is false for a session that was revoked (a password reset moved the account's epoch).
    /// Such a request is served as signed out, and its session is ended here too. With a
    /// check declared, sessions start only from evidence (`Cx::start_session_verified`);
    /// `Cx::start_session` is refused. `cascabel_accounts_web::AccountFlows` declares it.
    pub fn session_check(self, check: crate::router::SessionCheck<S>) -> SecureBuilder<S> {
        self.with(|mut b| {
            b.session_check = Some(check);
            b
        })
    }

    /// Sessions on this router start only through the second-factor step: `Cx::start_session`
    /// and `Cx::start_session_verified` are refused (500, and no session is registered);
    /// `Cx::start_session_gated` takes the `GatePassed` that only the returned key makes, and
    /// only this router accepts that key. Give the key to the second-factor adapter
    /// (`cascabel_mfa_web::Gate::new`). `build()` refuses a gate without a `session_check`
    /// (`.account_flows()` declares one) and a second declaration.
    pub fn second_factor_gate(mut self) -> (SecureBuilder<S>, crate::gate::GateKey) {
        if self.inner.second_factor_gate.is_some() {
            self.issues.push("second_factor_gate declared twice".to_string());
        }
        let key = crate::gate::GateKey::new();
        let binding = key.binding();
        (
            self.with(|mut b| {
                b.second_factor_gate = Some(binding);
                b
            }),
            key,
        )
    }

    pub fn push_config(self, config: PushConfig) -> SecureBuilder<S> {
        self.with(|b| b.push_config(config))
    }

    /// Sets distinct outbound event payload limits (JSON and hex byte lengths) for
    /// public (`public_channel`) and private (`channel_for`) channels.
    pub fn event_frame_limits(self, public_max_bytes: usize, private_max_bytes: usize) -> SecureBuilder<S> {
        self.with(|b| b.event_frame_limits(public_max_bytes, private_max_bytes))
    }

    /// Sets distinct inbound WebSocket client frame limits on `/_cascabel/events` for
    /// public (`public_channel`) and private (`channel_for`) streams. Each limit is
    /// clamped by `ws::clamp_event_client_frame` (default `ws::MAX_CLIENT_MESSAGE`,
    /// 4096 bytes; ceiling 65536 bytes).
    pub fn ws_client_frame_limits(self, public_max_bytes: usize, private_max_bytes: usize) -> SecureBuilder<S> {
        self.with(|b| b.ws_client_frame_limits(public_max_bytes, private_max_bytes))
    }

    /// The registrations so far, for review.
    pub fn table(&self) -> &[Registration] {
        &self.table
    }

    /// The router, or every rule name that did not resolve.
    pub fn build(self) -> Result<Router<S>, Vec<String>> {
        let mut issues = self.issues;
        if self.inner.second_factor_gate.is_some() && self.inner.session_check.is_none() {
            issues.push("second_factor_gate needs session_check".to_string());
        }
        if !issues.is_empty() {
            return Err(issues);
        }
        Ok(self.inner.build())
    }
}

impl<S: 'static> SecureBuilder<S> {
    /// A channel whose listeners need the rule on the collection; with `Audience::Tenant`,
    /// each hears only its own account's events, which must be sent with `publish_to`.
    pub fn channel_for<T: 'static>(mut self, chan: &Channel<T>, guard: Guard, audience: Audience) -> SecureBuilder<S> {
        let name = String::from_utf8_lossy(chan.sig().name().as_bytes()).to_string();
        let grant = self.resolve("STREAM", &name, guard);
        if let Some(row) = self.table.last_mut() {
            row.rule.push_str(if audience == Audience::Tenant { ", own account's events only" } else { ", all events" });
        }
        fn allow_any<S>(_: &Cx, _: &S) -> Result<(), ProcError> {
            Ok(())
        }
        let sig = chan.sig().clone();
        self.inner.channels.push(ChanEntry { sig, allow: allow_any::<S>, guard: Some((grant, audience)) });
        self
    }

    /// A read procedure checked on the collection.
    pub fn procedure_for<A: 'static, R: 'static>(mut self, proc: &ReadProc<A, R>, guard: Guard, handler: GuardedProcReadFn<S, A, R>) -> SecureBuilder<S> {
        let path = String::from_utf8_lossy(&proc.sig.path()).to_string();
        let grant = self.resolve("POST", &path, guard);
        let (args, result, access) = (proc.args.clone(), proc.result.clone(), self.access.clone());
        let run: ProcRun<S> = Box::new(move |cx: &mut Cx, record: &Record, state: &RwLock<S>, hub: &Arc<Hub>, format: ProcFormat, l0: &Level0| {
            let value = match args.decode(record) {
                Some(v) => v,
                None => return malformed(format),
            };
            let allowed = match decide_collection(&access, cx, grant) {
                Ok(a) => a,
                Err(e) => return format_response(Err(&e), result.shape(), format),
            };
            let l1 = acquire_app(l0);
            let guard = match state.read() {
                Ok(g) => g,
                Err(_) => {
                    release_app(l1);
                    return internal_reply(format);
                }
            };
            cx.set_event_cursor(hub.cursor_under(&l1).text());
            let outcome = handler(&*cx, &*guard, value, &allowed);
            drop(guard);
            release_app(l1);
            reply(&result, outcome, format)
        });
        let sig = proc.sig.clone();
        self.with(|b| b.add(Method::Post, path, Endpoint::Proc(ProcEntry { sig, run, guarded: true })))
    }

    /// A write procedure checked on the collection (create): the handler gets the
    /// `Allowed` whose `tenant()` is the account it may write in.
    pub fn procedure_mut_for<A: 'static, R: 'static>(mut self, proc: &WriteProc<A, R>, guard: Guard, handler: GuardedProcWriteFn<S, A, R>) -> SecureBuilder<S> {
        let path = String::from_utf8_lossy(&proc.sig.path()).to_string();
        let grant = self.resolve("POST", &path, guard);
        let (args, result, access) = (proc.args.clone(), proc.result.clone(), self.access.clone());
        let run: ProcRun<S> = Box::new(move |cx: &mut Cx, record: &Record, state: &RwLock<S>, hub: &Arc<Hub>, format: ProcFormat, l0: &Level0| {
            let value = match args.decode(record) {
                Some(v) => v,
                None => return malformed(format),
            };
            let allowed = match decide_collection(&access, cx, grant) {
                Ok(a) => a,
                Err(e) => return format_response(Err(&e), result.shape(), format),
            };
            let l1 = acquire_app(l0);
            let mut guard = match state.write() {
                Ok(g) => g,
                Err(_) => {
                    release_app(l1);
                    return internal_reply(format);
                }
            };
            cx.set_event_cursor(hub.cursor_under(&l1).text());
            let mut outbox = Outbox::new(hub.clone());
            let outcome = handler(&*cx, &mut *guard, value, &allowed, &mut outbox);
            if outcome.is_ok() {
                outbox.flush_under(&l1);
            }
            drop(guard);
            release_app(l1);
            reply(&result, outcome, format)
        });
        let sig = proc.sig.clone();
        self.with(|b| b.add(Method::Post, path, Endpoint::Proc(ProcEntry { sig, run, guarded: true })))
    }

    /// A write procedure on one object: under the write lock the router takes the id from
    /// the arguments, locates the object, and decides; a missing object or one in another
    /// account is `not_found`, a refused rule `forbidden`. The handler runs in the same lock.
    pub fn procedure_on<A: 'static, R: 'static>(mut self, proc: &WriteProc<A, R>, guard: ObjectGuard<S, A>, handler: GuardedProcWriteFn<S, A, R>) -> SecureBuilder<S> {
        let path = String::from_utf8_lossy(&proc.sig.path()).to_string();
        let grant = self.resolve("POST", &path, guard.guard);
        if let Some(row) = self.table.last_mut() {
            row.rule.push_str(" (on the object)");
        }
        let (args, result, access) = (proc.args.clone(), proc.result.clone(), self.access.clone());
        let (id_of, locate) = (guard.id_of, guard.locate);
        let run: ProcRun<S> = Box::new(move |cx: &mut Cx, record: &Record, state: &RwLock<S>, hub: &Arc<Hub>, format: ProcFormat, l0: &Level0| {
            let value = match args.decode(record) {
                Some(v) => v,
                None => return malformed(format),
            };
            let l1 = acquire_app(l0);
            let mut guard = match state.write() {
                Ok(g) => g,
                Err(_) => {
                    release_app(l1);
                    return internal_reply(format);
                }
            };
            let allowed = match decide_object(&access, cx, &*guard, grant, id_of(&value), locate) {
                Ok(a) => a,
                Err(e) => {
                    drop(guard);
                    release_app(l1);
                    return format_response(Err(&e), result.shape(), format);
                }
            };
            cx.set_event_cursor(hub.cursor_under(&l1).text());
            let mut outbox = Outbox::new(hub.clone());
            let outcome = handler(&*cx, &mut *guard, value, &allowed, &mut outbox);
            if outcome.is_ok() {
                outbox.flush_under(&l1);
            }
            drop(guard);
            release_app(l1);
            reply(&result, outcome, format)
        });
        let sig = proc.sig.clone();
        self.with(|b| b.add(Method::Post, path, Endpoint::Proc(ProcEntry { sig, run, guarded: true })))
    }

    /// A public read procedure (under the same-origin check, no session check).
    pub fn public_procedure<A: 'static, R: 'static>(mut self, proc: &ReadProc<A, R>, handler: ProcReadFn<S, A, R>) -> SecureBuilder<S> {
        let path = String::from_utf8_lossy(&proc.sig.path()).to_string();
        self.public("POST", &path);
        self.with(|b| b.procedure(proc, handler))
    }

    /// A public write procedure (under the same-origin check, no session check).
    pub fn public_procedure_mut<A: 'static, R: 'static>(mut self, proc: &WriteProc<A, R>, handler: ProcWriteFn<S, A, R>) -> SecureBuilder<S> {
        let path = String::from_utf8_lossy(&proc.sig.path()).to_string();
        self.public("POST", &path);
        self.with(|b| b.procedure_mut(proc, handler))
    }
}

/// The registration table as Markdown.
pub fn registration_table(rows: &[Registration]) -> String {
    let mut out = String::from("| method | path | rule |\n|---|---|---|\n");
    for r in rows.iter() {
        let opt_out = if r.skip_csrf { " (dangerously_skip_csrf)" } else { "" };
        out.push_str(&format!("| {} | `{}` | {}{} |\n", r.method, r.path, r.rule, opt_out));
    }
    out
}
