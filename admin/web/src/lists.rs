//! The seam with `cascabel_lists`: every index page (and the audit page) is a
//! `cascabel_lists` list, so filtering, sorting, paging (keyset, with sealed cursors) and the
//! CSV export are that library's, not the back office's.
//!
//! An entity's list is declared from `cascabel_admin::list_shape` of its planned field uses,
//! which is proved to be exactly the fields the plan allows: its columns (the listed fields,
//! in declared order), its filters and sort keys, and the secret and tenant fields it hides.
//! The account column is the list's tenant column, so every statement starts with
//! `account = <the signed-in account>` (proved in `cascabel_lists::statement`). After
//! `finish`, the declaration's own permitted fields (`filter_fields`, `sort_fields`, proved
//! in `cascabel_lists`) are compared with the shape: a difference refuses the start-up.
//!
//! What `cascabel_lists` refuses in a declaration (a sort on a nullable field, a filter on a
//! Real or Blob field or on a field named like a query parameter, no column) is reported by
//! `Admin::new` as `AdminError::List` with the lists code.

use cascabel_admin::{list_shape, FieldUse, MAX_PAGE_SIZE, PAGE_SIZE};
use cascabel_lists::{list, DeclIssue, ListDecl, SortKey};
use db_schema::{EntityDef, Schema};

/// The most rows one bulk action may name.
pub const MAX_SELECTED: usize = 100;

/// The index page's own query keys (a bulk confirmation): taken out before the list parses
/// the rest, so no filterable field may have these names.
pub const SELECTION_KEYS: [&str; 2] = ["bulk", "ids"];

/// A bulk confirmation asked for on the index page: the action's name and the selected ids.
#[derive(Clone, Debug, Default)]
pub struct Selection {
    pub bulk: Option<String>,
    pub ids: Vec<i64>,
}

/// Splits the index page's query into the list's pairs and the selection. `Err` is the code
/// of a malformed selection (`bulk` twice, an id that is not a positive number, too many ids).
pub fn split_selection(pairs: &[(String, String)]) -> Result<(Vec<(String, String)>, Selection), &'static str> {
    let mut rest = Vec::new();
    let mut sel = Selection::default();
    for (k, v) in pairs.iter() {
        match k.as_str() {
            "bulk" => {
                if sel.bulk.is_some() {
                    return Err("admin.bad_selection");
                }
                sel.bulk = Some(v.clone());
            }
            "ids" => match selected_id(v) {
                Some(n) if sel.ids.len() < MAX_SELECTED => {
                    if !sel.ids.contains(&n) {
                        sel.ids.push(n);
                    }
                }
                _ => return Err("admin.bad_selection"),
            },
            _ => rest.push((k.clone(), v.clone())),
        }
    }
    Ok((rest, sel))
}

/// A selected row id: a positive decimal number that fits an id.
pub fn selected_id(text: &str) -> Option<i64> {
    if text.is_empty() || text.len() > 18 || !text.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    match text.parse::<i64>() {
        Ok(n) if n > 0 => Some(n),
        _ => None,
    }
}

/// Why an entity's list could not be declared.
pub enum ListRefusal {
    /// `cascabel_lists` refused the declaration.
    Decl(Vec<DeclIssue>),
    /// A filterable field is named like one of `SELECTION_KEYS`.
    Reserved(usize),
    /// The finished declaration permits other fields than the shape (never expected).
    Mismatch,
}

/// The list of entity `entity` (its schema index) named `name`: tenant column `account`,
/// what `list_shape(uses)` allows, the columns in `order` (the declaration's order), 25 rows a
/// page and at most 100, ordered by id unless the query sorts, and a CSV export when `export`.
pub fn declare(
    schema: &Schema,
    name: &str,
    entity: usize,
    def: &EntityDef,
    uses: &[FieldUse],
    account: usize,
    order: &[usize],
    export: bool,
) -> Result<ListDecl, ListRefusal> {
    let shape = list_shape(uses);
    for f in shape.filters.iter() {
        if SELECTION_KEYS.contains(&def.fields[*f].name.as_str()) {
            return Err(ListRefusal::Reserved(*f));
        }
    }
    let mut columns = shape.columns.clone();
    columns.sort_by_key(|c| order.iter().position(|x| x == c).unwrap_or(usize::MAX));
    let mut b = list(name, entity).tenant(account).page_size(PAGE_SIZE, MAX_PAGE_SIZE).columns(&columns);
    for h in shape.hidden.iter().filter(|h| **h != account) {
        b = b.hide(*h);
    }
    for f in shape.filters.iter() {
        b = b.filter(*f);
    }
    for s in shape.sorts.iter() {
        b = b.sort(*s);
    }
    if export {
        b = b.csv();
    }
    let decl = b.finish(schema).map_err(ListRefusal::Decl)?;
    let mut shown = decl.shown().to_vec();
    shown.sort();
    if decl.filter_fields() != shape.filters || decl.sort_fields() != shape.sorts || shown != shape.columns {
        return Err(ListRefusal::Mismatch);
    }
    Ok(decl)
}

/// The audit page's list: the audit entity's rows in the account, newest first, every field
/// but the account shown, no filter.
pub fn declare_audit(schema: &Schema, entity: usize, account: usize, fields: usize) -> Result<ListDecl, Vec<DeclIssue>> {
    let columns: Vec<usize> = (0..fields).filter(|f| *f != account).collect();
    list("admin_audit", entity).tenant(account).page_size(PAGE_SIZE, MAX_PAGE_SIZE).default_sort(SortKey::Id, true).columns(&columns).finish(schema)
}
