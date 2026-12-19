//! cascabel_admin_web: the back office's shell (Rust dialect), over the proved planning core
//! `cascabel_admin` (admin/src/lib.rt).
//!
//! An app writes one `AdminDecl` (which entities, which fields are listed, filtered, sorted,
//! shown and editable, which fields are personal, secret or derived, which operations exist).
//! `Admin::new` resolves it against the app's `Schema` and `Access` policy, asks the core to
//! `plan` it (the only way to get an `AdminPlan`, whose invariant says no secret or derived
//! field is editable, no secret field is shown, no value of a non-plain field is audited and
//! every route names a declared rule), and keeps the result. Each index page (and the audit
//! page) is a `cascabel_lists` list declared from the plan (`lists.rs`): filtering, sorting,
//! keyset paging and the CSV export are the lists library's. `Admin::register` adds every
//! planned route to a `SecureBuilder` with `page_for`/`post_for` and the route's rule, so an
//! admin page without a rule cannot exist; `describe()` renders the whole surface as a table
//! and as JSON for review.
//!
//! Pages are server-rendered typed `Html` (no hand-written markup, no JavaScript). Forms are
//! derived from the schema (`db_schema::form_fields`) and validated by `Changeset`. Every row
//! is reached through the account in the evidence (`Allowed`), and every write and its audit
//! row are one database transaction. Tested, not proved; the decisions it relies on
//! (`cascabel_authz::authorize`, `cascabel_admin::plan`) are proved.

use std::sync::Arc;

use cascabel::{Access, Guard, SecureBuilder};
use cascabel_admin::{
    is_bulk, plan, AdminPlan, EntitySpec, FieldUse, OpSpec, PlanError, RuleRef, KIND_DERIVED, KIND_PERSONAL, KIND_PLAIN,
    KIND_SECRET, KIND_TENANT, OP_BULK_DELETE, OP_BULK_SET, OP_CREATE, OP_DELETE, OP_EDIT, OP_EXPORT, OP_VIEW, PAGE_AUDIT,
    PAGE_BULK, PAGE_CONFIRM, PAGE_CREATE, PAGE_DELETE, PAGE_DETAIL, PAGE_EDIT, PAGE_EXPORT, PAGE_INDEX, PAGE_NEW, PAGE_UPDATE,
};
use cascabel_authz::{Hmac, Policy};
use cascabel_lists::{DeclIssue, ListDecl};
use db_query::Backend;
use db_runtime::Db;
use db_schema::{entity_def_eq, field_conforms, parse_field, EntityDef, FieldType, Value};

pub mod describe;
pub mod lists;
pub mod pages;
pub mod routes;
pub mod store;

pub use lists::{selected_id, split_selection, Selection, MAX_SELECTED, SELECTION_KEYS};
pub use pages::HasAdmin;
pub use routes::{AdminRoute0, AdminRoute1, EntityPage, RowPage};
pub use store::{audit_entity, AUDIT_ENTITY};

/// The rule actions every admin page is guarded by, on the entity's resource. A policy that
/// wants a back office declares them; ordinary app rules (`view`, `edit`) never open it.
pub const ADMIN_VIEW: &str = "admin_view";
pub const ADMIN_CREATE: &str = "admin_create";
pub const ADMIN_EDIT: &str = "admin_edit";
pub const ADMIN_DELETE: &str = "admin_delete";
/// The rule of the CSV export (`exportable`): downloading every row is its own grant.
pub const ADMIN_EXPORT: &str = "admin_export";

// ---------------------------------------------------------------- the declaration

/// A declared bulk action: its name is also the action of its rule on the entity's resource.
#[derive(Clone, Debug)]
pub enum BulkDecl {
    Delete { name: &'static str },
    Set { name: &'static str, field: &'static str, value: &'static str },
}

/// One entity in the back office. Built with `EntityDecl::tenant_scoped`: every admin entity
/// names its account column, so no admin page can reach another account's rows.
#[derive(Clone, Debug)]
pub struct EntityDecl {
    entity: &'static str,
    account: &'static str,
    owner: Option<&'static str>,
    list: Vec<&'static str>,
    filter: Vec<&'static str>,
    sort: Vec<&'static str>,
    detail: Vec<&'static str>,
    edit: Vec<&'static str>,
    personal: Vec<&'static str>,
    secret: Vec<&'static str>,
    derived: Vec<&'static str>,
    audit_values: Vec<&'static str>,
    create: bool,
    delete: bool,
    export: bool,
    bulk: Vec<BulkDecl>,
}

impl EntityDecl {
    /// The entity `entity` (also the policy resource that guards it), whose rows belong to
    /// the account in the non-null Int column `account`. Read-only until `editable`,
    /// `creatable` or `deletable` say otherwise.
    pub fn tenant_scoped(entity: &'static str, account: &'static str) -> EntityDecl {
        EntityDecl {
            entity,
            account,
            owner: None,
            list: Vec::new(),
            filter: Vec::new(),
            sort: Vec::new(),
            detail: Vec::new(),
            edit: Vec::new(),
            personal: Vec::new(),
            secret: Vec::new(),
            derived: Vec::new(),
            audit_values: Vec::new(),
            create: false,
            delete: false,
            export: false,
            bulk: Vec::new(),
        }
    }
    /// The owner column (set from the signed-in user on create, never edited).
    pub fn owner(mut self, field: &'static str) -> EntityDecl {
        self.owner = Some(field);
        self
    }
    /// Columns of the index page, in order.
    pub fn list(mut self, fields: &[&'static str]) -> EntityDecl {
        self.list.extend_from_slice(fields);
        self
    }
    pub fn filter(mut self, fields: &[&'static str]) -> EntityDecl {
        self.filter.extend_from_slice(fields);
        self
    }
    pub fn sort(mut self, fields: &[&'static str]) -> EntityDecl {
        self.sort.extend_from_slice(fields);
        self
    }
    /// Shown on the detail page besides the listed and editable fields.
    pub fn detail(mut self, fields: &[&'static str]) -> EntityDecl {
        self.detail.extend_from_slice(fields);
        self
    }
    /// The fields of the create and edit forms; turns on the Edit operation (`admin_edit`).
    pub fn editable(mut self, fields: &[&'static str]) -> EntityDecl {
        self.edit.extend_from_slice(fields);
        self
    }
    /// Personal data: shown and editable if declared so, never written to the audit log.
    pub fn personal(mut self, fields: &[&'static str]) -> EntityDecl {
        self.personal.extend_from_slice(fields);
        self
    }
    /// Never shown, edited, filtered, sorted or audited.
    pub fn secret(mut self, fields: &[&'static str]) -> EntityDecl {
        self.secret.extend_from_slice(fields);
        self
    }
    /// Set by the system: shown, never edited.
    pub fn derived(mut self, fields: &[&'static str]) -> EntityDecl {
        self.derived.extend_from_slice(fields);
        self
    }
    /// Plain fields whose before and after values the audit log records (by default only
    /// changed field names are recorded). Any other kind is refused by the plan.
    pub fn audit_values(mut self, fields: &[&'static str]) -> EntityDecl {
        self.audit_values.extend_from_slice(fields);
        self
    }
    /// Turns on the Create operation (`admin_create`); the form is the editable fields.
    pub fn creatable(mut self) -> EntityDecl {
        self.create = true;
        self
    }
    /// Turns on the Delete operation (`admin_delete`), with a confirmation page.
    pub fn deletable(mut self) -> EntityDecl {
        self.delete = true;
        self
    }
    /// Turns on the Export operation (`admin_export`): `GET /admin/<entity>/export` answers the
    /// index page's list (same filters and order, every page) as CSV, with the listed columns
    /// only (`cascabel_lists::export_csv`: RFC 4180, formula cells neutralised, row-bounded).
    pub fn exportable(mut self) -> EntityDecl {
        self.export = true;
        self
    }
    /// A bulk action that deletes the selected rows, guarded by the rule `entity.name`.
    pub fn bulk_delete(mut self, name: &'static str) -> EntityDecl {
        self.bulk.push(BulkDecl::Delete { name });
        self
    }
    /// A bulk action that sets `field` to `value` (text, parsed by the field's type) on the
    /// selected rows, guarded by the rule `entity.name`.
    pub fn bulk_set(mut self, name: &'static str, field: &'static str, value: &'static str) -> EntityDecl {
        self.bulk.push(BulkDecl::Set { name, field, value });
        self
    }
}

/// The whole back office.
#[derive(Clone, Debug)]
pub struct AdminDecl {
    entities: Vec<EntityDecl>,
    audit: (&'static str, &'static str),
    globals: Vec<&'static str>,
}

impl AdminDecl {
    /// No entities yet; the audit page is guarded by the rule `audit.view`.
    pub fn new() -> AdminDecl {
        AdminDecl { entities: Vec::new(), audit: ("audit", "view"), globals: Vec::new() }
    }
    pub fn entity(mut self, e: EntityDecl) -> AdminDecl {
        self.entities.push(e);
        self
    }
    /// Declares `entity` as global reference data (a currency, a country): its rows belong to
    /// no account, so an editable `Ref` to it is checked only for existence, not against the
    /// writer's account. Refused at `Admin::new` if the entity is not in the schema
    /// (`admin.unknown_entity`), has a field named like any back-office entity's account column
    /// (`admin.global_has_tenant`: its rows would belong to accounts after all), or is also a
    /// back-office entity (`admin.global_scoped`). Without it, a `Ref` to an entity outside the
    /// back office is refused (`admin.unscoped_ref`).
    pub fn global(mut self, entity: &'static str) -> AdminDecl {
        self.globals.push(entity);
        self
    }

    /// The rule that guards `/admin/audit`.
    pub fn audit_rule(mut self, resource: &'static str, action: &'static str) -> AdminDecl {
        self.audit = (resource, action);
        self
    }
}

// ---------------------------------------------------------------- errors

/// Why a declaration was refused. `code()` is stable and machine-readable; `message()` names
/// the entity and field.
#[derive(Clone, Debug, PartialEq)]
pub enum AdminError {
    UnknownEntity(String),
    DuplicateEntity(String),
    ReservedName(String),
    UnknownField(String, String),
    ConflictingKind(String, String),
    BadTenantField(String, String),
    UnsupportedType(String, String),
    CreateMissingField(String, String),
    BadBulkValue(String, String),
    /// An editable Ref field whose target entity is not in the back office, so no account
    /// check can be made on the row it names: (entity, field).
    UnscopedRef(String, String),
    /// A `global` entity with a field named like a back-office account column: (entity, field).
    GlobalHasTenant(String, String),
    /// A `global` entity that is also declared as a back-office entity.
    GlobalScoped(String),
    NoAuditEntity,
    /// The planning core refused it: its code, the entity and the field or operation.
    Plan(&'static str, String, String),
    /// `cascabel_lists` refused the entity's list: its code (`lists.decl.*`), the entity and
    /// the field.
    List(&'static str, String, String),
    /// The entity's list declaration permits other fields than the plan (never expected).
    ListMismatch(String),
}

impl AdminError {
    pub fn code(&self) -> &'static str {
        match self {
            AdminError::UnknownEntity(_) => "admin.unknown_entity",
            AdminError::DuplicateEntity(_) => "admin.duplicate_entity",
            AdminError::ReservedName(_) => "admin.reserved_name",
            AdminError::UnknownField(..) => "admin.unknown_field",
            AdminError::ConflictingKind(..) => "admin.conflicting_kind",
            AdminError::BadTenantField(..) => "admin.bad_tenant_field",
            AdminError::UnsupportedType(..) => "admin.unsupported_type",
            AdminError::CreateMissingField(..) => "admin.create_missing_field",
            AdminError::BadBulkValue(..) => "admin.bad_bulk_value",
            AdminError::UnscopedRef(..) => "admin.unscoped_ref",
            AdminError::GlobalHasTenant(..) => "admin.global_has_tenant",
            AdminError::GlobalScoped(..) => "admin.global_scoped",
            AdminError::NoAuditEntity => "admin.no_audit_entity",
            AdminError::Plan(code, _, _) => code,
            AdminError::List(code, _, _) => code,
            AdminError::ListMismatch(_) => "admin.list_mismatch",
        }
    }

    pub fn message(&self) -> String {
        match self {
            AdminError::UnknownEntity(e) => format!("{}: the schema has no entity {}", self.code(), e),
            AdminError::DuplicateEntity(e) | AdminError::ReservedName(e) | AdminError::ListMismatch(e) | AdminError::GlobalScoped(e) => format!("{}: {}", self.code(), e),
            AdminError::UnknownField(e, f)
            | AdminError::ConflictingKind(e, f)
            | AdminError::BadTenantField(e, f)
            | AdminError::UnsupportedType(e, f)
            | AdminError::CreateMissingField(e, f)
            | AdminError::BadBulkValue(e, f)
            | AdminError::UnscopedRef(e, f)
            | AdminError::GlobalHasTenant(e, f) => format!("{}: {}.{}", self.code(), e, f),
            AdminError::NoAuditEntity => format!("{}: add store::audit_entity() to the schema", self.code()),
            AdminError::Plan(code, e, item) => format!("{}: {} {}", code, e, item),
            AdminError::List(code, e, f) => format!("{}: {}.{}", code, e, f),
        }
    }
}

// ---------------------------------------------------------------- the policy, as declared

/// The policy's declared (resource, action) pairs and who each grants to, read from
/// `PolicyDecl::table()`. SEAM: `PolicyDecl` has no public accessor for its declarations; the
/// integrator should add `PolicyDecl::declared()` (see admin/PROOF-STATUS.md) and replace
/// this parse. The table is the framework's own rendering, so the parse is exact today.
#[derive(Clone, Debug)]
pub struct PolicyView {
    pub roles: Vec<String>,
    /// (resource, action, one cell per role: "yes", "own" or "").
    pub rows: Vec<(String, String, Vec<String>)>,
}

impl PolicyView {
    pub fn from_table(table: &str) -> PolicyView {
        let mut roles = Vec::new();
        let mut rows = Vec::new();
        for line in table.lines() {
            if !line.starts_with("| ") {
                continue;
            }
            let cells: Vec<String> = line.split('|').map(|c| c.trim().to_string()).collect();
            // A row "| a | b | c |" splits into "", a, b, c, "".
            if cells.len() < 4 {
                continue;
            }
            let inner = cells[1..cells.len() - 1].to_vec();
            if inner[0] == "resource" && inner[1] == "action" {
                roles = inner[2..].to_vec();
            } else {
                rows.push((inner[0].clone(), inner[1].clone(), inner[2..].to_vec()));
            }
        }
        PolicyView { roles, rows }
    }

    /// Who the rule grants to, as "role (yes/own)" pieces.
    pub fn grants(&self, resource: &str, action: &str) -> Vec<(String, String)> {
        for (r, a, cells) in self.rows.iter() {
            if r == resource && a == action {
                return self.roles.iter().cloned().zip(cells.iter().cloned()).collect();
            }
        }
        self.roles.iter().map(|r| (r.clone(), String::new())).collect()
    }
}

// ---------------------------------------------------------------- the resolved back office

/// One resolved operation.
#[derive(Clone)]
pub struct OpInfo {
    pub op: u8,
    /// The rule's action (also the bulk action's name).
    pub action: &'static str,
    /// A bulk change's field and value.
    pub field: usize,
    pub value: Option<Value>,
}

/// One resolved entity.
#[derive(Clone)]
pub struct EntityInfo {
    pub name: &'static str,
    pub index: usize,
    pub def: Arc<EntityDef>,
    pub account: usize,
    pub owner: Option<usize>,
    /// Columns of the index page, in declared order.
    pub list: Vec<usize>,
    /// Fields of the detail page: listed, then detail, then editable (each once).
    pub shown: Vec<usize>,
    /// Fields of the create and edit forms, in declared order.
    pub editable: Vec<usize>,
    pub ops: Vec<OpInfo>,
    /// The index page's list (and the export's), declared from the plan (`lists.rs`).
    pub listing: Arc<ListDecl>,
    /// Each editable Ref field and where its target's rows keep their account: a written
    /// reference must name a row of the writer's own account (else `missing_ref`, as for a
    /// row that does not exist).
    pub refs: Vec<RefCheck>,
}

/// An editable Ref field of an admin entity: the field, the target entity (schema index) and
/// the target's account column (`None` for a `global` target: existence only).
#[derive(Clone, Copy, Debug)]
pub struct RefCheck {
    pub field: usize,
    pub target: usize,
    pub target_account: Option<usize>,
}

impl EntityInfo {
    pub fn op(&self, code: u8) -> Option<&OpInfo> {
        self.ops.iter().find(|o| o.op == code)
    }
}

/// The checked back office: the plan, what it names, the policy and the store.
pub struct Admin<B: Backend> {
    pub(crate) plan: AdminPlan,
    pub(crate) entities: Vec<EntityInfo>,
    pub(crate) policy: Policy,
    pub(crate) view: PolicyView,
    pub(crate) audit: (&'static str, &'static str),
    pub(crate) store: store::Store<B>,
    /// The audit page's list.
    pub(crate) audit_list: Arc<ListDecl>,
    /// Seals and opens the lists' keyset cursors.
    pub(crate) cursor_key: Arc<Hmac>,
}

fn names_of(def: &EntityDef, entity: &str, names: &[&'static str], errors: &mut Vec<AdminError>) -> Vec<usize> {
    let mut out = Vec::new();
    for n in names.iter() {
        match def.fields.iter().position(|f| f.name == *n) {
            Some(i) => {
                if !out.contains(&i) {
                    out.push(i);
                }
            }
            None => errors.push(AdminError::UnknownField(entity.to_string(), n.to_string())),
        }
    }
    out
}

fn tenant_field(def: &EntityDef, entity: &str, name: &str, errors: &mut Vec<AdminError>) -> usize {
    match def.fields.iter().position(|f| f.name == name) {
        Some(i) => {
            let ok = matches!(def.fields[i].ty, FieldType::Int { min, .. } if min >= 1) && !def.fields[i].nullable;
            if !ok {
                errors.push(AdminError::BadTenantField(entity.to_string(), name.to_string()));
            }
            i
        }
        None => {
            errors.push(AdminError::UnknownField(entity.to_string(), name.to_string()));
            0
        }
    }
}

/// Numbers names: the index of `name` in `table`, added if missing.
fn intern(table: &mut Vec<String>, name: &str) -> u32 {
    match table.iter().position(|n| n == name) {
        Some(i) => i as u32,
        None => {
            table.push(name.to_string());
            (table.len() - 1) as u32
        }
    }
}

fn op_label(op: &OpInfo) -> String {
    match op.op {
        OP_VIEW => "view".to_string(),
        OP_CREATE => "create".to_string(),
        OP_EDIT => "edit".to_string(),
        OP_DELETE => "delete".to_string(),
        OP_EXPORT => "export".to_string(),
        _ => format!("bulk {}", op.action),
    }
}

impl<B: Backend> Admin<B> {
    /// Resolves `decl` against the schema of `db` and the policy of `access`, and plans it.
    /// Every problem is returned at once; an app prints them and does not start.
    pub fn new(decl: AdminDecl, db: Db<B>, access: &Access) -> Result<Admin<B>, Vec<AdminError>> {
        let view = PolicyView::from_table(&access.policy_table());
        let schema = db.schema().clone();
        let mut errors = Vec::new();
        let audit_index = match schema.find(AUDIT_ENTITY) {
            Some(i) => match schema.entity(i) {
                Some(def) if entity_def_eq(def, &audit_entity()) => Some((i, Arc::clone(def))),
                _ => None,
            },
            None => None,
        };
        if audit_index.is_none() {
            errors.push(AdminError::NoAuditEntity);
        }
        let mut resources: Vec<String> = Vec::new();
        let mut actions: Vec<String> = Vec::new();
        let mut declared = Vec::new();
        for (r, a, _) in view.rows.iter() {
            declared.push(RuleRef { resource: intern(&mut resources, r), action: intern(&mut actions, a) });
        }
        let mut resolved: Vec<Resolved> = Vec::new();
        let mut specs: Vec<EntitySpec> = Vec::new();
        for (k, e) in decl.entities.iter().enumerate() {
            if decl.entities[..k].iter().any(|o| o.entity == e.entity) {
                errors.push(AdminError::DuplicateEntity(e.entity.to_string()));
                continue;
            }
            // The entity's name is a path segment of its typed routes (`routes.rs`): a schema
            // identifier always is one; anything else is refused here, never a panic in `lit`.
            if e.entity == "audit" || e.entity == "bulk" || e.entity == AUDIT_ENTITY || !cascabel::pure::is_literal_segment(e.entity.as_bytes()) {
                errors.push(AdminError::ReservedName(e.entity.to_string()));
                continue;
            }
            let (index, def) = match schema.find(e.entity).and_then(|i| schema.entity(i).map(|d| (i, Arc::clone(d)))) {
                Some(found) => found,
                None => {
                    errors.push(AdminError::UnknownEntity(e.entity.to_string()));
                    continue;
                }
            };
            let name = e.entity;
            let account = tenant_field(&def, name, e.account, &mut errors);
            let owner = e.owner.map(|o| tenant_field(&def, name, o, &mut errors));
            let list = names_of(&def, name, &e.list, &mut errors);
            let filter = names_of(&def, name, &e.filter, &mut errors);
            let sort = names_of(&def, name, &e.sort, &mut errors);
            let detail = names_of(&def, name, &e.detail, &mut errors);
            let editable = names_of(&def, name, &e.edit, &mut errors);
            let personal = names_of(&def, name, &e.personal, &mut errors);
            let secret = names_of(&def, name, &e.secret, &mut errors);
            let derived = names_of(&def, name, &e.derived, &mut errors);
            let audit_values = names_of(&def, name, &e.audit_values, &mut errors);
            let mut fields = Vec::new();
            for (i, f) in def.fields.iter().enumerate() {
                let tenant = i == account || owner == Some(i);
                let marks = [tenant, personal.contains(&i), secret.contains(&i), derived.contains(&i)];
                if marks.iter().filter(|m| **m).count() > 1 {
                    errors.push(AdminError::ConflictingKind(name.to_string(), f.name.clone()));
                }
                let kind = if tenant {
                    KIND_TENANT
                } else if secret.contains(&i) {
                    KIND_SECRET
                } else if derived.contains(&i) {
                    KIND_DERIVED
                } else if personal.contains(&i) {
                    KIND_PERSONAL
                } else {
                    KIND_PLAIN
                };
                if editable.contains(&i) && matches!(f.ty, FieldType::Real) {
                    errors.push(AdminError::UnsupportedType(name.to_string(), f.name.clone()));
                }
                fields.push(FieldUse {
                    kind,
                    listed: list.contains(&i),
                    filter: filter.contains(&i),
                    sort: sort.contains(&i),
                    detail: list.contains(&i) || detail.contains(&i) || editable.contains(&i),
                    editable: editable.contains(&i),
                    audit_value: audit_values.contains(&i),
                    // One checkbox in the forms (a nullable Bool is a select: a box cannot say null).
                    checkbox: editable.contains(&i) && matches!(f.ty, FieldType::Bool) && !f.nullable,
                });
            }
            let mut shown = list.clone();
            for i in detail.iter().chain(editable.iter()) {
                if !shown.contains(i) {
                    shown.push(*i);
                }
            }
            let mut ops = vec![OpInfo { op: OP_VIEW, action: ADMIN_VIEW, field: 0, value: None }];
            if e.create {
                ops.push(OpInfo { op: OP_CREATE, action: ADMIN_CREATE, field: 0, value: None });
                // A create form must be able to produce a valid row: every non-null field
                // without a default is editable or a tenant column.
                for (i, f) in def.fields.iter().enumerate() {
                    if !f.nullable && f.default.is_none() && !editable.contains(&i) && i != account && owner != Some(i) {
                        errors.push(AdminError::CreateMissingField(name.to_string(), f.name.clone()));
                    }
                }
            }
            if !e.edit.is_empty() {
                ops.push(OpInfo { op: OP_EDIT, action: ADMIN_EDIT, field: 0, value: None });
            }
            if e.delete {
                ops.push(OpInfo { op: OP_DELETE, action: ADMIN_DELETE, field: 0, value: None });
            }
            if e.export {
                ops.push(OpInfo { op: OP_EXPORT, action: ADMIN_EXPORT, field: 0, value: None });
            }
            for b in e.bulk.iter() {
                match b {
                    BulkDecl::Delete { name: action } => ops.push(OpInfo { op: OP_BULK_DELETE, action, field: 0, value: None }),
                    BulkDecl::Set { name: action, field, value } => {
                        let f = names_of(&def, name, &[*field], &mut errors);
                        let (field, parsed) = match f.first() {
                            Some(i) => match parse_field(&def.fields[*i], value) {
                                Ok(v) if field_conforms(&def.fields[*i], &v) => (*i, Some(v)),
                                Ok(_) => {
                                    errors.push(AdminError::BadBulkValue(name.to_string(), action.to_string()));
                                    (*i, None)
                                }
                                Err(_) => {
                                    errors.push(AdminError::BadBulkValue(name.to_string(), action.to_string()));
                                    (*i, None)
                                }
                            },
                            None => (def.fields.len(), None),
                        };
                        ops.push(OpInfo { op: OP_BULK_SET, action, field, value: parsed });
                    }
                }
            }
            for b in ops.iter() {
                if is_bulk(b.op) && !cascabel::pure::is_literal_segment(b.action.as_bytes()) {
                    errors.push(AdminError::ReservedName(format!("{}.{}", name, b.action)));
                }
            }
            let resource = intern(&mut resources, name);
            let op_specs = ops
                .iter()
                .map(|o| OpSpec { op: o.op, action: intern(&mut actions, o.action), field: o.field as u32 })
                .collect();
            specs.push(EntitySpec { resource, fields, ops: op_specs });
            resolved.push(Resolved { name, index, def, account, owner, list, shown, editable, ops, export: e.export, refs: Vec::new() });
        }
        // Every editable Ref must point at an entity of the back office (whose account column is
        // known), so a write can check that the row it names is in the writer's account.
        // A `global` entity (reference data with no account) is checked for existence only.
        let accounts: Vec<(usize, usize)> = resolved.iter().map(|r| (r.index, r.account)).collect();
        let account_columns: Vec<&str> = decl.entities.iter().map(|e| e.account).collect();
        let mut globals: Vec<usize> = Vec::new();
        for g in decl.globals.iter() {
            let index = match schema.find(g) {
                Some(i) => i,
                None => {
                    errors.push(AdminError::UnknownEntity(g.to_string()));
                    continue;
                }
            };
            if decl.entities.iter().any(|e| e.entity == *g) {
                errors.push(AdminError::GlobalScoped(g.to_string()));
                continue;
            }
            let tenant = schema.entity(index).and_then(|d| d.fields.iter().find(|f| account_columns.contains(&f.name.as_str())).map(|f| f.name.clone()));
            match tenant {
                Some(f) => errors.push(AdminError::GlobalHasTenant(g.to_string(), f)),
                None => globals.push(index),
            }
        }
        for r in resolved.iter_mut() {
            for &i in r.editable.iter() {
                if let FieldType::Ref { entity: target, .. } = &r.def.fields[i].ty {
                    let t = schema.find(target);
                    match t.and_then(|t| accounts.iter().find(|(x, _)| *x == t)) {
                        Some(&(t, a)) => r.refs.push(RefCheck { field: i, target: t, target_account: Some(a) }),
                        None => match t.filter(|t| globals.contains(t)) {
                            Some(t) => r.refs.push(RefCheck { field: i, target: t, target_account: None }),
                            None => errors.push(AdminError::UnscopedRef(r.name.to_string(), r.def.fields[i].name.clone())),
                        },
                    }
                }
            }
        }
        let audit = RuleRef { resource: intern(&mut resources, decl.audit.0), action: intern(&mut actions, decl.audit.1) };
        let planned = plan(declared, specs, audit);
        let plan = match planned {
            Ok(p) => p,
            Err(issues) => {
                for issue in issues.iter() {
                    errors.push(plan_error(issue, &resolved, decl.audit));
                }
                return Err(errors);
            }
        };
        if !errors.is_empty() {
            return Err(errors);
        }
        // Each entity's list, from the plan's field uses (lists.rs).
        let mut infos: Vec<EntityInfo> = Vec::new();
        for (k, r) in resolved.into_iter().enumerate() {
            let uses = plan.entities()[k].fields.as_slice();
            match lists::declare(&schema, r.name, r.index, &r.def, uses, r.account, &r.list, r.export) {
                Ok(listing) => infos.push(r.into_info(Arc::new(listing))),
                Err(lists::ListRefusal::Decl(issues)) => {
                    for issue in issues.iter() {
                        errors.push(list_error(issue, r.name, &r.def));
                    }
                }
                Err(lists::ListRefusal::Reserved(f)) => errors.push(AdminError::ReservedName(format!("{}.{}", r.name, r.def.fields[f].name))),
                Err(lists::ListRefusal::Mismatch) => errors.push(AdminError::ListMismatch(r.name.to_string())),
            }
        }
        let (audit_entity_index, audit_def) = match audit_index {
            Some(found) => found,
            None => return Err(vec![AdminError::NoAuditEntity]),
        };
        let audit_list = match lists::declare_audit(&schema, audit_entity_index, store::A_ACCOUNT, audit_def.fields.len()) {
            Ok(l) => l,
            Err(issues) => {
                for issue in issues.iter() {
                    errors.push(list_error(issue, AUDIT_ENTITY, &audit_def));
                }
                return Err(errors);
            }
        };
        if !errors.is_empty() {
            return Err(errors);
        }
        Ok(Admin {
            plan,
            entities: infos,
            policy: access.policy().clone(),
            view,
            audit: decl.audit,
            store: store::Store::new(db, audit_entity_index, audit_def),
            audit_list: Arc::new(audit_list),
            cursor_key: Arc::new(Hmac::new(&cascabel::access::random_bytes(32))),
        })
    }

    /// Seals the lists' keyset cursors (`after=`) with `key` instead of the default, a random
    /// key made at start-up (so a cursor link stops working when the process restarts, and is
    /// refused by another process). Make it from a configured `Secret` that is used for
    /// nothing else (`Hmac::from_secret`), never from the session key.
    pub fn with_cursor_key(mut self, key: Hmac) -> Admin<B> {
        self.cursor_key = Arc::new(key);
        self
    }

    pub fn plan(&self) -> &AdminPlan {
        &self.plan
    }

    pub fn entities(&self) -> &[EntityInfo] {
        &self.entities
    }
}

/// One entity resolved against the schema, before its list is declared.
struct Resolved {
    name: &'static str,
    index: usize,
    def: Arc<EntityDef>,
    account: usize,
    owner: Option<usize>,
    list: Vec<usize>,
    shown: Vec<usize>,
    editable: Vec<usize>,
    ops: Vec<OpInfo>,
    export: bool,
    refs: Vec<RefCheck>,
}

impl Resolved {
    fn into_info(self, listing: Arc<ListDecl>) -> EntityInfo {
        let Resolved { name, index, def, account, owner, list, shown, editable, ops, export: _, refs } = self;
        EntityInfo { name, index, def, account, owner, list, shown, editable, ops, listing, refs }
    }
}

/// Names a `cascabel_lists` refusal.
fn list_error(issue: &DeclIssue, entity: &str, def: &EntityDef) -> AdminError {
    let field = issue.field.and_then(|f| def.fields.get(f)).map(|f| f.name.clone()).unwrap_or_default();
    AdminError::List(issue.code.code(), entity.to_string(), field)
}

/// Names a core refusal.
fn plan_error(issue: &PlanError, infos: &[Resolved], audit: (&'static str, &'static str)) -> AdminError {
    let entity = |e: u32| infos.get(e as usize).map(|i| i.name.to_string()).unwrap_or_default();
    let field = |e: u32, f: u32| {
        infos.get(e as usize).and_then(|i| i.def.fields.get(f as usize)).map(|d| d.name.clone()).unwrap_or_default()
    };
    let op = |e: u32, k: u32| infos.get(e as usize).and_then(|i| i.ops.get(k as usize)).map(op_label).unwrap_or_default();
    let code = issue.code();
    match *issue {
        PlanError::TooLarge(e) => AdminError::Plan(code, entity(e), String::new()),
        PlanError::UnknownKind(e, f) | PlanError::HiddenField(e, f) | PlanError::NotEditable(e, f) | PlanError::AuditValue(e, f) => {
            AdminError::Plan(code, entity(e), field(e, f))
        }
        PlanError::UnknownOp(e, k) | PlanError::UndeclaredRule(e, k) | PlanError::BadBulkField(e, k) | PlanError::DuplicateOp(e, k) => {
            let rule = infos.get(e as usize).and_then(|i| i.ops.get(k as usize)).map(|o| format!("{} (rule {}.{})", op(e, k), entity(e), o.action));
            AdminError::Plan(code, entity(e), rule.unwrap_or_default())
        }
        PlanError::NoView(e) => AdminError::Plan(code, entity(e), String::new()),
        PlanError::UndeclaredAuditRule => AdminError::Plan(code, audit.0.to_string(), audit.1.to_string()),
    }
}

/// A page code's name, method and path pattern for `entity` (the audit page has no entity).
/// The pattern is the one of the page's typed route (`routes.rs`), so the registered pattern,
/// the back office's own links and an app's `Admin::route` links come from one constructor.
pub fn route_shape(entity: &'static str, page: u8, action: &'static str) -> (&'static str, &'static str, String) {
    let path = routes::pattern_of(entity, page, action);
    match page {
        PAGE_INDEX => ("index", "GET", path),
        PAGE_DETAIL => ("detail", "GET", path),
        PAGE_NEW => ("new", "GET", path),
        PAGE_CREATE => ("create", "POST", path),
        PAGE_EDIT => ("edit", "GET", path),
        PAGE_UPDATE => ("update", "POST", path),
        PAGE_CONFIRM => ("confirm delete", "GET", path),
        PAGE_DELETE => ("delete", "POST", path),
        PAGE_BULK => ("bulk", "POST", path),
        PAGE_EXPORT => ("export", "GET", path),
        _ => ("audit", "GET", path),
    }
}

/// One planned route, named.
#[derive(Clone, Debug)]
pub struct NamedRoute {
    pub entity: Option<usize>,
    pub page: u8,
    pub page_name: &'static str,
    pub method: &'static str,
    pub path: String,
    pub resource: &'static str,
    pub action: &'static str,
}

impl<B: Backend> Admin<B> {
    /// Every planned route with its names, in plan order. Registration order puts the
    /// literal paths (`new`, `bulk/...`) before `{id}` ones, see `register`.
    pub fn named_routes(&self) -> Vec<NamedRoute> {
        let mut out = Vec::new();
        for r in self.plan.routes().iter() {
            if r.page == PAGE_AUDIT {
                let (page_name, method, path) = route_shape("", PAGE_AUDIT, "");
                out.push(NamedRoute { entity: None, page: r.page, page_name, method, path, resource: self.audit.0, action: self.audit.1 });
                continue;
            }
            let info = &self.entities[r.entity as usize];
            let op = &info.ops[r.op as usize];
            let (page_name, method, path) = route_shape(info.name, r.page, op.action);
            out.push(NamedRoute { entity: Some(r.entity as usize), page: r.page, page_name, method, path, resource: info.name, action: op.action });
        }
        out
    }

    /// Adds every planned route to `builder`, each under its rule. Literal paths first.
    pub fn register<S: HasAdmin<Store = B>>(&self, builder: SecureBuilder<S>) -> SecureBuilder<S> {
        let mut routes = self.named_routes();
        // `/admin/x/new` and `/admin/x/bulk/...` before `/admin/x/{id}...`: first match wins.
        routes.sort_by_key(|r| if r.path.contains("{id}") { 1 } else { 0 });
        let mut b = builder;
        for r in routes.iter() {
            let guard = Guard::new(r.resource, r.action);
            let path = r.path.as_str();
            b = match r.page {
                PAGE_INDEX => b.page_for(path, guard, pages::index::<S>),
                PAGE_DETAIL => b.page_for(path, guard, pages::detail::<S>),
                PAGE_NEW => b.page_for(path, guard, pages::new_form::<S>),
                PAGE_CREATE => b.post_for(path, guard, pages::create::<S>),
                PAGE_EDIT => b.page_for(path, guard, pages::edit_form::<S>),
                PAGE_UPDATE => b.post_for(path, guard, pages::update::<S>),
                PAGE_CONFIRM => b.page_for(path, guard, pages::confirm::<S>),
                PAGE_DELETE => b.post_for(path, guard, pages::delete::<S>),
                PAGE_BULK => b.post_for(path, guard, pages::bulk::<S>),
                PAGE_EXPORT => b.get_for(path, guard, pages::export::<S>),
                _ => b.page_for(path, guard, pages::audit::<S>),
            };
        }
        b
    }
}
