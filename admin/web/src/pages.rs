//! The back office's pages: the guarded handlers `Admin::register` installs, and their
//! typed-`Html` views.
//!
//! The router has already checked the route's rule on the collection (the signed-in user's
//! own account) and hands over that `Allowed`. A page about one row then locates it and asks
//! `cascabel_authz::authorize` again for that object, with the same rule: a row that is
//! missing or in another account is 404 (the same bytes), a refused rule 403. Writes are
//! POSTs (origin-checked by the router) and take the object evidence into the store, whose
//! transaction re-reads the row in the evidence's account.

use cascabel::pure::{AttrName, Attrs, Flag, Href, Html, InForm, Node, Tag};
use cascabel::view::{document, el, in_form, link, nodes, option, post_form, select, submit, table, tbody, td, text, th, thead, tr};
use cascabel::{Allowed, Cx, Error, Outbox, Response};
use cascabel_admin::{is_bulk, unchecked_boxes, FieldUse, OP_BULK_SET, OP_CREATE, OP_DELETE, OP_EDIT, OP_EXPORT};
use cascabel_authz::{authorize, Target};
use cascabel_lists::{parse, Cond, ListDecl, ListQuery, SortKey};
use cascabel_lists_web::{csv_response, error_response, href as list_href, pager, shown, ListPage, WebError};
use db_query::{describe, Backend, DbError};
use db_schema::{field_index, form_fields, show_field, FieldType, FormField, InputKind, Issue, IssueCode, Row, Target as IssueTarget};

use crate::lists::{selected_id, split_selection, MAX_SELECTED};
use crate::store::{audit_entries, BulkChange, Selected};
use crate::{routes, Admin, EntityInfo};

/// App state that carries a back office.
pub trait HasAdmin: Send + Sync + 'static {
    type Store: Backend;
    fn admin(&self) -> &Admin<Self::Store>;
    /// For the write handlers (`create`, `update`, `delete`, `bulk`): the back office's
    /// writes need its `Db` by `&mut` (the write capability), which a read handler lacks.
    fn admin_mut(&mut self) -> &mut Admin<Self::Store>;
}

// ---------------------------------------------------------------- errors

/// Why a page refused, with a stable code (the body of the error response).
#[derive(Clone, Debug, PartialEq)]
pub enum PageError {
    NotFound,
    Forbidden,
    BadQuery(&'static str),
    Internal,
}

impl PageError {
    pub fn code(&self) -> &'static str {
        match self {
            PageError::NotFound => "admin.not_found",
            PageError::Forbidden => "admin.forbidden",
            PageError::BadQuery(code) => code,
            PageError::Internal => "admin.internal",
        }
    }

    fn error(&self) -> Error {
        match self {
            PageError::NotFound => Error::not_found(),
            PageError::Forbidden => Error::forbidden(),
            PageError::BadQuery(code) => Error::bad_request(code),
            PageError::Internal => Error::internal("admin"),
        }
    }
}

fn db_error(e: DbError) -> Error {
    match e {
        DbError::NotFound => PageError::NotFound.error(),
        other => {
            eprintln!("admin: database: {}", describe(&other));
            PageError::Internal.error()
        }
    }
}

/// The stable name of an issue code (shown next to the field).
pub fn issue_name(code: IssueCode) -> &'static str {
    match code {
        IssueCode::Required => "required",
        IssueCode::WrongType => "wrong_type",
        IssueCode::TooSmall => "too_small",
        IssueCode::TooLarge => "too_large",
        IssueCode::TooShort => "too_short",
        IssueCode::TooLong => "too_long",
        IssueCode::NotInEnum => "not_in_enum",
        IssueCode::NotANumber => "not_a_number",
        IssueCode::CheckFailed => "check_failed",
        IssueCode::UnknownField => "unknown_field",
        IssueCode::NotAllowed => "not_allowed",
        IssueCode::Malformed => "malformed",
        IssueCode::Duplicate => "duplicate",
        IssueCode::Unsupported => "unsupported",
        IssueCode::NotUnique => "not_unique",
        IssueCode::MissingRef => "missing_ref",
        IssueCode::StillReferenced => "still_referenced",
    }
}

// ---------------------------------------------------------------- lookup

/// The entity a request is about: the second path segment (`/admin/<entity>/...`). The
/// route was registered under this entity's literal path, so the rule checked is its rule.
fn entity_of<'a, B: Backend>(admin: &'a Admin<B>, cx: &Cx) -> Result<(usize, &'a EntityInfo), Error> {
    let name = cx.path().split('/').nth(2).unwrap_or("");
    match admin.entities.iter().position(|e| e.name == name) {
        Some(i) => Ok((i, &admin.entities[i])),
        None => Err(PageError::Internal.error()),
    }
}

fn uses<B: Backend>(admin: &Admin<B>, e: usize) -> &[FieldUse] {
    admin.plan.entities()[e].fields.as_slice()
}

/// Evidence for one row: locate it, then `authorize` the route's rule (the one the router
/// checked, read from `allowed`) on that object. Missing and another account's: 404.
fn object<B: Backend>(admin: &Admin<B>, info: &EntityInfo, allowed: &Allowed, id: i64) -> Result<Allowed, Error> {
    if id <= 0 {
        return Err(PageError::NotFound.error());
    }
    let (account, owner) = match admin.store.locate(info, id).map_err(db_error)? {
        Some(found) => found,
        None => return Err(PageError::NotFound.error()),
    };
    let subject = allowed.subject();
    if account != subject.account() {
        return Err(PageError::NotFound.error());
    }
    let rule = allowed.target();
    let target = Target { resource: rule.resource, action: rule.action, object: id as u64, account, owner };
    authorize(&admin.policy, subject, target).ok_or_else(|| PageError::Forbidden.error())
}

fn id_param(cx: &Cx) -> Result<i64, Error> {
    let id = cx.param_u64("id")?;
    if id == 0 || id > i64::MAX as u64 {
        return Err(PageError::NotFound.error());
    }
    Ok(id as i64)
}

// ---------------------------------------------------------------- links

// Every link and form action below comes from the typed routes `Admin::register` mounts
// (`routes.rs`), never from a hand-built path.

/// A row's id as the route parameter (row ids are positive).
fn rid(id: i64) -> u64 {
    if id > 0 { id as u64 } else { 0 }
}

// ---------------------------------------------------------------- views

fn layout<B: Backend>(admin: &Admin<B>, title: &str, body: Vec<Html>) -> Html {
    let mut nav = Vec::new();
    for e in admin.entities.iter() {
        nav.push(el(Tag::Li, Attrs::new(), vec![link(&routes::index(e.name).href(), e.name)]));
    }
    nav.push(el(Tag::Li, Attrs::new(), vec![link(&routes::audit().href(), "audit log")]));
    document(&format!("Admin: {}", title), vec![], vec![
        el(Tag::Nav, Attrs::new().set(AttrName::Class, b"admin-nav"), vec![el(Tag::Ul, Attrs::new(), nav)]),
        el(Tag::Main, Attrs::new().set(AttrName::Class, b"admin"), body),
    ])
}

fn cell(info: &EntityInfo, row: &Row, i: usize) -> String {
    match row.get(i) {
        Some(v) => show_field(&info.def.fields[i], v),
        None => String::new(),
    }
}

/// One form control for field `i`, showing `value`, with its issues.
fn control(info: &EntityInfo, ff: &FormField, i: usize, value: &str, issues: &[Issue]) -> Node<InForm> {
    let name = info.def.fields[i].name.as_str();
    let id = format!("f-{}", name);
    let common = Attrs::new().set(AttrName::Name, name.as_bytes()).set(AttrName::Id, id.as_bytes());
    let input = match ff.kind {
        // A non-null Bool is one checkbox and nothing else: checked, a browser sends `name=true`;
        // unchecked, it sends nothing, which `decoded_form` reads as false (`unchecked_boxes`,
        // proved). No hidden twin: that made a checked box send the key twice (`duplicate`).
        InputKind::Checkbox if ff.required => {
            cascabel::view::input(common.set(AttrName::Type, b"checkbox").set(AttrName::Value, b"true").flag(Flag::Checked, value == "true"))
        }
        // A nullable Bool has three values, which a box cannot show: a select, like an enum.
        InputKind::Checkbox => select(common, vec![
            option("", "(none)", value.is_empty()),
            option("true", "true", value == "true"),
            option("false", "false", value == "false"),
        ]),
        InputKind::Select => {
            let mut opts = Vec::new();
            if !ff.required {
                opts.push(option("", "(none)", value.is_empty()));
            }
            for o in ff.options.iter() {
                opts.push(option(o, o, o == value));
            }
            select(common.flag(Flag::Required, ff.required), opts)
        }
        InputKind::Number => cascabel::view::input(
            common.set(AttrName::Type, b"text").set(AttrName::Inputmode, b"numeric").set(AttrName::Value, value.as_bytes()).flag(Flag::Required, ff.required),
        ),
        _ => {
            let mut a = common.set(AttrName::Type, b"text").set(AttrName::Value, value.as_bytes());
            if let Some(max) = ff.max {
                a = a.set(AttrName::Maxlength, max.to_string().as_bytes());
            }
            cascabel::view::input(a)
        }
    };
    let mut parts = vec![Node::<InForm>::label(Attrs::new().set(AttrName::For, id.as_bytes()), text(name)), input];
    for issue in issues.iter().filter(|x| x.target == IssueTarget::Field(i)) {
        parts.push(in_form(vec![el(Tag::SpanElement, Attrs::new().set(AttrName::Class, b"error").set(AttrName::Role, b"alert"), vec![text(issue_name(issue.code))])]));
    }
    cascabel::view::group(Tag::P, Attrs::new().set(AttrName::Class, b"field"), parts)
}

/// The create or edit form: the plan's editable fields, in declared order.
fn form_page<B: Backend>(admin: &Admin<B>, info: &EntityInfo, action: &Href, values: &dyn Fn(usize) -> String, issues: &[Issue], title: &str) -> Html {
    let ffs = form_fields(&info.def);
    let mut items = Vec::new();
    // Issues not shown beside a control: the row as a whole, and fields that are not in the
    // form (a secret, derived or tenant field someone tried to send). Names only, never values.
    for issue in issues.iter() {
        let line = match issue.target {
            IssueTarget::Base => issue_name(issue.code).to_string(),
            IssueTarget::Field(i) if !info.editable.contains(&i) => {
                format!("{}: {}", info.def.fields.get(i).map(|f| f.name.as_str()).unwrap_or(""), issue_name(issue.code))
            }
            IssueTarget::Field(_) => continue,
        };
        items.push(in_form(vec![el(Tag::P, Attrs::new().set(AttrName::Class, b"error").set(AttrName::Role, b"alert"), vec![text(&line)])]));
    }
    for &i in info.editable.iter() {
        items.push(control(info, &ffs[i], i, &values(i), issues));
    }
    items.push(submit("Save"));
    layout(admin, title, vec![el(Tag::H1, Attrs::new(), vec![text(title)]), post_form(action, items)])
}

// ---------------------------------------------------------------- GET pages

/// A lists error as a page error: its status, and as message its code then the code of every
/// query issue (`lists.query_invalid: lists.query.unknown_param ...`), never the request's text.
fn web_error(e: WebError) -> Error {
    match e {
        WebError::Db(e) => db_error(e),
        WebError::Query(issues) => {
            let codes: Vec<&str> = issues.iter().map(|i| i.code.code()).collect();
            Error::bad_request(&format!("lists.query_invalid: {}", codes.join(" ")))
        }
        other => Error::new(other.status(), other.code()),
    }
}

/// The list's query from `pairs` (400 with the issues' codes otherwise).
fn list_query(decl: &ListDecl, pairs: &[(String, String)]) -> Result<ListQuery, Error> {
    parse(decl, pairs).map_err(|issues| web_error(WebError::Query(issues)))
}

/// A page of `decl`'s list in the evidence's account, and how many rows match (400 for a bad
/// cursor, 500 for a database failure).
fn list_page<B: Backend>(admin: &Admin<B>, decl: &std::sync::Arc<ListDecl>, q: &ListQuery, allowed: &Allowed) -> Result<(ListPage, u64), Error> {
    admin.store.page(decl, q, allowed.tenant(), &admin.cursor_key).map_err(web_error)
}

/// One filter control: a select of the allowed values for an enum or bool field (with "any"
/// first), a text box otherwise; `current` is the value the query filters on.
fn filter_control(info: &EntityInfo, i: usize, current: &str) -> Node<InForm> {
    let name = info.def.fields[i].name.as_str();
    let id = format!("q-{}", name);
    let common = Attrs::new().set(AttrName::Name, name.as_bytes()).set(AttrName::Id, id.as_bytes());
    let choices: Option<Vec<String>> = match &info.def.fields[i].ty {
        FieldType::Enum { names } => Some(names.clone()),
        FieldType::Bool => Some(vec!["true".to_string(), "false".to_string()]),
        _ => None,
    };
    let input = match choices {
        Some(values) => {
            let mut opts = vec![option("", "(any)", current.is_empty())];
            for v in values.iter() {
                opts.push(option(v, v, v == current));
            }
            select(common, opts)
        }
        None => cascabel::view::input(common.set(AttrName::Type, b"text").set(AttrName::Value, current.as_bytes())),
    };
    let parts = vec![Node::<InForm>::label(Attrs::new().set(AttrName::For, id.as_bytes()), text(name)), input];
    cascabel::view::group(Tag::P, Attrs::new().set(AttrName::Class, b"field"), parts)
}

/// `GET /admin/<entity>`: the tenant's rows as the entity's `cascabel_lists` list (filters,
/// sort, keyset pages; every key and value checked by `cascabel_lists::parse`, 400 with the
/// issues otherwise); with `bulk=<name>&ids=…`, a confirmation of that bulk action above it.
pub fn index<S: HasAdmin>(cx: &Cx, state: &S, allowed: &Allowed) -> Result<Html, Error> {
    let admin = state.admin();
    let (_, info) = entity_of(admin, cx)?;
    let pairs = cx.query()?.pairs().to_vec();
    let (pairs, selection) = split_selection(&pairs).map_err(|code| PageError::BadQuery(code).error())?;
    let decl = &info.listing;
    let q = list_query(decl, &pairs)?;
    let (page, total) = list_page(admin, decl, &q, allowed)?;
    let mut body = vec![el(Tag::H1, Attrs::new(), vec![text(info.name)])];
    if let Some(name) = &selection.bulk {
        let op = info.ops.iter().find(|o| is_bulk(o.op) && o.action == name).ok_or_else(|| PageError::BadQuery("admin.unknown_bulk").error())?;
        if selection.ids.is_empty() {
            // The list's bulk button pressed with no row ticked: say so, offer nothing to post
            // (a confirmation of zero rows could only be refused).
            body.push(el(Tag::P, Attrs::new().set(AttrName::Class, b"error").set(AttrName::Role, b"alert"), vec![text(&format!("Select the rows to {} first.", op.action))]));
        }
        let mut items = vec![in_form(vec![text(&format!("Apply {} to {} selected rows?", op.action, selection.ids.len()))])];
        for id in selection.ids.iter() {
            items.push(cascabel::view::input(Attrs::new().set(AttrName::Type, b"hidden").set(AttrName::Name, b"ids").set(AttrName::Value, id.to_string().as_bytes())));
        }
        items.push(submit(&format!("Confirm {}", op.action)));
        if !selection.ids.is_empty() {
            body.push(el(Tag::Section, Attrs::new().set(AttrName::Class, b"confirm"), vec![post_form(&routes::bulk(info.name, op.action).href(), items)]));
        }
    }
    let mut actions = Vec::new();
    if info.op(OP_CREATE).is_some() {
        actions.push(link(&routes::new(info.name).href(), "New"));
    }
    if info.op(OP_EXPORT).is_some() {
        if !actions.is_empty() {
            actions.push(text(" "));
        }
        actions.push(link(&list_href(decl, &q.first(), routes::export(info.name).path()), "Export CSV"));
    }
    if !actions.is_empty() {
        body.push(el(Tag::P, Attrs::new(), actions));
    }
    // Filters: a GET form with one control per field the list may filter.
    let mut filter_items = Vec::new();
    for c in decl.columns().iter().filter(|c| c.filter) {
        let current = q
            .conds()
            .iter()
            .find_map(|cond| match cond {
                Cond::Eq { field, value } if *field == c.field => Some(show_field(&info.def.fields[c.field], value)),
                _ => None,
            })
            .unwrap_or_default();
        filter_items.push(filter_control(info, c.field, &current));
    }
    if !filter_items.is_empty() {
        filter_items.push(submit("Filter"));
        body.push(cascabel::view::get_form(&routes::index(info.name).path().finish(), filter_items));
    }
    // The table, inside a GET form whose buttons ask to confirm a bulk action.
    let columns: Vec<usize> = shown(decl).iter().map(|c| c.field).collect();
    let mut head = vec![th(Attrs::new(), vec![text("")]), th(Attrs::new(), vec![text("id")])];
    for &i in columns.iter() {
        let name = info.def.fields[i].name.as_str();
        let key = SortKey::Field(i);
        let current = q.sort() == key;
        let label = if current { format!("{}{}", name, if q.desc() { " \u{25bc}" } else { " \u{25b2}" }) } else { name.to_string() };
        match q.with_sort(decl, key, current && !q.desc()) {
            Some(sorted) => head.push(th(Attrs::new(), vec![link(&list_href(decl, &sorted, routes::index(info.name).path()), &label)])),
            None => head.push(th(Attrs::new(), vec![text(name)])),
        }
    }
    let mut lines = Vec::new();
    for row in page.rows.iter() {
        let id = row.id().to_string();
        let mut cells = vec![
            td(Attrs::new(), vec![in_form_html(cascabel::view::input(
                Attrs::new().set(AttrName::Type, b"checkbox").set(AttrName::Name, b"ids").set(AttrName::Value, id.as_bytes()),
            ))]),
            td(Attrs::new(), vec![link(&routes::row(info.name).href(&rid(row.id())), &id)]),
        ];
        for &i in columns.iter() {
            cells.push(td(Attrs::new(), vec![text(&cell(info, row, i))]));
        }
        lines.push(tr(Attrs::new(), cells));
    }
    let grid = table(Attrs::new().set(AttrName::Class, b"admin-list"), vec![thead(vec![tr(Attrs::new(), head)]), tbody(lines)]);
    let mut list_items = vec![in_form(vec![grid])];
    for op in info.ops.iter().filter(|o| is_bulk(o.op)) {
        list_items.push(Node::<InForm>::button(
            Attrs::new().set(AttrName::Type, b"submit").set(AttrName::Name, b"bulk").set(AttrName::Value, op.action.as_bytes()),
            text(op.action),
        ));
    }
    body.push(cascabel::view::get_form(&routes::index(info.name).path().finish(), list_items));
    // How many rows match, then the list's pager (First, Next).
    body.push(el(Tag::P, Attrs::new().set(AttrName::Class, b"pager"), vec![text(&format!("{} rows", total))]));
    body.push(pager(decl, &q, &page, &|| routes::index(info.name).path()));
    Ok(layout(admin, info.name, body))
}

/// `GET /admin/<entity>/export`: the index page's list (its filters and order, every page) as
/// CSV with the listed columns (`cascabel_lists_web::export_csv`).
pub fn export<S: HasAdmin>(cx: &Cx, state: &S, allowed: &Allowed) -> Result<Response, Error> {
    let admin = state.admin();
    let (_, info) = entity_of(admin, cx)?;
    let pairs = cx.query()?.pairs().to_vec();
    let q = match parse(&info.listing, &pairs) {
        Ok(q) => q,
        Err(issues) => return Ok(error_response(&WebError::Query(issues))),
    };
    match admin.store.export(&info.listing, &q, allowed.tenant(), &admin.cursor_key) {
        Ok(bytes) => Ok(csv_response(bytes)),
        Err(e) => Err(web_error(e)),
    }
}

/// A form item as flow content (a checkbox inside a table cell of a form).
fn in_form_html(item: Node<InForm>) -> Html {
    item.into_flow()
}

/// `GET /admin/<entity>/{id}`: the shown fields of one row.
pub fn detail<S: HasAdmin>(cx: &Cx, state: &S, allowed: &Allowed) -> Result<Html, Error> {
    let admin = state.admin();
    let (_, info) = entity_of(admin, cx)?;
    let id = id_param(cx)?;
    let evidence = object(admin, info, allowed, id)?;
    let row = admin.store.get(info, &evidence).map_err(db_error)?.ok_or_else(|| PageError::NotFound.error())?;
    let mut items = Vec::new();
    for &i in info.shown.iter() {
        items.push(el(Tag::Dt, Attrs::new(), vec![text(&info.def.fields[i].name)]));
        items.push(el(Tag::Dd, Attrs::new(), vec![text(&cell(info, &row, i))]));
    }
    let mut actions = Vec::new();
    if info.op(OP_EDIT).is_some() {
        actions.push(link(&routes::edit(info.name).href(&rid(id)), "Edit"));
        actions.push(text(" "));
    }
    if info.op(OP_DELETE).is_some() {
        actions.push(link(&routes::delete(info.name).href(&rid(id)), "Delete"));
    }
    let title = format!("{} {}", info.name, id);
    Ok(layout(admin, &title, vec![
        el(Tag::H1, Attrs::new(), vec![text(&title)]),
        el(Tag::Dl, Attrs::new(), items),
        el(Tag::P, Attrs::new(), actions),
    ]))
}

/// `GET /admin/<entity>/new`: the create form, with the schema's defaults.
pub fn new_form<S: HasAdmin>(cx: &Cx, state: &S, _allowed: &Allowed) -> Result<Html, Error> {
    let admin = state.admin();
    let (_, info) = entity_of(admin, cx)?;
    let defaults = |i: usize| match &info.def.fields[i].default {
        Some(v) => show_field(&info.def.fields[i], v),
        None => String::new(),
    };
    Ok(form_page(admin, info, &routes::new(info.name).href(), &defaults, &[], &format!("New {}", info.name)))
}

/// `GET /admin/<entity>/{id}/edit`: the edit form with the row's values.
pub fn edit_form<S: HasAdmin>(cx: &Cx, state: &S, allowed: &Allowed) -> Result<Html, Error> {
    let admin = state.admin();
    let (_, info) = entity_of(admin, cx)?;
    let id = id_param(cx)?;
    let evidence = object(admin, info, allowed, id)?;
    let row = admin.store.get(info, &evidence).map_err(db_error)?.ok_or_else(|| PageError::NotFound.error())?;
    let current = |i: usize| cell(info, &row, i);
    Ok(form_page(admin, info, &routes::edit(info.name).href(&rid(id)), &current, &[], &format!("Edit {} {}", info.name, id)))
}

/// `GET /admin/<entity>/{id}/delete`: asks to confirm.
pub fn confirm<S: HasAdmin>(cx: &Cx, state: &S, allowed: &Allowed) -> Result<Html, Error> {
    let admin = state.admin();
    let (_, info) = entity_of(admin, cx)?;
    let id = id_param(cx)?;
    let _evidence = object(admin, info, allowed, id)?;
    let title = format!("Delete {} {}?", info.name, id);
    Ok(layout(admin, &title, vec![
        el(Tag::H1, Attrs::new(), vec![text(&title)]),
        post_form(&routes::delete(info.name).href(&rid(id)), vec![submit("Delete")]),
        el(Tag::P, Attrs::new(), vec![link(&routes::row(info.name).href(&rid(id)), "Cancel")]),
    ]))
}

/// `GET /admin/audit`: the account's audit log, newest first, as a `cascabel_lists` list
/// (`size=`, keyset pages; anything else is refused with 400).
pub fn audit<S: HasAdmin>(cx: &Cx, state: &S, allowed: &Allowed) -> Result<Html, Error> {
    let admin = state.admin();
    let pairs = cx.query()?.pairs().to_vec();
    let decl = &admin.audit_list;
    let q = list_query(decl, &pairs)?;
    let (page, total) = list_page(admin, decl, &q, allowed)?;
    let head = ["id", "principal", "at", "entity", "row", "action", "fields", "before", "after"];
    let mut lines = Vec::new();
    for a in audit_entries(&page.rows).iter() {
        let cells = [a.id.to_string(), a.principal.to_string(), a.at.to_string(), a.entity.clone(), a.row.to_string(), a.action.clone(), a.fields.clone(), a.before.clone(), a.after.clone()];
        lines.push(tr(Attrs::new(), cells.iter().map(|c| td(Attrs::new(), vec![text(c)])).collect()));
    }
    let grid = table(Attrs::new().set(AttrName::Class, b"admin-audit"), vec![
        thead(vec![tr(Attrs::new(), head.iter().map(|h| th(Attrs::new(), vec![text(h)])).collect())]),
        tbody(lines),
    ]);
    let audit_base = || routes::audit().path();
    Ok(layout(admin, "audit log", vec![
        el(Tag::H1, Attrs::new(), vec![text("Audit log")]),
        grid,
        el(Tag::P, Attrs::new(), vec![text(&format!("{} entries", total))]),
        pager(decl, &q, &page, &audit_base),
    ]))
}

// ---------------------------------------------------------------- POST handlers

fn see_other(href: &Href) -> Response {
    Response::see_other(href)
}

/// The submitted form as the changeset casts it: the pairs as sent, then `name=false` for each
/// checkbox field the form left out (an unchecked box sends nothing). Exactly the boxes of
/// `unchecked_boxes` (proved: editable checkbox fields whose key was not sent) are added, so a
/// sent key is cast as sent and still refused if repeated, and no other field gains a value.
pub fn decoded_form(info: &EntityInfo, uses: &[FieldUse], pairs: &[(String, String)]) -> Vec<(String, String)> {
    let mut sent: Vec<usize> = Vec::new();
    for (k, _) in pairs.iter() {
        if let Some(i) = field_index(&info.def, k) {
            if !sent.contains(&i) {
                sent.push(i);
            }
        }
    }
    let mut out = pairs.to_vec();
    for i in unchecked_boxes(uses, &sent).iter() {
        if let Some(f) = info.def.fields.get(*i) {
            out.push((f.name.clone(), "false".to_string()));
        }
    }
    out
}

fn invalid<B: Backend>(admin: &Admin<B>, info: &EntityInfo, action: &Href, pairs: &[(String, String)], issues: &[Issue], title: &str) -> Response {
    let given = |i: usize| {
        let name = &info.def.fields[i].name;
        pairs.iter().rev().find(|(k, _)| k == name).map(|(_, v)| v.clone()).unwrap_or_default()
    };
    Response::html(form_page(admin, info, action, &given, issues, title)).status(422)
}

/// `POST /admin/<entity>/new`: creates a row from the editable fields (anything else in the
/// form is refused by the changeset), in the evidence's account, and audits it.
pub fn create<S: HasAdmin>(cx: &Cx, state: &mut S, allowed: &Allowed, _out: &mut Outbox) -> Result<Response, Error> {
    let admin = state.admin_mut();
    let (e, info) = entity_of(admin, cx)?;
    let (info, field_uses) = (info.clone(), uses(admin, e).to_vec());
    let info = &info;
    let pairs = decoded_form(info, &field_uses, cx.form()?.pairs());
    let action = routes::new(info.name).href();
    match admin.store.create(info, &field_uses, allowed, &pairs) {
        Ok(id) => Ok(see_other(&routes::row(info.name).href(&rid(id)))),
        Err(DbError::Invalid(issues)) => Ok(invalid(admin, info, &action, &pairs, &issues, &format!("New {}", info.name))),
        Err(other) => Err(db_error(other)),
    }
}

/// `POST /admin/<entity>/{id}/edit`: updates the row the object evidence names.
pub fn update<S: HasAdmin>(cx: &Cx, state: &mut S, allowed: &Allowed, _out: &mut Outbox) -> Result<Response, Error> {
    let admin = state.admin_mut();
    let (e, info) = entity_of(admin, cx)?;
    let (info, field_uses) = (info.clone(), uses(admin, e).to_vec());
    let info = &info;
    let id = id_param(cx)?;
    let evidence = object(admin, info, allowed, id)?;
    let pairs = decoded_form(info, &field_uses, cx.form()?.pairs());
    let action = routes::edit(info.name).href(&rid(id));
    match admin.store.update(info, &field_uses, &evidence, &pairs) {
        Ok(_) => Ok(see_other(&routes::row(info.name).href(&rid(id)))),
        Err(DbError::Invalid(issues)) => Ok(invalid(admin, info, &action, &pairs, &issues, &format!("Edit {} {}", info.name, id))),
        Err(other) => Err(db_error(other)),
    }
}

/// `POST /admin/<entity>/{id}/delete`.
pub fn delete<S: HasAdmin>(cx: &Cx, state: &mut S, allowed: &Allowed, _out: &mut Outbox) -> Result<Response, Error> {
    let admin = state.admin_mut();
    let (e, info) = entity_of(admin, cx)?;
    let (info, field_uses) = (info.clone(), uses(admin, e).to_vec());
    let info = &info;
    let id = id_param(cx)?;
    let evidence = object(admin, info, allowed, id)?;
    match admin.store.delete(info, &field_uses, &evidence) {
        Ok(true) => Ok(see_other(&routes::index(info.name).path().finish())),
        Ok(false) => Err(PageError::NotFound.error()),
        Err(DbError::Invalid(issues)) => {
            let title = format!("Delete {} {}?", info.name, id);
            Ok(refused_page(admin, &title, &issues, vec![
                post_form(&routes::delete(info.name).href(&rid(id)), vec![submit("Delete")]),
                el(Tag::P, Attrs::new(), vec![link(&routes::row(info.name).href(&rid(id)), "Cancel")]),
            ]))
        }
        Err(other) => Err(db_error(other)),
    }
}

/// What a refused change says on the page: one line per issue, its code and what to do.
fn refusal_line(issue: &Issue) -> String {
    match issue.code {
        IssueCode::StillReferenced => "still_referenced: other rows refer to this one; change or delete them first".to_string(),
        code => issue_name(code).to_string(),
    }
}

/// A delete or bulk action the database refused (a row still referenced, a value that breaks
/// a constraint): the page again with the reasons, `409` when a row is still referenced and
/// `422` otherwise. Never a `500`: the request was well formed, the data said no.
fn refused_page<B: Backend>(admin: &Admin<B>, title: &str, issues: &[Issue], rest: Vec<Html>) -> Response {
    let mut body = vec![el(Tag::H1, Attrs::new(), vec![text(title)])];
    for issue in issues.iter() {
        body.push(el(Tag::P, Attrs::new().set(AttrName::Class, b"error").set(AttrName::Role, b"alert"), vec![text(&refusal_line(issue))]));
    }
    body.extend(rest);
    let status = if issues.iter().any(|i| i.code == IssueCode::StillReferenced) { 409 } else { 422 };
    Response::html(layout(admin, title, body)).status(status)
}

/// `POST /admin/<entity>/bulk/<name>` with `ids=…`: every id is checked as its own object
/// (404 for any missing or foreign one, 403 for any refused, and then nothing changes); the
/// changes and their audit rows are one transaction.
pub fn bulk<S: HasAdmin>(cx: &Cx, state: &mut S, allowed: &Allowed, _out: &mut Outbox) -> Result<Response, Error> {
    let admin = state.admin_mut();
    let (e, info) = entity_of(admin, cx)?;
    let (info, field_uses) = (info.clone(), uses(admin, e).to_vec());
    let info = &info;
    let name = cx.path().split('/').nth(4).unwrap_or("");
    let op = info.ops.iter().find(|o| is_bulk(o.op) && o.action == name).ok_or_else(|| PageError::Internal.error())?;
    let mut ids: Vec<i64> = Vec::new();
    for (k, v) in cx.form()?.pairs().iter() {
        match (k.as_str(), selected_id(v)) {
            ("ids", Some(n)) if ids.len() < MAX_SELECTED => {
                if !ids.contains(&n) {
                    ids.push(n)
                }
            }
            _ => return Err(PageError::BadQuery("admin.bad_selection").error()),
        }
    }
    if ids.is_empty() {
        return Err(PageError::BadQuery("admin.bad_selection").error());
    }
    let mut selected = Vec::new();
    for id in ids.iter() {
        selected.push(Selected { allowed: object(admin, info, allowed, *id)? });
    }
    let change = match (op.op, &op.value) {
        (OP_BULK_SET, Some(v)) => BulkChange::Set(op.field, v.clone()),
        (OP_BULK_SET, None) => return Err(PageError::Internal.error()),
        _ => BulkChange::Delete,
    };
    match admin.store.bulk(info, &field_uses, op.action, change, selected) {
        Ok(_) => Ok(see_other(&routes::index(info.name).path().finish())),
        Err(DbError::Invalid(issues)) => {
            let title = format!("{}: {} refused", info.name, op.action);
            Ok(refused_page(admin, &title, &issues, vec![el(Tag::P, Attrs::new(), vec![
                text("Nothing was changed. "),
                link(&routes::index(info.name).path().finish(), "Back to the list"),
            ])]))
        }
        Err(other) => Err(db_error(other)),
    }
}
