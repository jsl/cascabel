//! cascabel_scope: tenant-scoped persistence over `db_runtime` (docs/access-control.md §4).
//!
//! Two layers:
//!
//! - `scoped` (re-exported here): `owned_by` markers, `Tenancy`, and
//!   `scoped_transaction(&mut db, &tenancy, &TenantKey, |tx| ..)` / `scoped_read`, a
//!   multi-entity transaction in which every statement on an owned entity carries the account
//!   filter, inserts and updates keep the tenant's account, `Ref`s stay in the tenant, and
//!   global entities are reached only through `global_*` methods. The rule is the proved
//!   `cascabel_scope_rule`.
//! - `TenantTable`: the one-entity layer over it, with `Allowed`-taking helpers:
//!   `list(&Tenant)`, `for_insert(&Allowed)` (account and owner put), `insert`, `get`, `edit`,
//!   `delete` (the object id from the `Allowed`, not from the caller; another account's row is
//!   not there; `edit` writes the account and owner back after the caller's changes).
//!
//! `locate(id)` is the one call without evidence: it gives only the account and owner, for
//! the router's object guard to decide with. Writes take `&mut self`: the table owns the
//! entity's write handle (`Db`), so a read handler, which holds the table through `&S`,
//! cannot write (docs/concurrency.md §7). Rust dialect, tested; the rule it applies is proved.

mod scoped;

pub use scoped::{
    owned_by, scoped_read, scoped_transaction, JobAccount, OwnedBy, ScopeError, ScopedRead, ScopedTx,
    StrictTenancy, Tenancy, TenantKey,
};

use std::sync::Arc;

use cascabel::Located;
use cascabel_authz::{Allowed, Tenant};
use db_query::{Backend, Col, DbError, Dir, Filter, Select};
use db_runtime::{Db, DbReader};
use db_schema::{Changeset, EntityDef, FieldType, Row, ValidRow, Value};

pub struct TenantTable<B: Backend> {
    db: Db<B>,
    reader: DbReader<B>,
    tenancy: Arc<Tenancy>,
    def: Arc<EntityDef>,
    entity: usize,
    account: usize,
    owner: Option<usize>,
}

fn int_field(def: &EntityDef, name: &str) -> Result<usize, String> {
    match def.fields.iter().position(|f| f.name == name) {
        Some(i) => match def.fields[i].ty {
            FieldType::Int { min, .. } if !def.fields[i].nullable && min >= 1 => Ok(i),
            _ => Err(format!("{}.{} must be a non-null Int with min >= 1", def.name, name)),
        },
        None => Err(format!("{} has no field {}", def.name, name)),
    }
}

fn int_of(row: &Row, field: usize) -> u64 {
    match row.get(field) {
        Some(Value::Int(n)) if *n > 0 => *n as u64,
        _ => 0,
    }
}

impl<B: Backend> TenantTable<B> {
    /// Takes the database; checks that `account` (and `owner`) are non-null positive Int
    /// fields of the entity, and marks the entity `owned_by(account)` (so every unique of it
    /// must include the account).
    pub fn new(db: Db<B>, def: Arc<EntityDef>, entity: usize, account: &str, owner: Option<&str>) -> Result<TenantTable<B>, String> {
        let account = int_field(&def, account)?;
        let owner = match owner {
            Some(name) => Some(int_field(&def, name)?),
            None => None,
        };
        let tenancy = match Tenancy::new(db.schema(), &[owned_by(&def.name, &def.fields[account].name)]) {
            Ok(t) => Arc::new(t),
            Err(issues) => return Err(issues.join("; ")),
        };
        if tenancy.account_field(entity) != Some(account) {
            return Err(format!("{} is not entity {} of the schema", def.name, entity));
        }
        let reader = db.reader();
        Ok(TenantTable { db, reader, tenancy, def, entity, account, owner })
    }

    pub fn def(&self) -> &Arc<EntityDef> {
        &self.def
    }

    /// The tenancy this table scopes with (its entity owned, every other entity global).
    pub fn tenancy(&self) -> &Arc<Tenancy> {
        &self.tenancy
    }

    /// Where row `id` lives, for an object guard. `None`: no such row.
    pub fn locate(&self, id: i64) -> Result<Option<Located>, DbError> {
        let (entity, account, owner) = (self.entity, self.account, self.owner);
        self.reader.read(move |tx| {
            Ok(tx.get(entity, id)?.map(|row| Located {
                account: int_of(&row, account),
                owner: match owner {
                    Some(o) => int_of(&row, o),
                    None => 0,
                },
            }))
        })
    }

    /// The tenant's rows matching `filter`, in `order` (id ascending when empty).
    pub fn list(&self, tenant: &Tenant, filter: Filter, order: Vec<(Col, Dir)>) -> Result<Vec<Row>, DbError> {
        let order = if order.is_empty() { vec![(Col::Id, Dir::Asc)] } else { order };
        let query = Select { entity: self.entity, filter, order, limit: None, offset: 0 };
        scoped_read(&self.reader, &self.tenancy, &TenantKey::of(tenant), move |tx| tx.select(query))
    }

    /// A changeset for a new row in the evidence's account, owned by its subject.
    pub fn for_insert(&self, allowed: &Allowed) -> Changeset {
        let mut cs = Changeset::for_insert(&self.def);
        cs.put(self.account, Value::Int(allowed.tenant().account() as i64));
        if let Some(o) = self.owner {
            cs.put(o, Value::Int(allowed.subject().principal() as i64));
        }
        cs
    }

    /// Inserts `row` (from `for_insert`) and returns its id. A row of another entity, an
    /// update, another account, or a `Ref` to another account's row is `NotFound`.
    pub fn insert(&mut self, allowed: &Allowed, row: ValidRow) -> Result<i64, DbError> {
        if row.id().is_some() || row.def().name != self.def.name {
            return Err(DbError::NotFound);
        }
        scoped_transaction(&mut self.db, &self.tenancy, &TenantKey::of(&allowed.tenant()), move |tx| tx.insert(&row))
    }

    /// The row the evidence is about, if it exists in the evidence's account.
    pub fn get(&self, allowed: &Allowed) -> Result<Option<Row>, DbError> {
        let (entity, id) = (self.entity, allowed.object() as i64);
        scoped_read(&self.reader, &self.tenancy, &TenantKey::of(&allowed.tenant()), move |tx| tx.get(entity, id))
    }

    /// In one transaction: reads the row the evidence is about (`NotFound` if missing or in
    /// another account), lets `change` build a changeset from it (`None`: nothing to change,
    /// returns `false`), writes the account and owner back, validates and updates.
    pub fn edit<F>(&mut self, allowed: &Allowed, change: F) -> Result<bool, DbError>
    where
        F: Fn(&Row) -> Result<Option<Changeset>, DbError> + Send + 'static,
    {
        let (entity, account, owner, id) = (self.entity, self.account, self.owner, allowed.object() as i64);
        scoped_transaction(&mut self.db, &self.tenancy, &TenantKey::of(&allowed.tenant()), move |tx| {
            let row = match tx.get(entity, id)? {
                Some(row) => row,
                None => return Err(DbError::NotFound),
            };
            let mut cs = match change(&row)? {
                Some(cs) => cs,
                None => return Ok(false),
            };
            cs.put(account, Value::Int(tx.account() as i64));
            if let Some(o) = owner {
                cs.put(o, Value::Int(int_of(&row, o) as i64));
            }
            let valid = cs.validate().map_err(DbError::Invalid)?;
            if valid.id() != Some(id) {
                return Err(DbError::NotFound);
            }
            tx.update(&valid)?;
            Ok(true)
        })
    }

    /// Deletes the row the evidence is about; `false` if missing or in another account.
    pub fn delete(&mut self, allowed: &Allowed) -> Result<bool, DbError> {
        let (entity, id) = (self.entity, allowed.object() as i64);
        scoped_transaction(&mut self.db, &self.tenancy, &TenantKey::of(&allowed.tenant()), move |tx| tx.delete(entity, id))
    }
}
