//! The outbox: deliveries to the outside world (an email, an HTTP call, a webhook) written in
//! the app's own transaction and delivered afterwards by a job.
//!
//! An app declares an outbox kind with `OutboxDecl::<T>::new(name, attempts, backoff,
//! timeout)`, where `T: Parcel` is what one delivery carries, and registers its sender with
//! `Registry::deliver(&decl, sender)`. Inside its write transaction it calls
//! `jobs.post(tx, &decl, &key, &item)`: one row of `cascabel_outbox` holds the encoded item and
//! its idempotency key, and one job of the kind points at it. Both are written through the
//! caller's `WriteTx`, so they commit with the app's own rows or roll back with them; nothing
//! is sent from inside the transaction. A worker then claims the job, reads the parcel, and
//! either hands it to the sender or, if an earlier attempt delivered it, completes the job
//! without sending (`cascabel_jobs::Parcel::dispatch`, proved). When the sender completes, the
//! parcel is marked delivered in the same transaction that stores the job's decision
//! (`Parcel::settle`, proved: only a complete decision delivers, and delivered is final).
//!
//! Delivery is at least once: a process that dies after the remote side accepted and before
//! the decision was stored sends again on the next attempt, with the same key and the same
//! bytes, so the receiver can drop the repeat. Retries follow the kind's declared backoff and
//! stop at its `max_attempts` (both proved in `cascabel_jobs`). Posting a key again, while the
//! first is pending or after it was delivered, returns the first (`Posted::deduped`).

use crate::store::{blob_at, from_db, int_at, text_at, Jobs, KindInfo};
use crate::log::JobEvent;
use cascabel_jobs::{
    valid_key, Backoff, JobDecl, JobError, Parcel as ParcelState, Payload, Settled, Unique, MAX_KEY_BYTES,
    MAX_PARCEL_BYTES, MAX_TIME_MS, MIN_KEY_BYTES,
};
use db_query::{Backend, Col, Connection, DbError, Dir, Filter, Select};
use db_runtime::{Db, WriteTx};
use db_schema::{entity_def_eq, EntityDef, FieldDef, FieldType, Row, Schema, UniqueDef, Value, Changeset};
use std::any::Any;
use std::marker::PhantomData;

/// The outbox entity's name, fixed so that `Registry::open` finds it in any app's schema.
pub const OUTBOX: &str = "cascabel_outbox";

pub(crate) const O_KIND: usize = 0;
pub(crate) const O_KEY: usize = 1;
pub(crate) const O_BODY: usize = 2;
pub(crate) const O_JOB: usize = 3;
pub(crate) const O_DELIVERED: usize = 4;
pub(crate) const O_DELIVERED_AT: usize = 5;
pub(crate) const O_POSTED_AT: usize = 6;

fn field(name: &str, ty: FieldType, default: Option<Value>) -> FieldDef {
    FieldDef { name: String::from(name), ty, nullable: false, default }
}

/// The outbox entity; an app that declares an outbox kind appends it to its schema beside
/// `entities()`. Unique on (kind, key): one parcel per idempotency key and kind.
pub fn outbox_entities() -> Vec<EntityDef> {
    let time = |name: &str| field(name, FieldType::Int { min: 0, max: MAX_TIME_MS as i64 }, Some(Value::Int(0)));
    vec![EntityDef {
        name: String::from(OUTBOX),
        fields: vec![
            field("kind", FieldType::Text { min_len: 1, max_len: cascabel_jobs::MAX_NAME_BYTES }, None),
            field("key", FieldType::Text { min_len: MIN_KEY_BYTES, max_len: MAX_KEY_BYTES }, None),
            field("body", FieldType::Blob { max_len: MAX_PARCEL_BYTES }, None),
            // The job that delivers it (0 only inside the posting transaction).
            field("job", FieldType::Int { min: 0, max: i64::MAX }, Some(Value::Int(0))),
            field("delivered", FieldType::Int { min: 0, max: 1 }, Some(Value::Int(0))),
            time("delivered_at"),
            time("posted_at"),
        ],
        uniques: vec![UniqueDef { name: String::from("kind_key"), fields: vec![O_KIND, O_KEY] }],
        checks: Vec::new(),
    }]
}

/// Where the outbox entity is in `schema`, checked to be exactly `outbox_entities()`.
pub(crate) fn locate(schema: &Schema) -> Result<usize, JobError> {
    let wanted = outbox_entities();
    let index = match schema.find(OUTBOX) {
        Some(i) => i,
        None => return Err(JobError::TablesMissing),
    };
    match schema.entity(index) {
        Some(have) if entity_def_eq(have, &wanted[0]) => Ok(index),
        _ => Err(JobError::TablesMissing),
    }
}

/// What one delivery carries, as bytes (at most `MAX_PARCEL_BYTES`, 1 MiB). `decode` must
/// accept exactly what `encode` writes; a stored body that does not decode fails the job
/// (`bad_payload`) before any sender runs. Never put a secret in a parcel: it is stored in the
/// app's database. Senders take credentials from the app's state when they send.
pub trait Parcel: Sized {
    fn encode(&self, out: &mut Vec<u8>);
    fn decode(bytes: &[u8]) -> Option<Self>;
}

/// Raw bytes, as they are.
impl Parcel for Vec<u8> {
    fn encode(&self, out: &mut Vec<u8>) {
        out.extend_from_slice(self);
    }

    fn decode(bytes: &[u8]) -> Option<Vec<u8>> {
        Some(bytes.to_vec())
    }
}

/// An idempotency key: 8 to 64 bytes of `A-Z a-z 0-9 - _` (`cascabel_jobs::valid_key`,
/// proved to be `specs.key_ok`). It is stored with the parcel and handed to the sender, which
/// sends it on (an `Idempotency-Key` header, a webhook id) so the receiver can drop a repeat.
#[derive(Clone, PartialEq, Eq)]
pub struct Key(Vec<u8>);

impl Key {
    pub fn new(bytes: &[u8]) -> Option<Key> {
        if valid_key(bytes) {
            Some(Key(bytes.to_vec()))
        } else {
            None
        }
    }

    pub fn as_bytes(&self) -> &[u8] {
        &self.0
    }

    /// The key as text (it is ASCII).
    pub fn as_str(&self) -> &str {
        std::str::from_utf8(&self.0).unwrap_or("")
    }
}

/// The payload of an outbox kind's job: the parcel's row id. Crate-private, so no app can
/// enqueue a job of an outbox kind except through `Jobs::post`.
#[derive(Clone, Copy)]
pub(crate) struct ParcelId(pub(crate) i64);

impl Payload for ParcelId {
    fn encode(&self, out: &mut Vec<u8>) {
        (self.0 as u64).encode(out);
    }

    fn decode(bytes: &[u8]) -> Option<ParcelId> {
        match <u64 as Payload>::decode(bytes) {
            Some(v) if v <= i64::MAX as u64 => Some(ParcelId(v as i64)),
            _ => None,
        }
    }
}

/// One outbox kind: a job kind whose payload is a parcel of type `T`. Retries, backoff,
/// timeout and attempts are those of `JobDecl` (and refused the same way).
#[derive(Clone, Copy)]
pub struct OutboxDecl<T> {
    job: JobDecl<ParcelId>,
    parcel: PhantomData<T>,
}

impl<T> OutboxDecl<T> {
    pub fn new(name: &'static str, max_attempts: u32, backoff: Backoff, timeout_ms: u64) -> Result<OutboxDecl<T>, JobError> {
        let job = JobDecl::new(name, max_attempts, backoff, timeout_ms, Unique::ByPayload)?;
        Ok(OutboxDecl { job, parcel: PhantomData })
    }

    pub fn name(&self) -> &'static str {
        self.job.name()
    }

    pub fn max_attempts(&self) -> u32 {
        self.job.max_attempts()
    }

    pub fn backoff(&self) -> Backoff {
        self.job.backoff()
    }

    pub fn timeout(&self) -> u64 {
        self.job.timeout()
    }

    pub(crate) fn job(&self) -> &JobDecl<ParcelId> {
        &self.job
    }
}

impl<T: Any> OutboxDecl<T> {
    pub(crate) fn info(&self) -> KindInfo {
        let mut info = KindInfo::of(&self.job);
        info.payload = std::any::TypeId::of::<T>();
        info.payload_name = std::any::type_name::<T>();
        info.outbox = true;
        info
    }
}

/// Proof that a parcel and its job were written in the caller's transaction: only
/// `Jobs::post` makes one, and it takes that transaction's `WriteTx`.
pub struct Posted {
    parcel: i64,
    job: i64,
    deduped: bool,
}

impl Posted {
    /// The parcel's row id.
    pub fn parcel(&self) -> i64 {
        self.parcel
    }

    /// The id of the job that delivers it.
    pub fn job(&self) -> i64 {
        self.job
    }

    /// Whether this key had been posted before: nothing new was written.
    pub fn deduped(&self) -> bool {
        self.deduped
    }
}

/// What a sender gets: the parcel's id, its key, the decoded item and the attempt (from 1).
pub struct Delivery<T> {
    parcel: i64,
    key: Key,
    item: T,
    attempt: u32,
}

impl<T> Delivery<T> {
    pub fn parcel(&self) -> i64 {
        self.parcel
    }

    pub fn key(&self) -> &Key {
        &self.key
    }

    pub fn item(&self) -> &T {
        &self.item
    }

    pub fn attempt(&self) -> u32 {
        self.attempt
    }

    pub fn into_item(self) -> T {
        self.item
    }

    pub(crate) fn new(parcel: i64, key: Key, item: T, attempt: u32) -> Delivery<T> {
        Delivery { parcel, key, item, attempt }
    }
}

/// A parcel row as read back, for inspection and tests (the body only as its length).
#[derive(Clone)]
pub struct StoredParcel {
    pub id: i64,
    pub kind: String,
    pub key: String,
    pub job: i64,
    pub delivered: bool,
    pub delivered_at: u64,
    pub posted_at: u64,
    pub bytes: usize,
}

/// A parcel as the worker reads it before sending.
pub(crate) struct Loaded {
    pub key: Key,
    pub body: Vec<u8>,
    pub state: ParcelState,
}

/// The row's delivery state; `None` if it breaks `Parcel::restore`'s rule.
pub(crate) fn state_of_row(row: &Row) -> Option<ParcelState> {
    ParcelState::restore(int_at(row, O_DELIVERED) == 1, int_at(row, O_DELIVERED_AT) as u64)
}

/// Writes the parcel's state after its job's decision (`Parcel::settle`), in the decision's
/// transaction. Does nothing unless the state changed.
pub(crate) fn settle_parcel<C: Connection>(tx: &mut WriteTx<C>, table: usize, parcel: i64, decision: &Settled, now: u64) -> Result<(), DbError> {
    let row = match tx.get(table, parcel)? {
        Some(r) => r,
        None => return Ok(()),
    };
    let before = match state_of_row(&row) {
        Some(s) => s,
        None => return Ok(()),
    };
    let after = before.settle(decision, now);
    if after.delivered() == before.delivered() {
        return Ok(());
    }
    let mut cs = Changeset::for_update(&row);
    cs.put(O_DELIVERED, Value::Int(1));
    cs.put(O_DELIVERED_AT, Value::Int(after.delivered_at() as i64));
    let valid = cs.validate().map_err(DbError::Invalid)?;
    tx.update(&valid)
}

impl Jobs {
    /// Posts `item` under `key` for the outbox kind `decl`, in the caller's transaction: one
    /// parcel row and one job, both through `tx`. If `key` was posted before for this kind,
    /// nothing is written and the first parcel is returned (`deduped`); its body is not
    /// compared. Errors: `UnknownKind`/`KindMismatch` (not registered with `deliver` as this
    /// declaration), `PayloadTooLarge` (over 1 MiB), `TablesMissing` (no `cascabel_outbox`).
    pub fn post<C: Connection, T: Parcel + Any>(&self, tx: &mut WriteTx<C>, decl: &OutboxDecl<T>, key: &Key, item: &T) -> Result<Posted, JobError> {
        let info = self.kind(decl.name())?;
        if !info.same(&decl.info()) {
            return Err(JobError::KindMismatch);
        }
        let table = self.outbox_table()?;
        let mut body: Vec<u8> = Vec::new();
        item.encode(&mut body);
        if body.len() > MAX_PARCEL_BYTES {
            return Err(JobError::PayloadTooLarge);
        }
        let now = self.now()?;
        let lookup = [Value::Text(String::from(info.name)), Value::Text(String::from(key.as_str()))];
        if let Some(row) = tx.get_by(table, 0, &lookup).map_err(from_db)? {
            let posted = Posted { parcel: row.id(), job: int_at(&row, O_JOB), deduped: true };
            self.log(JobEvent::Posted { kind: info.name, parcel: posted.parcel, job: posted.job, deduped: true });
            return Ok(posted);
        }
        let def = match tx.schema().entity(table) {
            Some(d) => d.clone(),
            None => return Err(JobError::TablesMissing),
        };
        let mut cs = Changeset::for_insert(&def);
        cs.put(O_KIND, Value::Text(String::from(info.name)));
        cs.put(O_KEY, Value::Text(String::from(key.as_str())));
        cs.put(O_BODY, Value::Blob(body));
        cs.put(O_JOB, Value::Int(0));
        cs.put(O_DELIVERED, Value::Int(0));
        cs.put(O_DELIVERED_AT, Value::Int(0));
        cs.put(O_POSTED_AT, Value::Int(now as i64));
        let valid = cs.validate().map_err(|_| JobError::BadRow)?;
        let parcel = tx.insert(&valid).map_err(from_db)?;
        let mut id_bytes: Vec<u8> = Vec::new();
        ParcelId(parcel).encode(&mut id_bytes);
        let enq = self.enqueue_bytes(tx, &info, &id_bytes, 0)?;
        let row = match tx.get(table, parcel).map_err(from_db)? {
            Some(r) => r,
            None => return Err(JobError::StoreFailed),
        };
        let mut link = Changeset::for_update(&row);
        link.put(O_JOB, Value::Int(enq.id()));
        let valid = link.validate().map_err(|_| JobError::BadRow)?;
        tx.update(&valid).map_err(from_db)?;
        self.log(JobEvent::Posted { kind: info.name, parcel, job: enq.id(), deduped: false });
        Ok(Posted { parcel, job: enq.id(), deduped: false })
    }

    /// Reads parcel `id` (its key, body and state), in a read transaction.
    pub(crate) fn load_parcel<B: Backend>(&self, db: &Db<B>, id: i64) -> Result<Option<Loaded>, JobError> {
        let table = self.outbox_table()?;
        let row = db.read(move |tx| tx.get(table, id)).map_err(from_db)?;
        let row = match row {
            Some(r) => r,
            None => return Ok(None),
        };
        let key = match Key::new(text_at(&row, O_KEY).as_bytes()) {
            Some(k) => k,
            None => return Ok(None),
        };
        let state = match state_of_row(&row) {
            Some(s) => s,
            None => return Ok(None),
        };
        Ok(Some(Loaded { key, body: blob_at(&row, O_BODY).to_vec(), state }))
    }

    /// Every parcel row, in id order.
    pub fn parcels<B: Backend>(&self, db: &Db<B>) -> Result<Vec<StoredParcel>, JobError> {
        let entity = self.outbox_table()?;
        let rows = db
            .read(move |tx| {
                tx.select(&Select { entity, filter: Filter::All, order: vec![(Col::Id, Dir::Asc)], limit: None, offset: 0 })
            })
            .map_err(from_db)?;
        let mut out = Vec::new();
        for row in rows.iter() {
            out.push(StoredParcel {
                id: row.id(),
                kind: String::from(text_at(row, O_KIND)),
                key: String::from(text_at(row, O_KEY)),
                job: int_at(row, O_JOB),
                delivered: int_at(row, O_DELIVERED) == 1,
                delivered_at: int_at(row, O_DELIVERED_AT) as u64,
                posted_at: int_at(row, O_POSTED_AT) as u64,
                bytes: blob_at(row, O_BODY).len(),
            });
        }
        Ok(out)
    }
}
