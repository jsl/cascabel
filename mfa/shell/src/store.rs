//! The one entity (`<user entity>_mfa`, one row per user who ever enrolled) and the mapping
//! between rows and the pure model's `Factor` and `Recovery`. A row the model refuses
//! (`restore` gives `None`) is `mfa.corrupt_row`, never guessed.

use cascabel_mfa::{Factor, Recovery, MAX_COUNTER, MAX_TIME, RECOVERY_CODES, RECOVERY_HASH};
use db_query::{Connection, DbError};
use db_runtime::WriteTx;
use db_schema::{entity_def_eq, Changeset, EntityDef, FieldDef, FieldType, OnDelete, Row, Schema, UniqueDef, Value};

pub const F_USER: usize = 0;
pub const F_ACTIVE: usize = 1;
pub const F_GENERATION: usize = 2;
pub const F_PENDING: usize = 3;
pub const F_SERIAL: usize = 4;
pub const F_USED: usize = 5;
pub const F_LAST: usize = 6;
pub const F_CHALLENGE: usize = 7;
pub const F_SECRET: usize = 8;
pub const F_PENDING_SECRET: usize = 9;
pub const F_RECOVERY_GENERATION: usize = 10;
pub const F_RECOVERY_SPENT: usize = 11;
pub const F_RECOVERY_HASHES: usize = 12;

/// A sealed secret: 24-byte nonce, at most 64 bytes, 16-byte tag.
pub const SEALED_MAX: usize = 24 + 64 + 16;

pub fn entity_name(user_entity: &str) -> String {
    format!("{}_mfa", user_entity)
}

fn field(name: &str, ty: FieldType, default: Option<Value>) -> FieldDef {
    FieldDef { name: String::from(name), ty, nullable: false, default }
}

fn int(name: &str, max: i64) -> FieldDef {
    field(name, FieldType::Int { min: 0, max }, Some(Value::Int(0)))
}

fn blob(name: &str, max: usize) -> FieldDef {
    field(name, FieldType::Blob { max_len: max }, None)
}

/// The entity to append to the app's schema (beside the user entity it refers to).
pub fn entities(user_entity: &str) -> Vec<EntityDef> {
    let counter = MAX_COUNTER as i64;
    vec![EntityDef {
        name: entity_name(user_entity),
        fields: vec![
            field("user", FieldType::Ref { entity: String::from(user_entity), on_delete: OnDelete::Cascade }, None),
            int("active", 1),
            int("generation", counter),
            int("pending", 1),
            int("serial", counter),
            int("used", 1),
            int("last", MAX_TIME as i64),
            int("challenge", counter),
            blob("secret", SEALED_MAX),
            blob("pending_secret", SEALED_MAX),
            int("recovery_generation", counter),
            int("recovery_spent", (1 << RECOVERY_CODES) - 1),
            blob("recovery_hashes", RECOVERY_CODES * RECOVERY_HASH),
        ],
        uniques: vec![UniqueDef { name: String::from("user"), fields: vec![F_USER] }],
        checks: Vec::new(),
    }]
}

/// Where the entity is in `schema`, checked to be exactly `entities()`.
pub fn locate(schema: &Schema, user_entity: &str) -> Option<usize> {
    let wanted = entities(user_entity);
    let e = schema.find(&entity_name(user_entity))?;
    if schema.entity(e).map(|d| entity_def_eq(d, &wanted[0])).unwrap_or(false) {
        Some(e)
    } else {
        None
    }
}

pub fn int_at(row: &Row, i: usize) -> Option<i64> {
    match row.get(i) {
        Some(Value::Int(v)) => Some(*v),
        _ => None,
    }
}

pub fn blob_at(row: &Row, i: usize) -> Option<Vec<u8>> {
    match row.get(i) {
        Some(Value::Blob(v)) => Some(v.clone()),
        _ => None,
    }
}

fn nonneg(v: Option<i64>) -> Option<u64> {
    match v {
        Some(n) if n >= 0 => Some(n as u64),
        _ => None,
    }
}

fn flag(v: Option<i64>) -> Option<bool> {
    match v {
        Some(0) => Some(false),
        Some(1) => Some(true),
        _ => None,
    }
}

/// A row as the model's `Factor`.
pub fn factor_of(row: &Row, user: u64) -> Option<Factor> {
    Factor::restore(
        user,
        flag(int_at(row, F_ACTIVE))?,
        nonneg(int_at(row, F_GENERATION))?,
        flag(int_at(row, F_PENDING))?,
        nonneg(int_at(row, F_SERIAL))?,
        flag(int_at(row, F_USED))?,
        nonneg(int_at(row, F_LAST))?,
        nonneg(int_at(row, F_CHALLENGE))?,
    )
}

/// A row as the model's `Recovery`.
pub fn recovery_of(row: &Row, user: u64) -> Option<Recovery> {
    let bits = nonneg(int_at(row, F_RECOVERY_SPENT))?;
    let mut spent = [false; 10];
    for (i, s) in spent.iter_mut().enumerate() {
        *s = (bits >> i) & 1 == 1;
    }
    Recovery::restore(user, nonneg(int_at(row, F_RECOVERY_GENERATION))?, spent)
}

fn spent_bits(r: &Recovery) -> i64 {
    let mut bits: i64 = 0;
    for (i, s) in r.spent().iter().enumerate() {
        if *s {
            bits |= 1 << i;
        }
    }
    bits
}

fn invalid(e: Vec<db_schema::Issue>) -> DbError {
    DbError::Invalid(e)
}

/// What to write besides the model: each `Some` replaces that column.
pub struct Blobs<'a> {
    pub secret: Option<&'a [u8]>,
    pub pending_secret: Option<&'a [u8]>,
    pub recovery_hashes: Option<&'a [u8]>,
}

impl<'a> Blobs<'a> {
    pub fn none() -> Blobs<'a> {
        Blobs { secret: None, pending_secret: None, recovery_hashes: None }
    }
}

fn put_model(cs: &mut Changeset, f: &Factor, r: &Recovery, blobs: &Blobs) {
    cs.put(F_ACTIVE, Value::Int(f.active() as i64));
    cs.put(F_GENERATION, Value::Int(f.generation() as i64));
    cs.put(F_PENDING, Value::Int(f.pending() as i64));
    cs.put(F_SERIAL, Value::Int(f.serial() as i64));
    cs.put(F_USED, Value::Int(f.used() as i64));
    cs.put(F_LAST, Value::Int(f.last() as i64));
    cs.put(F_CHALLENGE, Value::Int(f.challenge() as i64));
    cs.put(F_RECOVERY_GENERATION, Value::Int(r.generation() as i64));
    cs.put(F_RECOVERY_SPENT, Value::Int(spent_bits(r)));
    if let Some(b) = blobs.secret {
        cs.put(F_SECRET, Value::Blob(b.to_vec()));
    }
    if let Some(b) = blobs.pending_secret {
        cs.put(F_PENDING_SECRET, Value::Blob(b.to_vec()));
    }
    if let Some(b) = blobs.recovery_hashes {
        cs.put(F_RECOVERY_HASHES, Value::Blob(b.to_vec()));
    }
}

/// Writes the model (and any replaced blob) to the user's row, inserting it the first time.
pub fn save<C: Connection>(tx: &mut WriteTx<C>, entity: usize, row: Option<&Row>, user: u64, f: &Factor, r: &Recovery, blobs: &Blobs) -> Result<(), DbError> {
    match row {
        Some(row) => {
            let mut cs = Changeset::for_update(row);
            put_model(&mut cs, f, r, blobs);
            tx.update(&cs.validate().map_err(invalid)?)
        }
        None => {
            let def = match tx.schema().entity(entity) {
                Some(d) => d.clone(),
                None => return Err(DbError::Misuse(String::from("mfa: entity"))),
            };
            let mut cs = Changeset::for_insert(&def);
            cs.put(F_USER, Value::Int(user as i64));
            for f in [F_SECRET, F_PENDING_SECRET, F_RECOVERY_HASHES] {
                cs.put(f, Value::Blob(Vec::new()));
            }
            put_model(&mut cs, f, r, blobs);
            tx.insert(&cs.validate().map_err(invalid)?).map(|_| ())
        }
    }
}
