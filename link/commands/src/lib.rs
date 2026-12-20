//! One durable receipt per scoped command. A pending receipt is also the effect intent.
use cascabel_authz::{Allowed, Policy, Rule, ANY_ROLE};
use cascabel_command::{CommandError, ScopedDb, ScopedRead, ScopedWrite, Table};
use db_query::{Backend, Col, Connection, DbError, Dir, Filter, Select};
use db_runtime::Db;
use db_schema::{entity_def_eq, Changeset, CmpOp, EntityDef, FieldDef, FieldType, Row, UniqueDef, Value};

const RECEIPT: &str = "cascabel_receipt";
const ACCOUNT: usize = 0;
const OWNER: usize = 1;
const OP: usize = 2;
const KEY: usize = 3;
const INPUT: usize = 4;
const OUTPUT: usize = 5;
const EFFECT: usize = 6;
const PENDING: usize = 7;
const LIMIT: usize = 65536;

fn field(name: &str, ty: FieldType) -> FieldDef {
    FieldDef { name: name.to_string(), ty, default: None, nullable: false }
}

/// Append this entity last. Never recycle its IDs while a receiver remembers delivery keys.
///
/// Field length bounds are measured in UTF-8 **bytes** (not Unicode scalar values):
/// `operation` and `request_key` are `1..=128` bytes; `canonical_input`, `outcome`,
/// and `effect` are `0..=65536` bytes.
pub fn receipt_entity() -> EntityDef {
    let positive = FieldType::Int { min: 1, max: i64::MAX };
    let blob = FieldType::Blob { max_len: LIMIT };
    EntityDef {
        name: RECEIPT.to_string(),
        fields: vec![
            field("account", positive.clone()), field("principal", positive),
            field("operation", FieldType::Text { min_len: 1, max_len: 128 }),
            field("request_key", FieldType::Text { min_len: 1, max_len: 128 }),
            field("canonical_input", blob.clone()), field("outcome", blob.clone()),
            field("effect", blob), field("pending", FieldType::Bool),
        ],
        uniques: vec![UniqueDef { name: "request".to_string(), fields: vec![ACCOUNT, OWNER, OP, KEY] }],
        checks: Vec::new(),
    }
}

pub struct Commands<B: Backend> {
    store: ScopedDb<B>,
    receipts: usize,
}

/// Retain only in the trusted delivery worker.
pub struct Relay<B: Backend> {
    db: Db<B>,
    receipts: usize,
}

pub struct Intent {
    pub id: i64,
    pub account: i64,
    pub principal: i64,
    pub operation: String,
    pub body: Vec<u8>,
}

pub struct Outcome {
    pub bytes: Vec<u8>,
    pub effect: Option<Vec<u8>>,
}

pub struct Reply {
    pub receipt: i64,
    pub bytes: Vec<u8>,
    pub replayed: bool,
}

pub enum Failure<E> {
    Conflict,
    Refused(E),
    Database(DbError),
}

fn invalid(message: &str) -> DbError { DbError::Misuse(message.to_string()) }

fn corrupt() -> DbError { DbError::Corrupt("invalid command receipt".to_string()) }

fn blob(row: &Row, i: usize) -> Result<Vec<u8>, DbError> {
    match row.get(i) {
        Some(Value::Blob(b)) => Ok(b.clone()),
        _ => Err(corrupt()),
    }
}

fn number(row: &Row, i: usize) -> Result<i64, DbError> {
    match row.get(i) {
        Some(Value::Int(n)) => Ok(*n),
        _ => Err(corrupt()),
    }
}

/// The domain cannot inspect the receipt table, even during reauthorization.
pub struct View<'a, 'db, C: Connection> {
    tx: ScopedRead<'a, 'db, C>,
    end: usize,
}

fn application(entity: usize, end: usize) -> Result<(), DbError> {
    if entity >= end { Err(invalid("reserved entity")) } else { Ok(()) }
}

impl<'a, 'db, C: Connection> View<'a, 'db, C> {
    pub fn get(&mut self, entity: usize, id: i64) -> Result<Option<Row>, DbError> {
        application(entity, self.end)?;
        self.tx.get(entity, id)
    }

    pub fn get_by(&mut self, entity: usize, unique: usize, key: &[Value]) -> Result<Option<Row>, DbError> {
        application(entity, self.end)?;
        self.tx.get_by(entity, unique, key)
    }

    pub fn count(&mut self, entity: usize, filter: Filter) -> Result<u64, DbError> {
        application(entity, self.end)?;
        self.tx.count(entity, filter)
    }

    pub fn select(&mut self, query: Select) -> Result<Vec<Row>, DbError> {
        application(query.entity, self.end)?;
        self.tx.select(query)
    }

    pub fn referencing(&mut self, entity: usize, field: usize, id: i64) -> Result<Vec<Row>, DbError> {
        application(entity, self.end)?;
        self.tx.referencing(entity, field, id)
    }
}

/// Restrict writes to the application prefix. Receipt fields are framework-owned.
pub struct Changes<'a, 'b, 'db, C: Connection> {
    tx: &'a mut ScopedWrite<'b, 'db, C>,
    end: usize,
}

impl<'a, 'b, 'db, C: Connection> Changes<'a, 'b, 'db, C> {
    pub fn read(&mut self) -> View<'_, 'db, C> {
        View { tx: self.tx.read(), end: self.end }
    }

    pub fn insert(&mut self, entity: usize, fields: &[(usize, Value)]) -> Result<i64, DbError> {
        application(entity, self.end)?;
        self.tx.insert(entity, fields)
    }

    pub fn update(&mut self, entity: usize, id: i64, fields: &[(usize, Value)]) -> Result<(), DbError> {
        application(entity, self.end)?;
        self.tx.update(entity, id, fields)
    }

    pub fn delete(&mut self, entity: usize, id: i64) -> Result<bool, DbError> {
        application(entity, self.end)?;
        self.tx.delete(entity, id)
    }
}

pub fn bind<B: Backend>(db: Db<B>, policy: Policy, mut tables: Vec<Table>) -> Result<(Commands<B>, Relay<B>), String> {
    let mut db = db;
    let receipts = tables.len();
    let schema = db.schema();
    if schema.len() != receipts + 1 || !matches!(schema.entity(receipts), Some(d) if entity_def_eq(d, &receipt_entity())) {
        return Err("expected receipt_entity() after the application tables".to_string());
    }
    // Reserve resource 255. The secure builder numbers resources 0..254.
    for i in 0..receipts {
        let def = schema.entity(i).ok_or_else(|| "missing entity".to_string())?;
        for field in 0..def.fields.len() {
            if schema.ref_target(i, field) == Some(receipts) {
                return Err("application references a reserved table".to_string());
            }
        }
    }
    let mut rules = policy.rules().to_vec();
    if rules.iter().any(|r| r.resource == 255) || tables.iter().any(|t| t.resource == 255) {
        return Err("resource 255 is reserved for command receipts".to_string());
    }
    rules.push(Rule { resource: 255, action: 0, role: ANY_ROLE, owner_only: true });
    rules.push(Rule { resource: 255, action: 1, role: ANY_ROLE, owner_only: false });
    tables.push(Table { entity: RECEIPT, account: "account", owner: Some("principal"), resource: 255,
                        read: 0, create: 1, update: 2, delete: 3 });
    // The scoped store and the relay each get their own write handle on the one pool.
    let store = ScopedDb::new(db.split(), Policy::new(rules), tables)?;
    Ok((Commands { store, receipts }, Relay { db, receipts }))
}

impl<B: Backend> Commands<B> {
    /// Re-check current authorization inside every attempt, including a cached reply.
    /// The caller supplies versioned operation names and canonical, non-secret input bytes.
    ///
    /// Identity and input bounds are checked in UTF-8 **bytes** (not characters):
    /// `name` must be `1..=64` bytes, `key` must be `1..=128` bytes, and `input` must be
    /// `0..=65536` bytes. On baseline, any violation returns
    /// `Failure::Database(DbError::Misuse("invalid request identity or size"))` before
    /// opening a transaction; validate client-supplied keys at the input boundary so
    /// input mistakes do not surface as internal database failures.
    pub fn execute<E, A, F>(&mut self, allowed: &Allowed, name: &'static str, key: &str,
                            input: Vec<u8>, authorize: A, apply: F) -> Result<Reply, Failure<E>>
    where
        E: Send + 'static,
        A: Fn(&mut View<B::Conn>) -> Result<(), CommandError<E>> + Send + 'static,
        F: Fn(&mut Changes<B::Conn>, &[u8]) -> Result<Outcome, CommandError<E>> + Send + 'static,
    {
        if name.is_empty() || name.len() > 64 || key.is_empty() || key.len() > 128 || input.len() > LIMIT {
            return Err(Failure::Database(invalid("invalid request identity or size")));
        }
        let id = allowed.target();
        let operation = format!("{}:{}:{}:{}", id.resource, id.action, id.object, name);
        let account = allowed.subject().account() as i64;
        let principal = allowed.subject().principal() as i64;
        let receipts = self.receipts;
        let key = key.to_string();
        let result = self.store.command(allowed, move |tx| {
            authorize(&mut View { tx: tx.read(), end: receipts })?;
            let identity = [Value::Int(account), Value::Int(principal),
                            Value::Text(operation.clone()), Value::Text(key.clone())];
            if let Some(row) = tx.read().get_by(receipts, 0, &identity)? {
                if blob(&row, INPUT)? != input { return Ok(None); }
                return Ok(Some(Reply { receipt: row.id(), bytes: blob(&row, OUTPUT)?, replayed: true }));
            }
            let value = apply(&mut Changes { tx, end: receipts }, &input)?;
            let pending = value.effect.is_some();
            let receipt = tx.insert(receipts, &[
                (OP, identity[2].clone()), (KEY, identity[3].clone()), (INPUT, Value::Blob(input.clone())),
                (OUTPUT, Value::Blob(value.bytes.clone())),
                (EFFECT, Value::Blob(value.effect.unwrap_or_default())),
                (PENDING, Value::Int(if pending { 1 } else { 0 })),
            ])?;
            Ok(Some(Reply { receipt, bytes: value.bytes, replayed: false }))
        });
        match result {
            Ok(Some(reply)) => Ok(reply),
            Ok(None) => Err(Failure::Conflict),
            Err(CommandError::Refused(reason)) => Err(Failure::Refused(reason)),
            Err(CommandError::Database(e)) => Err(Failure::Database(e)),
        }
    }
}

impl<B: Backend> Relay<B> {
    /// One worker per store. Acknowledge only after the receiver durably accepts
    /// the intent. A crash in between repeats the same receipt ID and bytes.
    pub fn forward_one<F>(&mut self, send: F) -> Result<Option<i64>, DbError>
    where F: FnOnce(Intent) -> Result<(), DbError> {
        let entity = self.receipts;
        let first = self.db.read(move |tx| {
            let filter = Filter::Cmp { col: Col::Field(PENDING), op: CmpOp::Eq, value: Value::Int(1) };
            let query = Select { entity, filter, order: vec![(Col::Id, Dir::Asc)], limit: Some(1), offset: 0 };
            Ok(tx.select(&query)?.into_iter().next())
        })?;
        let row = match first { Some(r) => r, None => return Ok(None) };
        let id = row.id();
        let operation = match row.get(OP) {
            Some(Value::Text(value)) => value.clone(),
            _ => return Err(corrupt()),
        };
        send(Intent { id, account: number(&row, ACCOUNT)?, principal: number(&row, OWNER)?,
                      operation, body: blob(&row, EFFECT)? })?;
        self.db.transaction(move |tx| {
            let current = tx.get(entity, id)?.ok_or(DbError::NotFound)?;
            let mut changes = Changeset::for_update(&current);
            changes.put(PENDING, Value::Int(0));
            tx.update(&changes.validate().map_err(DbError::Invalid)?)?;
            Ok(Some(id))
        })
    }
}
