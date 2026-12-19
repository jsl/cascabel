//! The two entities (declared with db_schema) and the mapping between rows and the pure
//! model's `Account` and `Token`. Rows are read through `Row::get` (not the typed reads, whose
//! `requires` a shell cannot discharge); a row the model refuses (`restore` gives `None`) is
//! reported as `accounts.corrupt_row`, never guessed.

use cascabel_accounts::{Account, Purpose, Token, TokenState, MAX_COUNTER, MAX_LIFETIME, MAX_TIME, SELECTOR_BYTES};
use db_query::{Col, Connection, DbError, Filter, Select};
use db_runtime::WriteTx;
use db_schema::{entity_def_eq, Changeset, CmpOp, EntityDef, FieldDef, FieldType, OnDelete, Row, Schema, UniqueDef, Value};

// User fields.
pub const U_ADDRESS: usize = 0;
pub const U_PASSWORD: usize = 1;
pub const U_VERIFIED: usize = 2;
pub const U_EPOCH: usize = 3;
pub const U_VERIFY_SERIAL: usize = 4;
pub const U_RESET_SERIAL: usize = 5;
pub const U_CREATED_AT: usize = 6;

// Token fields.
pub const T_USER: usize = 0;
pub const T_PURPOSE: usize = 1;
pub const T_SELECTOR: usize = 2;
pub const T_HASH: usize = 3;
pub const T_EPOCH: usize = 4;
pub const T_SERIAL: usize = 5;
pub const T_STATE: usize = 6;
pub const T_ISSUED_AT: usize = 7;
pub const T_EXPIRES_AT: usize = 8;
pub const T_FINISHED_AT: usize = 9;

/// The longest stored address (RFC 5321's path limit).
pub const MAX_ADDRESS: usize = 254;
/// authz's stored password hash: hex of 53 bytes.
pub const PASSWORD_TEXT: usize = 106;

pub fn token_entity_name(user_entity: &str) -> String {
    format!("{}_token", user_entity)
}

fn field(name: &str, ty: FieldType, default: Option<Value>) -> FieldDef {
    FieldDef { name: String::from(name), ty, nullable: false, default }
}

fn int(name: &str, max: i64) -> FieldDef {
    field(name, FieldType::Int { min: 0, max }, Some(Value::Int(0)))
}

/// The user entity and its token entity; append both to the app's schema (beside the jobs
/// library's `entities()` and `outbox_entities()`). The app's own data about a user lives in
/// its own entity with a `Ref` to this one.
pub fn entities(user_entity: &str) -> Vec<EntityDef> {
    let counter = MAX_COUNTER as i64;
    let time = MAX_TIME as i64;
    vec![
        EntityDef {
            name: String::from(user_entity),
            fields: vec![
                field("address", FieldType::Text { min_len: 3, max_len: MAX_ADDRESS }, None),
                field("password", FieldType::Text { min_len: PASSWORD_TEXT, max_len: PASSWORD_TEXT }, None),
                int("verified", 1),
                int("epoch", counter),
                int("verify_serial", counter),
                int("reset_serial", counter),
                int("created_at", time),
            ],
            uniques: vec![UniqueDef { name: String::from("address"), fields: vec![U_ADDRESS] }],
            checks: Vec::new(),
        },
        EntityDef {
            name: token_entity_name(user_entity),
            fields: vec![
                field("user", FieldType::Ref { entity: String::from(user_entity), on_delete: OnDelete::Cascade }, None),
                int("purpose", 1),
                field("selector", FieldType::Text { min_len: 2 * SELECTOR_BYTES, max_len: 2 * SELECTOR_BYTES }, None),
                field("hash", FieldType::Blob { max_len: 32 }, None),
                int("epoch", counter),
                int("serial", counter),
                int("state", 3),
                int("issued_at", time),
                int("expires_at", time + MAX_LIFETIME as i64),
                int("finished_at", time),
            ],
            uniques: vec![UniqueDef { name: String::from("selector"), fields: vec![T_SELECTOR] }],
            checks: Vec::new(),
        },
    ]
}

/// Where the two entities are in `schema`, each checked to be exactly `entities()`.
pub fn locate(schema: &Schema, user_entity: &str) -> Option<(usize, usize)> {
    let wanted = entities(user_entity);
    let u = schema.find(user_entity)?;
    let t = schema.find(&token_entity_name(user_entity))?;
    let ok_u = schema.entity(u).map(|d| entity_def_eq(d, &wanted[0])).unwrap_or(false);
    let ok_t = schema.entity(t).map(|d| entity_def_eq(d, &wanted[1])).unwrap_or(false);
    if ok_u && ok_t {
        Some((u, t))
    } else {
        None
    }
}

pub fn purpose_code(p: Purpose) -> i64 {
    match p {
        Purpose::Verify => 0,
        Purpose::Reset => 1,
    }
}

fn purpose_of(v: i64) -> Option<Purpose> {
    match v {
        0 => Some(Purpose::Verify),
        1 => Some(Purpose::Reset),
        _ => None,
    }
}

pub fn state_code(s: TokenState) -> i64 {
    match s {
        TokenState::Issued => 0,
        TokenState::Used => 1,
        TokenState::Expired => 2,
        TokenState::Superseded => 3,
    }
}

fn state_of(v: i64) -> Option<TokenState> {
    match v {
        0 => Some(TokenState::Issued),
        1 => Some(TokenState::Used),
        2 => Some(TokenState::Expired),
        3 => Some(TokenState::Superseded),
        _ => None,
    }
}

pub fn int_at(row: &Row, i: usize) -> Option<i64> {
    match row.get(i) {
        Some(Value::Int(v)) => Some(*v),
        _ => None,
    }
}

pub fn text_at(row: &Row, i: usize) -> Option<String> {
    match row.get(i) {
        Some(Value::Text(v)) => Some(v.clone()),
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

/// A user row as the model's `Account`.
pub fn account_of(row: &Row) -> Option<Account> {
    let verified = match int_at(row, U_VERIFIED)? {
        0 => false,
        1 => true,
        _ => return None,
    };
    Account::restore(
        row.id() as u64,
        verified,
        nonneg(int_at(row, U_EPOCH))?,
        nonneg(int_at(row, U_VERIFY_SERIAL))?,
        nonneg(int_at(row, U_RESET_SERIAL))?,
    )
}

/// A token row as the model's `Token`.
pub fn token_of(row: &Row) -> Option<Token> {
    Token::restore(
        purpose_of(int_at(row, T_PURPOSE)?)?,
        nonneg(int_at(row, T_USER))?,
        nonneg(int_at(row, T_EPOCH))?,
        nonneg(int_at(row, T_SERIAL))?,
        state_of(int_at(row, T_STATE)?)?,
        nonneg(int_at(row, T_EXPIRES_AT))?,
    )
}

fn invalid(e: Vec<db_schema::Issue>) -> DbError {
    DbError::Invalid(e)
}

/// Writes the model's account back to its row (verified, epoch, serials; nothing else).
pub fn store_account<C: Connection>(tx: &mut WriteTx<C>, row: &Row, account: &Account, password: Option<&[u8]>) -> Result<(), DbError> {
    let mut cs = Changeset::for_update(row);
    cs.put(U_VERIFIED, Value::Int(if account.verified() { 1 } else { 0 }));
    cs.put(U_EPOCH, Value::Int(account.epoch() as i64));
    cs.put(U_VERIFY_SERIAL, Value::Int(account.verify_serial() as i64));
    cs.put(U_RESET_SERIAL, Value::Int(account.reset_serial() as i64));
    if let Some(p) = password {
        cs.put(U_PASSWORD, Value::Text(String::from_utf8_lossy(p).to_string()));
    }
    tx.update(&cs.validate().map_err(invalid)?)
}

/// Writes a token's new state (and when it ended) back to its row.
pub fn store_token_state<C: Connection>(tx: &mut WriteTx<C>, row: &Row, state: TokenState, now: u64) -> Result<(), DbError> {
    let mut cs = Changeset::for_update(row);
    cs.put(T_STATE, Value::Int(state_code(state)));
    if state != TokenState::Issued {
        cs.put(T_FINISHED_AT, Value::Int(now as i64));
    }
    tx.update(&cs.validate().map_err(invalid)?)
}

/// Inserts a token row.
pub fn insert_token<C: Connection>(
    tx: &mut WriteTx<C>,
    entity: usize,
    token: &Token,
    selector_hex: &str,
    hash: &[u8],
    now: u64,
) -> Result<i64, DbError> {
    let def = match tx.schema().entity(entity) {
        Some(d) => d.clone(),
        None => return Err(DbError::Misuse(String::from("accounts: token entity"))),
    };
    let mut cs = Changeset::for_insert(&def);
    cs.put(T_USER, Value::Int(token.user() as i64));
    cs.put(T_PURPOSE, Value::Int(purpose_code(token.purpose())));
    cs.put(T_SELECTOR, Value::Text(String::from(selector_hex)));
    cs.put(T_HASH, Value::Blob(hash.to_vec()));
    cs.put(T_EPOCH, Value::Int(token.epoch() as i64));
    cs.put(T_SERIAL, Value::Int(token.serial() as i64));
    cs.put(T_STATE, Value::Int(state_code(token.state())));
    cs.put(T_ISSUED_AT, Value::Int(now as i64));
    cs.put(T_EXPIRES_AT, Value::Int(token.expires_at() as i64));
    tx.insert(&cs.validate().map_err(invalid)?)
}

/// Marks superseded every still-issued token row of `user` (of `purpose`, or of both when
/// `None`). The model already makes them unusable (their serial or epoch is no longer
/// current); this keeps the rows honest. Returns how many changed.
pub fn supersede_rows<C: Connection>(
    tx: &mut WriteTx<C>,
    entity: usize,
    user: i64,
    purpose: Option<Purpose>,
    now: u64,
) -> Result<u64, DbError> {
    let mut parts = vec![
        Filter::Cmp { col: Col::Field(T_USER), op: CmpOp::Eq, value: Value::Int(user) },
        Filter::Cmp { col: Col::Field(T_STATE), op: CmpOp::Eq, value: Value::Int(state_code(TokenState::Issued)) },
    ];
    if let Some(p) = purpose {
        parts.push(Filter::Cmp { col: Col::Field(T_PURPOSE), op: CmpOp::Eq, value: Value::Int(purpose_code(p)) });
    }
    let rows = tx.select(&Select { entity, filter: Filter::And(parts), order: Vec::new(), limit: None, offset: 0 })?;
    let mut n = 0;
    for row in rows.iter() {
        if let Some(t) = token_of(row) {
            store_token_state(tx, row, t.superseded().state(), now)?;
            n += 1;
        }
    }
    Ok(n)
}
