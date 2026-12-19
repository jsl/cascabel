//! cascabel_lists_web: the IO shell of `cascabel_lists` (Rust dialect; tested, not proved).
//!
//! - `query_from`: a request's query string to a typed `ListQuery` (or every typed issue).
//! - `fetch`: one page of rows through any `select` function (a `db_query` connection, a
//!   `db_runtime` transaction), with the sealed cursor of the next page.
//! - `table`: the page as a typed `Html` table: sortable headers and a pager, every link
//!   built from a typed route's `PathBuilder`.
//! - `export_csv`: every row of the query as CSV, page by page, refusing past a row bound.
//! - `describe_markdown` / `describe_json`: the declaration as a review table.
//! - Declared formats and joined columns: `fetch` also runs each join's lookup statement
//!   (`cascabel_lists::lookup_statement`, the referenced list's tenant comparison first), and
//!   `table` / `export_csv` show formatted and joined cells as text (escaped, neutralised).
//! - `agg`: aggregate lists (grouped rows with counts, sums and totals): table, pager, CSV,
//!   describe.

pub mod agg;

use cascabel::{Cx, Error as HttpError, HeaderName, HeaderValue, Response};
use cascabel_authz::{Hmac, Tenant};
use cascabel_core::{AttrName, Attrs, Href, Html, InRow, InRowGroup, InTable, Node, PathBuilder, Tag, UrlAttr};
use cascabel_json::{encode as json_encode, Json, Member, Number};
use cascabel_lists::{
    encode as csv_encode, format_name, format_value, lookup_ids, lookup_statement, next_query, parse, print, statement,
    Cell, Column, Cond, Format, Join, Kind, ListDecl, ListError, ListQuery, Page, QueryIssue, SortKey, MAX_LOOKUP,
};
use db_query::{describe as db_describe, DbError, Select};
use db_schema::{hex_text, Row, Value};

pub use cascabel_lists as pure;

/// Most rows one CSV download may hold; past it the download is refused, not cut short.
pub const MAX_EXPORT_ROWS: usize = 100_000;

/// Everything that can go wrong in the shell, with a stable code.
pub enum WebError {
    Query(Vec<QueryIssue>),
    List(ListError),
    Db(DbError),
    /// The declaration does not allow CSV export.
    NotExported,
    /// The export would exceed its row bound.
    TooManyRows,
    /// The query string is not valid form encoding (the server's decoder refused it).
    Http,
}

impl WebError {
    pub fn code(&self) -> &'static str {
        match self {
            WebError::Query(_) => "lists.query_invalid",
            WebError::List(e) => e.code(),
            WebError::Db(_) => "lists.db",
            WebError::NotExported => "lists.not_exported",
            WebError::TooManyRows => "lists.too_many_rows",
            WebError::Http => "lists.bad_encoding",
        }
    }

    /// The HTTP status a handler should answer with.
    pub fn status(&self) -> u16 {
        match self {
            WebError::Query(_) | WebError::Http => 400,
            WebError::List(ListError::BadCursor) => 400,
            WebError::List(ListError::TenantRequired) => 403,
            WebError::List(ListError::TenantOutOfRange) => 403,
            WebError::List(_) => 500,
            WebError::Db(_) => 500,
            WebError::NotExported => 404,
            WebError::TooManyRows => 413,
        }
    }

    /// The error as JSON: `{"code":..., "issues":[{"code":..., "key":...}]}`.
    pub fn to_json(&self) -> Vec<u8> {
        let mut members = vec![member("code", jstr(self.code()))];
        if let WebError::Query(issues) = self {
            let items = issues
                .iter()
                .map(|i| Json::Object(vec![member("code", jstr(i.code.code())), member("key", jstr(&i.key))]))
                .collect();
            members.push(member("issues", Json::Array(items)));
        }
        // A database error's text (`db_describe`) names tables, columns, constraints and
        // values: it goes to the log (`log_detail`, `error_response`, `to_http`), never here.
        json_encode(&Json::Object(members))
    }

    /// What the log may say beyond the code: the database error's description. Never put it
    /// in a response; `to_json` carries only the code.
    pub fn log_detail(&self) -> Option<String> {
        match self {
            WebError::Db(e) => Some(db_describe(e)),
            _ => None,
        }
    }

    /// A server error with this status. Below 500 its message is the code; an internal one
    /// (500 and up) carries the code and `log_detail` as its detail, which the router writes
    /// to the log only.
    pub fn to_http(&self) -> HttpError {
        match self.log_detail() {
            Some(detail) if self.status() >= 500 => HttpError::new(self.status(), &format!("{}: {}", self.code(), detail)),
            _ => HttpError::new(self.status(), self.code()),
        }
    }
}

/// The log line `error_response` writes for an internal error: the code and `log_detail`,
/// control bytes replaced (a detail cannot forge log lines) and cut at `MAX_LOG_DETAIL` bytes.
pub fn log_line(e: &WebError) -> Option<String> {
    let detail = e.log_detail()?;
    let mut out = String::new();
    for ch in detail.chars() {
        if out.len() + ch.len_utf8() > MAX_LOG_DETAIL {
            out.push_str("...");
            break;
        }
        out.push(if (ch as u32) < 32 || ch as u32 == 127 { '?' } else { ch });
    }
    Some(format!("error {} {}: {}", e.status(), e.code(), out))
}

/// The longest database detail `log_line` keeps.
pub const MAX_LOG_DETAIL: usize = 300;

pub(crate) fn member(key: &str, value: Json) -> Member {
    Member { key: key.as_bytes().to_vec(), value }
}

pub(crate) fn jstr(text: &str) -> Json {
    Json::Str(text.as_bytes().to_vec())
}

pub(crate) fn jbool(b: bool) -> Json {
    Json::Bool(b)
}

fn header(text: &'static str) -> HeaderValue {
    match HeaderValue::new(text.as_bytes()) {
        Some(v) => v,
        None => panic!("header value"),
    }
}

/// A CSV download: `text/csv; charset=utf-8`, not sniffed, not cached.
pub fn csv_response(bytes: Vec<u8>) -> Response {
    Response::new(200)
        .header(HeaderName::ContentType, header("text/csv; charset=utf-8"))
        .header(HeaderName::XContentTypeOptions, header("nosniff"))
        .header(HeaderName::CacheControl, header("no-store"))
        .body(bytes)
}

/// The error as a JSON response with its status (`to_json`: the code, and for a refused
/// query its issues). An internal error's detail is written to the log (`log_line`), never to
/// the body.
pub fn error_response(e: &WebError) -> Response {
    if let Some(line) = log_line(e) {
        eprintln!("{}", line);
    }
    Response::new(e.status())
        .header(HeaderName::ContentType, header("application/json"))
        .header(HeaderName::XContentTypeOptions, header("nosniff"))
        .body(e.to_json())
}

/// The request's query string as a typed query of `decl`.
pub fn query_from(decl: &ListDecl, cx: &Cx) -> Result<ListQuery, WebError> {
    let form = match cx.query() {
        Ok(f) => f,
        Err(_) => return Err(WebError::Http),
    };
    parse(decl, form.pairs()).map_err(WebError::Query)
}

/// One page: at most `q.size()` rows, the query of the next page if there is one, and the
/// looked-up values of the declaration's joined columns (one `Lookup` per join, in order).
pub struct ListPage {
    pub rows: Vec<Row>,
    pub next: Option<ListQuery>,
    pub lookups: Vec<Lookup>,
}

/// The values one join read: `(id, value of the joined field)` for every referenced row the
/// join's list let the caller read. An id that is missing (another tenant's row, a deleted
/// row) shows as an empty cell.
pub struct Lookup {
    pub join: usize,
    pub values: Vec<(i64, Value)>,
}

impl Lookup {
    pub fn get(&self, id: i64) -> Option<&Value> {
        self.values.iter().find(|(i, _)| *i == id).map(|(_, v)| v)
    }
}

/// Reads `field` of the rows `ids` through the join (its lookup statement, tenant first), in
/// statements of at most `MAX_LOOKUP` ids. Only rows whose id was asked for are kept.
pub fn lookup_values<F>(join: &Join, ids: &[i64], tenant: Option<&Tenant>, select: &mut F) -> Result<Vec<(i64, Value)>, WebError>
where
    F: FnMut(&Select) -> Result<Vec<Row>, DbError>,
{
    let mut out = Vec::new();
    for chunk in ids.chunks(MAX_LOOKUP) {
        let st = lookup_statement(join, chunk, tenant).map_err(WebError::List)?;
        for row in select(&st).map_err(WebError::Db)? {
            if chunk.contains(&row.id()) && !out.iter().any(|(i, _): &(i64, Value)| *i == row.id()) {
                out.push((row.id(), row.get(join.field()).cloned().unwrap_or(Value::Null)));
            }
        }
    }
    Ok(out)
}

/// Runs every join's lookup for the page's rows. `fetch` does this; a caller of `finish_page`
/// must call it before `table`, or the joined cells are empty.
pub fn attach_lookups<F>(decl: &ListDecl, page: &mut ListPage, tenant: Option<&Tenant>, mut select: F) -> Result<(), WebError>
where
    F: FnMut(&Select) -> Result<Vec<Row>, DbError>,
{
    let mut lookups = Vec::new();
    for (j, join) in decl.joins().iter().enumerate() {
        let ids = lookup_ids(&page.rows, join.ref_field());
        let values = if ids.is_empty() { Vec::new() } else { lookup_values(join, &ids, tenant, &mut select)? };
        lookups.push(Lookup { join: j, values });
    }
    page.lookups = lookups;
    Ok(())
}

/// Runs the page's statement through `select`. `key` seals and opens cursors; use one key per
/// app, made from a `Secret`.
pub fn fetch<F>(decl: &ListDecl, q: &ListQuery, tenant: Option<&Tenant>, key: &Hmac, mut select: F) -> Result<ListPage, WebError>
where
    F: FnMut(&Select) -> Result<Vec<Row>, DbError>,
{
    let st = statement(decl, q, tenant, key).map_err(WebError::List)?;
    let rows = select(&st).map_err(WebError::Db)?;
    let mut page = finish_page(decl, q, key, rows);
    if !decl.joins().is_empty() {
        attach_lookups(decl, &mut page, tenant, &mut select)?;
    }
    Ok(page)
}

/// The page of `rows`, the answer to `q`'s statement (at most `size + 1` rows): the first
/// `size` rows, and the next page's query when the extra row says there is one. `fetch` is
/// `statement`, the caller's select, then this; a caller that must run the statement itself
/// (inside its own transaction, say) calls this with what the statement returned.
pub fn finish_page(decl: &ListDecl, q: &ListQuery, key: &Hmac, mut rows: Vec<Row>) -> ListPage {
    let size = q.size() as usize;
    let more = rows.len() > size;
    rows.truncate(size);
    let next = if !more {
        None
    } else {
        match q.page() {
            Page::Number(n) => q.with_page_number(n + 1),
            _ => match rows.last() {
                Some(last) => next_query(key, decl, q, last),
                None => None,
            },
        }
    };
    ListPage { rows, next, lookups: Vec::new() }
}

/// The link to `q` on the list's route (`base`).
pub fn href(decl: &ListDecl, q: &ListQuery, base: PathBuilder) -> Href {
    let mut b = base.query();
    for (k, v) in print(decl, q) {
        b = b.push(k.as_bytes(), v.as_bytes());
    }
    b.finish()
}

/// The text a value shows as in a table or a CSV text cell, with no declared format.
pub fn value_text(column: &Column, value: &Value) -> String {
    kind_text(&column.kind, value)
}

/// The text of a value of this kind, with no declared format.
pub fn kind_text(kind: &Kind, value: &Value) -> String {
    match value {
        Value::Null => String::new(),
        Value::Int(v) => match kind {
            Kind::Bool => {
                if *v == 0 {
                    "false".to_string()
                } else {
                    "true".to_string()
                }
            }
            _ => v.to_string(),
        },
        Value::Real(x) => format!("{}", x),
        Value::Text(s) => s.clone(),
        Value::Blob(b) => hex_text(b),
    }
}

/// The text of a stored column's value: its declared format, or `value_text`.
pub fn cell_text(decl: &ListDecl, column: &Column, value: &Value) -> String {
    match decl.format_of(column.field) {
        Some(f) => format_value(f, value),
        None => value_text(column, value),
    }
}

/// The text of a joined value: the format the join's list declares, or the plain text.
pub fn joined_text(join: &Join, value: &Value) -> String {
    match join.format() {
        Some(f) => format_value(f, value),
        None => kind_text(join.kind(), value),
    }
}

/// The joined value of join `j` for `row`, if the row's Ref was found.
pub fn joined_value<'a>(decl: &ListDecl, page: &'a ListPage, j: usize, row: &Row) -> Option<&'a Value> {
    let join = decl.joins().get(j)?;
    let id = match row.get(join.ref_field()) {
        Some(Value::Int(v)) => *v,
        _ => return None,
    };
    page.lookups.iter().find(|l| l.join == j)?.get(id)
}

/// The shown columns, in the declaration's order (`ListDecl::shown`).
pub fn shown(decl: &ListDecl) -> Vec<&Column> {
    decl.shown().iter().filter_map(|f| decl.column(*f)).filter(|c| c.shown).collect()
}

fn text(s: &str) -> Html {
    Html::text(s.as_bytes())
}

fn link(to: &Href, label: &str) -> Html {
    Html::element(Tag::A, Attrs::new().url(UrlAttr::Href, to), text(label))
}

fn header_cell(decl: &ListDecl, q: &ListQuery, key: SortKey, label: &str, base: &dyn Fn() -> PathBuilder) -> Node<InRow> {
    if !decl.sortable(key) {
        return Node::th(Attrs::new(), text(label));
    }
    let current = q.sort() == key;
    let desc = current && !q.desc();
    let mut label_text = label.to_string();
    if current {
        label_text.push_str(if q.desc() { " \u{25bc}" } else { " \u{25b2}" });
    }
    let attrs = if current {
        Attrs::new().set(AttrName::AriaLabel, if q.desc() { b"sorted descending" as &[u8] } else { b"sorted ascending" })
    } else {
        Attrs::new()
    };
    match q.with_sort(decl, key, desc) {
        Some(sorted) => Node::th(attrs, link(&href(decl, &sorted, base()), &label_text)),
        None => Node::th(attrs, text(label)),
    }
}

/// The page as a table with sortable headers, then a pager. `base` gives the list route's
/// path, e.g. `&|| NOTES.path()`.
pub fn table(decl: &ListDecl, q: &ListQuery, page: &ListPage, base: &dyn Fn() -> PathBuilder) -> Html {
    let columns = shown(decl);
    let mut head = Node::<InRow>::empty();
    head.push(header_cell(decl, q, SortKey::Id, "id", base));
    for c in columns.iter() {
        head.push(header_cell(decl, q, SortKey::Field(c.field), &c.name, base));
    }
    for j in decl.joins() {
        head.push(Node::th(Attrs::new(), text(j.name())));
    }
    let mut body = Node::<InRowGroup>::empty();
    for row in page.rows.iter() {
        let mut cells = Node::<InRow>::empty();
        cells.push(Node::td(Attrs::new(), text(&row.id().to_string())));
        for c in columns.iter() {
            let v = match row.get(c.field) {
                Some(v) => cell_text(decl, c, v),
                None => String::new(),
            };
            cells.push(Node::td(Attrs::new(), text(&v)));
        }
        for (j, join) in decl.joins().iter().enumerate() {
            let v = match joined_value(decl, page, j, row) {
                Some(v) => joined_text(join, v),
                None => String::new(),
            };
            cells.push(Node::td(Attrs::new(), text(&v)));
        }
        body.push(Node::tr(Attrs::new(), cells));
    }
    let mut head_rows = Node::<InRowGroup>::empty();
    head_rows.push(Node::tr(Attrs::new(), head));
    let mut parts = Node::<InTable>::empty();
    parts.push(Node::thead(Attrs::new(), head_rows));
    parts.push(Node::tbody(Attrs::new(), body));
    let mut out = Html::table(Attrs::new().set(AttrName::Class, b"list"), parts);
    out.push(pager(decl, q, page, base));
    out
}

/// `First` (unless on the first page) and `Next` (when there is a next page).
pub fn pager(decl: &ListDecl, q: &ListQuery, page: &ListPage, base: &dyn Fn() -> PathBuilder) -> Html {
    let mut items = Html::empty();
    if *q.page() != Page::First {
        items.push(link(&href(decl, &q.first(), base()), "First"));
        items.push(text(" "));
    }
    if let Some(next) = &page.next {
        items.push(Html::element(
            Tag::A,
            Attrs::new().url(UrlAttr::Href, &href(decl, next, base())).set(AttrName::Rel, b"next"),
            text("Next"),
        ));
    }
    Html::element(Tag::Nav, Attrs::new().set(AttrName::AriaLabel, b"pages"), items)
}

/// The CSV cell of a stored column: its declared format as text, else `csv_cell`.
pub fn formatted_cell(decl: &ListDecl, column: &Column, value: &Value) -> Cell {
    match decl.format_of(column.field) {
        Some(f) => Cell::text(format_value(f, value).as_bytes()),
        None => csv_cell(column, value),
    }
}

/// The CSV cell of a joined value: its format as text, an Int or Ref as a number, else text.
pub fn joined_cell(join: &Join, value: &Value) -> Cell {
    match (join.format(), value, join.kind()) {
        (None, Value::Int(v), Kind::Int { .. }) | (None, Value::Int(v), Kind::Ref) => Cell::int(*v),
        _ => Cell::text(joined_text(join, value).as_bytes()),
    }
}

/// The CSV cell of a value: integers (not Bool) as numbers, everything else as neutralised text.
pub fn csv_cell(column: &Column, value: &Value) -> Cell {
    match (value, &column.kind) {
        (Value::Int(v), Kind::Int { .. }) => Cell::int(*v),
        (Value::Int(v), Kind::Ref) => Cell::int(*v),
        _ => Cell::text(value_text(column, value).as_bytes()),
    }
}

/// Every row of the query (all pages, from the first) as CSV: a header record, then one
/// record per row: `id`, then the shown fields. Refused for a list without `.csv()`, and past
/// `max_rows` rows (at most `MAX_EXPORT_ROWS`): never silently cut short.
pub fn export_csv<F>(
    decl: &ListDecl,
    q: &ListQuery,
    tenant: Option<&Tenant>,
    key: &Hmac,
    max_rows: usize,
    mut select: F,
) -> Result<Vec<u8>, WebError>
where
    F: FnMut(&Select) -> Result<Vec<Row>, DbError>,
{
    if !decl.csv() {
        return Err(WebError::NotExported);
    }
    let max_rows = max_rows.min(MAX_EXPORT_ROWS);
    let columns = shown(decl);
    let mut records: Vec<Vec<Cell>> = Vec::new();
    let mut header = vec![Cell::text(b"id")];
    for c in columns.iter() {
        header.push(Cell::text(c.name.as_bytes()));
    }
    for j in decl.joins() {
        header.push(Cell::text(j.name().as_bytes()));
    }
    records.push(header);
    // Keyset pages of the declared maximum size, from the first, whatever page was asked for.
    let mut current = match parse(decl, &resized(decl, &q.first())) {
        Ok(big) => big,
        Err(_) => q.first(),
    };
    let mut count: usize = 0;
    loop {
        let page = fetch(decl, &current, tenant, key, &mut select)?;
        for row in page.rows.iter() {
            count += 1;
            if count > max_rows {
                return Err(WebError::TooManyRows);
            }
            let mut rec = vec![Cell::int(row.id())];
            for c in columns.iter() {
                rec.push(match row.get(c.field) {
                    Some(v) => formatted_cell(decl, c, v),
                    None => Cell::text(b""),
                });
            }
            for (j, join) in decl.joins().iter().enumerate() {
                rec.push(match joined_value(decl, &page, j, row) {
                    Some(v) => joined_cell(join, v),
                    None => Cell::text(b""),
                });
            }
            records.push(rec);
        }
        match page.next {
            Some(n) => current = n,
            None => break,
        }
    }
    Ok(csv_encode(&records))
}

/// The query's pairs with `size` set to the declared maximum.
fn resized(decl: &ListDecl, q: &ListQuery) -> Vec<(String, String)> {
    let mut pairs: Vec<(String, String)> = print(decl, q).into_iter().filter(|(k, _)| k != "size").collect();
    pairs.push(("size".to_string(), decl.max_size().to_string()));
    pairs
}

pub fn kind_name(kind: &Kind) -> String {
    match kind {
        Kind::Int { min, max } => format!("int {}..{}", min, max),
        Kind::Bool => "bool".to_string(),
        Kind::Text { max_len } => format!("text <= {} bytes", max_len),
        Kind::Enum { names } => format!("enum {}", names.join(" / ")),
        Kind::Ref => "ref".to_string(),
        Kind::Real => "real".to_string(),
        Kind::Blob => "blob".to_string(),
    }
}

/// The query parameters a field accepts.
fn params_of(c: &Column) -> Vec<String> {
    let mut out = Vec::new();
    if c.filter {
        out.push(c.name.clone());
        if let Kind::Int { .. } = c.kind {
            out.push(format!("{}.min", c.name));
            out.push(format!("{}.max", c.name));
        }
        if let Kind::Text { .. } = c.kind {
            out.push(format!("{}.prefix", c.name));
        }
    }
    out
}

fn sort_name(decl: &ListDecl, key: SortKey) -> String {
    match key {
        SortKey::Id => "id".to_string(),
        SortKey::Field(f) => match decl.column(f) {
            Some(c) => c.name.clone(),
            None => String::new(),
        },
    }
}

fn yes(b: bool) -> &'static str {
    if b {
        "yes"
    } else {
        ""
    }
}

/// Declared text (a format's name, with its labels) as one Markdown table cell: `|` and `\`
/// escaped, any control character a space, so it can neither end the cell nor start a row.
pub fn md_cell(text: &str) -> String {
    let mut out = String::new();
    for c in text.chars() {
        match c {
            '|' => out.push_str("\\|"),
            '\\' => out.push_str("\\\\"),
            c if c.is_control() => out.push(' '),
            c => out.push(c),
        }
    }
    out
}

/// The declaration as a Markdown review table.
pub fn describe_markdown(decl: &ListDecl) -> String {
    let mut out = format!("### List `{}` of entity `{}`\n\n", decl.name(), decl.entity_name());
    out.push_str("| field | kind | shown | filter | sort | search | parameters |\n|---|---|---|---|---|---|---|\n");
    out.push_str("| id | id | yes | | yes | | |\n");
    for c in decl.columns() {
        let tenant = decl.tenant() == Some(c.field);
        out.push_str(&format!(
            "| {}{} | {}{} | {} | {} | {} | {} | {} |\n",
            c.name,
            if tenant { " (tenant)" } else { "" },
            kind_name(&c.kind),
            if c.nullable { ", nullable" } else { "" },
            yes(c.shown),
            yes(c.filter),
            yes(c.sort),
            yes(c.search),
            params_of(c).join(" "),
        ));
    }
    out.push('\n');
    let mut order: Vec<String> = shown(decl).iter().map(|c| c.name.clone()).collect();
    order.extend(decl.joins().iter().map(|j| j.name().to_string()));
    out.push_str(&format!("- Columns (table and CSV), in order: id, {}.\n", order.join(", ")));
    out.push_str(&format!(
        "- Page size: {} by default, at most {} (`size=`). Pages: keyset (`after=`, sealed cursor) or offset (`page=`, at most {}).\n",
        decl.default_size(),
        decl.max_size(),
        cascabel_lists::MAX_PAGE_NUMBER
    ));
    out.push_str(&format!(
        "- Default order: `{}` {}, then id ascending.\n",
        sort_name(decl, decl.default_sort()),
        if decl.default_desc() { "descending" } else { "ascending" }
    ));
    let searched: Vec<String> = decl.columns().iter().filter(|c| c.search).map(|c| c.name.clone()).collect();
    if !searched.is_empty() {
        out.push_str(&format!(
            "- Search `q=` (starts with, at most {} bytes) over: {}.\n",
            cascabel_lists::MAX_TERM,
            searched.join(", ")
        ));
    }
    match decl.tenant().and_then(|t| decl.column(t)) {
        Some(c) => out.push_str(&format!(
            "- Tenant: every statement carries `{} = <tenant account>` first; a request without a tenant is refused.\n",
            c.name
        )),
        None => out.push_str("- Tenant: none (rows are not scoped to an account).\n"),
    }
    out.push_str(&format!("- CSV export: {}.\n", if decl.csv() { "yes" } else { "no" }));
    for (field, f) in decl.formats() {
        if let Some(c) = decl.column(*field) {
            out.push_str(&format!("- Format of `{}`: {} (table and CSV show the formatted text).\n", c.name, md_cell(&format_name(f))));
        }
    }
    if !decl.joins().is_empty() {
        out.push_str("\n| joined column | through | from list | entity | field | format | tenant |\n|---|---|---|---|---|---|---|\n");
        for j in decl.joins() {
            let through = decl.column(j.ref_field()).map(|c| c.name.clone()).unwrap_or_default();
            out.push_str(&format!(
                "| {} | {} | {} | {} | {} | {} | {} |\n",
                j.name(),
                through,
                j.list(),
                j.entity_name(),
                j.field_name(),
                md_cell(&j.format().map(format_name).unwrap_or_else(|| kind_name(j.kind()))),
                if j.tenant().is_some() { "scoped: the lookup carries the tenant comparison first" } else { "none" },
            ));
        }
        out.push_str("\n- A joined cell is read by one lookup statement per page (`id IN (...)`), through the list named, which shows that field to the same caller; a reference it does not find shows empty.\n");
    }
    out
}

fn format_json(f: Option<&Format>) -> Json {
    match f {
        Some(f) => jstr(&format_name(f)),
        None => Json::Null,
    }
}

/// The declaration as JSON, for tooling.
pub fn describe_json(decl: &ListDecl) -> Vec<u8> {
    let fields: Vec<Json> = decl
        .columns()
        .iter()
        .map(|c| {
            Json::Object(vec![
                member("name", jstr(&c.name)),
                member("kind", jstr(&kind_name(&c.kind))),
                member("nullable", jbool(c.nullable)),
                member("shown", jbool(c.shown)),
                member("filter", jbool(c.filter)),
                member("sort", jbool(c.sort)),
                member("search", jbool(c.search)),
                member("tenant", jbool(decl.tenant() == Some(c.field))),
                member("parameters", Json::Array(params_of(c).iter().map(|p| jstr(p)).collect())),
            ])
        })
        .collect();
    let doc = Json::Object(vec![
        member("list", jstr(decl.name())),
        member("entity", jstr(decl.entity_name())),
        member("fields", Json::Array(fields)),
        member(
            "columns",
            Json::Array(
                shown(decl).iter().map(|c| jstr(&c.name)).chain(decl.joins().iter().map(|j| jstr(j.name()))).collect(),
            ),
        ),
        member(
            "formats",
            Json::Array(
                decl.formats()
                    .iter()
                    .filter_map(|(field, f)| decl.column(*field).map(|c| (c, f)))
                    .map(|(c, f)| Json::Object(vec![member("field", jstr(&c.name)), member("format", format_json(Some(f)))]))
                    .collect(),
            ),
        ),
        member(
            "joins",
            Json::Array(
                decl.joins()
                    .iter()
                    .map(|j| {
                        Json::Object(vec![
                            member("name", jstr(j.name())),
                            member("through", jstr(&decl.column(j.ref_field()).map(|c| c.name.clone()).unwrap_or_default())),
                            member("list", jstr(j.list())),
                            member("entity", jstr(j.entity_name())),
                            member("field", jstr(j.field_name())),
                            member("format", format_json(j.format())),
                            member("scoped", jbool(j.tenant().is_some())),
                        ])
                    })
                    .collect(),
            ),
        ),
        member("default_size", Json::Number(Number::from_u64(decl.default_size() as u64))),
        member("max_size", Json::Number(Number::from_u64(decl.max_size() as u64))),
        member("default_sort", jstr(&sort_name(decl, decl.default_sort()))),
        member("default_desc", jbool(decl.default_desc())),
        member(
            "tenant",
            match decl.tenant().and_then(|t| decl.column(t)) {
                Some(c) => jstr(&c.name),
                None => Json::Null,
            },
        ),
        member("csv", jbool(decl.csv())),
    ]);
    json_encode(&doc)
}

/// The conditions of a query in words, for a "filtered by" line.
pub fn describe_query(decl: &ListDecl, q: &ListQuery) -> String {
    let name = |f: usize| match decl.column(f) {
        Some(c) => c.name.clone(),
        None => String::new(),
    };
    let show = |f: usize, v: &Value| match decl.column(f) {
        Some(c) => cell_text(decl, c, v),
        None => String::new(),
    };
    let mut parts = Vec::new();
    for cond in q.conds() {
        parts.push(match cond {
            Cond::Eq { field, value } => format!("{} = {}", name(*field), show(*field, value)),
            Cond::In { field, values } => {
                let vs: Vec<String> = values.iter().map(|v| show(*field, v)).collect();
                format!("{} in {}", name(*field), vs.join(", "))
            }
            Cond::Range { field, min, max } => format!(
                "{} in {}..{}",
                name(*field),
                min.map(|v| v.to_string()).unwrap_or_default(),
                max.map(|v| v.to_string()).unwrap_or_default()
            ),
            Cond::Prefix { field, text } => format!("{} starts with {}", name(*field), text),
        });
    }
    if let Some(s) = q.search() {
        parts.push(format!("search {}", s));
    }
    parts.join("; ")
}
