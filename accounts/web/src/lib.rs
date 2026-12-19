//! `cascabel_accounts_web`: the account flows mounted on a secure router with one
//! declaration (Rust dialect, tested).
//!
//! ```text
//! impl HasAccounts for App { type Store = SqliteBackend; fn accounts(&self) -> &Accounts { .. } ... }
//! Router::secure(access).account_flows()        // every route below, and the session check
//! ```
//!
//! What it adds to the builder:
//!
//! | Method | Path | What |
//! |---|---|---|
//! | POST | `/account/sign-up` | `email`, `password`: the same 202 for a new and a known address |
//! | POST | `/account/resend` | `email`: the verification mail again (same 202 either way) |
//! | POST | `/account/forgot` | `email`: a reset mail if the address has an account (same 202) |
//! | GET | `/account/verify?t=` | the mail link: a page whose form POSTs `t` (a GET changes nothing) |
//! | POST | `/account/verify` | `t`: marks the address verified |
//! | GET | `/account/reset?t=` | the mail link: a page whose form POSTs `t` and the new password |
//! | POST | `/account/reset` | `t`, `password`: new password, account epoch moved, sessions ended |
//! | POST | `/account/sign-in` | `email`, `password`: 303 with a session started from `Verified`; or, when the app hands over (`HasAccounts::hands_over_sign_in`), `HasAccounts::after_password`'s answer |
//! | POST | `/account/sign-out` | ends this request's session, 303 |
//!
//! and `SecureBuilder::session_check`, which compares every live session's epoch with the
//! account's stored epoch (`Accounts::session_current`) on every request, so a password
//! reset signs the user out everywhere: other worker processes and after a restart too. The
//! session revoker of `reset_request` also ends this process's sessions at once.
//!
//! The throttles are the accounts library's (`cascabel_ratelimit` per client address and per
//! address); the client address is `Cx::client_ip` (the TCP peer, or what a declared trusted
//! proxy says). A refusal is the library's JSON `Reply` with `Retry-After`.

use cascabel::content::Field;
use cascabel::pure::{AttrName, Attrs, Href};
use cascabel::view::{document, el, fieldset, href, post_form, submit, text};
use cascabel::{Cx, Error, Html, Response, SecureBuilder};
use cascabel_accounts_shell::{Accounts, Reply, Requester, SessionRevoker};
use db_query::Backend;
use db_runtime::Db;

/// What the app's state gives the account routes.
pub trait HasAccounts: Send + Sync + 'static {
    type Store: Backend;
    /// The opened accounts (`AccountsDecl::build()?.open(..)`).
    fn accounts(&self) -> &Accounts;
    /// The database the accounts' entities live in, for reading (the session check, sign-in).
    fn accounts_db(&self) -> &Db<Self::Store>;
    /// The same database with the write capability (the flows that change rows: sign-up,
    /// resend, forgot, verify, reset). Only write routes get `&mut S`, so only they reach it.
    fn accounts_db_mut(&mut self) -> &mut Db<Self::Store>;
    /// The account (tenant) and role of the session a user's sign-in starts.
    fn session_for(&self, user: u64) -> (u64, &'static str);
    /// Where a successful sign-in redirects.
    fn after_sign_in(&self) -> Href;
    /// Whether `/account/sign-in` hands a right password to `after_password` instead of
    /// starting the session itself. Default `false`: the route is the read route it always
    /// was and starts the session from `Verified`. An app with a second factor (a router
    /// with `SecureBuilder::second_factor_gate`, which refuses a session from the password
    /// alone) returns `true`; the route is then a write route (`&mut S`, so the hook can
    /// record a sign-in challenge) and its answer is `after_password`'s.
    fn hands_over_sign_in() -> bool {
        false
    }
    /// The step after a right password when `hands_over_sign_in` is `true` (for example
    /// mfa's `Mfa::sign_in`: a session through `cascabel_mfa_web::Gate`, or a challenge).
    /// Default: 500 (an app that hands over must say where to).
    fn after_password(&mut self, cx: &Cx, verified: cascabel_accounts::Verified) -> Result<Response, Error> {
        let _ = (cx, verified);
        Err(Error::internal("hands_over_sign_in without after_password"))
    }
}

pub const EMAIL: Field = Field::new("email", "Email");
pub const PASSWORD: Field = Field::new("password", "Password");
pub const NEW_PASSWORD: Field = Field::new("password", "New password");
pub const TOKEN: Field = Field::new("t", "Token");

pub const SIGN_UP: &str = "/account/sign-up";
pub const RESEND: &str = "/account/resend";
pub const FORGOT: &str = "/account/forgot";
pub const VERIFY: &str = "/account/verify";
pub const RESET: &str = "/account/reset";
pub const SIGN_IN: &str = "/account/sign-in";
pub const SIGN_OUT: &str = "/account/sign-out";

/// The one declaration: `Router::secure(access).account_flows()`.
pub trait MountAccounts<S> {
    fn account_flows(self) -> SecureBuilder<S>;
}

impl<S: HasAccounts> MountAccounts<S> for SecureBuilder<S> {
    fn account_flows(self) -> SecureBuilder<S> {
        // Write routes (`&mut S`, the database's write capability): every flow that changes a
        // row. Read routes (`&S`): the session check, the two mail-link pages (a GET changes
        // nothing), sign-in (checks the password; the session lives in `Access`, not in the
        // database, and the hash is not computed under the state's write lock) and sign-out
        // (ends the session in `Access`). Every POST is under the same-origin and CSRF checks.
        let b = self
            .session_check(session_current::<S>)
            .public_post(SIGN_UP, sign_up::<S>)
            .public_post(RESEND, resend::<S>)
            .public_post(FORGOT, forgot::<S>)
            .public_page(VERIFY, verify_page::<S>)
            .public_post(VERIFY, verify::<S>)
            .public_page(RESET, reset_page::<S>)
            .public_post(RESET, reset::<S>);
        // Sign-in is a read route unless the app hands the password step over (a second
        // factor needs to write its challenge): `HasAccounts::hands_over_sign_in`.
        let b = if S::hands_over_sign_in() { b.public_post(SIGN_IN, sign_in_handover::<S>) } else { b.public_post_read(SIGN_IN, sign_in::<S>) };
        b.public_post_read(SIGN_OUT, sign_out::<S>)
    }
}

/// The router's session check: the session's epoch is the account's stored one. Fails closed
/// (a database error or a missing user is "not current").
pub fn session_current<S: HasAccounts>(state: &S, user: u64, epoch: u64) -> bool {
    let accounts = state.accounts().clone();
    match state.accounts_db().read(move |tx| Ok(accounts.session_current(tx, user, epoch))) {
        Ok(Ok(current)) => current,
        _ => false,
    }
}

fn requester(cx: &Cx) -> Requester {
    let (high, low) = cx.client_ip_halves();
    Requester::ipv6(high, low)
}

fn reply(r: Reply) -> Result<Response, Error> {
    Response::json_text(r.status, &r.body, r.retry_after)
}

fn field(form: &cascabel::content::Form, f: Field) -> Vec<u8> {
    form.get(f).map(|v| v.as_bytes().to_vec()).unwrap_or_default()
}

/// Ends this process's sessions of a user whose password was just reset (the stored epoch
/// already refuses them everywhere, through the session check).
struct Sessions<'a> {
    cx: &'a Cx,
}

impl<'a> SessionRevoker for Sessions<'a> {
    fn revoke_user(&self, user: u64, epoch: u64) {
        let _ = self.cx.revoke_sessions_of(user, epoch);
    }
}

fn sign_up<S: HasAccounts>(cx: &Cx, s: &mut S) -> Result<Response, Error> {
    let f = cx.form()?;
    let accounts = s.accounts().clone();
    reply(accounts.sign_up_request(s.accounts_db_mut(), &requester(cx), &field(&f, EMAIL), &field(&f, PASSWORD)))
}

fn resend<S: HasAccounts>(cx: &Cx, s: &mut S) -> Result<Response, Error> {
    let f = cx.form()?;
    let accounts = s.accounts().clone();
    reply(accounts.resend_request(s.accounts_db_mut(), &requester(cx), &field(&f, EMAIL)))
}

fn forgot<S: HasAccounts>(cx: &Cx, s: &mut S) -> Result<Response, Error> {
    let f = cx.form()?;
    let accounts = s.accounts().clone();
    reply(accounts.forgot_request(s.accounts_db_mut(), &requester(cx), &field(&f, EMAIL)))
}

fn verify<S: HasAccounts>(cx: &Cx, s: &mut S) -> Result<Response, Error> {
    let f = cx.form()?;
    let accounts = s.accounts().clone();
    reply(accounts.verify_request(s.accounts_db_mut(), &requester(cx), &field(&f, TOKEN)))
}

fn reset<S: HasAccounts>(cx: &Cx, s: &mut S) -> Result<Response, Error> {
    let f = cx.form()?;
    let sessions = Sessions { cx };
    let accounts = s.accounts().clone();
    reply(accounts.reset_request(s.accounts_db_mut(), &requester(cx), &field(&f, TOKEN), &field(&f, NEW_PASSWORD), &sessions))
}

fn sign_in<S: HasAccounts>(cx: &Cx, s: &S) -> Result<Response, Error> {
    let f = cx.form()?;
    match s.accounts().sign_in_request(s.accounts_db(), &requester(cx), &field(&f, EMAIL), &field(&f, PASSWORD)) {
        Ok(verified) => {
            let (account, role) = s.session_for(verified.user());
            let cookie = cx.start_session_verified(&verified, account, role)?;
            Ok(Response::see_other(&s.after_sign_in()).with_session(cookie))
        }
        Err(r) => reply(r),
    }
}

/// Sign-in for an app that hands over (`HasAccounts::hands_over_sign_in`): the same password
/// check and refusals, then `after_password` decides; this route never starts a session.
fn sign_in_handover<S: HasAccounts>(cx: &Cx, s: &mut S) -> Result<Response, Error> {
    let f = cx.form()?;
    let checked = s.accounts().sign_in_request(s.accounts_db(), &requester(cx), &field(&f, EMAIL), &field(&f, PASSWORD));
    match checked {
        Ok(verified) => s.after_password(cx, verified),
        Err(r) => reply(r),
    }
}

fn sign_out<S: HasAccounts>(cx: &Cx, s: &S) -> Result<Response, Error> {
    let cookie = cx.end_session()?;
    let _ = s;
    Ok(Response::see_other(&href("/")).with_session(cookie))
}

/// The token from the link, only if it looks like one (the library checks it on POST).
fn link_token(cx: &Cx) -> String {
    let q = match cx.query() {
        Ok(q) => q,
        Err(_) => return String::new(),
    };
    match q.get(TOKEN) {
        Some(t) if t.len() <= 256 && t.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_' || b == b'.') => t.to_string(),
        _ => String::new(),
    }
}

fn page(title: &str, body: Vec<Html>) -> Html {
    document(title, vec![], vec![el(cascabel::pure::Tag::Main, Attrs::new(), body)])
}

fn verify_page<S: HasAccounts>(cx: &Cx, _s: &S) -> Result<Html, Error> {
    let t = link_token(cx);
    Ok(page(
        "Confirm your address",
        vec![
            el(cascabel::pure::Tag::H1, Attrs::new(), vec![text("Confirm your address")]),
            post_form(&href(VERIFY), vec![TOKEN.hidden(&t), submit("Confirm")]),
        ],
    ))
}

fn reset_page<S: HasAccounts>(cx: &Cx, _s: &S) -> Result<Html, Error> {
    let t = link_token(cx);
    Ok(page(
        "Choose a new password",
        vec![
            el(cascabel::pure::Tag::H1, Attrs::new(), vec![text("Choose a new password")]),
            post_form(
                &href(RESET),
                vec![
                    TOKEN.hidden(&t),
                    fieldset(
                        "New password",
                        vec![
                            NEW_PASSWORD.label(),
                            NEW_PASSWORD.input(
                                Attrs::new()
                                    .set(AttrName::Type, b"password")
                                    .set(AttrName::Autocomplete, b"new-password"),
                            ),
                        ],
                    ),
                    submit("Set password"),
                ],
            ),
        ],
    ))
}
