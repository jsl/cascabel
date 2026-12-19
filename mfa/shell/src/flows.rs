//! The flows: functions over (the opened declaration, a write transaction, the clock, the
//! random source, the input) that return typed outcomes. Each decides with the pure crate
//! (`cascabel_mfa`, proved) and writes the user's one row through the caller's `WriteTx`, so
//! it commits or rolls back together with the caller's own rows.
//!
//! Evidence never leaves a transaction: a flow that needs a fresh second factor (re-enrolment,
//! disabling, a new recovery set) takes the code or recovery code itself (`Proof`) and checks it
//! in the same transaction, so the linear `SecondFactor` it gets is spent there.

use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Arc;

use cascabel_accounts::Verified;
use cascabel_crypto::{base64url_decode, base64url_encode, random, sha256, HmacKey, XKey};
use cascabel_mfa::{
    base32, find_slot, provisioning_uri, Algorithm, Authenticated, Challenge, Factor, Moment, Recovery, Refusal as Why,
    Secret, SecondFactor, RECOVERY_CODES,
};
use db_query::{Connection, DbError};
use db_runtime::WriteTx;
use db_schema::{Row, Schema, Value};

use crate::decl::MfaPlan;
use crate::log::{MfaEvent, MfaLog};
use crate::store::{blob_at, factor_of, locate, recovery_of, save, Blobs, F_PENDING_SECRET, F_RECOVERY_HASHES, F_SECRET};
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

/// Where secrets and recovery codes come from.
pub trait Random: Send + Sync {
    /// Fills `buf`; false if no randomness is available (the flow then fails, nothing is written).
    fn fill(&self, buf: &mut [u8]) -> bool;
}

/// The OS source (`getrandom`, through `cascabel_crypto::random`). The only one for an app.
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

/// Who sent the request: the client's IP as two 64-bit halves of an IPv6 address (IPv4
/// mapped: `::ffff:a.b.c.d`).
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

/// Everything that can go wrong, each with a stable code.
#[derive(Clone)]
pub enum MfaError {
    /// A limit refused the attempt before any check.
    Throttled(Refusal),
    /// The code (or recovery code) is wrong, already used, outside the window, or the user has
    /// no active factor: one answer for all, so it says nothing about the user's factor.
    InvalidCode,
    /// The sign-in challenge is malformed, forged, expired, already used, or of an older
    /// password epoch.
    InvalidChallenge,
    /// The action needs a fresh second factor and none (or a stale one) was given.
    NeedsSecondFactor,
    /// There is no pending enrolment to confirm.
    NotPending,
    /// A counter is at its ceiling.
    Exhausted,
    /// The database failed; the transaction must roll back.
    Store(DbError),
    /// No randomness, a sealing failure, or the clock is out of range; must roll back.
    Environment(&'static str),
    /// A stored row does not fit the model (or its secret does not open); must roll back.
    Corrupt,
}

impl MfaError {
    pub fn code(&self) -> &'static str {
        match self {
            MfaError::Throttled(_) => "mfa.rate_limited",
            MfaError::InvalidCode => "mfa.invalid_code",
            MfaError::InvalidChallenge => "mfa.invalid_challenge",
            MfaError::NeedsSecondFactor => "mfa.needs_second_factor",
            MfaError::NotPending => "mfa.not_pending",
            MfaError::Exhausted => "mfa.exhausted",
            MfaError::Store(_) => "mfa.store",
            MfaError::Environment(c) => c,
            MfaError::Corrupt => "mfa.corrupt_row",
        }
    }

    /// Whether the caller's transaction must roll back.
    pub fn rolls_back(&self) -> bool {
        matches!(self, MfaError::Store(_) | MfaError::Environment(_) | MfaError::Corrupt)
    }

    /// The error to end a transaction with.
    pub fn into_db(self) -> DbError {
        match self {
            MfaError::Store(e) => e,
            other => DbError::Rule(String::from(other.code())),
        }
    }

    /// The HTTP status and JSON body to answer with. Store and environment failures are one
    /// opaque 503.
    pub fn reply(&self) -> (u16, String) {
        match self {
            MfaError::Throttled(r) => (429, r.body_json()),
            MfaError::InvalidCode => (401, String::from("{\"err\":\"invalid_code\"}")),
            MfaError::InvalidChallenge => (401, String::from("{\"err\":\"invalid_or_expired_sign_in\"}")),
            MfaError::NeedsSecondFactor => (403, String::from("{\"err\":\"second_factor_required\"}")),
            MfaError::NotPending => (409, String::from("{\"err\":\"not_pending\"}")),
            MfaError::Exhausted => (409, String::from("{\"err\":\"exhausted\"}")),
            _ => (503, String::from("{\"err\":\"unavailable\"}")),
        }
    }
}

fn store(e: DbError) -> MfaError {
    MfaError::Store(e)
}

fn refused(w: Why) -> MfaError {
    match w {
        Why::NeedsSecondFactor | Why::NotFresh | Why::Mismatch => MfaError::NeedsSecondFactor,
        Why::NotPending => MfaError::NotPending,
        Why::ChallengeSpent | Why::ChallengeExpired => MfaError::InvalidChallenge,
        Why::Exhausted => MfaError::Exhausted,
        Why::Rejected | Why::NotActive => MfaError::InvalidCode,
    }
}

/// What a new enrolment shows the user once: the `otpauth://` URI (for a QR code) and the
/// secret in base32 (for typing in). No `Debug`, no `Display`, no log conversion.
pub struct Provisioning {
    uri: Vec<u8>,
    manual: Vec<u8>,
}

impl Provisioning {
    pub fn uri(&self) -> &[u8] {
        &self.uri
    }
    pub fn manual_key(&self) -> &[u8] {
        &self.manual
    }
}

/// A new recovery set, shown once (`XXXX-XXXX-XXXX-XXXX`, 80 bits each). Only SHA-256 hashes
/// are stored. No `Debug`, no `Display`, no log conversion.
pub struct RecoveryCodes {
    codes: Vec<String>,
}

impl RecoveryCodes {
    pub fn codes(&self) -> &[String] {
        &self.codes
    }
}

/// A confirmed enrolment: the user's first recovery set (or a new one, on re-enrolment).
pub struct Enrolled {
    pub recovery: RecoveryCodes,
}

/// How a flow that needs a fresh second factor gets one.
#[derive(Clone, Copy)]
pub enum Proof<'a> {
    /// None given (only enough when the user has no active factor).
    Nothing,
    /// A code from the authenticator.
    Code(&'a [u8]),
    /// One of the recovery codes (spent by the check).
    RecoveryCode(&'a [u8]),
}

/// The outcome of the password step.
pub enum Step {
    /// No second factor is needed: start the session from this.
    Done(Authenticated),
    /// Ask for a code; give the token back with it (`complete_sign_in`). Set it in an HttpOnly,
    /// Secure, SameSite=Strict cookie: it is bound to this browser and grants nothing else.
    Challenge(String),
    /// The declaration requires a second factor and the user has none: enrol with this token
    /// (`enrol_at_sign_in`, `confirm_at_sign_in`), which also completes the sign-in.
    Enrol(String),
}

struct Inner {
    plan: MfaPlan,
    entity: usize,
    key: XKey,
    signer: HmacKey,
    clock: Arc<dyn Clock>,
    random: Arc<dyn Random>,
    log: Arc<dyn MfaLog>,
    throttles: Throttles,
}

/// The opened declaration: cheap to clone, safe to share between threads.
#[derive(Clone)]
pub struct Mfa {
    inner: Arc<Inner>,
}

const SECRET_CONTEXT: &[u8] = b"cascabel-mfa secret v1";
const RECOVERY_CONTEXT: &[u8] = b"cascabel-mfa recovery v1";
const CHALLENGE_PURPOSE: &[u8] = b"cascabel-mfa sign-in challenge v1";

impl MfaPlan {
    /// Opens the declaration against the app's schema (which must contain `entities(user
    /// entity)` exactly), the key secrets are sealed with (`KeyDecl::encrypt_at_rest`), the key
    /// sign-in challenges are signed with (its own key: do not share it with another purpose),
    /// a clock, a random source and a log.
    pub fn open(
        self,
        schema: &Schema,
        secret_key: XKey,
        challenge_key: HmacKey,
        clock: Arc<dyn Clock>,
        random: Arc<dyn Random>,
        log: Arc<dyn MfaLog>,
    ) -> Result<Mfa, MfaError> {
        let entity = match locate(schema, self.user_entity) {
            Some(e) => e,
            None => return Err(MfaError::Store(DbError::Misuse(String::from("mfa: entities() missing from the schema")))),
        };
        let throttles = match Throttles::new(self.per_user.clone(), self.per_ip.clone()) {
            Some(t) => t,
            None => return Err(MfaError::Environment("mfa.limit")),
        };
        Ok(Mfa { inner: Arc::new(Inner { plan: self, entity, key: secret_key, signer: challenge_key, clock, random, log, throttles }) })
    }
}

fn be(n: u64, out: &mut Vec<u8>) {
    out.extend_from_slice(&n.to_be_bytes());
}

fn read_be(b: &[u8], at: usize) -> u64 {
    let mut n: u64 = 0;
    for i in 0..8 {
        n = (n << 8) | b[at + i] as u64;
    }
    n
}

/// The context a secret is sealed under: it opens only for this user and this secret serial.
fn context(label: &[u8], user: u64, serial: u64) -> Vec<u8> {
    let mut c = label.to_vec();
    be(user, &mut c);
    be(serial, &mut c);
    c
}

/// A recovery code as typed: ASCII letters uppercased, `-` and spaces dropped.
fn normalize_code(text: &[u8]) -> Vec<u8> {
    text.iter().filter(|b| **b != b'-' && **b != b' ').map(|b| b.to_ascii_uppercase()).collect()
}

/// The stored hash of a recovery code: SHA-256 over the purpose, the user, the set's
/// generation and the normalized code.
fn recovery_hash(user: u64, generation: u64, code: &[u8]) -> Vec<u8> {
    let mut m = context(RECOVERY_CONTEXT, user, generation);
    m.extend_from_slice(&normalize_code(code));
    sha256(&m).to_vec()
}

/// Whether a code is the right shape (digits only, the declared length) before any work.
fn code_shape(code: &[u8], digits: u32) -> bool {
    code.len() == digits as usize && code.iter().all(|b| b.is_ascii_digit())
}

/// The user's row, read in this transaction.
struct Loaded {
    row: Option<Row>,
    factor: Factor,
    recovery: Recovery,
}

impl Mfa {
    pub fn plan(&self) -> &MfaPlan {
        &self.inner.plan
    }

    pub fn throttles(&self) -> &Throttles {
        &self.inner.throttles
    }

    fn log(&self, e: MfaEvent) {
        self.inner.log.record(e);
    }

    fn now(&self) -> Result<Moment, MfaError> {
        Moment::at(self.inner.clock.now_seconds()).ok_or(MfaError::Environment("mfa.clock_out_of_range"))
    }

    fn admit(&self, flow: &'static str, user: u64, who: &Requester) -> Result<(), MfaError> {
        let now_ms = self.inner.clock.now_seconds().saturating_mul(1000);
        match self.inner.throttles.admit(flow, user, who.ip, now_ms) {
            Ok(()) => Ok(()),
            Err(r) => {
                self.log(MfaEvent::Throttled { flow, by: r.by, retry_after: r.retry_after });
                Err(MfaError::Throttled(r))
            }
        }
    }

    fn load<C: Connection>(&self, tx: &mut WriteTx<C>, user: u64) -> Result<Loaded, MfaError> {
        match tx.get_by(self.inner.entity, 0, &[Value::Int(user as i64)]).map_err(store)? {
            Some(row) => {
                let factor = factor_of(&row, user).ok_or(MfaError::Corrupt)?;
                let recovery = recovery_of(&row, user).ok_or(MfaError::Corrupt)?;
                Ok(Loaded { row: Some(row), factor, recovery })
            }
            None => Ok(Loaded { row: None, factor: Factor::new(user), recovery: Recovery::new(user) }),
        }
    }

    fn write<C: Connection>(&self, tx: &mut WriteTx<C>, l: &Loaded, f: &Factor, r: &Recovery, blobs: &Blobs) -> Result<(), MfaError> {
        save(tx, self.inner.entity, l.row.as_ref(), f.user(), f, r, blobs).map_err(store)
    }

    fn open_secret(&self, row: &Row, field: usize, user: u64, serial: u64) -> Result<Secret, MfaError> {
        let sealed = blob_at(row, field).ok_or(MfaError::Corrupt)?;
        let plain = self.inner.key.open(&context(SECRET_CONTEXT, user, serial), &sealed).map_err(|_| MfaError::Corrupt)?;
        Secret::from_bytes(&plain).map_err(|_| MfaError::Corrupt)
    }

    /// The active secret (sealed under the active generation).
    fn active_secret(&self, l: &Loaded) -> Result<Secret, MfaError> {
        match &l.row {
            Some(row) => self.open_secret(row, F_SECRET, l.factor.user(), l.factor.generation()),
            None => Err(MfaError::Corrupt),
        }
    }

    fn fill(&self, buf: &mut [u8]) -> Result<(), MfaError> {
        if self.inner.random.fill(buf) {
            Ok(())
        } else {
            Err(MfaError::Environment("mfa.no_randomness"))
        }
    }

    /// Checks a proof against the loaded state; a recovery code is spent in the returned
    /// state. `Ok(None)` for `Proof::Nothing`.
    fn check_proof(&self, l: &Loaded, proof: Proof, now: Moment) -> Result<(Factor, Recovery, Option<SecondFactor>), MfaError> {
        match proof {
            Proof::Nothing => Ok((l.factor, l.recovery, None)),
            Proof::Code(code) => {
                if !l.factor.active() || !code_shape(code, self.inner.plan.totp.digits()) {
                    return Err(MfaError::InvalidCode);
                }
                let secret = self.active_secret(l)?;
                let (f, ev) = l.factor.verify(&self.inner.plan.totp, &secret, now, code).into_parts();
                self.log(MfaEvent::Checked { method: "code", outcome: if ev.is_some() { "accepted" } else { "rejected" }, user: f.user() });
                match ev {
                    Some(e) => Ok((f, l.recovery, Some(e))),
                    None => Err(MfaError::InvalidCode),
                }
            }
            Proof::RecoveryCode(code) => {
                let row = match &l.row {
                    Some(r) => r,
                    None => return Err(MfaError::InvalidCode),
                };
                let hashes = blob_at(row, F_RECOVERY_HASHES).ok_or(MfaError::Corrupt)?;
                let presented = recovery_hash(l.factor.user(), l.recovery.generation(), code);
                let slot = find_slot(&hashes, &presented).unwrap_or(RECOVERY_CODES);
                let (r, ev) = l.recovery.redeem(&l.factor, l.recovery.generation(), slot, now).into_parts();
                self.log(MfaEvent::Checked { method: "recovery_code", outcome: if ev.is_some() { "accepted" } else { "rejected" }, user: l.factor.user() });
                match ev {
                    Some(e) => Ok((l.factor, r, Some(e))),
                    None => Err(MfaError::InvalidCode),
                }
            }
        }
    }

    /// A new secret: 20 bytes (160 bits) for SHA-1, 40 bytes for SHA-256 and SHA-512 (whole
    /// base32 groups, at least the hash's block of strength RFC 4226 §4 asks for).
    fn new_secret(&self) -> Result<Secret, MfaError> {
        let n = match self.inner.plan.totp.algorithm() {
            Algorithm::Sha1 => 20,
            _ => 40,
        };
        let mut bytes = vec![0u8; n];
        self.fill(&mut bytes)?;
        Secret::from_bytes(&bytes).map_err(|_| MfaError::Environment("mfa.secret_length"))
    }

    fn seal(&self, secret: &Secret, user: u64, serial: u64) -> Result<Vec<u8>, MfaError> {
        let nonce = random::nonce().map_err(|_| MfaError::Environment("mfa.no_randomness"))?;
        self.inner.key.seal(nonce, &context(SECRET_CONTEXT, user, serial), secret.expose()).map_err(|_| MfaError::Environment("mfa.seal"))
    }

    fn new_recovery(&self, user: u64, generation: u64) -> Result<(RecoveryCodes, Vec<u8>), MfaError> {
        let mut codes = Vec::new();
        let mut hashes = Vec::new();
        for _ in 0..RECOVERY_CODES {
            let mut raw = [0u8; 10];
            self.fill(&mut raw)?;
            let text = base32(&raw);
            let shown = format!(
                "{}-{}-{}-{}",
                String::from_utf8_lossy(&text[0..4]),
                String::from_utf8_lossy(&text[4..8]),
                String::from_utf8_lossy(&text[8..12]),
                String::from_utf8_lossy(&text[12..16])
            );
            hashes.extend_from_slice(&recovery_hash(user, generation, &text));
            codes.push(shown);
        }
        Ok((RecoveryCodes { codes }, hashes))
    }

    /// Starts an enrolment for `user`: a new secret, sealed and stored as pending. A user with
    /// an active factor must give a fresh `proof` (the old factor stays active until the new
    /// one is confirmed). `account_label` is what the authenticator shows (the address).
    pub fn enrol<C: Connection>(&self, tx: &mut WriteTx<C>, who: &Requester, user: u64, account_label: &[u8], proof: Proof) -> Result<Provisioning, MfaError> {
        let now = self.now()?;
        if !matches!(proof, Proof::Nothing) {
            self.admit("enrol", user, who)?;
        }
        let l = self.load(tx, user)?;
        let (f0, r0, ev) = self.check_proof(&l, proof, now)?;
        let f = f0.begin(ev, now, self.inner.plan.fresh).map_err(refused)?;
        let secret = self.new_secret()?;
        let sealed = self.seal(&secret, user, f.serial())?;
        let uri = provisioning_uri(&self.inner.plan.totp, &secret, &self.inner.plan.issuer, account_label).ok_or(MfaError::Environment("mfa.secret_length"))?;
        let manual = base32(secret.expose());
        self.write(tx, &l, &f, &r0, &Blobs { secret: None, pending_secret: Some(&sealed), recovery_hashes: None })?;
        self.log(MfaEvent::Enrolment { stage: "started", user, generation: f.serial() });
        Ok(Provisioning { uri, manual })
    }

    /// Confirms the pending enrolment with a code from the new secret: the factor becomes
    /// active (superseding any older one) and a new recovery set is issued.
    pub fn confirm<C: Connection>(&self, tx: &mut WriteTx<C>, who: &Requester, user: u64, code: &[u8]) -> Result<Enrolled, MfaError> {
        let (enrolled, _evidence, _factor, _loaded) = self.confirm_inner(tx, who, user, code)?;
        Ok(enrolled)
    }

    fn confirm_inner<C: Connection>(&self, tx: &mut WriteTx<C>, who: &Requester, user: u64, code: &[u8]) -> Result<(Enrolled, SecondFactor, Factor, Loaded), MfaError> {
        let now = self.now()?;
        self.admit("confirm", user, who)?;
        let l = self.load(tx, user)?;
        if !l.factor.pending() {
            return Err(MfaError::NotPending);
        }
        let row = l.row.as_ref().ok_or(MfaError::Corrupt)?;
        let secret = self.open_secret(row, F_PENDING_SECRET, user, l.factor.serial())?;
        if !code_shape(code, self.inner.plan.totp.digits()) {
            return Err(MfaError::InvalidCode);
        }
        let possession = match l.factor.verify_pending(&self.inner.plan.totp, &secret, now, code) {
            Some(p) => p,
            None => {
                self.log(MfaEvent::Enrolment { stage: "refused", user, generation: l.factor.serial() });
                return Err(MfaError::InvalidCode);
            }
        };
        let (f, ev) = l.factor.confirm(possession).map_err(refused)?.into_parts();
        let ev = ev.ok_or(MfaError::InvalidCode)?;
        let r = l.recovery.regenerate().ok_or(MfaError::Exhausted)?;
        let (codes, hashes) = self.new_recovery(user, r.generation())?;
        let sealed = self.seal(&secret, user, f.generation())?;
        self.write(tx, &l, &f, &r, &Blobs { secret: Some(&sealed), pending_secret: Some(&[]), recovery_hashes: Some(&hashes) })?;
        self.log(MfaEvent::Enrolment { stage: "confirmed", user, generation: f.generation() });
        self.log(MfaEvent::RecoveryIssued { user, generation: r.generation() });
        Ok((Enrolled { recovery: codes }, ev, f, l))
    }

    /// Turns the factor off; needs a fresh code or a recovery code.
    pub fn disable<C: Connection>(&self, tx: &mut WriteTx<C>, who: &Requester, user: u64, proof: Proof) -> Result<(), MfaError> {
        let now = self.now()?;
        self.admit("disable", user, who)?;
        let l = self.load(tx, user)?;
        let (f0, r0, ev) = self.check_proof(&l, proof, now)?;
        let ev = ev.ok_or(MfaError::NeedsSecondFactor)?;
        let f = f0.disable(ev, now, self.inner.plan.fresh).map_err(refused)?;
        self.write(tx, &l, &f, &r0, &Blobs { secret: Some(&[]), pending_secret: Some(&[]), recovery_hashes: None })?;
        self.log(MfaEvent::Disabled { user });
        Ok(())
    }

    /// A new recovery set (the old one stops working); needs a fresh code or a recovery code.
    pub fn regenerate_recovery<C: Connection>(&self, tx: &mut WriteTx<C>, who: &Requester, user: u64, proof: Proof) -> Result<RecoveryCodes, MfaError> {
        let now = self.now()?;
        self.admit("recovery", user, who)?;
        let l = self.load(tx, user)?;
        let (f0, r0, ev) = self.check_proof(&l, proof, now)?;
        let ev = ev.ok_or(MfaError::NeedsSecondFactor)?;
        if ev.user() != user || ev.generation() != f0.generation() || !f0.active() || !ev.recent(now, self.inner.plan.fresh) {
            return Err(MfaError::NeedsSecondFactor);
        }
        let r = r0.regenerate().ok_or(MfaError::Exhausted)?;
        let (codes, hashes) = self.new_recovery(user, r.generation())?;
        self.write(tx, &l, &f0, &r, &Blobs { secret: None, pending_secret: None, recovery_hashes: Some(&hashes) })?;
        self.log(MfaEvent::RecoveryIssued { user, generation: r.generation() });
        Ok(codes)
    }

    /// Whether `user` has an active factor (for the app's settings page, after sign-in).
    pub fn enabled<C: Connection>(&self, tx: &mut WriteTx<C>, user: u64) -> Result<bool, MfaError> {
        Ok(self.load(tx, user)?.factor.active())
    }

    /// The password step, after `Accounts::sign_in` gave `verified`: either the session may
    /// start (`Step::Done`), or a challenge token is issued (the old one stops working).
    pub fn sign_in<C: Connection>(&self, tx: &mut WriteTx<C>, verified: &Verified, role: &str) -> Result<Step, MfaError> {
        let now = self.now()?;
        let user = verified.user();
        let l = self.load(tx, user)?;
        let required = self.inner.plan.required_for(role);
        if let Some(auth) = l.factor.password_only(verified, required, now) {
            self.log(MfaEvent::SignIn { outcome: "password_only", user });
            return Ok(Step::Done(auth));
        }
        let f = l.factor.next_challenge().ok_or(MfaError::Exhausted)?;
        let c = f.challenge_for(verified, now, self.inner.plan.life);
        self.write(tx, &l, &f, &l.recovery, &Blobs::none())?;
        self.log(MfaEvent::SignIn { outcome: "challenged", user });
        let token = self.sign_challenge(&c);
        if f.active() {
            Ok(Step::Challenge(token))
        } else {
            Ok(Step::Enrol(token))
        }
    }

    fn sign_challenge(&self, c: &Challenge) -> String {
        let mut payload = Vec::new();
        be(c.user(), &mut payload);
        be(c.epoch(), &mut payload);
        be(c.serial(), &mut payload);
        be(c.issued_at(), &mut payload);
        be(c.expires_at(), &mut payload);
        let mut m = CHALLENGE_PURPOSE.to_vec();
        m.extend_from_slice(&payload);
        let tag = self.inner.signer.sign(&m);
        let mut out = base64url_encode(&payload);
        out.push(b'.');
        out.extend_from_slice(&base64url_encode(tag.as_bytes()));
        String::from_utf8_lossy(&out).to_string()
    }

    /// The challenge a token names, if its signature is ours (not checked: expiry, use).
    fn read_challenge(&self, token: &[u8]) -> Option<Challenge> {
        if token.len() > 200 {
            return None;
        }
        let dot = token.iter().position(|b| *b == b'.')?;
        let payload = base64url_decode(&token[..dot])?;
        let tag = base64url_decode(&token[dot + 1..])?;
        if payload.len() != 40 {
            return None;
        }
        let mut m = CHALLENGE_PURPOSE.to_vec();
        m.extend_from_slice(&payload);
        if !self.inner.signer.verify(&m, &tag) {
            return None;
        }
        Challenge::restore(read_be(&payload, 0), read_be(&payload, 8), read_be(&payload, 16), read_be(&payload, 24), read_be(&payload, 32))
    }

    /// The user a sign-in token is for, if the token is ours; load that account and take its
    /// `Verified` again (`Account::sign_in`) to call `complete_sign_in`. A password reset in
    /// between changes the epoch, and the token stops working.
    pub fn challenge_user(&self, token: &[u8]) -> Option<u64> {
        self.read_challenge(token).map(|c| c.user())
    }

    /// The code step: a fresh code (or a recovery code) for the challenge `token`. The token
    /// is spent whether or not the session starts from the result.
    pub fn complete_sign_in<C: Connection>(&self, tx: &mut WriteTx<C>, who: &Requester, token: &[u8], verified: &Verified, proof: Proof) -> Result<Authenticated, MfaError> {
        let now = self.now()?;
        let user = verified.user();
        self.admit("sign_in", user, who)?;
        let c = self.read_challenge(token).ok_or(MfaError::InvalidChallenge)?;
        let l = self.load(tx, user)?;
        if matches!(proof, Proof::Nothing) {
            return Err(MfaError::InvalidCode);
        }
        let (f0, r0, ev) = self.check_proof(&l, proof, now)?;
        let ev = ev.ok_or(MfaError::InvalidCode)?;
        match f0.complete(&c, verified, ev, now) {
            Ok(a) => {
                let (f, auth) = a.into_parts();
                self.write(tx, &l, &f, &r0, &Blobs::none())?;
                self.log(MfaEvent::SignIn { outcome: "completed", user });
                Ok(auth)
            }
            Err(w) => {
                // The code (or recovery code) that was checked stays spent: a stale token is
                // not a way to test codes without using them up.
                self.write(tx, &l, &f0, &r0, &Blobs::none())?;
                self.log(MfaEvent::SignIn { outcome: "refused", user });
                match w {
                    Why::Mismatch | Why::ChallengeSpent | Why::ChallengeExpired => Err(MfaError::InvalidChallenge),
                    other => Err(refused(other)),
                }
            }
        }
    }

    /// Starts the enrolment a `Step::Enrol` token asks for (no factor yet, so no proof).
    pub fn enrol_at_sign_in<C: Connection>(&self, tx: &mut WriteTx<C>, who: &Requester, token: &[u8], verified: &Verified, account_label: &[u8]) -> Result<Provisioning, MfaError> {
        let c = self.read_challenge(token).ok_or(MfaError::InvalidChallenge)?;
        let now = self.now()?;
        if c.user() != verified.user() || c.epoch() != verified.epoch() || now.seconds() >= c.expires_at() {
            return Err(MfaError::InvalidChallenge);
        }
        self.enrol(tx, who, verified.user(), account_label, Proof::Nothing)
    }

    /// Confirms that enrolment and completes the sign-in with the confirmation's evidence.
    pub fn confirm_at_sign_in<C: Connection>(&self, tx: &mut WriteTx<C>, who: &Requester, token: &[u8], verified: &Verified, code: &[u8]) -> Result<(Enrolled, Authenticated), MfaError> {
        let c = self.read_challenge(token).ok_or(MfaError::InvalidChallenge)?;
        let now = self.now()?;
        // Checked before the enrolment is confirmed, so a bad token changes nothing.
        let current = self.load(tx, verified.user())?.factor.challenge();
        if c.user() != verified.user() || c.epoch() != verified.epoch() || c.serial() != current || now.seconds() >= c.expires_at() {
            return Err(MfaError::InvalidChallenge);
        }
        let (enrolled, ev, f, l) = self.confirm_inner(tx, who, verified.user(), code)?;
        match f.complete(&c, verified, ev, now) {
            Ok(a) => {
                let (f2, auth) = a.into_parts();
                // The row was written by confirm; write the spent challenge on top.
                let l2 = self.load(tx, verified.user())?;
                self.write(tx, &l2, &f2, &l2.recovery, &Blobs::none())?;
                let _ = l;
                self.log(MfaEvent::SignIn { outcome: "completed", user: verified.user() });
                Ok((enrolled, auth))
            }
            Err(_) => Err(MfaError::InvalidChallenge),
        }
    }
}
