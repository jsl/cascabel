//! Outbox data names a request. Only current application policy can issue evidence.
use cascabel_authz::Allowed;
use cascabel_jobs_worker::{Claim, Delivery, FailReason, JobAuthority, Key, Parcel, Settled, WriteJobCx};
use db_query::Backend;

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
