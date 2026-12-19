//! The in-memory reference backend (DESIGN.md 6.1).
//!
//! It interprets `Statement` directly and never calls `render`, so it is an independent
//! second implementation of the semantics that the SQL renderer encodes. Isolation models
//! SQLite in WAL mode: a `Write` transaction works on a private copy of the committed state
//! and publishes it at `commit`; a `Read` transaction pins the committed state at `begin`;
//! a second writer gets `Busy` at once (there is no busy timeout here).
//!
//! Every write statement is planned first and applied only when it cannot fail, so a failed
//! statement leaves no effects, inside or outside a transaction.

use std::cmp::Ordering;
use std::collections::{BTreeMap, BTreeSet};
use std::sync::{Arc, Mutex};

use db_query::{
    is_query, statement_check, Backend, Col, ConstraintKind, Connection, DbError, Dir, Filter,
    OpenMode, Outcome, Select, Statement, TxMode,
};
use db_schema::{
    check_holds, entity_check_name, field_check_name, field_conforms, unique_index_name,
    value_eq, CmpOp, EntityDef, FieldType, OnDelete, Schema, Value,
};

/// The name of the bookkeeping table, used only in error messages.
const META_TABLE: &str = "_cascabel_meta";

#[derive(Clone)]
struct MemTable {
    columns: Vec<String>,
    rows: BTreeMap<i64, Vec<Value>>,
    /// The AUTOINCREMENT high-water mark. It is transactional, as SQLite's `sqlite_sequence`
    /// is: a rolled-back insert does not advance it, a committed-then-deleted id is never reused.
    seq: i64,
}

#[derive(Clone)]
struct MemState {
    tables: BTreeMap<String, MemTable>,
    /// index name -> table name
    indexes: BTreeMap<String, String>,
    /// None: no meta table yet. Some(None): table, no row. Some(Some(body)): the row.
    meta: Option<Option<String>>,
}

impl MemState {
    fn new() -> MemState {
        MemState { tables: BTreeMap::new(), indexes: BTreeMap::new(), meta: None }
    }
}

struct Shared {
    committed: Arc<MemState>,
    writer: bool,
}

/// A database held in memory. Clones share one database.
pub struct MemBackend {
    shared: Arc<Mutex<Shared>>,
}

enum Tx {
    None,
    Read(Arc<MemState>),
    Write(MemState),
}

/// One connection to a `MemBackend`.
pub struct MemConn {
    shared: Arc<Mutex<Shared>>,
    mode: OpenMode,
    tx: Tx,
}

impl MemBackend {
    pub fn new() -> MemBackend {
        MemBackend {
            shared: Arc::new(Mutex::new(Shared { committed: Arc::new(MemState::new()), writer: false })),
        }
    }
}

impl Clone for MemBackend {
    fn clone(&self) -> MemBackend {
        MemBackend { shared: self.shared.clone() }
    }
}

impl Backend for MemBackend {
    type Conn = MemConn;
    fn connect(&self, mode: OpenMode) -> Result<MemConn, DbError> {
        Ok(MemConn { shared: self.shared.clone(), mode, tx: Tx::None })
    }
}

impl Drop for MemConn {
    fn drop(&mut self) {
        if let Tx::Write(_) = self.tx {
            let mut shared = self.shared.lock().unwrap();
            shared.writer = false;
        }
    }
}

fn misuse(text: &str) -> DbError {
    DbError::Misuse(text.to_string())
}

fn io(text: String) -> DbError {
    DbError::Io(text)
}

impl Connection for MemConn {
    fn execute(&mut self, schema: &Schema, statement: &Statement) -> Result<Outcome, DbError> {
        statement_check(schema, statement)?;
        if is_query(statement) {
            return Err(misuse("execute called with a query statement"));
        }
        if self.mode == OpenMode::ReadOnly {
            return Err(misuse("write statement on a read-only connection"));
        }
        match &mut self.tx {
            Tx::Read(_) => Err(misuse("write statement in a read transaction")),
            Tx::Write(state) => apply(state, schema, statement),
            Tx::None => {
                let mut shared = self.shared.lock().unwrap();
                if shared.writer {
                    return Err(DbError::Busy);
                }
                // Copies only if a reader still pins the committed state.
                let state = Arc::make_mut(&mut shared.committed);
                apply(state, schema, statement)
            }
        }
    }

    fn query(&mut self, schema: &Schema, statement: &Statement) -> Result<Vec<Vec<Value>>, DbError> {
        statement_check(schema, statement)?;
        if !is_query(statement) {
            return Err(misuse("query called with a statement that is not a query"));
        }
        match &self.tx {
            Tx::Read(state) => read(state, schema, statement),
            Tx::Write(state) => read(state, schema, statement),
            Tx::None => {
                let snapshot = self.shared.lock().unwrap().committed.clone();
                read(&snapshot, schema, statement)
            }
        }
    }

    fn begin(&mut self, mode: TxMode) -> Result<(), DbError> {
        if !matches!(self.tx, Tx::None) {
            return Err(misuse("begin inside a transaction"));
        }
        let mut shared = self.shared.lock().unwrap();
        match mode {
            TxMode::Read => {
                self.tx = Tx::Read(shared.committed.clone());
            }
            TxMode::Write => {
                if self.mode == OpenMode::ReadOnly {
                    return Err(misuse("write transaction on a read-only connection"));
                }
                if shared.writer {
                    return Err(DbError::Busy);
                }
                shared.writer = true;
                let copy: MemState = (*shared.committed).clone();
                self.tx = Tx::Write(copy);
            }
        }
        Ok(())
    }

    fn commit(&mut self) -> Result<(), DbError> {
        let tx = std::mem::replace(&mut self.tx, Tx::None);
        match tx {
            Tx::None => Err(misuse("commit outside a transaction")),
            Tx::Read(_) => Ok(()),
            Tx::Write(state) => {
                let mut shared = self.shared.lock().unwrap();
                shared.committed = Arc::new(state);
                shared.writer = false;
                Ok(())
            }
        }
    }

    fn rollback(&mut self) -> Result<(), DbError> {
        let tx = std::mem::replace(&mut self.tx, Tx::None);
        match tx {
            Tx::None => Err(misuse("rollback outside a transaction")),
            Tx::Read(_) => Ok(()),
            Tx::Write(_) => {
                let mut shared = self.shared.lock().unwrap();
                shared.writer = false;
                Ok(())
            }
        }
    }

    fn in_transaction(&self) -> bool {
        !matches!(self.tx, Tx::None)
    }
}

// ---------------------------------------------------------------------------------------------
// Reading

fn entity_of<'a>(schema: &'a Schema, entity: usize) -> Result<&'a EntityDef, DbError> {
    match schema.entity(entity) {
        Some(def) => Ok(&**def),
        None => Err(misuse("entity index out of range")),
    }
}

fn table_of<'a>(state: &'a MemState, def: &EntityDef) -> Result<&'a MemTable, DbError> {
    match state.tables.get(&def.name) {
        Some(table) => {
            if table.columns.len() != def.fields.len() {
                return Err(io(format!("table {} has {} columns, the schema {}", def.name, table.columns.len(), def.fields.len())));
            }
            Ok(table)
        }
        None => Err(io(format!("no such table: {}", def.name))),
    }
}

fn read(state: &MemState, schema: &Schema, statement: &Statement) -> Result<Vec<Vec<Value>>, DbError> {
    match statement {
        Statement::MetaGet => match &state.meta {
            Some(Some(body)) => Ok(vec![vec![Value::Text(body.clone())]]),
            _ => Ok(Vec::new()),
        },
        Statement::Count { entity, filter } => {
            let def = entity_of(schema, *entity)?;
            let table = table_of(state, def)?;
            let mut n: i64 = 0;
            for (id, values) in &table.rows {
                if filter_eval(filter, *id, values) == Some(true) {
                    n += 1;
                }
            }
            Ok(vec![vec![Value::Int(n)]])
        }
        Statement::Select(select) => select_rows(state, schema, select),
        _ => Err(misuse("not a query")),
    }
}

fn select_rows(state: &MemState, schema: &Schema, select: &Select) -> Result<Vec<Vec<Value>>, DbError> {
    let def = entity_of(schema, select.entity)?;
    let table = table_of(state, def)?;
    let mut hits: Vec<(i64, &Vec<Value>)> = Vec::new();
    for (id, values) in &table.rows {
        if filter_eval(&select.filter, *id, values) == Some(true) {
            hits.push((*id, values));
        }
    }
    // Stable sort over rows already in id order: the "id" ASC tiebreak comes for free,
    // but compare it explicitly anyway so the rule does not depend on the map's order.
    hits.sort_by(|a, b| {
        for (col, dir) in &select.order {
            let x = column_value(col, a.0, a.1);
            let y = column_value(col, b.0, b.1);
            let o = order_values(&x, &y);
            let o = match dir {
                Dir::Asc => o,
                Dir::Desc => o.reverse(),
            };
            if o != Ordering::Equal {
                return o;
            }
        }
        a.0.cmp(&b.0)
    });
    let skip = usize::try_from(select.offset).unwrap_or(usize::MAX);
    let take = match select.limit {
        Some(limit) => usize::try_from(limit).unwrap_or(usize::MAX),
        None => usize::MAX,
    };
    let mut out = Vec::new();
    for (id, values) in hits.into_iter().skip(skip).take(take) {
        let mut row = Vec::with_capacity(values.len() + 1);
        row.push(Value::Int(id));
        for v in values {
            row.push(v.clone());
        }
        out.push(row);
    }
    Ok(out)
}

fn column_value(col: &Col, id: i64, values: &[Value]) -> Value {
    match col {
        Col::Id => Value::Int(id),
        Col::Field(i) => match values.get(*i) {
            Some(v) => v.clone(),
            None => Value::Null,
        },
    }
}

/// SQLite's storage-class order: NULL < INTEGER, REAL < TEXT < BLOB.
fn class_rank(v: &Value) -> u8 {
    match v {
        Value::Null => 0,
        Value::Int(_) | Value::Real(_) => 1,
        Value::Text(_) => 2,
        Value::Blob(_) => 3,
    }
}

/// Total order for ORDER BY: Null first, numbers numerically, text and blobs bytewise.
fn order_values(a: &Value, b: &Value) -> Ordering {
    match (a, b) {
        (Value::Int(x), Value::Int(y)) => x.cmp(y),
        (Value::Real(x), Value::Real(y)) => x.partial_cmp(y).unwrap_or(Ordering::Equal),
        (Value::Int(x), Value::Real(y)) => (*x as f64).partial_cmp(y).unwrap_or(Ordering::Equal),
        (Value::Real(x), Value::Int(y)) => x.partial_cmp(&(*y as f64)).unwrap_or(Ordering::Equal),
        (Value::Text(x), Value::Text(y)) => x.as_bytes().cmp(y.as_bytes()),
        (Value::Blob(x), Value::Blob(y)) => x.as_slice().cmp(y.as_slice()),
        _ => class_rank(a).cmp(&class_rank(b)),
    }
}

/// A comparison as SQL makes it: unknown when either side is Null.
fn compare(a: &Value, op: CmpOp, b: &Value) -> Option<bool> {
    if matches!(a, Value::Null) || matches!(b, Value::Null) {
        return None;
    }
    let o = order_values(a, b);
    Some(match op {
        CmpOp::Eq => o == Ordering::Equal,
        CmpOp::Ne => o != Ordering::Equal,
        CmpOp::Lt => o == Ordering::Less,
        CmpOp::Le => o != Ordering::Greater,
        CmpOp::Gt => o == Ordering::Greater,
        CmpOp::Ge => o != Ordering::Less,
    })
}

/// SQL three-valued evaluation of a filter over one row (DESIGN 4.3, 5.2).
fn filter_eval(filter: &Filter, id: i64, values: &[Value]) -> Option<bool> {
    match filter {
        Filter::All => Some(true),
        Filter::Cmp { col, op, value } => compare(&column_value(col, id, values), *op, value),
        Filter::In { col, values: list } => {
            let v = column_value(col, id, values);
            if matches!(v, Value::Null) {
                return None;
            }
            let mut unknown = false;
            for item in list {
                match compare(&v, CmpOp::Eq, item) {
                    Some(true) => return Some(true),
                    None => unknown = true,
                    Some(false) => {}
                }
            }
            if unknown { None } else { Some(false) }
        }
        Filter::IsNull(col) => Some(matches!(column_value(col, id, values), Value::Null)),
        Filter::NotNull(col) => Some(!matches!(column_value(col, id, values), Value::Null)),
        Filter::And(parts) => {
            let mut unknown = false;
            for part in parts {
                match filter_eval(part, id, values) {
                    Some(false) => return Some(false),
                    None => unknown = true,
                    Some(true) => {}
                }
            }
            if unknown { None } else { Some(true) }
        }
        Filter::Or(parts) => {
            let mut unknown = false;
            for part in parts {
                match filter_eval(part, id, values) {
                    Some(true) => return Some(true),
                    None => unknown = true,
                    Some(false) => {}
                }
            }
            if unknown { None } else { Some(false) }
        }
        Filter::Not(inner) => filter_eval(inner, id, values).map(|b| !b),
    }
}

// ---------------------------------------------------------------------------------------------
// Writing

fn constraint(kind: ConstraintKind, entity: &str, name: String) -> DbError {
    DbError::Constraint { kind, entity: entity.to_string(), name }
}

fn apply(state: &mut MemState, schema: &Schema, statement: &Statement) -> Result<Outcome, DbError> {
    let done = Outcome { changed: 0, last_id: 0 };
    match statement {
        Statement::CreateTable { entity } => {
            let def = entity_of(schema, *entity)?;
            if state.tables.contains_key(&def.name) {
                return Err(io(format!("table \"{}\" already exists", def.name)));
            }
            let columns = def.fields.iter().map(|f| f.name.clone()).collect();
            state.tables.insert(def.name.clone(), MemTable { columns, rows: BTreeMap::new(), seq: 0 });
            Ok(done)
        }
        Statement::CreateUnique { entity, unique } => {
            let def = entity_of(schema, *entity)?;
            let name = unique_index_name(def, *unique);
            if state.indexes.contains_key(&name) {
                return Err(io(format!("index {} already exists", name)));
            }
            let table = table_of(state, def)?;
            let fields = match def.uniques.get(*unique) {
                Some(u) => u.fields.clone(),
                None => return Err(misuse("unique index out of range")),
            };
            let rows: Vec<&Vec<Value>> = table.rows.values().collect();
            for i in 0..rows.len() {
                for j in (i + 1)..rows.len() {
                    if same_key(&fields, rows[i], rows[j]) {
                        return Err(constraint(ConstraintKind::Unique, &def.name, name));
                    }
                }
            }
            state.indexes.insert(name, def.name.clone());
            Ok(done)
        }
        Statement::CreateRefIndex { entity, field } => {
            let def = entity_of(schema, *entity)?;
            let name = db_schema::ref_index_name(def, *field);
            if state.indexes.contains_key(&name) {
                return Err(io(format!("index {} already exists", name)));
            }
            table_of(state, def)?;
            state.indexes.insert(name, def.name.clone());
            Ok(done)
        }
        Statement::AddColumn { entity, field } => add_column(state, schema, *entity, *field),
        Statement::DropTable { name } => {
            if state.tables.remove(name).is_none() {
                return Err(io(format!("no such table: {}", name)));
            }
            state.indexes.retain(|_, table| table != name);
            Ok(done)
        }
        Statement::DropIndex { name } => {
            if state.indexes.remove(name).is_none() {
                return Err(io(format!("no such index: {}", name)));
            }
            Ok(done)
        }
        Statement::MetaInit => {
            if state.meta.is_none() {
                state.meta = Some(None);
            }
            Ok(done)
        }
        Statement::MetaPut { body } => {
            if state.meta.is_none() {
                return Err(io(format!("no such table: {}", META_TABLE)));
            }
            state.meta = Some(Some(body.clone()));
            Ok(Outcome { changed: 1, last_id: 1 })
        }
        Statement::Insert { entity, values } => insert(state, schema, *entity, values),
        Statement::Update { entity, id, values } => update(state, schema, *entity, *id, values),
        Statement::Delete { entity, filter } => delete(state, schema, *entity, filter),
        Statement::MetaGet | Statement::Select(_) | Statement::Count { .. } => Err(misuse("not a write statement")),
    }
}

fn same_key(fields: &[usize], a: &[Value], b: &[Value]) -> bool {
    for f in fields {
        match (a.get(*f), b.get(*f)) {
            (Some(x), Some(y)) => {
                // NULLs are distinct in a UNIQUE index.
                if matches!(x, Value::Null) || !value_eq(x, y) {
                    return false;
                }
            }
            _ => return false,
        }
    }
    true
}

/// SQLite STRICT coerces an integer bound to a REAL column into a real.
fn normalize(def: &EntityDef, values: &[Value]) -> Vec<Value> {
    let mut out = Vec::with_capacity(values.len());
    for (field, value) in def.fields.iter().zip(values) {
        match (&field.ty, value) {
            (FieldType::Real, Value::Int(v)) => out.push(Value::Real(*v as f64)),
            _ => out.push(value.clone()),
        }
    }
    out
}

fn class_fits(ty: &FieldType, value: &Value) -> bool {
    match value {
        Value::Null => true,
        Value::Int(_) => matches!(ty, FieldType::Int { .. } | FieldType::Bool | FieldType::Ref { .. }),
        Value::Real(_) => matches!(ty, FieldType::Real),
        Value::Text(_) => matches!(ty, FieldType::Text { .. } | FieldType::Enum { .. }),
        Value::Blob(_) => matches!(ty, FieldType::Blob { .. }),
    }
}

/// Row constraints in SQLite's order: NOT NULL, then storage class, then each CHECK in
/// declaration order (field CHECKs, then entity checks).
fn row_constraints(def: &EntityDef, values: &[Value]) -> Result<(), DbError> {
    for (i, field) in def.fields.iter().enumerate() {
        if !field.nullable && matches!(values.get(i), Some(Value::Null) | None) {
            return Err(constraint(ConstraintKind::NotNull, &def.name, field.name.clone()));
        }
    }
    for (i, field) in def.fields.iter().enumerate() {
        if let Some(v) = values.get(i) {
            // A storage-class mismatch is reported as the field's CHECK (DESIGN deviation note
            // in README: SQLite reports it as SQLITE_CONSTRAINT_DATATYPE).
            if !class_fits(&field.ty, v) || !field_conforms(field, v) {
                return Err(constraint(ConstraintKind::Check, &def.name, field_check_name(def, i)));
            }
        }
    }
    for (i, check) in def.checks.iter().enumerate() {
        if !check_holds(&check.check, values) {
            return Err(constraint(ConstraintKind::Check, &def.name, entity_check_name(def, i)));
        }
    }
    Ok(())
}

fn unique_constraints(state: &MemState, def: &EntityDef, table: &MemTable, values: &[Value], own_id: Option<i64>) -> Result<(), DbError> {
    for (u, unique) in def.uniques.iter().enumerate() {
        let name = unique_index_name(def, u);
        if !state.indexes.contains_key(&name) {
            continue;
        }
        for (id, row) in &table.rows {
            if Some(*id) == own_id {
                continue;
            }
            if same_key(&unique.fields, values, row) {
                return Err(constraint(ConstraintKind::Unique, &def.name, name));
            }
        }
    }
    Ok(())
}

fn ref_constraints(state: &MemState, schema: &Schema, entity: usize, def: &EntityDef, values: &[Value], own_id: i64) -> Result<(), DbError> {
    for (i, field) in def.fields.iter().enumerate() {
        if let FieldType::Ref { entity: target_name, .. } = &field.ty {
            let target_id = match values.get(i) {
                Some(Value::Int(v)) => *v,
                _ => continue,
            };
            let self_ref = schema.ref_target(entity, i) == Some(entity);
            if self_ref && target_id == own_id {
                continue;
            }
            let exists = match state.tables.get(target_name) {
                Some(table) => table.rows.contains_key(&target_id),
                None => return Err(io(format!("no such table: {}", target_name))),
            };
            if !exists {
                return Err(constraint(ConstraintKind::ForeignKey, &def.name, String::new()));
            }
        }
    }
    Ok(())
}

fn insert(state: &mut MemState, schema: &Schema, entity: usize, values: &[Value]) -> Result<Outcome, DbError> {
    let def = entity_of(schema, entity)?;
    let values = normalize(def, values);
    let table = table_of(state, def)?;
    let max_id = match table.rows.keys().next_back() {
        Some(k) => *k,
        None => 0,
    };
    let base = if table.seq > max_id { table.seq } else { max_id };
    let id = match base.checked_add(1) {
        Some(id) => id,
        None => return Err(io("database or disk is full".to_string())),
    };
    row_constraints(def, &values)?;
    unique_constraints(state, def, table, &values, None)?;
    ref_constraints(state, schema, entity, def, &values, id)?;
    let table = match state.tables.get_mut(&def.name) {
        Some(t) => t,
        None => return Err(io(format!("no such table: {}", def.name))),
    };
    table.rows.insert(id, values);
    table.seq = id;
    Ok(Outcome { changed: 1, last_id: id })
}

fn update(state: &mut MemState, schema: &Schema, entity: usize, id: i64, values: &[Value]) -> Result<Outcome, DbError> {
    let def = entity_of(schema, entity)?;
    let values = normalize(def, values);
    let table = table_of(state, def)?;
    if !table.rows.contains_key(&id) {
        return Ok(Outcome { changed: 0, last_id: 0 });
    }
    row_constraints(def, &values)?;
    unique_constraints(state, def, table, &values, Some(id))?;
    ref_constraints(state, schema, entity, def, &values, id)?;
    let table = match state.tables.get_mut(&def.name) {
        Some(t) => t,
        None => return Err(io(format!("no such table: {}", def.name))),
    };
    table.rows.insert(id, values);
    Ok(Outcome { changed: 1, last_id: 0 })
}

fn delete(state: &mut MemState, schema: &Schema, entity: usize, filter: &Filter) -> Result<Outcome, DbError> {
    let def = entity_of(schema, entity)?;
    let table = table_of(state, def)?;
    let mut direct: Vec<i64> = Vec::new();
    for (id, values) in &table.rows {
        if filter_eval(filter, *id, values) == Some(true) {
            direct.push(*id);
        }
    }
    // Plan the foreign-key actions: (entity index, id) pairs to delete and to null.
    let mut doomed: BTreeSet<(usize, i64)> = BTreeSet::new();
    let mut work: Vec<(usize, i64)> = Vec::new();
    for id in &direct {
        doomed.insert((entity, *id));
        work.push((entity, *id));
    }
    let mut nulls: BTreeMap<(usize, i64), Vec<usize>> = BTreeMap::new();
    while let Some((parent, parent_id)) = work.pop() {
        for child in 0..schema.len() {
            let child_def = entity_of(schema, child)?;
            for (f, field) in child_def.fields.iter().enumerate() {
                let on_delete = match &field.ty {
                    FieldType::Ref { on_delete, .. } => *on_delete,
                    _ => continue,
                };
                if schema.ref_target(child, f) != Some(parent) {
                    continue;
                }
                let child_table = match state.tables.get(&child_def.name) {
                    Some(t) => t,
                    None => continue,
                };
                for (child_id, row) in &child_table.rows {
                    let points = matches!(row.get(f), Some(Value::Int(v)) if *v == parent_id);
                    if !points {
                        continue;
                    }
                    match on_delete {
                        OnDelete::Restrict => {
                            // A row that references only itself may go.
                            if !(child == parent && *child_id == parent_id) {
                                return Err(constraint(ConstraintKind::ForeignKey, &def.name, String::new()));
                            }
                        }
                        OnDelete::Cascade => {
                            if doomed.insert((child, *child_id)) {
                                work.push((child, *child_id));
                            }
                        }
                        OnDelete::SetNull => {
                            nulls.entry((child, *child_id)).or_insert_with(Vec::new).push(f);
                        }
                    }
                }
            }
        }
    }
    // A row that is nulled and survives must still satisfy its entity checks.
    let mut updates: Vec<(String, i64, Vec<Value>)> = Vec::new();
    for ((child, child_id), fields) in &nulls {
        if doomed.contains(&(*child, *child_id)) {
            continue;
        }
        let child_def = entity_of(schema, *child)?;
        let row = match state.tables.get(&child_def.name).and_then(|t| t.rows.get(child_id)) {
            Some(r) => r,
            None => continue,
        };
        let mut values = row.clone();
        for f in fields {
            if let Some(slot) = values.get_mut(*f) {
                *slot = Value::Null;
            }
        }
        row_constraints(child_def, &values)?;
        updates.push((child_def.name.clone(), *child_id, values));
    }
    // Apply: nothing below can fail.
    for (child, child_id) in &doomed {
        let child_def = entity_of(schema, *child)?;
        if let Some(t) = state.tables.get_mut(&child_def.name) {
            t.rows.remove(child_id);
        }
    }
    for (name, id, values) in updates {
        if let Some(t) = state.tables.get_mut(&name) {
            t.rows.insert(id, values);
        }
    }
    Ok(Outcome { changed: direct.len() as u64, last_id: 0 })
}

fn add_column(state: &mut MemState, schema: &Schema, entity: usize, field: usize) -> Result<Outcome, DbError> {
    let def = entity_of(schema, entity)?;
    let fdef = match def.fields.get(field) {
        Some(f) => f,
        None => return Err(misuse("field index out of range")),
    };
    if !fdef.nullable && fdef.default.is_none() {
        return Err(misuse("added column needs a default or must be nullable"));
    }
    if matches!(fdef.ty, FieldType::Ref { .. }) && !fdef.nullable {
        return Err(misuse("added reference column must be nullable"));
    }
    let table = match state.tables.get_mut(&def.name) {
        Some(t) => t,
        None => return Err(io(format!("no such table: {}", def.name))),
    };
    if table.columns.iter().any(|c| *c == fdef.name) {
        return Err(io(format!("duplicate column name: {}", fdef.name)));
    }
    if table.columns.len() != field {
        return Err(misuse("added column must be the entity's next field"));
    }
    let fill = match &fdef.default {
        Some(v) => v.clone(),
        None => Value::Null,
    };
    table.columns.push(fdef.name.clone());
    for row in table.rows.values_mut() {
        row.push(fill.clone());
    }
    Ok(Outcome { changed: 0, last_id: 0 })
}
