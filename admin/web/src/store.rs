//! Tenant-scoped persistence for the back office, with the audit trail.
//!
//! Like `cascabel_scope::TenantTable`, every read and write takes a `Tenant` or an `Allowed`
//! (which only `cascabel_authz::authorize` makes) and puts the account into the statement
//! itself; a row id comes from the evidence, never from the caller. Unlike `TenantTable`,
//! each write runs in one `Db::transaction` together with the insert of its audit row, so a
//! change and its record commit or roll back together. SEAM: with a
//! `TenantTable::transaction(&Allowed, FnMut(&mut WriteTx))` this file could reuse `scope`.
//!
//! The audit row holds who (principal), when, which entity and row, the action, the names
//! of the changed fields, and values only for fields the plan marks `audit_value` (proved
//! plain). It never holds a secret or personal value.

use std::sync::Arc;

use cascabel::access::now_seconds;
use cascabel_admin::FieldUse;
use cascabel_authz::{Allowed, Hmac, Tenant};
use cascabel_json::{encode, Json, Member};
use cascabel_lists::{count_filter, ListDecl, ListQuery};
use cascabel_lists_web::{export_csv, fetch, ListPage, WebError, MAX_EXPORT_ROWS};
use db_query::{Backend, Connection, DbError};
use db_runtime::{Db, WriteTx};
use db_schema::{show_field, value_eq, Changeset, EntityDef, FieldDef, FieldType, Issue, IssueCode, Row, Target, ValidRow, Value};

use crate::{EntityInfo, RefCheck};

/// The audit entity's name. The app adds `audit_entity()` to its schema.
pub const AUDIT_ENTITY: &str = "admin_audit";
pub(crate) const A_ACCOUNT: usize = 0;
const A_PRINCIPAL: usize = 1;
const A_AT: usize = 2;
const A_ENTITY: usize = 3;
const A_ROW: usize = 4;
const A_ACTION: usize = 5;
const A_FIELDS: usize = 6;
const A_BEFORE: usize = 7;
const A_AFTER: usize = 8;
const MAX_INT: i64 = 9007199254740991;

fn field(name: &str, ty: FieldType) -> FieldDef {
    FieldDef { name: name.to_string(), ty, nullable: false, default: None }
}

/// The audit log's entity: account, principal, at (Unix seconds), entity, row, action,
/// fields (changed names, comma-separated), before and after (JSON of audited values).
pub fn audit_entity() -> EntityDef {
    EntityDef {
        name: AUDIT_ENTITY.to_string(),
        fields: vec![
            field("account", FieldType::Int { min: 1, max: MAX_INT }),
            field("principal", FieldType::Int { min: 1, max: MAX_INT }),
            field("at", FieldType::Int { min: 0, max: MAX_INT }),
            field("entity", FieldType::Text { min_len: 1, max_len: 64 }),
            field("row", FieldType::Int { min: 0, max: MAX_INT }),
            field("action", FieldType::Text { min_len: 1, max_len: 64 }),
            field("fields", FieldType::Text { min_len: 0, max_len: 4000 }),
            field("before", FieldType::Text { min_len: 0, max_len: 8000 }),
            field("after", FieldType::Text { min_len: 0, max_len: 8000 }),
        ],
        uniques: Vec::new(),
        checks: Vec::new(),
    }
}

/// One audit entry, read back for the audit page.
#[derive(Clone, Debug)]
pub struct AuditEntry {
    pub id: i64,
    pub principal: i64,
    pub at: i64,
    pub entity: String,
    pub row: i64,
    pub action: String,
    pub fields: String,
    pub before: String,
    pub after: String,
}

/// What one write records, before the transaction fills in the row id.
#[derive(Clone)]
struct Who {
    account: i64,
    principal: i64,
    entity: String,
}

pub(crate) struct Store<B: Backend> {
    db: Db<B>,
    audit: usize,
    audit_def: Arc<EntityDef>,
}

fn int_of(row: &Row, field: usize) -> u64 {
    match row.get(field) {
        Some(Value::Int(n)) if *n > 0 => *n as u64,
        _ => 0,
    }
}

/// The JSON object of the audited fields' values (empty when none is audited).
fn audited(def: &EntityDef, uses: &[FieldUse], values: &[Value]) -> String {
    let mut members = Vec::new();
    for (i, u) in uses.iter().enumerate() {
        if u.audit_value && u.kind == cascabel_admin::KIND_PLAIN {
            if let (Some(f), Some(v)) = (def.fields.get(i), values.get(i)) {
                members.push(Member { key: f.name.as_bytes().to_vec(), value: Json::Str(show_field(f, v).into_bytes()) });
            }
        }
    }
    if members.is_empty() {
        return String::new();
    }
    String::from_utf8_lossy(&encode(&Json::Object(members))).to_string()
}

fn audit_row(def: &Arc<EntityDef>, who: &Who, row: i64, action: &str, fields: &str, before: &str, after: &str) -> Result<ValidRow, DbError> {
    let mut cs = Changeset::for_insert(def);
    cs.put(A_ACCOUNT, Value::Int(who.account));
    cs.put(A_PRINCIPAL, Value::Int(who.principal));
    cs.put(A_AT, Value::Int(now_seconds().min(MAX_INT as u64) as i64));
    cs.put(A_ENTITY, Value::Text(who.entity.clone()));
    cs.put(A_ROW, Value::Int(row));
    cs.put(A_ACTION, Value::Text(action.to_string()));
    cs.put(A_FIELDS, Value::Text(fields.to_string()));
    cs.put(A_BEFORE, Value::Text(before.to_string()));
    cs.put(A_AFTER, Value::Text(after.to_string()));
    cs.validate().map_err(DbError::Invalid)
}

fn who(allowed: &Allowed, entity: &str) -> Who {
    Who { account: allowed.tenant().account() as i64, principal: allowed.subject().principal() as i64, entity: entity.to_string() }
}

/// The names of the fields whose values differ.
fn changed(def: &EntityDef, before: &[Value], after: &[Value], skip: &[usize]) -> Vec<String> {
    let mut out = Vec::new();
    for (i, f) in def.fields.iter().enumerate() {
        if skip.contains(&i) {
            continue;
        }
        match (before.get(i), after.get(i)) {
            (Some(a), Some(b)) if value_eq(a, b) => {}
            _ => out.push(f.name.clone()),
        }
    }
    out
}

/// Every written reference names a row of the writer's account: a row of another account is
/// refused exactly like a missing one (`missing_ref` on the field), so a write learns nothing
/// about other accounts. Read in the write's own transaction.
fn check_refs<C: Connection>(tx: &mut WriteTx<C>, refs: &[RefCheck], values: &[Value], tenant: u64) -> Result<(), DbError> {
    let mut issues = Vec::new();
    for r in refs.iter() {
        if let Some(Value::Int(id)) = values.get(r.field) {
            let ours = match tx.get(r.target, *id)? {
                Some(row) => match r.target_account {
                    Some(account) => int_of(&row, account) == tenant,
                    // A global target (`AdminDecl::global`): its rows belong to no account.
                    None => true,
                },
                None => false,
            };
            if !ours {
                issues.push(Issue { target: Target::Field(r.field), code: IssueCode::MissingRef, detail: String::new() });
            }
        }
    }
    if issues.is_empty() {
        Ok(())
    } else {
        Err(DbError::Invalid(issues))
    }
}

/// One selected row for a bulk action: its object evidence.
pub struct Selected {
    pub allowed: Allowed,
}

/// What a bulk action does.
#[derive(Clone)]
pub enum BulkChange {
    Delete,
    Set(usize, Value),
}

impl<B: Backend> Store<B> {
    pub(crate) fn new(db: Db<B>, audit: usize, audit_def: Arc<EntityDef>) -> Store<B> {
        Store { db, audit, audit_def }
    }

    /// Where row `id` of the entity lives (account, owner), for the object check.
    pub(crate) fn locate(&self, info: &EntityInfo, id: i64) -> Result<Option<(u64, u64)>, DbError> {
        let (entity, account, owner) = (info.index, info.account, info.owner);
        self.db.read(move |tx| Ok(tx.get(entity, id)?.map(|row| (int_of(&row, account), owner.map(|o| int_of(&row, o)).unwrap_or(0)))))
    }

    /// One page of a list in the tenant's account, and how many rows the query matches over
    /// all pages, in one read transaction (one snapshot). The statement is
    /// `cascabel_lists::statement`'s: a list with a tenant column, which every admin list is,
    /// filters on `column = tenant` first (proved there).
    pub(crate) fn page(&self, decl: &Arc<ListDecl>, q: &ListQuery, tenant: Tenant, key: &Arc<Hmac>) -> Result<(ListPage, u64), WebError> {
        let (decl, q, key) = (Arc::clone(decl), q.clone(), Arc::clone(key));
        let read = self.db.read(move |tx| {
            let page = match fetch(&decl, &q, Some(&tenant), &key, |s| tx.select(s)) {
                Ok(p) => p,
                Err(e) => return Ok(Err(e)),
            };
            let filter = match count_filter(&decl, &q, Some(&tenant)) {
                Ok(f) => f,
                Err(e) => return Ok(Err(WebError::List(e))),
            };
            let total = tx.count(decl.entity(), filter)?;
            Ok(Ok((page, total)))
        });
        match read {
            Ok(r) => r,
            Err(e) => Err(WebError::Db(e)),
        }
    }

    /// Every row of the query in the tenant's account (all pages, from the first) as CSV, in one
    /// read transaction: `cascabel_lists_web::export_csv`, refused past `MAX_EXPORT_ROWS`.
    pub(crate) fn export(&self, decl: &Arc<ListDecl>, q: &ListQuery, tenant: Tenant, key: &Arc<Hmac>) -> Result<Vec<u8>, WebError> {
        let (decl, q, key) = (Arc::clone(decl), q.clone(), Arc::clone(key));
        let read = self.db.read(move |tx| Ok(export_csv(&decl, &q, Some(&tenant), &key, MAX_EXPORT_ROWS, |s| tx.select(s))));
        match read {
            Ok(r) => r,
            Err(e) => Err(WebError::Db(e)),
        }
    }

    /// The row the evidence is about, if it is in the evidence's account.
    pub(crate) fn get(&self, info: &EntityInfo, allowed: &Allowed) -> Result<Option<Row>, DbError> {
        let (entity, account, id, tenant) = (info.index, info.account, allowed.object() as i64, allowed.tenant().account());
        self.db.read(move |tx| Ok(tx.get(entity, id)?.filter(|row| int_of(row, account) == tenant)))
    }

    /// Inserts a row cast from `pairs` (only the editable fields), in the evidence's account,
    /// owned by its subject, and its audit row, in one transaction. `Invalid` lists the issues.
    pub(crate) fn create(&mut self, info: &EntityInfo, uses: &[FieldUse], allowed: &Allowed, pairs: &[(String, String)]) -> Result<i64, DbError> {
        let mut cs = Changeset::for_insert(&info.def);
        cs.cast_form(pairs, &info.editable);
        cs.put(info.account, Value::Int(allowed.tenant().account() as i64));
        if let Some(o) = info.owner {
            cs.put(o, Value::Int(allowed.subject().principal() as i64));
        }
        let row = cs.validate().map_err(DbError::Invalid)?;
        let mut skip = vec![info.account];
        skip.extend(info.owner);
        let names = changed(&info.def, &vec![Value::Null; info.def.fields.len()], row.values(), &skip).join(",");
        let after = audited(&info.def, uses, row.values());
        let (audit_def, who) = (Arc::clone(&self.audit_def), who(allowed, info.name));
        let (refs, tenant) = (info.refs.clone(), allowed.tenant().account());
        self.db.transaction(move |tx| {
            check_refs(tx, &refs, row.values(), tenant)?;
            let id = tx.insert(&row)?;
            tx.insert(&audit_row(&audit_def, &who, id, "create", &names, "", &after)?)?;
            Ok(id)
        })
    }

    /// In one transaction: reads the row the evidence is about (`NotFound` if missing or in
    /// another account), casts the editable fields from `pairs` onto it, writes the account
    /// and owner back, validates, updates, and records the changed field names. Nothing
    /// changed: no update and no audit row. Returns the changed names.
    pub(crate) fn update(&mut self, info: &EntityInfo, uses: &[FieldUse], allowed: &Allowed, pairs: &[(String, String)]) -> Result<Vec<String>, DbError> {
        let (entity, account, owner, id, tenant) = (info.index, info.account, info.owner, allowed.object() as i64, allowed.tenant().account());
        let (def, editable, pairs, uses) = (Arc::clone(&info.def), info.editable.clone(), pairs.to_vec(), uses.to_vec());
        let (audit_def, who) = (Arc::clone(&self.audit_def), who(allowed, info.name));
        let refs = info.refs.clone();
        self.db.transaction(move |tx| {
            let row = match tx.get(entity, id)? {
                Some(row) if int_of(&row, account) == tenant => row,
                _ => return Err(DbError::NotFound),
            };
            let mut cs = Changeset::for_update(&row);
            cs.cast_form(&pairs, &editable);
            cs.put(account, Value::Int(tenant as i64));
            if let Some(o) = owner {
                cs.put(o, Value::Int(int_of(&row, o) as i64));
            }
            let valid = cs.validate().map_err(DbError::Invalid)?;
            if valid.id() != Some(id) {
                return Err(DbError::NotFound);
            }
            let names = changed(&def, row.values(), valid.values(), &[]);
            if names.is_empty() {
                return Ok(names);
            }
            // Only the references this edit changes: one kept as it was is not re-judged.
            let moved: Vec<RefCheck> = refs.iter().filter(|r| names.contains(&def.fields[r.field].name)).copied().collect();
            check_refs(tx, &moved, valid.values(), tenant)?;
            tx.update(&valid)?;
            let (before, after) = (audited(&def, &uses, row.values()), audited(&def, &uses, valid.values()));
            tx.insert(&audit_row(&audit_def, &who, id, "update", &names.join(","), &before, &after)?)?;
            Ok(names)
        })
    }

    /// Deletes the row the evidence is about and records it, in one transaction; `false`
    /// if it is missing or in another account.
    pub(crate) fn delete(&mut self, info: &EntityInfo, uses: &[FieldUse], allowed: &Allowed) -> Result<bool, DbError> {
        let (entity, account, id, tenant) = (info.index, info.account, allowed.object() as i64, allowed.tenant().account());
        let (def, uses) = (Arc::clone(&info.def), uses.to_vec());
        let (audit_def, who) = (Arc::clone(&self.audit_def), who(allowed, info.name));
        self.db.transaction(move |tx| match tx.get(entity, id)? {
            Some(row) if int_of(&row, account) == tenant => {
                let gone = tx.delete(entity, id)?;
                tx.insert(&audit_row(&audit_def, &who, id, "delete", "", &audited(&def, &uses, row.values()), "")?)?;
                Ok(gone)
            }
            _ => Ok(false),
        })
    }

    /// Applies a bulk action to every selected row in one transaction: every row must still
    /// be in its evidence's account (else `NotFound` and nothing changes). One audit row per
    /// changed row, with the action's name. Returns how many rows changed.
    pub(crate) fn bulk(&mut self, info: &EntityInfo, uses: &[FieldUse], name: &str, change: BulkChange, selected: Vec<Selected>) -> Result<u64, DbError> {
        let (entity, account) = (info.index, info.account);
        let (def, uses, action) = (Arc::clone(&info.def), uses.to_vec(), format!("bulk:{}", name));
        let targets: Vec<(i64, u64, Who)> =
            selected.iter().map(|s| (s.allowed.object() as i64, s.allowed.tenant().account(), who(&s.allowed, info.name))).collect();
        let audit_def = Arc::clone(&self.audit_def);
        self.db.transaction(move |tx| {
            let mut n = 0;
            for (id, tenant, who) in targets.iter() {
                let row = match tx.get(entity, *id)? {
                    Some(row) if int_of(&row, account) == *tenant => row,
                    _ => return Err(DbError::NotFound),
                };
                let before = audited(&def, &uses, row.values());
                match &change {
                    BulkChange::Delete => {
                        tx.delete(entity, *id)?;
                        tx.insert(&audit_row(&audit_def, who, *id, &action, "", &before, "")?)?;
                        n += 1;
                    }
                    BulkChange::Set(field, value) => {
                        if row.get(*field).map(|v| value_eq(v, value)).unwrap_or(false) {
                            continue;
                        }
                        let mut cs = Changeset::for_update(&row);
                        cs.put(*field, value.clone());
                        let valid = cs.validate().map_err(DbError::Invalid)?;
                        tx.update(&valid)?;
                        let after = audited(&def, &uses, valid.values());
                        tx.insert(&audit_row(&audit_def, who, *id, &action, &def.fields[*field].name, &before, &after)?)?;
                        n += 1;
                    }
                }
            }
            Ok(n)
        })
    }
}

/// The audit list's rows as entries.
pub(crate) fn audit_entries(rows: &[Row]) -> Vec<AuditEntry> {
    rows.iter()
        .map(|r| AuditEntry {
            id: r.id(),
            principal: int_at(r, A_PRINCIPAL),
            at: int_at(r, A_AT),
            entity: text_at(r, A_ENTITY).to_string(),
            row: int_at(r, A_ROW),
            action: text_at(r, A_ACTION).to_string(),
            fields: text_at(r, A_FIELDS).to_string(),
            before: text_at(r, A_BEFORE).to_string(),
            after: text_at(r, A_AFTER).to_string(),
        })
        .collect()
}

// Typed reads of the audit table's own fields. db_schema's `Row::int` and `text` require (a
// contract) that the field has that type, which this Rust-dialect crate cannot show for a
// row read back from the database; these read through `Row::get` and fall back exactly as
// those accessors do (0, "").
fn int_at(row: &Row, field: usize) -> i64 {
    match row.get(field) {
        Some(Value::Int(v)) => *v,
        _ => 0,
    }
}

fn text_at(row: &Row, field: usize) -> &str {
    match row.get(field) {
        Some(Value::Text(s)) => s.as_str(),
        _ => "",
    }
}
