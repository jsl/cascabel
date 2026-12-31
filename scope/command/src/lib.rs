//! Scoped, policy-checked operations over one database snapshot or write attempt.
//! Give handlers the views only. Keep construction and the raw pool in trusted startup code.

use cascabel_authz::{decide, own_collection, Allowed, Policy, Subject, Target};
use cascabel_scope_rule::{
    assign_class, global_read_allowed, ref_probe, scope_filter, scope_select, tenant_row,
    verify_classifications, Account, ClassSlot, EntityClass, Mark, Refusal,
};
use db_query::{by_id, by_ref, by_unique, Backend, Col, Connection, DbError, Filter, Select};
use db_runtime::{Db, ReadTx, WriteTx};
use db_schema::{field_index, Changeset, CmpOp, EntityDef, FieldType, OnDelete, Row, Schema, ValidRow, Value};
use std::sync::{Arc, Mutex};

/// Bind one schema entity to its policy resource and actions, in schema order.
pub struct Table {
    pub entity: &'static str,
    pub account: &'static str,
    pub owner: Option<&'static str>,
    pub resource: u8,
    pub read: u8,
    pub create: u8,
    pub update: u8,
    pub delete: u8,
}

struct Bound {
    table: Table,
    account: usize,
    owner: Option<usize>,
}

// The entity selects the slot and assign_class checks the account column.
fn same_policy_binding(a: &Bound, b: &Bound) -> bool {
    a.owner == b.owner
        && a.table.resource == b.table.resource
        && a.table.read == b.table.read
        && a.table.create == b.table.create
        && a.table.update == b.table.update
        && a.table.delete == b.table.delete
}

struct Rules {
    policy: Policy,
    tables: Vec<Option<Bound>>,
    marks: Vec<Mark>,
    classes: Vec<EntityClass>,
    refs: Vec<Vec<Option<usize>>>,
}

pub struct ScopedDb<B: Backend> {
    db: Db<B>,
    rules: Arc<Rules>,
}

pub enum CommandError<E> {
    Database(DbError),
    Refused(E),
}

impl<E> From<DbError> for CommandError<E> {
    fn from(error: DbError) -> Self {
        CommandError::Database(error)
    }
}

fn column(def: &EntityDef, name: &str) -> Result<usize, String> {
    if let Some(i) = field_index(def, name) {
        let field = &def.fields[i];
        if !field.nullable && matches!(field.ty, FieldType::Int { min, .. } if min >= 1) {
            return Ok(i);
        }
    }
    Err(format!("{}.{} must be a non-null positive Int", def.name, name))
}

fn bind_table(def: &EntityDef, table: Table) -> Result<Bound, String> {
    let account = column(def, table.account)?;
    let owner = match table.owner {
        Some(name) => Some(column(def, name)?),
        None => None,
    };
    if owner == Some(account) {
        return Err(format!("{} needs distinct account and owner fields", def.name));
    }
    // Referential actions must never change rows without an explicit policy check.
    for field in &def.fields {
        if let FieldType::Ref { on_delete, .. } = &field.ty {
            if *on_delete != OnDelete::Restrict {
                return Err(format!("{}.{} requires Restrict", def.name, field.name));
            }
        }
    }
    for unique in &def.uniques {
        if !unique.fields.contains(&account) {
            return Err(format!("{}.{} must include account", def.name, unique.name));
        }
    }
    Ok(Bound { table, account, owner })
}

fn schema_refs(schema: &Schema) -> Vec<Vec<Option<usize>>> {
    let mut refs = Vec::new();
    for e in 0..schema.len() {
        let mut fields = Vec::new();
        if let Some(def) = schema.entity(e) {
            for f in 0..def.fields.len() {
                fields.push(schema.ref_target(e, f));
            }
        }
        refs.push(fields);
    }
    refs
}

fn bind(schema: &Schema, declarations: Vec<Table>) -> Result<(Vec<Option<Bound>>, Vec<Mark>, Vec<EntityClass>, Vec<Vec<Option<usize>>>), String> {
    if schema.len() != declarations.len() {
        return Err("declare every entity exactly once in schema order".to_string());
    }
    let mut tables = Vec::new();
    let mut slots = Vec::new();
    let mut classes = Vec::new();
    for (i, table) in declarations.into_iter().enumerate() {
        let def = schema.entity(i).ok_or_else(|| "missing entity".to_string())?;
        if def.name != table.entity {
            return Err(format!("expected declaration for {}", def.name));
        }
        let b = bind_table(def, table)?;
        let cls = EntityClass::Owned(b.account);
        slots.push(ClassSlot::Assigned(cls));
        classes.push(cls);
        tables.push(Some(b));
    }
    let marks = verify_classifications(&slots).map_err(|w| format!("strict classification failed ({})", w.code()))?;
    Ok((tables, marks, classes, schema_refs(schema)))
}

/// Exhaustive builder for `ScopedDb` supporting owned tables, read-only global lookup tables,
/// and inaccessible system tables.
pub struct StrictScopedDb<B: Backend> {
    db: Db<B>,
    policy: Policy,
    slots: Vec<ClassSlot>,
    tables: Vec<Option<Bound>>,
    issues: Vec<String>,
}

impl<B: Backend> StrictScopedDb<B> {
    /// Repeated declarations must agree on both columns, the resource and every action.
    pub fn owned(mut self, table: Table) -> Self {
        let idx = match self.db.schema().find(table.entity) {
            Some(i) => i,
            None => {
                self.issues.push(format!("strict command: no entity {}", table.entity));
                return self;
            }
        };
        let def = match self.db.schema().entity(idx) {
            Some(d) => d,
            None => {
                self.issues.push(format!("strict command: missing entity {}", table.entity));
                return self;
            }
        };
        let name = table.entity;
        match bind_table(def, table) {
            Ok(b) => {
                let cls = EntityClass::Owned(b.account);
                let next = assign_class(self.slots[idx], cls);
                if matches!(next, ClassSlot::Conflict) && !matches!(self.slots[idx], ClassSlot::Conflict) {
                    self.issues.push(format!("strict command: {} classified twice with conflicting kinds", name));
                }
                self.slots[idx] = next;
                if let Some(previous) = &self.tables[idx] {
                    if !matches!(next, ClassSlot::Conflict) && !same_policy_binding(previous, &b) {
                        self.issues.push(format!(
                            "strict command: {} declared twice with different owner, resource or actions", name
                        ));
                    }
                } else {
                    self.tables[idx] = Some(b);
                }
            }
            Err(e) => {
                self.slots[idx] = ClassSlot::Assigned(EntityClass::Owned(0));
                self.issues.push(e);
            }
        }
        self
    }

    pub fn global(mut self, entity: &str) -> Self {
        self.record_non_owned(entity, EntityClass::Global);
        self
    }

    pub fn system(mut self, entity: &str) -> Self {
        self.record_non_owned(entity, EntityClass::System);
        self
    }

    fn record_non_owned(&mut self, entity: &str, cls: EntityClass) {
        let idx = match self.db.schema().find(entity) {
            Some(i) => i,
            None => {
                self.issues.push(format!("strict command: no entity {}", entity));
                return;
            }
        };
        let next = assign_class(self.slots[idx], cls);
        if matches!(next, ClassSlot::Conflict) && !matches!(self.slots[idx], ClassSlot::Conflict) {
            self.issues.push(format!("strict command: {} classified twice with conflicting kinds", entity));
        }
        self.slots[idx] = next;
    }

    pub fn finish(self) -> Result<ScopedDb<B>, String> {
        let schema = self.db.schema();
        let mut issues = self.issues;
        for (i, slot) in self.slots.iter().enumerate() {
            if matches!(slot, ClassSlot::Unclassified) {
                let name = schema.entity(i).map(|d| d.name.as_str()).unwrap_or("?");
                issues.push(format!("strict command: entity {} is unclassified", name));
            }
        }
        let marks = match verify_classifications(&self.slots) {
            Ok(m) => m,
            Err(why) => {
                if issues.is_empty() {
                    issues.push(format!("strict command: entity {} ({})", why.entity(), why.code()));
                }
                return Err(issues.join("; "));
            }
        };
        if !issues.is_empty() {
            return Err(issues.join("; "));
        }
        let classes = self
            .slots
            .iter()
            .map(|s| match s {
                ClassSlot::Assigned(c) => *c,
                _ => EntityClass::System,
            })
            .collect();
        let refs = schema_refs(schema);
        let rules = Rules { policy: self.policy, tables: self.tables, marks, classes, refs };
        Ok(ScopedDb { db: self.db, rules: Arc::new(rules) })
    }
}

fn misuse(reason: &str) -> DbError {
    DbError::Misuse(reason.to_string())
}

fn identity(allowed: &Allowed) -> Result<(Subject, Account), DbError> {
    let who = allowed.subject();
    if who.principal() as i64 <= 0 {
        return Err(misuse("identity outside positive storage range"));
    }
    let account = Account::new(who.account() as i64)
        .map_err(|_| misuse("identity outside positive storage range"))?;
    Ok((who, account))
}

impl<B: Backend> ScopedDb<B> {
    pub fn new(db: Db<B>, policy: Policy, tables: Vec<Table>) -> Result<Self, String> {
        let (bound, marks, classes, refs) = bind(db.schema(), tables)?;
        Ok(ScopedDb { db, rules: Arc::new(Rules { policy, tables: bound, marks, classes, refs }) })
    }

    pub fn strict(db: Db<B>, policy: Policy) -> StrictScopedDb<B> {
        let n = db.schema().len();
        let mut tables = Vec::with_capacity(n);
        for _ in 0..n {
            tables.push(None);
        }
        StrictScopedDb {
            db,
            policy,
            slots: vec![ClassSlot::Unclassified; n],
            tables,
            issues: Vec::new(),
        }
    }

    pub fn read<R, F>(&self, allowed: &Allowed, work: F) -> Result<R, DbError>
    where
        R: Send + 'static,
        F: FnOnce(&mut ScopedRead<B::Conn>) -> Result<R, DbError> + Send + 'static,
    {
        let (who, account) = identity(allowed)?;
        let rules = self.rules.clone();
        self.db.read(move |tx| work(&mut ScopedRead { source: Source::Reader(tx), rules: &rules, who, account }))
    }

    /// The runtime retries Busy. Return effects as data and dispatch only after success.
    pub fn command<R, E, F>(&mut self, allowed: &Allowed, work: F) -> Result<R, CommandError<E>>
    where
        R: Send + 'static,
        E: Send + 'static,
        F: Fn(&mut ScopedWrite<B::Conn>) -> Result<R, CommandError<E>> + Send + 'static,
    {
        let (who, account) = identity(allowed)?;
        let rules = self.rules.clone();
        // Db accepts only DbError. Keep the typed refusal out of band and return a
        // non-retryable error to the writer so it rolls back before we return it.
        let refusal = Arc::new(Mutex::new(None));
        let slot = refusal.clone();
        let result = self.db.transaction(move |tx| {
            match work(&mut ScopedWrite { tx, rules: &rules, who, account }) {
                Ok(value) => Ok(value),
                Err(CommandError::Database(error)) => Err(error),
                Err(CommandError::Refused(reason)) => {
                    *slot.lock().unwrap() = Some(reason);
                    Err(DbError::Rule("command refused".to_string()))
                }
            }
        });
        let reason = refusal.lock().unwrap().take();
        match reason {
            Some(reason) => Err(CommandError::Refused(reason)),
            None => result.map_err(CommandError::Database),
        }
    }
}

enum Source<'a, 'db, C: Connection> {
    Reader(&'a mut ReadTx<'db, C>),
    Writer(&'a mut WriteTx<'db, C>),
}

pub struct ScopedRead<'a, 'db, C: Connection> {
    source: Source<'a, 'db, C>,
    rules: &'a Rules,
    who: Subject,
    account: Account,
}

pub struct ScopedWrite<'a, 'db, C: Connection> {
    tx: &'a mut WriteTx<'db, C>,
    rules: &'a Rules,
    who: Subject,
    account: Account,
}

fn equal(field: usize, id: u64) -> Filter {
    Filter::Cmp { col: Col::Field(field), op: CmpOp::Eq, value: Value::Int(id as i64) }
}

fn rule_refusal(why: Refusal, entity: usize) -> DbError {
    match why {
        Refusal::Global => DbError::Misuse(format!("entity {} is global or system: use global_* for global lookup", entity)),
        Refusal::OutOfRange => DbError::Misuse("unknown scoped entity".to_string()),
        Refusal::OtherTenant => DbError::NotFound,
        Refusal::BadAccount => DbError::Misuse("bad account".to_string()),
    }
}

impl Rules {
    fn bound(&self, entity: usize) -> Result<&Bound, DbError> {
        match self.tables.get(entity) {
            Some(Some(b)) => Ok(b),
            Some(None) => Err(misuse("entity is global or system, not tenant-owned")),
            None => Err(misuse("unknown scoped entity")),
        }
    }

    fn owner_restricted(&self, who: Subject, b: &Bound, filter: Filter) -> Result<Filter, DbError> {
        let mut target = own_collection(&who, b.table.resource, b.table.read);
        if !decide(&self.policy, &who, &target) {
            let owner = b.owner.ok_or(DbError::NotFound)?;
            target.owner = who.principal();
            if !decide(&self.policy, &who, &target) {
                return Err(DbError::NotFound);
            }
            return Ok(Filter::And(vec![equal(owner, who.principal()), filter]));
        }
        Ok(filter)
    }

    // Policy grants are either collection-wide or owner-only. Apply both scope and
    // visibility before ordering, offset, limit or count using cascabel_scope_rule.
    fn restrict_select(&self, who: Subject, account: &Account, mut query: Select) -> Result<Select, DbError> {
        let entity = query.entity;
        let b = self.bound(entity)?;
        query.filter = self.owner_restricted(who, b, query.filter)?;
        scope_select(&self.marks, account, query).map_err(|e| rule_refusal(e.why, entity))
    }

    fn restrict(&self, who: Subject, account: &Account, entity: usize, filter: Filter) -> Result<Filter, DbError> {
        let b = self.bound(entity)?;
        let inner = self.owner_restricted(who, b, filter)?;
        scope_filter(&self.marks, entity, account, inner).map_err(|e| rule_refusal(e.why, entity))
    }
}

impl<'a, 'db, C: Connection> ScopedRead<'a, 'db, C> {
    fn schema(&self) -> &Schema {
        match &self.source {
            Source::Reader(tx) => tx.schema(),
            Source::Writer(tx) => tx.schema(),
        }
    }

    pub fn select(&mut self, query: Select) -> Result<Vec<Row>, DbError> {
        let scoped = self.rules.restrict_select(self.who, &self.account, query)?;
        match &mut self.source {
            Source::Reader(tx) => tx.select(&scoped),
            Source::Writer(tx) => tx.select(&scoped),
        }
    }

    pub fn get(&mut self, entity: usize, id: i64) -> Result<Option<Row>, DbError> {
        Ok(self.select(by_id(entity, id))?.into_iter().next())
    }

    pub fn get_by(&mut self, entity: usize, unique: usize, key: &[Value]) -> Result<Option<Row>, DbError> {
        let query = by_unique(self.schema(), entity, unique, key)?;
        Ok(self.select(query)?.into_iter().next())
    }

    pub fn referencing(&mut self, entity: usize, field: usize, id: i64) -> Result<Vec<Row>, DbError> {
        let parent = self.schema().ref_target(entity, field).ok_or_else(|| misuse("expected reference"))?;
        if self.get(parent, id)?.is_none() {
            return Ok(Vec::new());
        }
        self.select(by_ref(entity, field, id))
    }

    pub fn count(&mut self, entity: usize, filter: Filter) -> Result<u64, DbError> {
        let scoped = self.rules.restrict(self.who, &self.account, entity, filter)?;
        match &mut self.source {
            Source::Reader(tx) => tx.count(entity, scoped),
            Source::Writer(tx) => tx.count(entity, scoped),
        }
    }

    /// Reads a row of a `.global` lookup entity (refused on `.owned` and `.system` entities).
    pub fn global_get(&mut self, entity: usize, id: i64) -> Result<Option<Row>, DbError> {
        global_read_allowed(&self.rules.classes, entity).map_err(|why| rule_refusal(why, entity))?;
        match &mut self.source {
            Source::Reader(tx) => tx.get(entity, id),
            Source::Writer(tx) => tx.get(entity, id),
        }
    }

    /// Queries a `.global` lookup entity (refused on `.owned` and `.system` entities).
    pub fn global_select(&mut self, query: &Select) -> Result<Vec<Row>, DbError> {
        global_read_allowed(&self.rules.classes, query.entity).map_err(|why| rule_refusal(why, query.entity))?;
        match &mut self.source {
            Source::Reader(tx) => tx.select(query),
            Source::Writer(tx) => tx.select(query),
        }
    }

    /// Counts rows of a `.global` lookup entity (refused on `.owned` and `.system` entities).
    pub fn global_count(&mut self, entity: usize, filter: Filter) -> Result<u64, DbError> {
        global_read_allowed(&self.rules.classes, entity).map_err(|why| rule_refusal(why, entity))?;
        match &mut self.source {
            Source::Reader(tx) => tx.count(entity, filter),
            Source::Writer(tx) => tx.count(entity, filter),
        }
    }
}

impl<'a, 'db, C: Connection> ScopedWrite<'a, 'db, C> {
    pub fn read(&mut self) -> ScopedRead<'_, 'db, C> {
        ScopedRead { source: Source::Writer(self.tx), rules: self.rules, who: self.who, account: self.account }
    }

    fn existing(&mut self, entity: usize, id: i64, action: u8) -> Result<Row, DbError> {
        let row = self.read().get(entity, id)?.ok_or(DbError::NotFound)?;
        let b = self.rules.bound(entity)?;
        let owner = match b.owner {
            Some(i) => match row.get(i) {
                Some(Value::Int(value)) if *value > 0 => *value as u64,
                _ => return Err(DbError::Corrupt("invalid owner".to_string())),
            },
            None => 0,
        };
        let target = Target { resource: b.table.resource, action, object: id as u64,
                              account: self.who.account(), owner };
        if !decide(&self.rules.policy, &self.who, &target) {
            return Err(DbError::NotFound);
        }
        Ok(row)
    }

    fn validate(&mut self, entity: usize, mut changes: Changeset, fields: &[(usize, Value)]) -> Result<ValidRow, DbError> {
        let b = self.rules.bound(entity)?;
        for (field, value) in fields {
            if *field == b.account || Some(*field) == b.owner {
                return Err(misuse("account and owner are assigned by the scope"));
            }
            changes.put(*field, value.clone());
        }
        let valid = changes.validate().map_err(DbError::Invalid)?;
        let targets = match self.rules.refs.get(entity) {
            Some(t) => t.clone(),
            None => return Err(misuse("unknown scoped entity")),
        };
        for (field, target) in targets.iter().enumerate() {
            let parent = match target {
                Some(p) => *p,
                None => continue,
            };
            let value = match valid.values().get(field) {
                Some(v) => v,
                None => return Err(misuse("ref field out of range")),
            };
            match ref_probe(&self.rules.marks, &self.account, parent, value) {
                Ok(Some(probe)) => {
                    if self.read().select(probe)?.len() != 1 {
                        return Err(DbError::NotFound);
                    }
                }
                Ok(None) => {}
                Err(why) => return Err(rule_refusal(why, parent)),
            }
        }
        Ok(valid)
    }

    pub fn insert(&mut self, entity: usize, fields: &[(usize, Value)]) -> Result<i64, DbError> {
        let b = self.rules.bound(entity)?;
        let target = own_collection(&self.who, b.table.resource, b.table.create);
        if !decide(&self.rules.policy, &self.who, &target) {
            return Err(DbError::NotFound);
        }
        let def = self.tx.schema().entity(entity).ok_or(DbError::NotFound)?;
        let mut changes = Changeset::for_insert(def);
        changes.put(b.account, Value::Int(self.who.account() as i64));
        if let Some(owner) = b.owner {
            changes.put(owner, Value::Int(self.who.principal() as i64));
        }
        let valid = self.validate(entity, changes, fields)?;
        let valid = tenant_row(&self.rules.marks, entity, &self.account, &valid).map_err(|why| rule_refusal(why, entity))?;
        self.tx.insert(valid)
    }

    pub fn update(&mut self, entity: usize, id: i64, fields: &[(usize, Value)]) -> Result<(), DbError> {
        let action = self.rules.bound(entity)?.table.update;
        let row = self.existing(entity, id, action)?;
        let valid = self.validate(entity, Changeset::for_update(&row), fields)?;
        let valid = tenant_row(&self.rules.marks, entity, &self.account, &valid).map_err(|why| rule_refusal(why, entity))?;
        self.tx.update(valid)
    }

    pub fn delete(&mut self, entity: usize, id: i64) -> Result<bool, DbError> {
        let action = self.rules.bound(entity)?.table.delete;
        self.existing(entity, id, action)?;
        self.tx.delete(entity, id)
    }
}
