//! Tenant-scoped transactions over several entities (docs/access-control.md §4).
//!
//! An app marks each tenant-owned entity with `owned_by(entity, account_field)` next to its
//! `EntityDef`s and builds a `Tenancy` from the schema. Every other entity is global.
//! `scoped_transaction(&mut db, &tenancy, &key, |tx| ..)` runs `work` with a `ScopedTx` whose
//! every statement on an owned entity goes through the proved rule in `cascabel_scope_rule`:
//!
//! - `get`, `select`, `count`, `delete`, `delete_where` run with `And[account = ?, filter]`;
//! - `new_row` starts a changeset with the account already put; `insert` and `update` refuse a
//!   row whose account is not the tenant's (`update` also finds the old row only in the tenant,
//!   so another account's row is `NotFound`);
//! - on `insert` and `update`, every `Ref` value that points at an owned entity must name a row
//!   of the same tenant (a guarded by-id select must find it), else `NotFound`;
//! - a global entity is reached only through the `global_*` methods, which refuse an owned one.
//!
//! `ScopedTx::within(&mut tx, &tenancy, &key)` is the same view over a write transaction the
//! caller already opened (a job committing its tenant rows with its own record, a request
//! enqueueing a job with its tenant rows); `scoped_transaction` is built on it.
//!
//! The work may abort with the app's own error `E: TxError` (`From<DbError>`); any `Err` it
//! returns rolls the transaction back. Rust dialect: the rule is proved, this loop over it is tested
//! (scope/tests/scoped.rs, on the in-memory backend and real SQLite).

use std::sync::Arc;

use cascabel_authz::Tenant;
use cascabel_scope_rule::{
    assign_class, class_at, global_read_allowed, global_write_allowed, in_tenant, mark_at, ref_probe,
    scope_filter, scope_select, verify_classifications, Account, ClassSlot, EntityClass, Mark, Refusal,
};
use db_query::{by_id, Backend, Connection, DbError, Filter, Select};
use db_runtime::{Db, DbReader, ReadTx, TxError, WriteTx};
use db_schema::{Changeset, FieldType, Row, Schema, ValidRow, Value};

/// The marker: `entity` is owned by the account in its `account` field.
#[derive(Clone)]
pub struct OwnedBy {
    entity: String,
    account: String,
}

/// Marks `entity` as tenant-owned through its `account` field (a non-null `Int` with `min >= 1`).
pub fn owned_by(entity: &str, account: &str) -> OwnedBy {
    OwnedBy { entity: String::from(entity), account: String::from(account) }
}

/// Error returned when `Tenancy::strict` refuses an incomplete or conflicting schema classification.
#[derive(Debug, Clone)]
pub struct ScopeError {
    issues: Vec<String>,
}

impl ScopeError {
    pub fn issues(&self) -> &[String] {
        &self.issues
    }

    pub fn message(&self) -> String {
        self.issues.join("; ")
    }
}

impl std::fmt::Display for ScopeError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{}", self.message())
    }
}

/// Which entities are owned, global, or system, and which fields of each are `Ref`s (and to which entity).
pub struct Tenancy {
    marks: Vec<Mark>,
    classes: Vec<EntityClass>,
    strict: bool,
    refs: Vec<Vec<Option<usize>>>,
    names: Vec<String>,
}

fn schema_refs_and_names(schema: &Schema) -> (Vec<Vec<Option<usize>>>, Vec<String>) {
    let n = schema.len();
    let mut refs: Vec<Vec<Option<usize>>> = Vec::new();
    let mut names: Vec<String> = Vec::new();
    for e in 0..n {
        let mut fields: Vec<Option<usize>> = Vec::new();
        if let Some(def) = schema.entity(e) {
            for f in 0..def.fields.len() {
                fields.push(schema.ref_target(e, f));
            }
            names.push(def.name.clone());
        } else {
            names.push(String::new());
        }
        refs.push(fields);
    }
    (refs, names)
}

fn check_owned_field(schema: &Schema, entity_idx: usize, entity_name: &str, account: &str, prefix: &str) -> Result<usize, Vec<String>> {
    let mut issues = Vec::new();
    let def = match schema.entity(entity_idx) {
        Some(d) => d,
        None => return Err(vec![format!("{}: missing entity {}", prefix, entity_name)]),
    };
    let field = match def.fields.iter().position(|f| f.name == account) {
        Some(f) => f,
        None => return Err(vec![format!("{}: {} has no field {}", prefix, entity_name, account)]),
    };
    match def.fields[field].ty {
        FieldType::Int { min, .. } if !def.fields[field].nullable && min >= 1 => {}
        _ => {
            issues.push(format!("{}: {}.{} must be a non-null Int with min >= 1", prefix, entity_name, account));
            return Err(issues);
        }
    }
    for u in def.uniques.iter() {
        if !u.fields.contains(&field) {
            issues.push(format!("{}: unique {} of {} must include {}", prefix, u.name, entity_name, account));
        }
    }
    if issues.is_empty() { Ok(field) } else { Err(issues) }
}

/// Exhaustive tenancy builder: every entity in `schema` must be classified via `.owned`,
/// `.global`, or `.system` before `.finish()` succeeds.
pub struct StrictTenancy<'s> {
    schema: &'s Schema,
    slots: Vec<ClassSlot>,
    issues: Vec<String>,
}

impl<'s> StrictTenancy<'s> {
    /// Classifies `entity` as tenant-owned through `account_col` (non-null `Int` with `min >= 1`).
    pub fn owned(mut self, entity: &str, account_col: &str) -> Self {
        let e = match self.schema.find(entity) {
            Some(e) => e,
            None => {
                self.issues.push(format!("strict tenancy: no entity {}", entity));
                return self;
            }
        };
        match check_owned_field(self.schema, e, entity, account_col, "strict tenancy") {
            Ok(field) => self.record(e, entity, EntityClass::Owned(field)),
            Err(errs) => {
                // Mark as assigned (placeholder) so finish() doesn't emit a spurious unclassified error too.
                self.slots[e] = ClassSlot::Assigned(EntityClass::Owned(0));
                self.issues.extend(errs);
            }
        }
        self
    }

    /// Classifies `entity` as shared read-only global lookup data.
    pub fn global(mut self, entity: &str) -> Self {
        match self.schema.find(entity) {
            Some(e) => self.record(e, entity, EntityClass::Global),
            None => self.issues.push(format!("strict tenancy: no entity {}", entity)),
        }
        self
    }

    /// Classifies `entity` as a framework/system infrastructure table (refused to tenant queries).
    pub fn system(mut self, entity: &str) -> Self {
        match self.schema.find(entity) {
            Some(e) => self.record(e, entity, EntityClass::System),
            None => self.issues.push(format!("strict tenancy: no entity {}", entity)),
        }
        self
    }

    fn record(&mut self, e: usize, name: &str, class: EntityClass) {
        let next = assign_class(self.slots[e], class);
        if matches!(next, ClassSlot::Conflict) && !matches!(self.slots[e], ClassSlot::Conflict) {
            self.issues.push(format!("strict tenancy: {} classified twice with conflicting kinds", name));
        }
        self.slots[e] = next;
    }

    /// Verifies every entity in the schema is classified without conflict and builds `Tenancy`.
    pub fn finish(self) -> Result<Tenancy, ScopeError> {
        let (refs, names) = schema_refs_and_names(self.schema);
        let mut issues = self.issues;
        for (i, slot) in self.slots.iter().enumerate() {
            if matches!(slot, ClassSlot::Unclassified) {
                let name = names.get(i).map(|s| s.as_str()).unwrap_or("?");
                issues.push(format!("strict tenancy: entity {} is unclassified", name));
            }
        }
        let marks = match verify_classifications(&self.slots) {
            Ok(m) => m,
            Err(why) => {
                if issues.is_empty() {
                    let name = names.get(why.entity()).map(|s| s.as_str()).unwrap_or("?");
                    issues.push(format!("strict tenancy: entity {} ({})", name, why.code()));
                }
                return Err(ScopeError { issues });
            }
        };
        if !issues.is_empty() {
            return Err(ScopeError { issues });
        }
        let classes = self
            .slots
            .iter()
            .map(|s| match s {
                ClassSlot::Assigned(c) => *c,
                _ => EntityClass::System,
            })
            .collect();
        Ok(Tenancy { marks, classes, strict: true, refs, names })
    }
}

impl Tenancy {
    /// Starts an exhaustive strict tenancy builder over `schema`.
    pub fn strict(schema: &Schema) -> StrictTenancy<'_> {
        StrictTenancy {
            schema,
            slots: vec![ClassSlot::Unclassified; schema.len()],
            issues: Vec::new(),
        }
    }

    /// Checks every marker: the entity exists, is marked once, its account field is a
    /// non-null `Int` with `min >= 1`, and every unique of an owned entity includes the account
    /// field (otherwise a "taken" answer would reveal another account's row). Every problem is
    /// listed.
    pub fn new(schema: &Schema, owned: &[OwnedBy]) -> Result<Tenancy, Vec<String>> {
        let n = schema.len();
        let (refs, names) = schema_refs_and_names(schema);
        let mut slots: Vec<ClassSlot> = vec![ClassSlot::Unclassified; n];
        let mut seen_owned: Vec<bool> = vec![false; n];
        let mut issues: Vec<String> = Vec::new();
        for o in owned.iter() {
            let e = match schema.find(&o.entity) {
                Some(e) => e,
                None => {
                    issues.push(format!("owned_by: no entity {}", o.entity));
                    continue;
                }
            };
            if seen_owned[e] {
                issues.push(format!("owned_by: {} is marked twice", o.entity));
                continue;
            }
            seen_owned[e] = true;
            match check_owned_field(schema, e, &o.entity, &o.account, "owned_by") {
                Ok(field) => {
                    slots[e] = ClassSlot::Assigned(EntityClass::Owned(field));
                }
                Err(errs) => issues.extend(errs),
            }
        }
        for s in slots.iter_mut() {
            if matches!(s, ClassSlot::Unclassified) {
                *s = ClassSlot::Assigned(EntityClass::Global);
            }
        }
        if !issues.is_empty() {
            return Err(issues);
        }
        let marks = verify_classifications(&slots).map_err(|w| vec![String::from(w.code())])?;
        let classes = slots
            .iter()
            .map(|s| match s {
                ClassSlot::Assigned(c) => *c,
                _ => EntityClass::Global,
            })
            .collect();
        Ok(Tenancy { marks, classes, strict: false, refs, names })
    }

    /// The account field of `entity` if it is owned.
    pub fn account_field(&self, entity: usize) -> Option<usize> {
        match mark_at(&self.marks, entity) {
            Some(&Mark::Owned(a)) => Some(a),
            _ => None,
        }
    }

    /// Classification of `entity` (`Owned`, `Global`, or `System`).
    pub fn entity_class(&self, entity: usize) -> Option<&EntityClass> {
        class_at(&self.classes, entity)
    }

    /// One line per entity, `name: owned by FIELD`, `name: global`, or `name: system`, for the review table.
    pub fn describe(&self, schema: &Schema) -> String {
        let mut out = String::new();
        for (e, name) in self.names.iter().enumerate() {
            out.push_str(name);
            match class_at(&self.classes, e) {
                Some(&EntityClass::Owned(a)) => {
                    let field = match schema.entity(e).and_then(|d| d.fields.get(a)) {
                        Some(f) => f.name.clone(),
                        None => String::from("?"),
                    };
                    out.push_str(": owned by ");
                    out.push_str(&field);
                }
                Some(&EntityClass::System) => out.push_str(": system"),
                _ => out.push_str(": global"),
            }
            out.push('\n');
        }
        out
    }
}

/// The tenant a scoped transaction runs for. Private field; made only from a `Tenant`
/// (`cascabel_authz`'s evidence) or from a job's `JobAccount`.
#[derive(Clone, Copy)]
pub struct TenantKey {
    account: Account,
}

impl TenantKey {
    /// The key of the tenant an `Allowed` was checked in.
    pub fn of(tenant: &Tenant) -> TenantKey {
        TenantKey { account: account_of(tenant.account()) }
    }

    /// The key of the account a job runs for (see `JobAccount`).
    pub fn for_job(job: &JobAccount) -> TenantKey {
        TenantKey { account: job.account }
    }

    pub fn account(&self) -> u64 {
        self.account.id() as u64
    }
}

/// An account id from authz evidence. `Tenant` accounts are positive (they come from a verified
/// session); an id that is not (0, or above i64::MAX) is mapped to the impossible account
/// `i64::MAX`, which owns no row, so the transaction sees nothing instead of everything.
fn account_of(id: u64) -> Account {
    let n = if id == 0 || id > i64::MAX as u64 { i64::MAX } else { id as i64 };
    match Account::new(n) {
        Ok(a) => a,
        Err(_) => match Account::new(i64::MAX) {
            Ok(a) => a,
            Err(_) => panic!("i64::MAX is positive"),
        },
    }
}

/// The account a background job runs for, carried in its payload as an integer.
///
/// A handler that enqueues the job makes it from its `Tenant` (`JobAccount::of`) and stores
/// `to_wire()` in the payload; the job decodes it with `from_wire`, the checked constructor
/// (a positive id, else `Misuse`), and runs `scoped_transaction(.., &TenantKey::for_job(..), ..)`.
/// Trust: the jobs table is written only by the server, through enqueue; `from_wire` checks the
/// value's form, not who wrote it (see db/README.md).
#[derive(Clone, Copy)]
pub struct JobAccount {
    account: Account,
}

impl JobAccount {
    pub fn of(tenant: &Tenant) -> JobAccount {
        JobAccount { account: account_of(tenant.account()) }
    }

    pub fn to_wire(&self) -> i64 {
        self.account.id()
    }

    pub fn from_wire(id: i64) -> Result<JobAccount, DbError> {
        match Account::new(id) {
            Ok(account) => Ok(JobAccount { account }),
            Err(_) => Err(DbError::Misuse(String::from("job payload: the account must be a positive integer"))),
        }
    }
}

fn refused(why: Refusal, entity: usize) -> DbError {
    match why {
        Refusal::Global => DbError::Misuse(format!("entity {} is global: use the global_* methods", entity)),
        Refusal::OutOfRange => DbError::Misuse(format!("entity {} is not in the tenancy", entity)),
        Refusal::OtherTenant => DbError::NotFound,
        Refusal::BadAccount => DbError::Misuse(String::from("bad account")),
    }
}

fn entity_of(schema: &Schema, row: &ValidRow) -> Result<usize, DbError> {
    match schema.find(&row.def().name) {
        Some(e) => Ok(e),
        None => Err(DbError::Misuse(format!("no entity {} in the schema", row.def().name))),
    }
}

/// The reads a scoped transaction and a scoped read share, over a `ReadTx` or a `WriteTx`.
trait Reads {
    fn schema_of(&self) -> &Schema;
    fn run_select(&mut self, query: &Select) -> Result<Vec<Row>, DbError>;
    fn run_count(&mut self, entity: usize, filter: Filter) -> Result<u64, DbError>;
}

impl<'a, C: Connection> Reads for WriteTx<'a, C> {
    fn schema_of(&self) -> &Schema {
        self.schema()
    }
    fn run_select(&mut self, query: &Select) -> Result<Vec<Row>, DbError> {
        self.select(query)
    }
    fn run_count(&mut self, entity: usize, filter: Filter) -> Result<u64, DbError> {
        self.count(entity, filter)
    }
}

impl<'a, C: Connection> Reads for ReadTx<'a, C> {
    fn schema_of(&self) -> &Schema {
        self.schema()
    }
    fn run_select(&mut self, query: &Select) -> Result<Vec<Row>, DbError> {
        self.select(query)
    }
    fn run_count(&mut self, entity: usize, filter: Filter) -> Result<u64, DbError> {
        self.count(entity, filter)
    }
}

fn scoped_select<T: Reads>(tx: &mut T, rule: &Tenancy, account: &Account, query: Select) -> Result<Vec<Row>, DbError> {
    let entity = query.entity;
    match scope_select(&rule.marks, account, query) {
        Ok(q) => tx.run_select(&q),
        Err(e) => Err(refused(e.why, entity)),
    }
}

fn scoped_get<T: Reads>(tx: &mut T, rule: &Tenancy, account: &Account, entity: usize, id: i64) -> Result<Option<Row>, DbError> {
    let mut rows = scoped_select(tx, rule, account, by_id(entity, id))?;
    Ok(rows.pop())
}

fn scoped_count<T: Reads>(tx: &mut T, rule: &Tenancy, account: &Account, entity: usize, filter: Filter) -> Result<u64, DbError> {
    match scope_filter(&rule.marks, entity, account, filter) {
        Ok(f) => tx.run_count(entity, f),
        Err(e) => Err(refused(e.why, entity)),
    }
}

/// Every `Ref` of `values` that points at an owned entity names a row of this tenant.
fn refs_in_tenant<T: Reads>(tx: &mut T, rule: &Tenancy, account: &Account, entity: usize, values: &[Value]) -> Result<(), DbError> {
    let targets = match rule.refs.get(entity) {
        Some(t) => t.clone(),
        None => return Err(refused(Refusal::OutOfRange, entity)),
    };
    for (field, target) in targets.iter().enumerate() {
        let target = match target {
            Some(t) => *t,
            None => continue,
        };
        let value = match values.get(field) {
            Some(v) => v,
            None => return Err(refused(Refusal::OutOfRange, entity)),
        };
        match ref_probe(&rule.marks, account, target, value) {
            Ok(Some(probe)) => {
                if tx.run_select(&probe)?.len() != 1 {
                    return Err(DbError::NotFound);
                }
            }
            Ok(None) => {}
            Err(why) => return Err(refused(why, target)),
        }
    }
    Ok(())
}

fn global_read_only(rule: &Tenancy, entity: usize) -> Result<(), DbError> {
    match global_read_allowed(&rule.classes, entity) {
        Ok(()) => Ok(()),
        Err(Refusal::OtherTenant) => Err(DbError::Misuse(format!("entity {} is tenant-owned: use the scoped methods", entity))),
        Err(Refusal::Global) => Err(DbError::Misuse(format!("entity {} is a system table: inaccessible to scoped queries", entity))),
        Err(why) => Err(refused(why, entity)),
    }
}

fn global_write_only(rule: &Tenancy, entity: usize) -> Result<(), DbError> {
    match global_write_allowed(&rule.classes, entity, rule.strict) {
        Ok(()) => Ok(()),
        Err(Refusal::OtherTenant) => Err(DbError::Misuse(format!("entity {} is tenant-owned: use the scoped methods", entity))),
        Err(Refusal::Global) => {
            if rule.strict {
                Err(DbError::Misuse(format!("entity {} is read-only or system in strict tenancy", entity)))
            } else {
                Err(DbError::Misuse(format!("entity {} is a system table", entity)))
            }
        }
        Err(why) => Err(refused(why, entity)),
    }
}

/// A write transaction scoped to one tenant: made by `scoped_transaction` (which opens the
/// transaction) or by `ScopedTx::within` (a view of a transaction someone else opened).
pub struct ScopedTx<'t, 'a, C: Connection> {
    tx: &'t mut WriteTx<'a, C>,
    rule: &'t Tenancy,
    account: Account,
}

impl<'t, 'a, C: Connection> ScopedTx<'t, 'a, C> {
    /// A tenant-scoped view of a write transaction that is already open: the same statement
    /// rewriting and refusals as `scoped_transaction` (which is built on this), for code that
    /// must commit tenant rows together with rows of its own in ONE transaction, such as a
    /// writing job that commits its rows with its own completion.
    ///
    /// The view mutably borrows `tx` for its whole life, so the unscoped transaction cannot be
    /// used while the view exists (a type fact, scope/broken/within_outer_tx_while_view.rs), the
    /// view gives no way back to it (no accessor; `scope/broken/within_reach_raw_tx.rs`), and it
    /// cannot outlive the borrow (`scope/broken/within_view_escapes.rs`). It has no commit:
    /// whoever opened `tx` commits or rolls back when their closure returns, and an `Err`
    /// of the view's methods that the closure returns rolls the whole transaction back the same way.
    /// Statements the opener ran on `tx` before or after the view are its own business: they
    /// are not scoped.
    pub fn within(tx: &'t mut WriteTx<'a, C>, tenancy: &'t Tenancy, key: &TenantKey) -> ScopedTx<'t, 'a, C> {
        ScopedTx { tx, rule: tenancy, account: key.account }
    }

    pub fn schema(&self) -> &Schema {
        self.tx.schema()
    }

    /// The tenant's account.
    pub fn account(&self) -> u64 {
        self.account.id() as u64
    }

    /// A changeset for a new row of owned `entity` with the account already put.
    pub fn new_row(&self, entity: usize) -> Result<Changeset, DbError> {
        let field = match mark_at(&self.rule.marks, entity) {
            Some(&Mark::Owned(a)) => a,
            Some(&Mark::Global) => return Err(refused(Refusal::Global, entity)),
            None => return Err(refused(Refusal::OutOfRange, entity)),
        };
        let def = match self.tx.schema().entity(entity) {
            Some(d) => Arc::clone(d),
            None => return Err(refused(Refusal::OutOfRange, entity)),
        };
        let mut cs = Changeset::for_insert(&def);
        cs.put(field, Value::Int(self.account.id()));
        Ok(cs)
    }

    /// The row `id` of owned `entity`, if it is in this tenant.
    pub fn get(&mut self, entity: usize, id: i64) -> Result<Option<Row>, DbError> {
        scoped_get(self.tx, self.rule, &self.account, entity, id)
    }

    /// The tenant's rows matching `query`.
    pub fn select(&mut self, query: Select) -> Result<Vec<Row>, DbError> {
        scoped_select(self.tx, self.rule, &self.account, query)
    }

    pub fn count(&mut self, entity: usize, filter: Filter) -> Result<u64, DbError> {
        scoped_count(self.tx, self.rule, &self.account, entity, filter)
    }

    /// Inserts a row of an owned entity whose account is the tenant's and whose `Ref`s to
    /// owned entities name rows of this tenant; returns its id.
    pub fn insert(&mut self, row: &ValidRow) -> Result<i64, DbError> {
        let entity = entity_of(self.tx.schema(), row)?;
        if row.id().is_some() {
            return Err(DbError::Misuse(String::from("insert: the row has an id (use update)")));
        }
        if let Err(why) = in_tenant(&self.rule.marks, entity, &self.account, row.values()) {
            return Err(refused(why, entity));
        }
        refs_in_tenant(self.tx, self.rule, &self.account, entity, row.values())?;
        self.tx.insert(row)
    }

    /// Updates a row of this tenant: the stored row must be in the tenant (else `NotFound`),
    /// the new values keep the tenant's account, and their `Ref`s stay in the tenant.
    pub fn update(&mut self, row: &ValidRow) -> Result<(), DbError> {
        let entity = entity_of(self.tx.schema(), row)?;
        let id = match row.id() {
            Some(id) => id,
            None => return Err(DbError::Misuse(String::from("update: the row has no id (use insert)"))),
        };
        if scoped_get(self.tx, self.rule, &self.account, entity, id)?.is_none() {
            return Err(DbError::NotFound);
        }
        if let Err(why) = in_tenant(&self.rule.marks, entity, &self.account, row.values()) {
            return Err(refused(why, entity));
        }
        refs_in_tenant(self.tx, self.rule, &self.account, entity, row.values())?;
        self.tx.update(row)
    }

    /// Deletes row `id` if it is in this tenant; `false` when there is none.
    pub fn delete(&mut self, entity: usize, id: i64) -> Result<bool, DbError> {
        let by = by_id(entity, id).filter;
        Ok(self.delete_where(entity, by)? > 0)
    }

    /// Deletes the tenant's rows matching `filter`; returns how many.
    pub fn delete_where(&mut self, entity: usize, filter: Filter) -> Result<u64, DbError> {
        match scope_filter(&self.rule.marks, entity, &self.account, filter) {
            Ok(f) => self.tx.delete_where(entity, f),
            Err(e) => Err(refused(e.why, entity)),
        }
    }

    // ---- global entities: named methods, refused for an owned entity ----------------------

    pub fn global_get(&mut self, entity: usize, id: i64) -> Result<Option<Row>, DbError> {
        global_read_only(self.rule, entity)?;
        self.tx.get(entity, id)
    }

    pub fn global_select(&mut self, query: &Select) -> Result<Vec<Row>, DbError> {
        global_read_only(self.rule, query.entity)?;
        self.tx.select(query)
    }

    pub fn global_count(&mut self, entity: usize, filter: Filter) -> Result<u64, DbError> {
        global_read_only(self.rule, entity)?;
        self.tx.count(entity, filter)
    }

    /// Inserts a row of a global entity; its `Ref`s to owned entities must name rows of this
    /// tenant.
    pub fn global_insert(&mut self, row: &ValidRow) -> Result<i64, DbError> {
        let entity = entity_of(self.tx.schema(), row)?;
        global_write_only(self.rule, entity)?;
        refs_in_tenant(self.tx, self.rule, &self.account, entity, row.values())?;
        self.tx.insert(row)
    }

    pub fn global_update(&mut self, row: &ValidRow) -> Result<(), DbError> {
        let entity = entity_of(self.tx.schema(), row)?;
        global_write_only(self.rule, entity)?;
        refs_in_tenant(self.tx, self.rule, &self.account, entity, row.values())?;
        self.tx.update(row)
    }

    pub fn global_delete(&mut self, entity: usize, id: i64) -> Result<bool, DbError> {
        global_write_only(self.rule, entity)?;
        self.tx.delete(entity, id)
    }
}

/// A read scoped to one tenant (one snapshot). Made only by `scoped_read`.
pub struct ScopedRead<'t, 'a, C: Connection> {
    tx: &'t mut ReadTx<'a, C>,
    rule: &'t Tenancy,
    account: Account,
}

impl<'t, 'a, C: Connection> ScopedRead<'t, 'a, C> {
    pub fn schema(&self) -> &Schema {
        self.tx.schema()
    }
    pub fn get(&mut self, entity: usize, id: i64) -> Result<Option<Row>, DbError> {
        scoped_get(self.tx, self.rule, &self.account, entity, id)
    }
    pub fn select(&mut self, query: Select) -> Result<Vec<Row>, DbError> {
        scoped_select(self.tx, self.rule, &self.account, query)
    }
    pub fn count(&mut self, entity: usize, filter: Filter) -> Result<u64, DbError> {
        scoped_count(self.tx, self.rule, &self.account, entity, filter)
    }
    pub fn global_get(&mut self, entity: usize, id: i64) -> Result<Option<Row>, DbError> {
        global_read_only(self.rule, entity)?;
        self.tx.get(entity, id)
    }
    pub fn global_select(&mut self, query: &Select) -> Result<Vec<Row>, DbError> {
        global_read_only(self.rule, query.entity)?;
        self.tx.select(query)
    }
    pub fn global_count(&mut self, entity: usize, filter: Filter) -> Result<u64, DbError> {
        global_read_only(self.rule, entity)?;
        self.tx.count(entity, filter)
    }
}

/// Runs `work` in one write transaction scoped to `key`'s tenant. Needs `&mut Db` (the write
/// capability). Any `Err` of `work` rolls back; `Busy` is retried, so `work` must be re-runnable.
pub fn scoped_transaction<B, R, E, F>(db: &mut Db<B>, tenancy: &Arc<Tenancy>, key: &TenantKey, work: F) -> Result<R, E>
where
    B: Backend,
    R: Send + 'static,
    E: TxError,
    F: Fn(&mut ScopedTx<B::Conn>) -> Result<R, E> + Send + 'static,
{
    let rule = Arc::clone(tenancy);
    let key = *key;
    db.transaction_with(move |tx| {
        let mut scoped = ScopedTx::within(tx, &rule, &key);
        work(&mut scoped)
    })
}

/// Runs `work` in one read (one snapshot) scoped to `key`'s tenant. Takes a `DbReader`, so a
/// read handler can call it with what `&S` gives.
pub fn scoped_read<B, R, F>(db: &DbReader<B>, tenancy: &Arc<Tenancy>, key: &TenantKey, work: F) -> Result<R, DbError>
where
    B: Backend,
    R: Send + 'static,
    F: FnOnce(&mut ScopedRead<B::Conn>) -> Result<R, DbError> + Send + 'static,
{
    let rule = Arc::clone(tenancy);
    let account = key.account;
    db.read(move |tx| {
        let mut scoped = ScopedRead { tx, rule: &rule, account };
        work(&mut scoped)
    })
}
