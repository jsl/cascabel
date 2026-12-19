//! The flows: functions over (the opened declaration, a write transaction, the clock, the
//! random source, the input) that return typed outcomes. Each one decides with the pure crate
//! and writes rows and mail through the caller's `WriteTx`, so everything it writes commits
//! or rolls back together with the caller's own rows.
//!
//! Inside your own `db.transaction`, an `Err(e)` with `e.rolls_back()` must end the
//! transaction with `Err(e.into_db())`; any other `Err` is an answer to give the client (the
//! transaction may commit: a refused token is marked expired or superseded, for the record).
//! The adapters in `handlers.rs` do this for you.

use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Arc;

use cascabel_accounts::{
    acknowledge, hash_verifier, plan_forgot, plan_resend, plan_sign_up, verifier_matches, Account, Ack, Known, Moment,
    Outcome, PasswordProblem, Plan, Purpose, Verified, SELECTOR_BYTES, VERIFIER_BYTES,
};
use cascabel_authz::{hash_password, verify_password};
use cascabel_crypto::{hex_decode, hex_encode, random, sha256, XKey};
use cascabel_jobs_worker::{Jobs, Key, OutboxDecl};
use cascabel_mail_queue::Rendered;
use cascabel_mailer::{Address, MailDecl, Mailbox, Stamp, Text};
use db_query::{Connection, DbError};
use db_runtime::{ReadTx, WriteTx};
use db_schema::{Changeset, Row, Schema, Value};

use crate::decl::AccountsPlan;
use crate::log::{AccountEvent, AccountLog};
use crate::mail::{mail_outbox, AccountMail, SealedMail};
use crate::store::{
    account_of, blob_at, insert_token, locate, store_account, store_token_state, supersede_rows, text_at, token_of,
    MAX_ADDRESS, U_ADDRESS, U_CREATED_AT, U_PASSWORD,
};
use crate::throttle::{Refusal, Throttles};

/// Unix seconds.
pub trait Clock: Send + Sync {
    fn now_seconds(&self) -> u64;
}

pub struct SystemClock;

impl Clock for SystemClock {
    fn now_seconds(&self) -> u64 {
        match std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH) {
            Ok(d) => d.as_secs(),
            Err(_) => 0,
        }
    }
}

/// A clock that moves only when told (tests, the example).
pub struct ManualClock(AtomicU64);

impl ManualClock {
    pub fn at(seconds: u64) -> ManualClock {
        ManualClock(AtomicU64::new(seconds))
    }
    pub fn advance(&self, seconds: u64) {
        self.0.fetch_add(seconds, Ordering::SeqCst);
    }
}

impl Clock for ManualClock {
    fn now_seconds(&self) -> u64 {
        self.0.load(Ordering::SeqCst)
    }
}

/// Where token secrets and salts come from.
pub trait Random: Send + Sync {
    /// Fills `buf`; false if no randomness is available (the flow then fails, nothing is written).
    fn fill(&self, buf: &mut [u8]) -> bool;
}

/// The OS source (`getrandom`, through `cascabel_crypto::random`).
pub struct SystemRandom;

impl Random for SystemRandom {
    fn fill(&self, buf: &mut [u8]) -> bool {
        random::fill(buf).is_ok()
    }
}

/// A deterministic source for tests: SHA-256 of a counter. Never use it in an app.
pub struct SeqRandom(AtomicU64);

impl SeqRandom {
    pub fn new(seed: u64) -> SeqRandom {
        SeqRandom(AtomicU64::new(seed))
    }
}

impl Random for SeqRandom {
    fn fill(&self, buf: &mut [u8]) -> bool {
        let mut at = 0;
        while at < buf.len() {
            let n = self.0.fetch_add(1, Ordering::SeqCst);
            let block = sha256(&n.to_be_bytes());
            for b in block.iter() {
                if at < buf.len() {
                    buf[at] = *b;
                    at += 1;
                }
            }
        }
        true
    }
}

/// What ends a user's live sessions; the server's session store implements it (see USAGE.md,
/// "Mounting"). `reset_password_request` calls it after the reset commits; the stored epoch
/// already makes every older session fail `Accounts::session_current`.
pub trait SessionRevoker {
    fn revoke_user(&self, user: u64, epoch: u64);
}

/// Everything that can go wrong, each with a stable code. The three public requests never
/// return an error that depends on whether the address has an account.
#[derive(Clone)]
pub enum AccountError {
    /// The flow is off in the declaration.
    Disabled,
    /// Not an email address (checked before any lookup).
    InvalidAddress,
    /// The password breaks the declared rules (checked before any lookup).
    Password(PasswordProblem),
    /// A limit refused the request.
    Throttled(Refusal),
    /// The token is malformed, unknown, used, expired, superseded, of the other purpose, or its
    /// secret is wrong: one answer for all.
    InvalidToken,
    /// Wrong address or password: one answer for both.
    InvalidCredentials,
    /// The password is right but the address is not verified, and the declaration requires it.
    Unverified,
    /// The database failed; the transaction must roll back.
    Store(DbError),
    /// The mail could not be composed, sealed or posted; the transaction must roll back.
    Mail(&'static str),
    /// No randomness, or the clock is out of range; the transaction must roll back.
    Environment(&'static str),
    /// A stored row does not fit the model; the transaction must roll back.
    Corrupt,
}

impl AccountError {
    pub fn code(&self) -> &'static str {
        match self {
            AccountError::Disabled => "accounts.disabled",
            AccountError::InvalidAddress => "accounts.invalid_address",
            AccountError::Password(p) => p.code(),
            AccountError::Throttled(_) => "accounts.rate_limited",
            AccountError::InvalidToken => "accounts.invalid_token",
            AccountError::InvalidCredentials => "accounts.invalid_credentials",
            AccountError::Unverified => "accounts.unverified",
            AccountError::Store(_) => "accounts.store",
            AccountError::Mail(c) => c,
            AccountError::Environment(c) => c,
            AccountError::Corrupt => "accounts.corrupt_row",
        }
    }

    /// Whether the caller's transaction must roll back.
    pub fn rolls_back(&self) -> bool {
        matches!(self, AccountError::Store(_) | AccountError::Mail(_) | AccountError::Environment(_) | AccountError::Corrupt)
    }

    /// The error to end a transaction with.
    pub fn into_db(self) -> DbError {
        match self {
            AccountError::Store(e) => e,
            other => DbError::Rule(String::from(other.code())),
        }
    }
}

fn store(e: DbError) -> AccountError {
    AccountError::Store(e)
}

/// A verified address.
#[derive(Clone, Copy, PartialEq)]
pub struct Confirmed {
    pub user: u64,
}

/// A completed reset: the user, the new epoch, and how many outstanding token rows were
/// marked superseded. Every session of an older epoch is revoked.
#[derive(Clone, Copy, PartialEq)]
pub struct ResetDone {
    pub user: u64,
    pub epoch: u64,
    pub superseded: u64,
}

struct Inner {
    plan: AccountsPlan,
    user_entity: usize,
    token_entity: usize,
    jobs: Jobs,
    outbox: OutboxDecl<SealedMail>,
    key: XKey,
    clock: Arc<dyn Clock>,
    random: Arc<dyn Random>,
    log: Arc<dyn AccountLog>,
    throttles: Throttles,
    dummy: Vec<u8>,
}

/// The opened declaration: cheap to clone, safe to share between threads.
#[derive(Clone)]
pub struct Accounts {
    inner: Arc<Inner>,
}

/// The name of the outbox kind account mails are posted to; register it with
/// `Registry::new().deliver(&mail_outbox(MAIL_KIND)?, deliver::<App>)`.
pub const MAIL_KIND: &str = "accounts_mail";

impl AccountsPlan {
    /// Opens the declaration against the app's schema (which must contain `entities(user
    /// entity)` exactly, and the jobs tables), the opened `Jobs` (whose registry delivers
    /// `mail_outbox(MAIL_KIND)`), the key mail parcels are sealed with
    /// (`KeyDecl::encrypt_at_rest`), a clock, a random source and a log.
    pub fn open(
        self,
        schema: &Schema,
        jobs: Jobs,
        mail_key: XKey,
        clock: Arc<dyn Clock>,
        random: Arc<dyn Random>,
        log: Arc<dyn AccountLog>,
    ) -> Result<Accounts, AccountError> {
        let (user_entity, token_entity) = match locate(schema, self.user_entity) {
            Some(x) => x,
            None => return Err(AccountError::Store(DbError::Misuse(String::from("accounts: entities() missing from the schema")))),
        };
        let outbox = match mail_outbox(MAIL_KIND) {
            Ok(o) => o,
            Err(_) => return Err(AccountError::Mail("accounts.outbox")),
        };
        let throttles = match Throttles::new(&self.params) {
            Some(t) => t,
            None => return Err(AccountError::Environment("accounts.no_randomness")),
        };
        let mut bytes = [0u8; 16];
        if !random.fill(&mut bytes) {
            return Err(AccountError::Environment("accounts.no_randomness"));
        }
        let salt: [u8; 16] = bytes;
        let dummy = hash_password(b"cascabel accounts: no such user", &salt);
        Ok(Accounts {
            inner: Arc::new(Inner {
                plan: self,
                user_entity,
                token_entity,
                jobs,
                outbox,
                key: mail_key,
                clock,
                random,
                log,
                throttles,
                dummy,
            }),
        })
    }
}

/// The address as stored: ASCII whitespace trimmed, ASCII letters lowercased, at most 254
/// bytes, and accepted by `cascabel_mail::Address::parse` (no CR, LF or other control byte).
pub fn normalize(address: &[u8]) -> Option<(Vec<u8>, Address)> {
    let mut start = 0;
    let mut end = address.len();
    while start < end && address[start].is_ascii_whitespace() {
        start += 1;
    }
    while end > start && address[end - 1].is_ascii_whitespace() {
        end -= 1;
    }
    let lower: Vec<u8> = address[start..end].iter().map(|b| b.to_ascii_lowercase()).collect();
    if lower.len() < 3 || lower.len() > MAX_ADDRESS {
        return None;
    }
    let parsed = Address::parse(&lower)?;
    Some((lower, parsed))
}

/// A token as a client sees it: 96 lowercase hex characters, the selector then the secret.
struct Secret {
    selector_hex: String,
    verifier: Vec<u8>,
}

fn parse_token(text: &[u8]) -> Option<Secret> {
    if text.len() != 2 * (SELECTOR_BYTES + VERIFIER_BYTES) {
        return None;
    }
    let bytes = hex_decode(text)?;
    Some(Secret {
        selector_hex: String::from_utf8_lossy(&text[..2 * SELECTOR_BYTES]).to_string(),
        verifier: bytes[SELECTOR_BYTES..].to_vec(),
    })
}

impl Accounts {
    pub fn plan(&self) -> &AccountsPlan {
        &self.inner.plan
    }

    pub fn throttles(&self) -> &Throttles {
        &self.inner.throttles
    }

    pub fn now_ms(&self) -> u64 {
        self.inner.clock.now_seconds().saturating_mul(1000)
    }

    fn log(&self, e: AccountEvent) {
        self.inner.log.record(e);
    }

    fn now(&self) -> Result<Moment, AccountError> {
        Moment::at(self.inner.clock.now_seconds()).ok_or(AccountError::Environment("accounts.clock_out_of_range"))
    }

    fn fill(&self, buf: &mut [u8]) -> Result<(), AccountError> {
        if self.inner.random.fill(buf) {
            Ok(())
        } else {
            Err(AccountError::Environment("accounts.no_randomness"))
        }
    }

    /// A fresh 16-byte salt for authz's `hash_password` (which requires exactly 16 bytes).
    fn salt(&self) -> Result<[u8; 16], AccountError> {
        let mut bytes = [0u8; 16];
        self.fill(&mut bytes)?;
        Ok(bytes)
    }

    fn link(&self, path: &str, token: Option<&str>) -> String {
        match token {
            Some(t) => format!("{}/account/{}?t={}", self.inner.plan.link_base, path, t),
            None => format!("{}/account/{}", self.inner.plan.link_base, path),
        }
    }

    /// Composes, renders, seals and posts one mail in `tx`.
    fn post_mail<C: Connection>(
        &self,
        tx: &mut WriteTx<C>,
        mail: &MailDecl<AccountMail>,
        to: &Address,
        link: &str,
        now: Moment,
    ) -> Result<(), AccountError> {
        let i = &self.inner;
        let link = Text::new(link.as_bytes()).ok_or(AccountError::Mail("accounts.mail_link"))?;
        let args = AccountMail { app: i.plan.app_name.clone(), link };
        let message = mail
            .compose(&args, Mailbox::new(i.plan.sender.clone()), Mailbox::new(to.clone()))
            .map_err(|_| AccountError::Mail("accounts.mail_compose"))?;
        let mut r = [0u8; 16];
        self.fill(&mut r)?;
        let rendered = Rendered::new(&message, &Stamp { unix: now.seconds(), random: r })
            .map_err(|_| AccountError::Mail("accounts.mail_render"))?;
        let sealed = SealedMail::seal(&i.key, &rendered).ok_or(AccountError::Mail("accounts.mail_seal"))?;
        let mut k = [0u8; 16];
        self.fill(&mut k)?;
        let mut key_text = b"acct-".to_vec();
        key_text.extend_from_slice(&hex_encode(&k));
        let key = Key::new(&key_text).ok_or(AccountError::Mail("accounts.mail_key"))?;
        let posted = i.jobs.post(tx, &i.outbox, &key, &sealed).map_err(|e| AccountError::Mail(e.code()))?;
        self.log(AccountEvent::MailPosted { mail: mail.name, parcel: posted.parcel() as u64 });
        Ok(())
    }

    /// Issues a token of `purpose` for the account on `row`: the account's serial moves on
    /// (older tokens of the purpose stop being usable, proved), older rows are marked
    /// superseded, the new row is inserted. Returns the token text for the link.
    fn issue<C: Connection>(&self, tx: &mut WriteTx<C>, row: &Row, account: &Account, purpose: Purpose, now: Moment) -> Result<String, AccountError> {
        let i = &self.inner;
        let life = match purpose {
            Purpose::Verify => i.plan.verify,
            Purpose::Reset => i.plan.reset,
        };
        let issued = account.issue(purpose, now, life).ok_or(AccountError::Corrupt)?;
        supersede_rows(tx, i.token_entity, row.id(), Some(purpose), now.seconds()).map_err(store)?;
        store_account(tx, row, &issued.account(), None).map_err(store)?;
        let mut secret = [0u8; SELECTOR_BYTES + VERIFIER_BYTES];
        self.fill(&mut secret)?;
        let text = String::from_utf8_lossy(&hex_encode(&secret)).to_string();
        let hash = hash_verifier(&secret[SELECTOR_BYTES..]);
        insert_token(tx, i.token_entity, &issued.token(), &text[..2 * SELECTOR_BYTES], &hash, now.seconds()).map_err(store)?;
        Ok(text)
    }

    fn find_user<C: Connection>(&self, tx: &mut WriteTx<C>, address: &[u8]) -> Result<Option<(Row, Account)>, AccountError> {
        let key = [Value::Text(String::from_utf8_lossy(address).to_string())];
        match tx.get_by(self.inner.user_entity, 0, &key).map_err(store)? {
            Some(row) => {
                let account = account_of(&row).ok_or(AccountError::Corrupt)?;
                Ok(Some((row, account)))
            }
            None => Ok(None),
        }
    }

    fn known(found: &Option<(Row, Account)>) -> Known {
        match found {
            None => Known::Absent,
            Some((_, a)) if a.verified() => Known::Confirmed,
            Some(_) => Known::Unverified,
        }
    }

    /// Sign-up. Checks the address and the password rules first (the same for every
    /// address), hashes the password whether or not it will be stored, then: a free address
    /// gets an account and a verification link; an unverified one gets a new link (its
    /// password is not changed); a verified one gets "you already have an account". One mail
    /// in every case, and the same `Ack`.
    pub fn sign_up<C: Connection>(&self, tx: &mut WriteTx<C>, address: &[u8], password: &[u8]) -> Result<Ack, AccountError> {
        let i = &self.inner;
        if !i.plan.flows.sign_up {
            return Err(AccountError::Disabled);
        }
        let (stored, to) = normalize(address).ok_or(AccountError::InvalidAddress)?;
        i.plan.rules.check(password).map_err(AccountError::Password)?;
        let now = self.now()?;
        let salt = self.salt()?;
        let hashed = hash_password(password, &salt);
        let found = self.find_user(tx, &stored)?;
        let plan = plan_sign_up(Self::known(&found));
        let mut user = 0u64;
        match (plan, found) {
            (Plan::CreateAndVerify, _) => {
                let def = tx.schema().entity(i.user_entity).cloned().ok_or(AccountError::Corrupt)?;
                let mut cs = Changeset::for_insert(&def);
                cs.put(U_ADDRESS, Value::Text(String::from_utf8_lossy(&stored).to_string()));
                cs.put(U_PASSWORD, Value::Text(String::from_utf8_lossy(&hashed).to_string()));
                cs.put(U_CREATED_AT, Value::Int(now.seconds() as i64));
                let id = tx.insert(&cs.validate().map_err(|e| store(DbError::Invalid(e)))?).map_err(store)?;
                let row = tx.get(i.user_entity, id).map_err(store)?.ok_or(AccountError::Corrupt)?;
                let account = Account::new(id as u64);
                let token = self.issue(tx, &row, &account, Purpose::Verify, now)?;
                self.post_mail(tx, &i.plan.mails.verify, &to, &self.link("verify", Some(&token)), now)?;
                user = id as u64;
            }
            (Plan::SendVerification, Some((row, account))) => {
                let token = self.issue(tx, &row, &account, Purpose::Verify, now)?;
                self.post_mail(tx, &i.plan.mails.verify, &to, &self.link("verify", Some(&token)), now)?;
                user = account.user();
            }
            (_, found) => {
                if let Some((_, a)) = found {
                    user = a.user();
                }
                self.post_mail(tx, &i.plan.mails.already_registered, &to, &self.link("sign-in", None), now)?;
            }
        }
        self.log(AccountEvent::Requested { flow: "sign_up", plan: plan.code(), user });
        Ok(acknowledge(plan))
    }

    /// Resend verification: a new link for an unverified account (the old one stops working),
    /// "already confirmed" for a verified one, "no account" otherwise. Same `Ack`.
    pub fn resend_verification<C: Connection>(&self, tx: &mut WriteTx<C>, address: &[u8]) -> Result<Ack, AccountError> {
        let i = &self.inner;
        if !i.plan.flows.verification {
            return Err(AccountError::Disabled);
        }
        let (stored, to) = normalize(address).ok_or(AccountError::InvalidAddress)?;
        let now = self.now()?;
        let found = self.find_user(tx, &stored)?;
        let plan = plan_resend(Self::known(&found));
        let mut user = 0u64;
        match (plan, found) {
            (Plan::SendVerification, Some((row, account))) => {
                let token = self.issue(tx, &row, &account, Purpose::Verify, now)?;
                self.post_mail(tx, &i.plan.mails.verify, &to, &self.link("verify", Some(&token)), now)?;
                user = account.user();
            }
            (Plan::AlreadyVerified, Some((_, account))) => {
                self.post_mail(tx, &i.plan.mails.already_verified, &to, &self.link("sign-in", None), now)?;
                user = account.user();
            }
            _ => {
                self.post_mail(tx, &i.plan.mails.no_account, &to, &self.link("sign-up", None), now)?;
            }
        }
        self.log(AccountEvent::Requested { flow: "resend", plan: plan.code(), user });
        Ok(acknowledge(plan))
    }

    /// Forgot password: a reset link for any account at the address (the older link stops
    /// working), "no account" otherwise. Same `Ack`.
    pub fn forgot_password<C: Connection>(&self, tx: &mut WriteTx<C>, address: &[u8]) -> Result<Ack, AccountError> {
        let i = &self.inner;
        if !i.plan.flows.reset {
            return Err(AccountError::Disabled);
        }
        let (stored, to) = normalize(address).ok_or(AccountError::InvalidAddress)?;
        let now = self.now()?;
        let found = self.find_user(tx, &stored)?;
        let plan = plan_forgot(Self::known(&found));
        let mut user = 0u64;
        match (plan, found) {
            (Plan::SendReset, Some((row, account))) => {
                let token = self.issue(tx, &row, &account, Purpose::Reset, now)?;
                self.post_mail(tx, &i.plan.mails.reset, &to, &self.link("reset", Some(&token)), now)?;
                user = account.user();
            }
            _ => {
                self.post_mail(tx, &i.plan.mails.no_account, &to, &self.link("sign-up", None), now)?;
            }
        }
        self.log(AccountEvent::Requested { flow: "forgot", plan: plan.code(), user });
        Ok(acknowledge(plan))
    }

    /// Looks up a token by its selector and redeems it with the pure model; stores the token's
    /// new state and, when accepted, the account. Returns the row, the redemption, and the
    /// account row.
    fn redeem<C: Connection>(
        &self,
        tx: &mut WriteTx<C>,
        token_text: &[u8],
        purpose: Purpose,
        new_password: Option<&[u8]>,
        now: Moment,
    ) -> Result<(Account, u64), AccountError> {
        let i = &self.inner;
        let secret = match parse_token(token_text) {
            Some(s) => s,
            None => {
                self.log(AccountEvent::Redeemed { purpose: purpose.code(), outcome: "malformed", user: 0 });
                return Err(AccountError::InvalidToken);
            }
        };
        let key = [Value::Text(secret.selector_hex.clone())];
        let row = match tx.get_by(i.token_entity, 0, &key).map_err(store)? {
            Some(r) => r,
            None => {
                self.log(AccountEvent::Redeemed { purpose: purpose.code(), outcome: "unknown", user: 0 });
                return Err(AccountError::InvalidToken);
            }
        };
        let token = token_of(&row).ok_or(AccountError::Corrupt)?;
        let user_row = tx.get(i.user_entity, token.user() as i64).map_err(store)?.ok_or(AccountError::Corrupt)?;
        let account = account_of(&user_row).ok_or(AccountError::Corrupt)?;
        let stored = blob_at(&row, crate::store::T_HASH).ok_or(AccountError::Corrupt)?;
        let matched = verifier_matches(&stored, &hash_verifier(&secret.verifier));
        let r = account.redeem(&token, purpose, matched, now);
        if r.token().state() != token.state() {
            store_token_state(tx, &row, r.token().state(), now.seconds()).map_err(store)?;
        }
        self.log(AccountEvent::Redeemed { purpose: purpose.code(), outcome: r.outcome().code(), user: account.user() });
        if r.outcome() != Outcome::Accepted {
            return Err(AccountError::InvalidToken);
        }
        let new_hash = match new_password {
            Some(p) => {
                let salt = self.salt()?;
                Some(hash_password(p, &salt))
            }
            None => None,
        };
        store_account(tx, &user_row, &r.account(), new_hash.as_deref()).map_err(store)?;
        let mut superseded = 0;
        if purpose == Purpose::Reset {
            superseded = supersede_rows(tx, i.token_entity, user_row.id(), None, now.seconds()).map_err(store)?;
            self.log(AccountEvent::Revoked { user: account.user(), epoch: r.account().epoch(), superseded });
        }
        Ok((r.account(), superseded))
    }

    /// Redeems a verification link.
    pub fn verify_email<C: Connection>(&self, tx: &mut WriteTx<C>, token: &[u8]) -> Result<Confirmed, AccountError> {
        if !self.inner.plan.flows.verification {
            return Err(AccountError::Disabled);
        }
        let now = self.now()?;
        let (account, _) = self.redeem(tx, token, Purpose::Verify, None, now)?;
        Ok(Confirmed { user: account.user() })
    }

    /// Completes a reset: checks the new password's rules first (nothing changes if they
    /// fail), redeems the link, stores the new hash, moves the epoch on (every older session
    /// and token of the user is revoked, proved on the model), and marks every outstanding
    /// token row superseded. The caller then ends the user's live sessions
    /// (`SessionRevoker`; the adapter does it after the commit).
    pub fn reset_password<C: Connection>(&self, tx: &mut WriteTx<C>, token: &[u8], new_password: &[u8]) -> Result<ResetDone, AccountError> {
        let i = &self.inner;
        if !i.plan.flows.reset {
            return Err(AccountError::Disabled);
        }
        i.plan.rules.check(new_password).map_err(AccountError::Password)?;
        let now = self.now()?;
        let (account, superseded) = self.redeem(tx, token, Purpose::Reset, Some(new_password), now)?;
        Ok(ResetDone { user: account.user(), epoch: account.epoch(), superseded })
    }

    /// Sign-in: the stored hash is checked with authz's `verify_password` (constant-time
    /// compare); an unknown address is checked against a dummy hash, so it takes as long.
    /// Unknown address and wrong password give the same error. A right password on an
    /// unverified account gives `Unverified` under `SignInPolicy::VerifiedOnly`. `Verified`
    /// (from the proved `Account::sign_in`) is what a session needs.
    pub fn sign_in<C: Connection>(&self, tx: &mut ReadTx<C>, address: &[u8], password: &[u8]) -> Result<Verified, AccountError> {
        let i = &self.inner;
        let stored_address = match normalize(address) {
            Some((s, _)) => s,
            None => {
                let _ = verify_password(&i.dummy, password);
                return Err(AccountError::InvalidCredentials);
            }
        };
        let key = [Value::Text(String::from_utf8_lossy(&stored_address).to_string())];
        let row = match tx.get_by(i.user_entity, 0, &key).map_err(store)? {
            Some(r) => r,
            None => {
                let _ = verify_password(&i.dummy, password);
                self.log(AccountEvent::SignIn { outcome: "invalid", user: 0 });
                return Err(AccountError::InvalidCredentials);
            }
        };
        let account = account_of(&row).ok_or(AccountError::Corrupt)?;
        let hash = text_at(&row, U_PASSWORD).ok_or(AccountError::Corrupt)?;
        if !verify_password(hash.as_bytes(), password) {
            self.log(AccountEvent::SignIn { outcome: "invalid", user: account.user() });
            return Err(AccountError::InvalidCredentials);
        }
        match account.sign_in(i.plan.sign_in) {
            Some(v) => {
                self.log(AccountEvent::SignIn { outcome: "signed_in", user: account.user() });
                Ok(v)
            }
            None => {
                self.log(AccountEvent::SignIn { outcome: "unverified", user: account.user() });
                Err(AccountError::Unverified)
            }
        }
    }

    /// Whether a session the server started for `user` at `epoch` (from `Verified::epoch`) is
    /// still valid: false after a completed reset (proved: `Account::session_current`).
    pub fn session_current<C: Connection>(&self, tx: &mut ReadTx<C>, user: u64, epoch: u64) -> Result<bool, AccountError> {
        match tx.get(self.inner.user_entity, user as i64).map_err(store)? {
            Some(row) => Ok(account_of(&row).map(|a| a.session_current(epoch)).unwrap_or(false)),
            None => Ok(false),
        }
    }

    /// Records a throttle refusal in the log (the adapters call it).
    pub(crate) fn throttled(&self, r: &Refusal) {
        self.log(AccountEvent::Throttled { flow: r.kind, by: r.by, retry_after: r.retry_after });
    }

    pub(crate) fn failed(&self, flow: &'static str, e: &AccountError) {
        self.log(AccountEvent::Failed { flow, code: e.code() });
    }

    /// The user's id for an address, for tests and the integrator's own pages; never use it
    /// to answer an outsider (it reveals whether the address has an account).
    pub fn lookup<C: Connection>(&self, tx: &mut ReadTx<C>, address: &[u8]) -> Result<Option<u64>, AccountError> {
        let stored = match normalize(address) {
            Some((s, _)) => s,
            None => return Ok(None),
        };
        let key = [Value::Text(String::from_utf8_lossy(&stored).to_string())];
        Ok(tx.get_by(self.inner.user_entity, 0, &key).map_err(store)?.map(|r| r.id() as u64))
    }

    /// The account's model as stored, for tests and inspection.
    pub fn account<C: Connection>(&self, tx: &mut ReadTx<C>, user: u64) -> Result<Option<Account>, AccountError> {
        Ok(tx.get(self.inner.user_entity, user as i64).map_err(store)?.and_then(|r| account_of(&r)))
    }

    pub(crate) fn token_entity(&self) -> usize {
        self.inner.token_entity
    }
}
