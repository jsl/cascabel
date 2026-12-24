//! Outbox data names a request. Only current application policy can issue evidence.
use cascabel_authz::Allowed;
use cascabel_jobs_worker::{
    scoped_key_bytes, Claim, Delivery, FailReason, JobAuthority, JobError, Jobs, Key, OutboxDecl, Parcel, Posted,
    ScopedKeyError, Settled, WriteJobCx,
};
use db_query::{Backend, Connection};
use db_runtime::WriteTx;

#[derive(Clone, Copy, PartialEq)]
pub enum Kind { Notification, Delegated, Scheduled }

#[derive(Clone)]
pub struct Envelope {
    kind: Kind,
    account: u64,
    principal: u64,
    resource: u8,
    action: u8,
    object: u64,
    payload: Vec<u8>,
}

impl Envelope {
    pub fn new(kind: Kind, grant: &Allowed, payload: Vec<u8>) -> Envelope {
        let target = grant.target();
        Envelope { kind, account: target.account, principal: grant.subject().principal(),
            resource: target.resource, action: target.action, object: target.object, payload }
    }
    pub fn kind(&self) -> Kind { self.kind }
    pub fn account(&self) -> u64 { self.account }
    pub fn principal(&self) -> u64 { self.principal }
    pub fn resource(&self) -> u8 { self.resource }
    pub fn action(&self) -> u8 { self.action }
    pub fn object(&self) -> u64 { self.object }
    pub fn payload(&self) -> &[u8] { &self.payload }

    pub fn admits(&self, grant: &Allowed) -> bool {
        let target = grant.target();
        self.kind != Kind::Notification && self.account == target.account &&
            self.principal == grant.subject().principal() && self.resource == target.resource &&
            self.action == target.action && self.object == target.object
    }
}

impl Parcel for Envelope {
    fn encode(&self, out: &mut Vec<u8>) {
        let tag = match self.kind { Kind::Notification => 1, Kind::Delegated => 2, Kind::Scheduled => 3 };
        out.extend_from_slice(&[1, tag, self.resource, self.action]);
        for value in [self.account, self.principal, self.object] {
            out.extend_from_slice(&value.to_le_bytes());
        }
        out.extend_from_slice(&self.payload);
    }

    fn decode(bytes: &[u8]) -> Option<Envelope> {
        if bytes.len() < 28 || bytes[0] != 1 { return None; }
        let kind = match bytes[1] {
            1 => Kind::Notification, 2 => Kind::Delegated, 3 => Kind::Scheduled, _ => return None,
        };
        let word = |i: usize| {
            let mut data = [0u8;8];
            data.copy_from_slice(&bytes[i..i+8]);
            u64::from_le_bytes(data)
        };
        Some(Envelope { kind, resource: bytes[2], action: bytes[3], account: word(4),
            principal: word(12), object: word(20), payload: bytes[28..].to_vec() })
    }
}

pub enum Outcome { Accepted, Retry, Refused }

/// A trusted adapter per outbox kind. The resolver checks current policy and
/// the declared operation. It must look up the subject and object independently.
pub trait Worker {
    fn kind(&self) -> Kind;
    fn service_principal(&self, account: u64) -> Option<u64> { None }
    fn resolve(&self, _request: &Envelope) -> Result<Allowed, Outcome> { Err(Outcome::Refused) }
    fn apply(&self, _key: &Key, _grant: &Allowed, _payload: &[u8]) -> Outcome { Outcome::Refused }
    /// Check the committed receipt, key and account before sending a notification.
    fn notify(&self, _key: &Key, _request: &Envelope) -> Outcome { Outcome::Refused }
}

pub fn execute<W: Worker>(worker: &W, key: &Key, item: &Envelope) -> Outcome {
    if item.kind != worker.kind() { return Outcome::Refused; }
    match item.kind {
        Kind::Notification => return worker.notify(key, item),
        Kind::Scheduled if worker.service_principal(item.account) != Some(item.principal) =>
            return Outcome::Refused,
        _ => {}
    }
    match worker.resolve(item) {
        Ok(grant) if item.admits(&grant) => worker.apply(key, &grant, &item.payload),
        Err(Outcome::Retry) => Outcome::Retry,
        _ => Outcome::Refused,
    }
}

pub fn deliver<W: Worker>(worker: &W, delivery: Delivery<Envelope>, claim: Claim) -> Settled {
    match execute(worker, delivery.key(), delivery.item()) {
        Outcome::Accepted => claim.complete(),
        Outcome::Retry => claim.retry(),
        Outcome::Refused => claim.fail(FailReason::Permanent),
    }
}

/// Maps an `Envelope`'s `Kind` to `cascabel_jobs_worker::JobAuthority`.
pub fn authority_of(item: &Envelope) -> JobAuthority {
    match item.kind {
        Kind::Notification => JobAuthority::CommittedNotification,
        Kind::Delegated => JobAuthority::DelegatedUser { account: item.account, principal: item.principal },
        Kind::Scheduled => JobAuthority::ScheduledService { account: item.account, service_principal: item.principal },
    }
}

/// A write-capable trusted adapter per outbox kind. `resolve` must reload current subject,
/// object, membership, and policy before `apply_write` receives `&mut WriteJobCx<B>`.
pub trait WriteWorker<B: Backend> {
    fn kind(&self) -> Kind;
    fn service_principal(&self, _account: u64) -> Option<u64> { None }
    fn resolve(&self, _request: &Envelope) -> Result<Allowed, Outcome> { Err(Outcome::Refused) }
    fn apply_write(&self, _cx: &mut WriteJobCx<B>, _key: &Key, _grant: &Allowed, _payload: &[u8]) -> Outcome {
        Outcome::Refused
    }
    /// Check the committed receipt, key and account before sending a notification.
    fn notify(&self, _key: &Key, _request: &Envelope) -> Outcome { Outcome::Refused }
}

pub fn execute_write<B: Backend, W: WriteWorker<B>>(
    worker: &W,
    cx: &mut WriteJobCx<B>,
    key: &Key,
    item: &Envelope,
) -> Outcome {
    if item.kind != worker.kind() || cx.authority() != authority_of(item) {
        return Outcome::Refused;
    }
    match item.kind {
        Kind::Notification => return worker.notify(key, item),
        Kind::Scheduled if worker.service_principal(item.account) != Some(item.principal) => {
            return Outcome::Refused;
        }
        _ => {}
    }
    match worker.resolve(item) {
        Ok(grant) if item.admits(&grant) => worker.apply_write(cx, key, &grant, &item.payload),
        Err(Outcome::Retry) => Outcome::Retry,
        _ => Outcome::Refused,
    }
}

pub fn deliver_write<B: Backend, W: WriteWorker<B>>(
    worker: &W,
    delivery: Delivery<Envelope>,
    cx: &mut WriteJobCx<B>,
    claim: Claim,
) -> Settled {
    match execute_write(worker, cx, delivery.key(), delivery.item()) {
        Outcome::Accepted => claim.complete(),
        Outcome::Retry => claim.retry(),
        Outcome::Refused => claim.fail(FailReason::Permanent),
    }
}

/// Why `scoped_key` or `post` refused a tenant-scoped outbox posting.
#[derive(Clone, Copy)]
pub enum ScopedPostError {
    /// `envelope.account()` did not match `grant.target().account`.
    AccountMismatch { grant_account: u64, envelope_account: u64 },
    /// `envelope.principal()` did not match `grant.subject().principal()`.
    PrincipalMismatch { grant_principal: u64, envelope_principal: u64 },
    /// The grant account was 0.
    InvalidAccount,
    /// `local_key` was empty or contained a byte outside `A-Z a-z 0-9 - _`.
    InvalidLocalKey,
    /// Encoded `t<account>_<local_key>` was shorter than `MIN_KEY_BYTES` (8).
    KeyTooShort,
    /// Encoded `t<account>_<local_key>` was longer than `MAX_KEY_BYTES` (64).
    KeyTooLong,
    /// Underlying `Jobs::post` failure.
    Job(JobError),
}

fn map_key_error(err: ScopedKeyError) -> ScopedPostError {
    match err {
        ScopedKeyError::InvalidAccount => ScopedPostError::InvalidAccount,
        ScopedKeyError::InvalidLocalKey => ScopedPostError::InvalidLocalKey,
        ScopedKeyError::KeyTooShort => ScopedPostError::KeyTooShort,
        ScopedKeyError::KeyTooLong => ScopedPostError::KeyTooLong,
    }
}

/// Encodes `(grant.target().account, local_key)` as a validated canonical tenant-scoped key
/// `t<decimal(account)>_<local_key>` using the proved `cascabel_jobs::scoped_key_bytes`.
pub fn scoped_key(grant: &Allowed, local_key: &[u8]) -> Result<Key, ScopedPostError> {
    let bytes = scoped_key_bytes(grant.target().account, local_key).map_err(map_key_error)?;
    Key::new(&bytes).ok_or(ScopedPostError::InvalidLocalKey)
}

/// Posts `envelope` into `kind` under the canonical tenant-scoped key `t<account>_<local_key>`.
/// Fails closed (zero DB writes) if `envelope`'s account or principal disagrees with `grant`, or
/// if the scoped key is invalid or outside `8..=64` bytes. Delegates to `Jobs::post` without
/// altering raw outbox schema or deduplication semantics (same-tenant same-key postings dedupe
/// without comparing body bytes).
pub fn post<C: Connection>(
    tx: &mut WriteTx<C>,
    jobs: &Jobs,
    kind: &OutboxDecl<Envelope>,
    grant: &Allowed,
    local_key: &[u8],
    envelope: &Envelope,
) -> Result<Posted, ScopedPostError> {
    let grant_account = grant.target().account;
    let envelope_account = envelope.account();
    if envelope_account != grant_account {
        return Err(ScopedPostError::AccountMismatch { grant_account, envelope_account });
    }
    let grant_principal = grant.subject().principal();
    let envelope_principal = envelope.principal();
    if envelope_principal != grant_principal {
        return Err(ScopedPostError::PrincipalMismatch { grant_principal, envelope_principal });
    }
    let key = scoped_key(grant, local_key)?;
    jobs.post(tx, kind, &key, envelope).map_err(ScopedPostError::Job)
}
