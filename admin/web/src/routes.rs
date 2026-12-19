//! The back office's routes as typed route values (`cascabel::Route0`, `cascabel::Route1`).
//!
//! Every admin path comes from the constructors below: `Admin::register` mounts the planned
//! routes under the patterns they give, the back office's own pages link with their `href`s,
//! and an app asks `Admin::route` / `Admin::row_route` / `Admin::audit_route` for a link to a
//! back-office page. Those answer only for a page the plan derived from the `AdminDecl`, which
//! is exactly the set `register` mounts, so an app cannot get a link to an undeclared entity
//! or to a page that entity does not have (`None`). Enforced by types: an `AdminRoute0` /
//! `AdminRoute1` has private fields, so only these methods make one; a row link takes the id
//! (`u64`), a page link takes nothing. That the routes they return are the mounted ones is
//! tested (`backoffice --self-check`, `typed_routes`), not proved.

use cascabel::pure::{Href, PathBuilder};
use cascabel::{root, Route0, Route1, RoutePattern};
use cascabel_admin::{
    PAGE_AUDIT, PAGE_BULK, PAGE_CONFIRM, PAGE_CREATE, PAGE_DELETE, PAGE_DETAIL, PAGE_EDIT, PAGE_EXPORT, PAGE_INDEX, PAGE_NEW,
    PAGE_UPDATE,
};
use db_query::Backend;

use crate::Admin;

/// A back-office page about a whole entity, reached by `GET` with no path argument.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum EntityPage {
    /// `/admin/<entity>`: the list (every entity has it).
    Index,
    /// `/admin/<entity>/new`: the create form (a `creatable()` entity).
    New,
    /// `/admin/<entity>/export`: the list as CSV (an `exportable()` entity).
    Export,
}

/// A back-office page about one row, reached by `GET` with the row's id.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum RowPage {
    /// `/admin/<entity>/{id}`: the row (every entity has it).
    Detail,
    /// `/admin/<entity>/{id}/edit`: the edit form (an entity with `editable` fields).
    Edit,
    /// `/admin/<entity>/{id}/delete`: the delete confirmation (a `deletable()` entity).
    ConfirmDelete,
}

impl EntityPage {
    pub const ALL: [EntityPage; 3] = [EntityPage::Index, EntityPage::New, EntityPage::Export];

    /// The planning core's page code.
    pub fn code(self) -> u8 {
        match self {
            EntityPage::Index => PAGE_INDEX,
            EntityPage::New => PAGE_NEW,
            EntityPage::Export => PAGE_EXPORT,
        }
    }
}

impl RowPage {
    pub const ALL: [RowPage; 3] = [RowPage::Detail, RowPage::Edit, RowPage::ConfirmDelete];

    pub fn code(self) -> u8 {
        match self {
            RowPage::Detail => PAGE_DETAIL,
            RowPage::Edit => PAGE_EDIT,
            RowPage::ConfirmDelete => PAGE_CONFIRM,
        }
    }
}

/// A mounted back-office page with no path argument. Made only by `Admin::route` and
/// `Admin::audit_route`.
#[derive(Clone, Debug)]
pub struct AdminRoute0 {
    route: Route0,
    rule: (&'static str, &'static str),
}

impl AdminRoute0 {
    /// The link to the page.
    pub fn href(&self) -> Href {
        self.route.href()
    }

    /// The link's path, to add a query (`.query().push(..).finish()`).
    pub fn path(&self) -> PathBuilder {
        self.route.path()
    }

    /// The route value (a `RoutePattern`, e.g. for `cascabel_link::Links::page`).
    pub fn route(&self) -> &Route0 {
        &self.route
    }

    /// The rule the router checks on it: (resource, action).
    pub fn rule(&self) -> (&'static str, &'static str) {
        self.rule
    }

    /// The pattern it is registered under, such as `/admin/project`.
    pub fn pattern(&self) -> String {
        self.route.pattern()
    }
}

/// A mounted back-office page of one row. Made only by `Admin::row_route`.
#[derive(Clone, Debug)]
pub struct AdminRoute1 {
    route: Route1<u64>,
    rule: (&'static str, &'static str),
}

impl AdminRoute1 {
    /// The link to row `id`'s page. A row id is positive; `0` or an id past `i64::MAX` is
    /// answered 404, as a missing row is.
    pub fn href(&self, id: u64) -> Href {
        self.route.href(&id)
    }

    pub fn path(&self, id: u64) -> PathBuilder {
        self.route.path(&id)
    }

    pub fn route(&self) -> &Route1<u64> {
        &self.route
    }

    pub fn rule(&self) -> (&'static str, &'static str) {
        self.rule
    }

    /// The pattern it is registered under, such as `/admin/project/{id}`.
    pub fn pattern(&self) -> String {
        self.route.pattern()
    }
}

// ---------------------------------------------------------------- the constructors

/// `/admin/audit`.
pub(crate) fn audit() -> Route0 {
    root().lit("admin").lit("audit")
}

/// `/admin/<entity>`. `entity` is a schema identifier (a literal segment), checked again by
/// `Admin::new` (`admin.reserved_name`) so `lit` cannot panic here.
pub(crate) fn index(entity: &'static str) -> Route0 {
    root().lit("admin").lit(entity)
}

pub(crate) fn new(entity: &'static str) -> Route0 {
    index(entity).lit("new")
}

pub(crate) fn export(entity: &'static str) -> Route0 {
    index(entity).lit("export")
}

/// `/admin/<entity>/bulk/<action>`; `action` is a literal segment (checked by `Admin::new`).
pub(crate) fn bulk(entity: &'static str, action: &'static str) -> Route0 {
    index(entity).lit("bulk").lit(action)
}

/// `/admin/<entity>/{id}`.
pub(crate) fn row(entity: &'static str) -> Route1<u64> {
    index(entity).param("id")
}

pub(crate) fn edit(entity: &'static str) -> Route1<u64> {
    row(entity).lit("edit")
}

pub(crate) fn delete(entity: &'static str) -> Route1<u64> {
    row(entity).lit("delete")
}

/// The route of page `page` of `entity` with no path argument, if it has that shape.
pub(crate) fn fixed_route(entity: &'static str, page: u8, action: &'static str) -> Option<Route0> {
    match page {
        PAGE_INDEX => Some(index(entity)),
        PAGE_NEW | PAGE_CREATE => Some(new(entity)),
        PAGE_EXPORT => Some(export(entity)),
        PAGE_BULK => Some(bulk(entity, action)),
        PAGE_AUDIT => Some(audit()),
        _ => None,
    }
}

/// The route of page `page` of one row of `entity`, if it has that shape.
pub(crate) fn row_route_of(entity: &'static str, page: u8) -> Option<Route1<u64>> {
    match page {
        PAGE_DETAIL => Some(row(entity)),
        PAGE_EDIT | PAGE_UPDATE => Some(edit(entity)),
        PAGE_CONFIRM | PAGE_DELETE => Some(delete(entity)),
        _ => None,
    }
}

/// The pattern a page is registered under: the pattern of its typed route.
pub(crate) fn pattern_of(entity: &'static str, page: u8, action: &'static str) -> String {
    match fixed_route(entity, page, action) {
        Some(r) => r.pattern(),
        None => match row_route_of(entity, page) {
            Some(r) => r.pattern(),
            None => audit().pattern(),
        },
    }
}

// ---------------------------------------------------------------- what an app asks

impl<B: Backend> Admin<B> {
    /// The entity named `entity` and the rule of its planned page `page`, if the plan derived
    /// one (exactly the routes `register` mounts).
    fn planned(&self, entity: &str, page: u8) -> Option<(&'static str, &'static str)> {
        let k = self.entities.iter().position(|e| e.name == entity)?;
        let info = &self.entities[k];
        let r = self.plan.routes().iter().find(|r| r.page == page && r.page != PAGE_AUDIT && r.entity as usize == k)?;
        let op = info.ops.get(r.op as usize)?;
        Some((info.name, op.action))
    }

    /// A link to page `page` of `entity`, if the back office mounts it: `None` for an entity
    /// that is not a back-office entity (unknown, or `global` reference data, which has no
    /// pages) and for a page the entity was not declared with (`New` without `creatable()`,
    /// `Export` without `exportable()`).
    pub fn route(&self, entity: &str, page: EntityPage) -> Option<AdminRoute0> {
        let (name, action) = self.planned(entity, page.code())?;
        let route = fixed_route(name, page.code(), action)?;
        Some(AdminRoute0 { route, rule: (name, action) })
    }

    /// A link to page `page` of one row of `entity`, if the back office mounts it (`None` as
    /// for `route`; `Edit` needs `editable` fields, `ConfirmDelete` needs `deletable()`).
    pub fn row_route(&self, entity: &str, page: RowPage) -> Option<AdminRoute1> {
        let (name, action) = self.planned(entity, page.code())?;
        let route = row_route_of(name, page.code())?;
        Some(AdminRoute1 { route, rule: (name, action) })
    }

    /// The audit page (`/admin/audit`), which every back office mounts (`cascabel_admin::plan`
    /// always derives it).
    pub fn audit_route(&self) -> Option<AdminRoute0> {
        if !self.plan.routes().iter().any(|r| r.page == PAGE_AUDIT) {
            return None;
        }
        Some(AdminRoute0 { route: audit(), rule: self.audit })
    }
}
