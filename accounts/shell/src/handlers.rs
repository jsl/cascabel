//! Handler-shaped adapters: what a route handler calls once the unified server can mount them
//! (USAGE.md, "Mounting"). Each one counts the request against the declared limits, runs
//! the flow in its own write transaction on the app's `Db`, commits or rolls back as the
//! flow requires, and gives a `Reply` whose status and body never depend on whether the
//! address has an account (for sign-up, resend and forgot-password).

use cascabel_accounts::Verified;
use db_query::{Backend, DbError};
use db_runtime::Db;

use crate::flows::{normalize, AccountError, Accounts, SessionRevoker};

/// Who sent the request, as the server sees it: the client's IP as two 64-bit halves of an
/// IPv6 address (IPv4 mapped: `::ffff:a.b.c.d`).
#[derive(Clone, Copy, PartialEq)]
pub struct Requester {
    pub ip: (u64, u64),
}

impl Requester {
    pub fn ipv4(a: u8, b: u8, c: u8, d: u8) -> Requester {
        let low = 0xffff_0000_0000u64 | ((a as u64) << 24) | ((b as u64) << 16) | ((c as u64) << 8) | d as u64;
        Requester { ip: (0, low) }
    }

    pub fn ipv6(high: u64, low: u64) -> Requester {
        Requester { ip: (high, low) }
    }
}

/// A response: status, JSON body, and `Retry-After` seconds for a 429.
#[derive(Clone, PartialEq)]
pub struct Reply {
    pub status: u16,
    pub body: String,
    pub retry_after: Option<u64>,
}

impl Reply {
    fn new(status: u16, body: &str) -> Reply {
        Reply { status, body: String::from(body), retry_after: None }
    }
}

/// The answer to sign-up, resend and forgot-password, whatever the address.
pub const ACK_BODY: &str = "{\"ok\":true,\"next\":\"check_mail\"}";

/// The reply for an error. Store, mail and environment failures are one opaque 503.
pub fn reply_for(e: &AccountError) -> Reply {
    match e {
        AccountError::Disabled => Reply::new(404, "{\"err\":\"not_found\"}"),
        AccountError::InvalidAddress => Reply::new(400, "{\"err\":\"invalid_address\"}"),
        AccountError::Password(p) => match p {
            cascabel_accounts::PasswordProblem::TooShort => Reply::new(400, "{\"err\":\"password_too_short\"}"),
            cascabel_accounts::PasswordProblem::TooLong => Reply::new(400, "{\"err\":\"password_too_long\"}"),
        },
        AccountError::Throttled(r) => Reply { status: 429, body: r.body_json(), retry_after: Some(r.retry_after) },
        AccountError::InvalidToken => Reply::new(400, "{\"err\":\"invalid_or_expired_link\"}"),
        AccountError::InvalidCredentials => Reply::new(401, "{\"err\":\"invalid_credentials\"}"),
        AccountError::Unverified => Reply::new(403, "{\"err\":\"unverified\"}"),
        _ => Reply::new(503, "{\"err\":\"unavailable\"}"),
    }
}

/// Runs a flow in one write transaction: an error that requires it rolls back; any other
/// result (including a refused token, whose row is marked) commits.
fn run<B, T, F>(db: &mut Db<B>, accounts: &Accounts, flow: F) -> Result<T, AccountError>
where
    B: Backend,
    T: Send + 'static,
    F: Fn(&Accounts, &mut db_runtime::WriteTx<B::Conn>) -> Result<T, AccountError> + Send + 'static,
{
    let a = accounts.clone();
    let result = db.transaction(move |tx| match flow(&a, tx) {
        Ok(v) => Ok(Ok(v)),
        Err(e) if e.rolls_back() => Err(e.into_db()),
        Err(e) => Ok(Err(e)),
    });
    match result {
        Ok(inner) => inner,
        Err(DbError::Rule(code)) => Err(AccountError::Store(DbError::Rule(code))),
        Err(e) => Err(AccountError::Store(e)),
    }
}

impl Accounts {
    fn admit(&self, kind: &'static str, who: &Requester, address: Option<&[u8]>) -> Result<(), AccountError> {
        let normalized = address.map(|a| normalize(a).map(|(s, _)| s).unwrap_or_else(|| a.to_vec()));
        match self.throttles().admit(kind, who.ip, normalized.as_deref(), self.now_ms()) {
            Ok(()) => Ok(()),
            Err(r) => {
                self.throttled(&r);
                Err(AccountError::Throttled(r))
            }
        }
    }

    fn answer(&self, flow: &'static str, result: Result<cascabel_accounts::Ack, AccountError>) -> Reply {
        match result {
            Ok(_ack) => Reply::new(202, ACK_BODY),
            Err(e) => {
                if e.rolls_back() {
                    self.failed(flow, &e);
                }
                reply_for(&e)
            }
        }
    }

    /// POST sign-up (address, password).
    pub fn sign_up_request<B: Backend>(&self, db: &mut Db<B>, who: &Requester, address: &[u8], password: &[u8]) -> Reply {
        if let Err(e) = self.admit("sign_up", who, Some(address)) {
            return reply_for(&e);
        }
        let (address, password) = (address.to_vec(), password.to_vec());
        let r = run(db, self, move |a, tx| a.sign_up(tx, &address, &password));
        self.answer("sign_up", r)
    }

    /// POST resend verification (address).
    pub fn resend_request<B: Backend>(&self, db: &mut Db<B>, who: &Requester, address: &[u8]) -> Reply {
        if let Err(e) = self.admit("resend", who, Some(address)) {
            return reply_for(&e);
        }
        let address = address.to_vec();
        let r = run(db, self, move |a, tx| a.resend_verification(tx, &address));
        self.answer("resend", r)
    }

    /// POST forgot password (address).
    pub fn forgot_request<B: Backend>(&self, db: &mut Db<B>, who: &Requester, address: &[u8]) -> Reply {
        if let Err(e) = self.admit("forgot", who, Some(address)) {
            return reply_for(&e);
        }
        let address = address.to_vec();
        let r = run(db, self, move |a, tx| a.forgot_password(tx, &address));
        self.answer("forgot", r)
    }

    /// POST verify (the `t` the link's page posts). It writes (the token is spent), so it
    /// needs the `Db` by `&mut`: a GET handler cannot call it (USAGE.md, "Mounting").
    pub fn verify_request<B: Backend>(&self, db: &mut Db<B>, who: &Requester, token: &[u8]) -> Reply {
        if let Err(e) = self.admit("redeem", who, None) {
            return reply_for(&e);
        }
        let token = token.to_vec();
        match run(db, self, move |a, tx| a.verify_email(tx, &token)) {
            Ok(_) => Reply::new(200, "{\"ok\":true,\"next\":\"sign_in\"}"),
            Err(e) => {
                if e.rolls_back() {
                    self.failed("verify", &e);
                }
                reply_for(&e)
            }
        }
    }

    /// POST reset (the link's `t`, the new password). After the commit, `sessions` ends every
    /// live session of the user; the stored epoch already refuses them (`session_current`).
    pub fn reset_request<B: Backend>(&self, db: &mut Db<B>, who: &Requester, token: &[u8], password: &[u8], sessions: &dyn SessionRevoker) -> Reply {
        if let Err(e) = self.admit("redeem", who, None) {
            return reply_for(&e);
        }
        let (token, password) = (token.to_vec(), password.to_vec());
        match run(db, self, move |a, tx| a.reset_password(tx, &token, &password)) {
            Ok(done) => {
                sessions.revoke_user(done.user, done.epoch);
                Reply::new(200, "{\"ok\":true,\"next\":\"sign_in\"}")
            }
            Err(e) => {
                if e.rolls_back() {
                    self.failed("reset", &e);
                }
                reply_for(&e)
            }
        }
    }

    /// POST sign-in (address, password): `Ok(Verified)` is the evidence to start a session
    /// with (`Verified::user`, `Verified::epoch`); `Err` is the reply to send.
    pub fn sign_in_request<B: Backend>(&self, db: &Db<B>, who: &Requester, address: &[u8], password: &[u8]) -> Result<Verified, Reply> {
        if let Err(e) = self.admit("sign_in", who, Some(address)) {
            return Err(reply_for(&e));
        }
        let a = self.clone();
        let (address, password) = (address.to_vec(), password.to_vec());
        let r = db.read(move |tx| Ok(a.sign_in(tx, &address, &password)));
        match r {
            Ok(Ok(v)) => Ok(v),
            Ok(Err(e)) => Err(reply_for(&e)),
            Err(e) => Err(reply_for(&AccountError::Store(e))),
        }
    }
}
