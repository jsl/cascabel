//! The IO shell of aggregate lists (`cascabel_lists::agg`; Rust dialect, tested, not proved).
//!
//! - `agg_query_from`: the request's query string as an `AggQuery` (the base list's filters
//!   and search, plus `size` and `page` of groups).
//! - `fetch_aggregate`: reads every row of the base list's query with the base list's own
//!   statement (tenant first), page by page, refusing past a row bound (never a partial
//!   answer), folds them into `Groups`, and returns one page of groups with the totals.
//! - `agg_table` / `agg_pager`: the page as a typed `Html` table with a totals row.
//! - `export_agg_csv`: every group, then the totals, as CSV (same cells as the table).
//! - `describe_agg_markdown` / `describe_agg_json`: the aggregate as a review table.

use cascabel::Cx;
use cascabel_authz::{Hmac, Tenant};
use cascabel_core::{AttrName, Attrs, Href, Html, InRow, InRowGroup, InTable, Node, PathBuilder, Tag, UrlAttr};
use cascabel_json::{encode as json_encode, Json, Number};
use cascabel_lists::{
    bucket_text, encode as csv_encode, format_name, format_value, grouping, parse_agg, print_agg, statement, AggDecl,
    AggQuery, Bucket, Cell, Format, GroupRow, Groups, ListQuery,
};
use db_query::{DbError, Select};
use db_schema::{Row, Value};

use crate::{finish_page, jbool, jstr, joined_cell, joined_text, kind_name, kind_text, lookup_values, md_cell, member, WebError, MAX_EXPORT_ROWS};

/// The request's query string as a typed aggregate query of `decl`.
pub fn agg_query_from(decl: &AggDecl, cx: &Cx) -> Result<AggQuery, WebError> {
    let form = match cx.query() {
        Ok(f) => f,
        Err(_) => return Err(WebError::Http),
    };
    parse_agg(decl, form.pairs()).map_err(WebError::Query)
}

/// One page of groups: the groups, the totals over every group, how many groups there are, the
/// next page's query, and the joined values of grouped Ref fields.
pub struct AggPage {
    pub groups: Vec<GroupRow>,
    pub total: GroupRow,
    pub group_count: usize,
    pub next: Option<AggQuery>,
    /// `(group index, (id, joined value))` for each group field shown through a join.
    pub lookups: Vec<(usize, Vec<(i64, Value)>)>,
}

/// Every row of the base query, grouped. Rows are read by the base list's statements (its
/// largest page size, keyset pages from the first). Past `max_rows` (at most
/// `MAX_EXPORT_ROWS`) the aggregate is refused with `TooManyRows`.
pub fn collect<F>(decl: &AggDecl, q: &AggQuery, tenant: Option<&Tenant>, key: &Hmac, max_rows: usize, select: &mut F) -> Result<Groups, WebError>
where
    F: FnMut(&Select) -> Result<Vec<Row>, DbError>,
{
    let base = decl.base();
    let max_rows = max_rows.min(MAX_EXPORT_ROWS);
    let mut out = grouping(decl);
    let mut current: ListQuery = q.rows().clone();
    let mut count: usize = 0;
    loop {
        let st = statement(base, &current, tenant, key).map_err(WebError::List)?;
        let rows = select(&st).map_err(WebError::Db)?;
        let page = finish_page(base, &current, key, rows);
        for row in page.rows.iter() {
            count += 1;
            if count > max_rows {
                return Err(WebError::TooManyRows);
            }
            out.add(decl, row).map_err(WebError::List)?;
        }
        match page.next {
            Some(n) => current = n,
            None => break,
        }
    }
    Ok(out.finish())
}

/// The joined values for the groups' keys, for each group field that the base list shows
/// through a join.
fn group_lookups<F>(decl: &AggDecl, rows: &[GroupRow], tenant: Option<&Tenant>, select: &mut F) -> Result<Vec<(usize, Vec<(i64, Value)>)>, WebError>
where
    F: FnMut(&Select) -> Result<Vec<Row>, DbError>,
{
    let mut out = Vec::new();
    for (gi, g) in decl.groups().iter().enumerate() {
        let join = match decl.base().join_through(g.field) {
            Some((_, j)) => j,
            None => continue,
        };
        let mut ids: Vec<i64> = Vec::new();
        for r in rows {
            if let Some(Value::Int(v)) = r.key().get(gi) {
                if *v > 0 {
                    ids.push(*v);
                }
            }
        }
        // Sorted and deduplicated in O(n log n): an export can have 100000 groups.
        ids.sort_unstable();
        ids.dedup();
        let values = if ids.is_empty() { Vec::new() } else { lookup_values(join, &ids, tenant, select)? };
        out.push((gi, values));
    }
    Ok(out)
}

/// The page `q` of the aggregate, with its totals.
pub fn fetch_aggregate<F>(decl: &AggDecl, q: &AggQuery, tenant: Option<&Tenant>, key: &Hmac, max_rows: usize, mut select: F) -> Result<AggPage, WebError>
where
    F: FnMut(&Select) -> Result<Vec<Row>, DbError>,
{
    let all = collect(decl, q, tenant, key, max_rows, &mut select)?;
    let (slice, more) = all.page(q);
    let page_groups: Vec<GroupRow> = slice.to_vec();
    let lookups = group_lookups(decl, &page_groups, tenant, &mut select)?;
    let next = if more { q.with_page(q.page() + 1) } else { None };
    Ok(AggPage { groups: page_groups, total: all.total().clone(), group_count: all.rows().len(), next, lookups })
}

/// The header of group `gi`: the join's name for a Ref shown through a join, else the field's
/// name, with the bucket after it.
pub fn group_header(decl: &AggDecl, gi: usize) -> String {
    let g = match decl.groups().get(gi) {
        Some(g) => g,
        None => return String::new(),
    };
    let base = decl.base();
    let mut name = match base.join_through(g.field) {
        Some((_, j)) => j.name().to_string(),
        None => base.column(g.field).map(|c| c.name.clone()).unwrap_or_default(),
    };
    match g.bucket {
        Some(Bucket::Day) => name.push_str(" (day)"),
        Some(Bucket::Week) => name.push_str(" (week)"),
        Some(Bucket::Month) => name.push_str(" (month)"),
        None => {}
    }
    name
}

/// The header of sum `si`: `sum of FIELD`.
pub fn sum_header(decl: &AggDecl, si: usize) -> String {
    let field = decl.sums().get(si).copied().unwrap_or(usize::MAX);
    format!("sum of {}", decl.base().column(field).map(|c| c.name.clone()).unwrap_or_default())
}

fn looked_up<'a>(lookups: &'a [(usize, Vec<(i64, Value)>)], gi: usize, v: &Value) -> Option<&'a Value> {
    let id = match v {
        Value::Int(i) => *i,
        _ => return None,
    };
    lookups.iter().find(|(g, _)| *g == gi)?.1.iter().find(|(i, _)| *i == id).map(|(_, v)| v)
}

/// The text of group `gi`'s value `v`: joined, bucketed, formatted, or plain.
pub fn group_text(decl: &AggDecl, lookups: &[(usize, Vec<(i64, Value)>)], gi: usize, v: &Value) -> String {
    let base = decl.base();
    let g = match decl.groups().get(gi) {
        Some(g) => g,
        None => return String::new(),
    };
    if let Some((_, join)) = base.join_through(g.field) {
        return match looked_up(lookups, gi, v) {
            Some(jv) => joined_text(join, jv),
            None => String::new(),
        };
    }
    match (g.bucket, base.format_of(g.field)) {
        (Some(b), Some(Format::Date { epoch })) => bucket_text(*epoch, b, v),
        (_, Some(f)) => format_value(f, v),
        _ => match base.column(g.field) {
            Some(c) => kind_text(&c.kind, v),
            None => String::new(),
        },
    }
}

fn group_cell(decl: &AggDecl, lookups: &[(usize, Vec<(i64, Value)>)], gi: usize, v: &Value) -> Cell {
    let base = decl.base();
    if let Some(g) = decl.groups().get(gi) {
        if let Some((_, join)) = base.join_through(g.field) {
            return match looked_up(lookups, gi, v) {
                Some(jv) => joined_cell(join, jv),
                None => Cell::text(b""),
            };
        }
        if g.bucket.is_none() && base.format_of(g.field).is_none() {
            if let (Value::Int(n), Some(c)) = (v, base.column(g.field)) {
                if let cascabel_lists::Kind::Int { .. } = c.kind {
                    return Cell::int(*n);
                }
            }
        }
    }
    Cell::text(group_text(decl, lookups, gi, v).as_bytes())
}

/// The text of sum `si`: the summed field's format, or its digits.
pub fn sum_text(decl: &AggDecl, si: usize, v: i64) -> String {
    let field = decl.sums().get(si).copied().unwrap_or(usize::MAX);
    match decl.base().format_of(field) {
        Some(f) => format_value(f, &Value::Int(v)),
        None => v.to_string(),
    }
}

fn sum_cell(decl: &AggDecl, si: usize, v: i64) -> Cell {
    let field = decl.sums().get(si).copied().unwrap_or(usize::MAX);
    match decl.base().format_of(field) {
        Some(f) => Cell::text(format_value(f, &Value::Int(v)).as_bytes()),
        None => Cell::int(v),
    }
}

fn text(s: &str) -> Html {
    Html::text(s.as_bytes())
}

/// The link to `q` on the aggregate's route (`base`).
pub fn agg_href(decl: &AggDecl, q: &AggQuery, base: PathBuilder) -> Href {
    let mut b = base.query();
    for (k, v) in print_agg(decl, q) {
        b = b.push(k.as_bytes(), v.as_bytes());
    }
    b.finish()
}

/// The page as a table: one column per group, one per sum, then the count; a totals row.
pub fn agg_table(decl: &AggDecl, q: &AggQuery, page: &AggPage, base: &dyn Fn() -> PathBuilder) -> Html {
    let mut head = Node::<InRow>::empty();
    for gi in 0..decl.groups().len() {
        head.push(Node::th(Attrs::new(), text(&group_header(decl, gi))));
    }
    for si in 0..decl.sums().len() {
        head.push(Node::th(Attrs::new(), text(&sum_header(decl, si))));
    }
    head.push(Node::th(Attrs::new(), text("count")));
    let mut body = Node::<InRowGroup>::empty();
    for g in page.groups.iter() {
        let mut cells = Node::<InRow>::empty();
        for (gi, v) in g.key().iter().enumerate() {
            cells.push(Node::td(Attrs::new(), text(&group_text(decl, &page.lookups, gi, v))));
        }
        for (si, v) in g.sums().iter().enumerate() {
            cells.push(Node::td(Attrs::new(), text(&sum_text(decl, si, *v))));
        }
        cells.push(Node::td(Attrs::new(), text(&g.count().to_string())));
        body.push(Node::tr(Attrs::new(), cells));
    }
    let mut foot_cells = Node::<InRow>::empty();
    for gi in 0..decl.groups().len() {
        foot_cells.push(Node::th(Attrs::new(), text(if gi == 0 { "Total" } else { "" })));
    }
    for (si, v) in page.total.sums().iter().enumerate() {
        foot_cells.push(Node::td(Attrs::new(), text(&sum_text(decl, si, *v))));
    }
    foot_cells.push(Node::td(Attrs::new(), text(&page.total.count().to_string())));
    let mut foot = Node::<InRowGroup>::empty();
    foot.push(Node::tr(Attrs::new(), foot_cells));
    let mut head_rows = Node::<InRowGroup>::empty();
    head_rows.push(Node::tr(Attrs::new(), head));
    let mut parts = Node::<InTable>::empty();
    parts.push(Node::thead(Attrs::new(), head_rows));
    parts.push(Node::tbody(Attrs::new(), body));
    parts.push(Node::tfoot(Attrs::new(), foot));
    let mut out = Html::table(Attrs::new().set(AttrName::Class, b"list aggregate"), parts);
    out.push(agg_pager(decl, q, page, base));
    out
}

/// `First` (unless on page 1) and `Next` (when a later page has groups).
pub fn agg_pager(decl: &AggDecl, q: &AggQuery, page: &AggPage, base: &dyn Fn() -> PathBuilder) -> Html {
    let mut items = Html::empty();
    if q.page() != 1 {
        items.push(Html::element(Tag::A, Attrs::new().url(UrlAttr::Href, &agg_href(decl, &q.first(), base())), text("First")));
        items.push(text(" "));
    }
    if let Some(next) = &page.next {
        items.push(Html::element(
            Tag::A,
            Attrs::new().url(UrlAttr::Href, &agg_href(decl, next, base())).set(AttrName::Rel, b"next"),
            text("Next"),
        ));
    }
    Html::element(Tag::Nav, Attrs::new().set(AttrName::AriaLabel, b"pages"), items)
}

/// Every group (in key order), then a `Total` record, as CSV: the cells the table shows.
/// Refused for an aggregate without `.csv()`, and past `max_rows` base rows.
pub fn export_agg_csv<F>(decl: &AggDecl, q: &AggQuery, tenant: Option<&Tenant>, key: &Hmac, max_rows: usize, mut select: F) -> Result<Vec<u8>, WebError>
where
    F: FnMut(&Select) -> Result<Vec<Row>, DbError>,
{
    if !decl.csv() {
        return Err(WebError::NotExported);
    }
    let all = collect(decl, q, tenant, key, max_rows, &mut select)?;
    let lookups = group_lookups(decl, all.rows(), tenant, &mut select)?;
    let mut records: Vec<Vec<Cell>> = Vec::new();
    let mut header: Vec<Cell> = Vec::new();
    for gi in 0..decl.groups().len() {
        header.push(Cell::text(group_header(decl, gi).as_bytes()));
    }
    for si in 0..decl.sums().len() {
        header.push(Cell::text(sum_header(decl, si).as_bytes()));
    }
    header.push(Cell::text(b"count"));
    records.push(header);
    for g in all.rows() {
        let mut rec: Vec<Cell> = Vec::new();
        for (gi, v) in g.key().iter().enumerate() {
            rec.push(group_cell(decl, &lookups, gi, v));
        }
        for (si, v) in g.sums().iter().enumerate() {
            rec.push(sum_cell(decl, si, *v));
        }
        rec.push(Cell::int(g.count() as i64));
        records.push(rec);
    }
    let mut total: Vec<Cell> = Vec::new();
    for gi in 0..decl.groups().len() {
        total.push(Cell::text(if gi == 0 { b"Total" as &[u8] } else { b"" }));
    }
    for (si, v) in all.total().sums().iter().enumerate() {
        total.push(sum_cell(decl, si, *v));
    }
    total.push(Cell::int(all.total().count() as i64));
    records.push(total);
    Ok(csv_encode(&records))
}

fn bucket_name(b: Option<Bucket>) -> &'static str {
    match b {
        Some(Bucket::Day) => "day",
        Some(Bucket::Week) => "week (from Monday)",
        Some(Bucket::Month) => "month",
        None => "",
    }
}

/// The aggregate as a Markdown review table.
pub fn describe_agg_markdown(decl: &AggDecl) -> String {
    let base = decl.base();
    let mut out = format!("### Aggregate `{}` over list `{}` (entity `{}`)\n\n", decl.name(), base.name(), base.entity_name());
    out.push_str("| column | role | field | kind | bucket | shown as |\n|---|---|---|---|---|---|\n");
    for (gi, g) in decl.groups().iter().enumerate() {
        let c = base.column(g.field);
        let shown_as = match base.join_through(g.field) {
            Some((_, j)) => format!("joined: `{}`.`{}` through list `{}`", j.entity_name(), j.field_name(), j.list()),
            None => match base.format_of(g.field) {
                Some(f) => md_cell(&format_name(f)),
                None => "value".to_string(),
            },
        };
        out.push_str(&format!(
            "| {} | group | {} | {} | {} | {} |\n",
            group_header(decl, gi),
            c.map(|c| c.name.clone()).unwrap_or_default(),
            c.map(|c| kind_name(&c.kind)).unwrap_or_default(),
            bucket_name(g.bucket),
            shown_as
        ));
    }
    for (si, f) in decl.sums().iter().enumerate() {
        let c = base.column(*f);
        out.push_str(&format!(
            "| {} | sum | {} | {} | | {} |\n",
            sum_header(decl, si),
            c.map(|c| c.name.clone()).unwrap_or_default(),
            c.map(|c| kind_name(&c.kind)).unwrap_or_default(),
            md_cell(&base.format_of(*f).map(format_name).unwrap_or_else(|| "digits".to_string()))
        ));
    }
    out.push_str("| count | count | | rows | | digits |\n\n");
    out.push_str(&format!(
        "- Rows: those of list `{}` for the same query (its filters, search and tenant rule; `sort` and `after` are refused), read with its own statements, at most {} rows (more is refused, never cut short).\n",
        base.name(),
        MAX_EXPORT_ROWS
    ));
    out.push_str("- Groups in key order (Null first, then numbers, then text); sums of Null count 0; a sum past i64 refuses the aggregate; a totals row ends every page and the CSV.\n");
    out.push_str(&format!(
        "- Page size: {} groups by default, at most {} (`size=`); `page=` from 1.\n",
        decl.default_size(),
        decl.max_size()
    ));
    out.push_str(&format!("- CSV export: {}.\n", if decl.csv() { "yes" } else { "no" }));
    out
}

/// The aggregate as JSON, for tooling.
pub fn describe_agg_json(decl: &AggDecl) -> Vec<u8> {
    let base = decl.base();
    let groups: Vec<Json> = decl
        .groups()
        .iter()
        .enumerate()
        .map(|(gi, g)| {
            Json::Object(vec![
                member("column", jstr(&group_header(decl, gi))),
                member("field", jstr(&base.column(g.field).map(|c| c.name.clone()).unwrap_or_default())),
                member("bucket", if g.bucket.is_some() { jstr(bucket_name(g.bucket)) } else { Json::Null }),
                member("joined", jbool(base.join_through(g.field).is_some())),
            ])
        })
        .collect();
    let sums: Vec<Json> = decl
        .sums()
        .iter()
        .map(|f| {
            Json::Object(vec![
                member("field", jstr(&base.column(*f).map(|c| c.name.clone()).unwrap_or_default())),
                member("format", match base.format_of(*f) {
                    Some(fm) => jstr(&format_name(fm)),
                    None => Json::Null,
                }),
            ])
        })
        .collect();
    json_encode(&Json::Object(vec![
        member("aggregate", jstr(decl.name())),
        member("list", jstr(base.name())),
        member("entity", jstr(base.entity_name())),
        member("groups", Json::Array(groups)),
        member("sums", Json::Array(sums)),
        member("count", jbool(true)),
        member("default_size", Json::Number(Number::from_u64(decl.default_size() as u64))),
        member("max_size", Json::Number(Number::from_u64(decl.max_size() as u64))),
        member("csv", jbool(decl.csv())),
    ]))
}
