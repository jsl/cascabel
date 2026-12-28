//! Generic entity operations over any `Connection` (DESIGN.md 5.5). Rust dialect: no contracts.
//!
//! Writes are built only from a `ValidRow`, reads come back only through `row_check`, so the
//! `Row` invariant holds for every row this module returns. Uniqueness and references are never
//! checked by reading first: the database's constraints decide, and their errors are mapped to
//! `Invalid(issues)` here.

use std::sync::Arc;

use db_schema::{row_check, EntityDef, FieldType, Issue, IssueCode, Row, Schema, Target, ValidRow, Value};

use crate::ast::{by_id, by_ref, by_unique, Col, Filter, Select, Statement};
use crate::backend::Connection;
use crate::error::{describe, ConstraintKind, DbError};
use crate::migrate::{diff, entity_eq, policy_check, step_statement, MigratePolicy, Step};

/// A store-level rule, checked inside the write transaction before commit. It is trusted code: it
/// gets the connection, and must not begin, commit or roll back. If it does, what the pool reports
/// about the outcome of the transaction no longer holds.
pub struct StoreRule<C: Connection> {
    pub name: String,
    pub holds: fn(&mut C, &Schema) -> Result<bool, DbError>,
}

impl<C: Connection> Clone for StoreRule<C> {
    fn clone(&self) -> StoreRule<C> {
        StoreRule { name: self.name.clone(), holds: self.holds }
    }
}

fn misuse(text: &str) -> DbError {
    DbError::Misuse(text.to_string())
}

/// The schema index of a row's entity. The row's definition must be the schema's own (the same
/// `Arc`, or structurally equal), so a row validated against another schema version is refused.
fn entity_of(schema: &Schema, def: &Arc<EntityDef>) -> Result<usize, DbError> {
    let index = match schema.find(&def.name) {
        Some(i) => i,
        None => return Err(misuse("row entity is not in the schema")),
    };
    match schema.entity(index) {
        Some(own) if Arc::ptr_eq(own, def) || entity_eq(own, def) => Ok(index),
        _ => Err(misuse("row entity differs from the schema's definition")),
    }
}

fn def_at(schema: &Schema, entity: usize) -> Result<&Arc<EntityDef>, DbError> {
    match schema.entity(entity) {
        Some(d) => Ok(d),
        None => Err(misuse("entity index out of range")),
    }
}

/// DESIGN.md 5.5: constraint errors become issues; everything else passes through.
fn map_constraint(schema: &Schema, entity: usize, error: DbError, deleting: bool) -> DbError {
    let (kind, table, name) = match &error {
        DbError::Constraint { kind, entity, name } => (*kind, entity.clone(), name.clone()),
        _ => return error,
    };
    let def = match schema.find(&table).and_then(|i| schema.entity(i)).or_else(|| schema.entity(entity)) {
        Some(d) => d,
        None => return error,
    };
    let issue = match kind {
        ConstraintKind::Unique => {
            let mut found = None;
            for (u, unique) in def.uniques.iter().enumerate() {
                if db_schema::unique_index_name(def, u) == name {
                    found = Some(unique);
                }
            }
            match found {
                Some(unique) => {
                    let target = if unique.fields.len() == 1 { Target::Field(unique.fields[0]) } else { Target::Base };
                    Issue { target, code: IssueCode::NotUnique, detail: unique.name.clone() }
                }
                None => Issue { target: Target::Base, code: IssueCode::NotUnique, detail: name },
            }
        }
        ConstraintKind::Check => Issue { target: Target::Base, code: IssueCode::CheckFailed, detail: name },
        ConstraintKind::NotNull => match db_schema::field_index(def, &name) {
            Some(i) => Issue { target: Target::Field(i), code: IssueCode::Required, detail: String::new() },
            None => Issue { target: Target::Base, code: IssueCode::Required, detail: name },
        },
        ConstraintKind::ForeignKey => Issue {
            target: Target::Base,
            code: if deleting { IssueCode::StillReferenced } else { IssueCode::MissingRef },
            detail: String::new(),
        },
    };
    DbError::Invalid(vec![issue])
}

/// A raw row `[Int(id), field 0, ...]` to a checked `Row`; anything else is `Corrupt`.
fn check_raw(def: &Arc<EntityDef>, raw: Vec<Value>) -> Result<Row, DbError> {
    let mut values = raw;
    if values.is_empty() {
        return Err(DbError::Corrupt(format!("{}: empty row", def.name)));
    }
    let id = match values.remove(0) {
        Value::Int(id) => id,
        _ => return Err(DbError::Corrupt(format!("{}: id is not an integer", def.name))),
    };
    match row_check(def, id, values) {
        Ok(row) => Ok(row),
        Err(issues) => Err(DbError::Corrupt(format!(
            "{} row {} does not conform: {}",
            def.name,
            id,
            describe(&DbError::Invalid(issues))
        ))),
    }
}

pub fn insert<C: Connection>(conn: &mut C, schema: &Schema, row: &ValidRow) -> Result<i64, DbError> {
    if row.id().is_some() {
        return Err(misuse("insert of a ValidRow made for update"));
    }
    let entity = entity_of(schema, row.def())?;
    let statement = Statement::Insert { entity, values: row.values().to_vec() };
    match conn.execute(schema, &statement) {
        Ok(outcome) => Ok(outcome.last_id),
        Err(e) => Err(map_constraint(schema, entity, e, false)),
    }
}

pub fn update<C: Connection>(conn: &mut C, schema: &Schema, row: &ValidRow) -> Result<(), DbError> {
    let id = match row.id() {
        Some(id) => id,
        None => return Err(misuse("update of a ValidRow made for insert")),
    };
    let entity = entity_of(schema, row.def())?;
    let statement = Statement::Update { entity, id, values: row.values().to_vec() };
    match conn.execute(schema, &statement) {
        Ok(outcome) if outcome.changed == 0 => Err(DbError::NotFound),
        Ok(_) => Ok(()),
        Err(e) => Err(map_constraint(schema, entity, e, false)),
    }
}

pub fn delete<C: Connection>(conn: &mut C, schema: &Schema, entity: usize, id: i64) -> Result<bool, DbError> {
    let filter = Filter::Cmp { col: Col::Id, op: db_schema::CmpOp::Eq, value: Value::Int(id) };
    Ok(delete_where(conn, schema, entity, filter)? > 0)
}

pub fn delete_where<C: Connection>(conn: &mut C, schema: &Schema, entity: usize, filter: Filter) -> Result<u64, DbError> {
    def_at(schema, entity)?;
    match conn.execute(schema, &Statement::Delete { entity, filter }) {
        Ok(outcome) => Ok(outcome.changed),
        Err(e) => Err(map_constraint(schema, entity, e, true)),
    }
}

pub fn get<C: Connection>(conn: &mut C, schema: &Schema, entity: usize, id: i64) -> Result<Option<Row>, DbError> {
    Ok(select(conn, schema, &by_id(entity, id))?.into_iter().next())
}

pub fn get_by<C: Connection>(
    conn: &mut C,
    schema: &Schema,
    entity: usize,
    unique: usize,
    key: &[Value],
) -> Result<Option<Row>, DbError> {
    let query = by_unique(schema, entity, unique, key)?;
    Ok(select(conn, schema, &query)?.into_iter().next())
}

pub fn select<C: Connection>(conn: &mut C, schema: &Schema, query: &Select) -> Result<Vec<Row>, DbError> {
    let def = def_at(schema, query.entity)?.clone();
    let raw = conn.query(schema, &Statement::Select(query.clone()))?;
    let mut rows = Vec::with_capacity(raw.len());
    for r in raw {
        rows.push(check_raw(&def, r)?);
    }
    Ok(rows)
}

pub fn referencing<C: Connection>(
    conn: &mut C,
    schema: &Schema,
    entity: usize,
    field: usize,
    target_id: i64,
) -> Result<Vec<Row>, DbError> {
    let def = def_at(schema, entity)?;
    match def.fields.get(field) {
        Some(f) if matches!(f.ty, FieldType::Ref { .. }) => {}
        Some(_) => return Err(misuse("referencing: field is not a Ref")),
        None => return Err(misuse("field index out of range")),
    }
    select(conn, schema, &by_ref(entity, field, target_id))
}

pub fn count<C: Connection>(conn: &mut C, schema: &Schema, entity: usize, filter: Filter) -> Result<u64, DbError> {
    def_at(schema, entity)?;
    let rows = conn.query(schema, &Statement::Count { entity, filter })?;
    match rows.as_slice() {
        [row] => match row.as_slice() {
            [Value::Int(n)] if *n >= 0 => Ok(*n as u64),
            _ => Err(DbError::Corrupt("count: not one non-negative integer".to_string())),
        },
        _ => Err(DbError::Corrupt("count: not exactly one row".to_string())),
    }
}

/// The schema recorded by the last `migrate`; `Schema::empty()` if none.
pub fn stored_schema<C: Connection>(conn: &mut C) -> Result<Schema, DbError> {
    let rows = conn.query(&Schema::empty(), &Statement::MetaGet)?;
    match rows.as_slice() {
        [] => Ok(Schema::empty()),
        [row] => match row.as_slice() {
            [Value::Text(body)] => match Schema::decode(body) {
                Ok(s) => Ok(s),
                Err(issues) => {
                    let mut text = String::from("stored schema does not decode");
                    for i in issues.iter().take(3) {
                        text.push_str("; ");
                        text.push_str(&i.entity);
                        text.push(' ');
                        text.push_str(&i.item);
                        text.push(' ');
                        text.push_str(&i.message);
                    }
                    Err(DbError::Corrupt(text))
                }
            },
            _ => Err(DbError::Corrupt("meta row is not one text".to_string())),
        },
        _ => Err(DbError::Corrupt("more than one meta row".to_string())),
    }
}

/// The steps `migrate` would run; executes nothing (MetaGet only).
pub fn plan<C: Connection>(conn: &mut C, target: &Schema) -> Result<Vec<Step>, DbError> {
    let stored = stored_schema(conn)?;
    diff(&stored, target)
}

/// MetaInit, diff against the stored schema, refuse destructive steps under `Safe` before running
/// anything, run each step, record `target`. The caller owns the write transaction.
pub fn migrate<C: Connection>(conn: &mut C, target: &Schema, policy: MigratePolicy) -> Result<Vec<Step>, DbError> {
    let empty = Schema::empty();
    conn.execute(&empty, &Statement::MetaInit)?;
    let stored = stored_schema(conn)?;
    let steps = diff(&stored, target)?;
    policy_check(&steps, policy)?;
    for step in steps.iter() {
        conn.execute(target, &step_statement(step))?;
    }
    conn.execute(&empty, &Statement::MetaPut { body: target.encode() })?;
    Ok(steps)
}

/// `Rule(name)` for the first rule that does not hold.
pub fn check_rules<C: Connection>(conn: &mut C, schema: &Schema, rules: &[StoreRule<C>]) -> Result<(), DbError> {
    for rule in rules {
        if !(rule.holds)(conn, schema)? {
            return Err(DbError::Rule(rule.name.clone()));
        }
    }
    Ok(())
}
