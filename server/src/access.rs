//! Access control in the shell (docs/access-control.md): the policy declaration and its
//! review table, guards, the session cookie and its registry, and who a request is.
//!
//! Every decision is `cascabel_authz::authorize` (proved); every cookie is made and opened by
//! `cascabel_authz::{issue_session, open_session}` (structure proved, HMAC tested). This file
//! only names things, keeps the registry of live sessions, reads the clock and
//! `/dev/urandom`, and formats the `Set-Cookie` value. Rust dialect, tested, not proved.

use std::io::Read;
use std::sync::Mutex;

use cascabel_authz::{hex_encode, issue_session, open_session, Hmac, Policy, Rule, Subject, ANY_ROLE, NONCE_LEN};

use crate::http::Request;
use crate::pure::{HeaderValue, Href};

// ---------------------------------------------------------------- the policy declaration

/// Who a rule grants to. Every grant is inside the subject's own account.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Who {
    /// Any role in the account.
    Member,
    /// One role.
    Role(&'static str),
    /// Any role, but only on objects the subject owns.
    Owner,
    /// One role, and only on objects it owns.
    OwnerWithRole(&'static str),
}

/// The policy as the app author writes it and the reviewer reads it: roles, resources with
/// their actions, and allow rules. There are no deny rules, and order does not matter.
#[derive(Clone, Debug)]
pub struct PolicyDecl {
    roles: Vec<&'static str>,
    resources: Vec<(&'static str, Vec<&'static str>)>,
    rules: Vec<(&'static str, &'static str, Who)>,
}

impl PolicyDecl {
    pub fn new() -> PolicyDecl {
        PolicyDecl { roles: Vec::new(), resources: Vec::new(), rules: Vec::new() }
    }

    pub fn roles(mut self, names: &[&'static str]) -> PolicyDecl {
        self.roles.extend_from_slice(names);
        self
    }

    pub fn resource(mut self, name: &'static str, actions: &[&'static str]) -> PolicyDecl {
        self.resources.push((name, actions.to_vec()));
        self
    }

    pub fn allow(mut self, resource: &'static str, action: &'static str, who: Who) -> PolicyDecl {
        self.rules.push((resource, action, who));
        self
    }

    fn role_index(&self, name: &str) -> Option<u8> {
        self.roles.iter().position(|r| *r == name).map(|i| i as u8)
    }

    /// The numeric (resource, action) of a declared pair.
    fn resolve(&self, resource: &str, action: &str) -> Option<(u8, u8)> {
        for (ri, (rname, actions)) in self.resources.iter().enumerate() {
            if *rname == resource {
                return actions.iter().position(|a| *a == action).map(|ai| (ri as u8, ai as u8));
            }
        }
        None
    }

    /// The numeric policy, or every problem in the declaration.
    fn compile(&self) -> Result<Policy, Vec<String>> {
        let mut issues = Vec::new();
        if self.roles.is_empty() {
            issues.push("policy: no roles declared".to_string());
        }
        if self.roles.len() > 254 || self.resources.len() > 255 {
            issues.push("policy: at most 254 roles and 255 resources".to_string());
        }
        for (i, r) in self.roles.iter().enumerate() {
            if self.roles[..i].contains(r) {
                issues.push(format!("policy: role {} declared twice", r));
            }
        }
        for (i, (name, actions)) in self.resources.iter().enumerate() {
            if self.resources[..i].iter().any(|(n, _)| n == name) {
                issues.push(format!("policy: resource {} declared twice", name));
            }
            if actions.is_empty() || actions.len() > 255 {
                issues.push(format!("policy: resource {} needs 1 to 255 actions", name));
            }
            for (j, a) in actions.iter().enumerate() {
                if actions[..j].contains(a) {
                    issues.push(format!("policy: action {}.{} declared twice", name, a));
                }
            }
        }
        let mut rules: Vec<Rule> = Vec::new();
        for (i, (resource, action, who)) in self.rules.iter().enumerate() {
            if self.rules[..i].contains(&(*resource, *action, *who)) {
                issues.push(format!("policy: rule {}.{} {:?} written twice", resource, action, who));
            }
            let (res, act) = match self.resolve(resource, action) {
                Some(pair) => pair,
                None => {
                    issues.push(format!("policy: rule names {}.{}, which is not declared", resource, action));
                    continue;
                }
            };
            let (role, owner_only) = match who {
                Who::Member => (ANY_ROLE, false),
                Who::Owner => (ANY_ROLE, true),
                Who::Role(r) | Who::OwnerWithRole(r) => match self.role_index(r) {
                    Some(i) => (i, matches!(who, Who::OwnerWithRole(_))),
                    None => {
                        issues.push(format!("policy: rule {}.{} names role {}, which is not declared", resource, action, r));
                        continue;
                    }
                },
            };
            rules.push(Rule { resource: res, action: act, role, owner_only });
        }
        if issues.is_empty() { Ok(Policy::new(rules)) } else { Err(issues) }
    }

    /// The policy as a Markdown table: one row per declared action, one column per role.
    /// `yes`: any object in the account; `own`: only objects the subject owns; empty: no.
    pub fn table(&self) -> String {
        let mut out = String::from("| resource | action |");
        for r in self.roles.iter() {
            out.push_str(&format!(" {} |", r));
        }
        out.push_str("\n|---|---|");
        for _ in self.roles.iter() {
            out.push_str("---|");
        }
        out.push('\n');
        for (resource, actions) in self.resources.iter() {
            for action in actions.iter() {
                out.push_str(&format!("| {} | {} |", resource, action));
                for role in self.roles.iter() {
                    let mut cell = "";
                    for (r, a, who) in self.rules.iter() {
                        if r != resource || a != action {
                            continue;
                        }
                        let grant = match who {
                            Who::Member => "yes",
                            Who::Role(x) if x == role => "yes",
                            Who::Owner => "own",
                            Who::OwnerWithRole(x) if x == role => "own",
                            _ => "",
                        };
                        if grant == "yes" || (grant == "own" && cell.is_empty()) {
                            cell = grant;
                        }
                    }
                    out.push_str(&format!(" {} |", cell));
                }
                out.push('\n');
            }
        }
        out.push_str("\nEvery grant is inside the subject's own account; anything not listed is refused.\n");
        out
    }
}

// ---------------------------------------------------------------- guards

/// The rule a registration is guarded by, by name; resolved when the router is built.
#[derive(Clone, Copy, Debug)]
pub struct Guard {
    pub(crate) resource: &'static str,
    pub(crate) action: &'static str,
}

impl Guard {
    pub fn new(resource: &'static str, action: &'static str) -> Guard {
        Guard { resource, action }
    }

    /// The same rule, checked on one object: the router takes the object's id from the
    /// decoded arguments with `id_of`, finds its account and owner with `locate` (under the
    /// state lock), and only then decides. A missing object, and an object in another
    /// account, are both 404.
    pub fn on<S, A>(self, id_of: fn(&A) -> i64, locate: fn(&S, i64) -> Option<Located>) -> ObjectGuard<S, A> {
        ObjectGuard { guard: self, id_of, locate }
    }

    pub fn label(&self) -> String {
        format!("{}.{}", self.resource, self.action)
    }
}

/// Where an object lives: its account (tenant) and its owner (0 for none).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Located {
    pub account: u64,
    pub owner: u64,
}

/// One located object for object-level authorization (`SecureBuilder::page_on`, `get_on`,
/// `post_on`, `form_on`, and `Cx::allowed_on`): its id, account (tenant), and owner (0 for none).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Object {
    pub id: u64,
    pub account: u64,
    pub owner: u64,
}

impl Object {
    pub fn new(id: u64, account: u64, owner: u64) -> Object {
        Object { id, account, owner }
    }

    pub fn from_located(id: u64, located: Located) -> Object {
        Object { id, account: located.account, owner: located.owner }
    }

    pub fn located(&self) -> Located {
        Located { account: self.account, owner: self.owner }
    }
}

pub struct ObjectGuard<S, A> {
    pub(crate) guard: Guard,
    pub(crate) id_of: fn(&A) -> i64,
    pub(crate) locate: fn(&S, i64) -> Option<Located>,
}

/// A resolved guard: the numbers the decision function compares.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Grant {
    pub resource: u8,
    pub action: u8,
}

/// Who may listen to a guarded channel's events.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Audience {
    /// Every authorised listener (events must carry nothing account-specific).
    All,
    /// Only listeners of the account the event was published for (`Outbox::publish_to`).
    Tenant,
}

// ---------------------------------------------------------------- sessions

/// How sessions work: the key, the lifetime, the cookie flags, the login page.
pub struct SessionConfig {
    key: Hmac,
    ttl_seconds: u64,
    secure: bool,
    login: Option<Href>,
}

impl SessionConfig {
    /// Cookies are `HttpOnly; Secure; SameSite=Lax; Path=/` under the `__Host-` prefix.
    pub fn new(key: Hmac, ttl_seconds: u64) -> SessionConfig {
        SessionConfig { key, ttl_seconds, secure: true, login: None }
    }

    /// Where a guarded page sends a visitor with no session (303). Without it, 401.
    pub fn login_page(mut self, href: Href) -> SessionConfig {
        self.login = Some(href);
        self
    }

    /// Drops `Secure` and the `__Host-` prefix, for plain-http development only. The one way
    /// to weaken the cookie, and it says so.
    pub fn dangerously_insecure_cookies(mut self) -> SessionConfig {
        self.secure = false;
        self
    }
}

/// A `Set-Cookie` value. Only this module makes one, so every session cookie has the flags.
#[derive(Clone)]
pub struct SessionCookie {
    value: HeaderValue,
    /// The new session's nonce (`None` for the cookie that ends a session): what the flash
    /// cookie and the CSRF token of this response are bound to.
    nonce: Option<Vec<u8>>,
}

impl SessionCookie {
    pub(crate) fn value(&self) -> &HeaderValue {
        &self.value
    }

    pub(crate) fn nonce(&self) -> Option<&[u8]> {
        self.nonce.as_deref()
    }
}

/// Opaque, monotonic, non-reused identifier for one live session in this process.
/// Never exposes raw session nonces or cookie bytes and cannot be constructed by callers.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct SessionId(u64);

/// Opaque receipt naming the exact live sessions ended by a revocation call on `Access`.
/// Fields are private so callers cannot forge session ids or pass a principal wildcard.
#[derive(Clone, Debug)]
pub struct RevokedSessions {
    ids: Vec<SessionId>,
}

impl RevokedSessions {
    /// An empty receipt (no session was ended).
    pub(crate) fn empty() -> RevokedSessions {
        RevokedSessions { ids: Vec::new() }
    }

    /// How many live sessions in this process were ended.
    pub fn len(&self) -> usize {
        self.ids.len()
    }

    /// Whether no live session was ended.
    pub fn is_empty(&self) -> bool {
        self.ids.is_empty()
    }

    pub(crate) fn ids(&self) -> &[SessionId] {
        self.ids.as_slice()
    }

    pub(crate) fn contains(&self, id: SessionId) -> bool {
        self.ids.contains(&id)
    }
}

/// The most live sessions kept; past it, a login evicts the session closest to expiry.
pub const MAX_SESSIONS: usize = 100000;

struct Live {
    id: SessionId,
    nonce: Vec<u8>,
    expires: u64,
    principal: u64,
}

struct LiveSessions {
    next_id: u64,
    entries: Vec<Live>,
}

/// The installed policy plus sessions: what `Router::secure` takes.
pub struct Access {
    decl: PolicyDecl,
    policy: Policy,
    key: Hmac,
    ttl_seconds: u64,
    secure: bool,
    login: Option<Href>,
    live: Mutex<LiveSessions>,
}

/// Who a request is, once its cookie was verified and found live.
#[derive(Clone)]
pub struct Identity {
    pub subject: Subject,
    pub nonce: Vec<u8>,
    /// Opaque monotonic id of this live session in this process.
    pub session_id: SessionId,
}

/// The random half of a verified session's nonce; the other half is the account's session
/// epoch (`Cx::start_session_verified`).
pub const NONCE_RANDOM: usize = 8;

impl Identity {
    /// The account session epoch this session was started at: the last 8 bytes of its nonce,
    /// big-endian. The nonce is inside the signed cookie, so the epoch cannot be changed
    /// without the session key. Meaningful for sessions from `start_session_verified` (on a
    /// router with a `session_check`, the only kind); a plain `start_session` nonce is random.
    pub fn epoch(&self) -> u64 {
        nonce_epoch(&self.nonce)
    }
}

/// The epoch carried in a 16-byte nonce (its last 8 bytes, big-endian; 0 otherwise):
/// `cascabel_csrf::nonce_epoch`, proved to read back what `epoch_nonce` wrote.
pub fn nonce_epoch(nonce: &[u8]) -> u64 {
    cascabel_csrf::nonce_epoch(nonce).unwrap_or(0)
}

/// A verified session's nonce: `NONCE_RANDOM` random bytes, then `epoch` big-endian
/// (`cascabel_csrf::epoch_nonce`).
pub fn epoch_nonce(random: &[u8], epoch: u64) -> Vec<u8> {
    cascabel_csrf::epoch_nonce(random, epoch)
}

/// Seconds since the Unix epoch.
pub fn now_seconds() -> u64 {
    match std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH) {
        Ok(d) => d.as_secs(),
        Err(_) => 0,
    }
}

/// `n` bytes from the kernel's generator. Panics if it cannot be read: a session or a salt
/// must never be made from anything weaker.
pub fn random_bytes(n: usize) -> Vec<u8> {
    let mut out = vec![0u8; n];
    let mut file = match std::fs::File::open("/dev/urandom") {
        Ok(f) => f,
        Err(_) => panic!("cannot open /dev/urandom"),
    };
    if file.read_exact(&mut out).is_err() {
        panic!("cannot read /dev/urandom");
    }
    out
}

impl Access {
    /// The access layer, or every problem in the policy declaration.
    pub fn new(decl: PolicyDecl, sessions: SessionConfig) -> Result<Access, Vec<String>> {
        let policy = decl.compile()?;
        let SessionConfig { key, ttl_seconds, secure, login } = sessions;
        Ok(Access {
            decl,
            policy,
            key,
            ttl_seconds,
            secure,
            login,
            live: Mutex::new(LiveSessions { next_id: 1, entries: Vec::new() }),
        })
    }

    pub fn policy(&self) -> &Policy {
        &self.policy
    }

    pub fn decl(&self) -> &PolicyDecl {
        &self.decl
    }

    pub fn policy_table(&self) -> String {
        self.decl.table()
    }

    pub(crate) fn resolve(&self, guard: &Guard) -> Option<Grant> {
        self.decl.resolve(guard.resource, guard.action).map(|(resource, action)| Grant { resource, action })
    }

    pub(crate) fn login(&self) -> Option<&Href> {
        self.login.as_ref()
    }

    pub fn role(&self, name: &str) -> Option<u8> {
        self.decl.role_index(name)
    }

    /// Whether session cookies require HTTPS (`Secure` flag and `__Host-` prefix).
    pub fn secure_cookies(&self) -> bool {
        self.secure
    }

    /// Derives a session-bound CSRF token: `hex(HMAC-SHA-256(key, "csrf:" || nonce))`.
    pub fn csrf_token(&self, session: &Identity) -> String {
        self.csrf_token_for(&session.nonce)
    }

    /// The CSRF token that pages carry for the live session in `cookie_header` (a `Cookie`
    /// request header), or `None`: for in-process clients and tests (`Router::with_csrf`).
    pub fn csrf_token_for_cookie(&self, cookie_header: &str) -> Option<String> {
        let probe = Request::new(crate::http::Method::Get, "/").with_header("Cookie", cookie_header);
        self.identify(&probe, now_seconds()).map(|identity| self.csrf_token(&identity))
    }

    /// The CSRF token of the session with this nonce (`cascabel_csrf::token_message`).
    pub(crate) fn csrf_token_for(&self, nonce: &[u8]) -> String {
        let mac = self.key.tag(&cascabel_csrf::token_message(nonce));
        let hex = hex_encode(&mac);
        String::from_utf8_lossy(&hex).to_string()
    }

    /// Verifies a session-bound CSRF token in constant time (`cascabel_csrf::token_matches`).
    pub fn verify_csrf_token(&self, session: &Identity, token: &str) -> bool {
        let expected = self.csrf_token(session);
        cascabel_csrf::token_matches(expected.as_bytes(), token.trim().as_bytes())
    }

    fn cookie_name(&self) -> &'static str {
        if self.secure { "__Host-cascabel" } else { "cascabel-session" }
    }

    fn cookie(&self, value: &str, max_age: u64, nonce: Option<Vec<u8>>) -> SessionCookie {
        match crate::http::format_cookie_header_value(self.cookie_name(), value, max_age, self.secure) {
            Ok(value) => SessionCookie { value, nonce },
            Err(_) => panic!("session cookie with invalid bytes"),
        }
    }

    /// The session cookie's value in `request`, if it sent one.
    fn presented<'a>(&self, request: &'a Request) -> Option<&'a str> {
        let header = request.header("cookie")?;
        let name = self.cookie_name();
        for part in header.split(';') {
            let part = part.trim();
            if let Some(rest) = part.strip_prefix(name) {
                if let Some(value) = rest.strip_prefix('=') {
                    return Some(value);
                }
            }
        }
        None
    }

    /// Who sent `request`: its cookie verified (signature, expiry) and still live here.
    pub fn identify(&self, request: &Request, now: u64) -> Option<Identity> {
        let value = self.presented(request)?;
        let opened = open_session(&self.key, value.as_bytes(), now)?;
        let live = match self.live.lock() {
            Ok(guard) => guard,
            Err(_) => return None,
        };
        let found = live
            .entries
            .iter()
            .find(|l| l.nonce.as_slice() == opened.nonce() && l.expires == opened.expires())
            .map(|l| l.id);
        drop(live);
        match found {
            Some(session_id) => Some(Identity { subject: opened.subject(), nonce: opened.nonce().to_vec(), session_id }),
            None => None,
        }
    }

    pub(crate) fn revoke(&self, nonce: &[u8]) -> Option<SessionId> {
        if let Ok(mut live) = self.live.lock() {
            let mut i = 0;
            while i < live.entries.len() {
                if live.entries[i].nonce.as_slice() == nonce {
                    return Some(live.entries.remove(i).id);
                }
                i += 1;
            }
        }
        None
    }

    /// Ends every live session of `principal` in this process whose epoch is below
    /// `new_epoch` (all of them for `None`) and returns an opaque receipt naming the exact
    /// sessions ended so `Outbox::end_streams(EndStreams::of_revoked(&revoked))` can close
    /// only those sessions' open streams across all accounts.
    pub fn revoke_principal_sessions(&self, principal: u64, new_epoch: Option<u64>) -> RevokedSessions {
        match self.live.lock() {
            Ok(mut live) => {
                let mut ids = Vec::new();
                let mut i = 0;
                while i < live.entries.len() {
                    let drop_it = live.entries[i].principal == principal
                        && new_epoch.map(|e| nonce_epoch(&live.entries[i].nonce) < e).unwrap_or(true);
                    if drop_it {
                        ids.push(live.entries.remove(i).id);
                    } else {
                        i += 1;
                    }
                }
                RevokedSessions { ids }
            }
            Err(_) => RevokedSessions::empty(),
        }
    }

    /// Ends every live session of `principal` in this process whose epoch is below
    /// `new_epoch` (all of them for `None`); returns how many. This is the fast path of a
    /// password reset; what makes revocation hold across restarts and worker processes is the
    /// router's `session_check`, which compares each session's epoch with the account's
    /// stored epoch on every request.
    pub fn revoke_principal(&self, principal: u64, new_epoch: Option<u64>) -> usize {
        self.revoke_principal_sessions(principal, new_epoch).len()
    }

    /// A new session for a principal the app has just authenticated. Any session the
    /// request presented is revoked first (rotation: a session id is never carried across a
    /// login), and the nonce is fresh from the kernel.
    pub(crate) fn start(&self, presented: Option<&Identity>, principal: u64, account: u64, role: u8, now: u64, epoch: Option<u64>) -> SessionCookie {
        if let Some(old) = presented {
            self.revoke(&old.nonce);
        }
        let nonce = match epoch {
            Some(e) => epoch_nonce(&random_bytes(NONCE_RANDOM), e),
            None => random_bytes(NONCE_LEN),
        };
        if nonce.len() != NONCE_LEN {
            panic!("random_bytes returned wrong length");
        }
        let expires = now + self.ttl_seconds;
        let cookie = issue_session(&self.key, &nonce, principal, account, role, expires);
        if let Ok(mut live) = self.live.lock() {
            live.entries.retain(|l| l.expires > now);
            if live.entries.len() >= MAX_SESSIONS {
                let mut soonest = 0;
                for (i, l) in live.entries.iter().enumerate() {
                    if l.expires < live.entries[soonest].expires {
                        soonest = i;
                    }
                }
                live.entries.remove(soonest);
            }
            let id = SessionId(live.next_id);
            live.next_id = live.next_id.checked_add(1).expect("session id overflow");
            live.entries.push(Live { id, nonce: nonce.clone(), expires, principal });
        }
        self.cookie(&String::from_utf8_lossy(&cookie), self.ttl_seconds, Some(nonce))
    }

    /// Ends the presented session (if any) and clears the cookie.
    pub(crate) fn end(&self, presented: Option<&Identity>) -> SessionCookie {
        if let Some(old) = presented {
            self.revoke(&old.nonce);
        }
        self.cookie("", 0, None)
    }

    /// How many sessions are live (for tests).
    pub fn live_sessions(&self) -> usize {
        match self.live.lock() {
            Ok(live) => live.entries.len(),
            Err(_) => 0,
        }
    }
}
