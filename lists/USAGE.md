# cascabel_lists: list pages, filters, sorting, paging and CSV from a schema entity

For an agent building an app. You declare **one value per list**; the query-string codec, the
`db_query` statement (tenant first), keyset paging with a sealed cursor, the HTML table and
pager, and the CSV download are derived from it. A person reviews the declaration as a table
(`cascabel_lists_web::describe_markdown`, or `describe_json` for tools).

## What to write

```rust usage
use cascabel_lists::{list, ListDecl, SortKey};
use cascabel_lists_web::{error_response, fetch, query_from, table};

/// The declaration a person reviews (`--describe` prints it as a table).
fn notes_list(schema: &Schema) -> Result<ListDecl, Vec<cascabel_lists::DeclIssue>> {
    list("notes", NOTE)
        .filter(NOTE_STATUS) // ?status=draft&status=published
        .filter(NOTE_PRIORITY) // ?priority=3  ?priority.min=2&priority.max=4
        .sort(NOTE_CREATED_DAY) // ?sort=created_day  ?sort=-created_day
        .sort(NOTE_TITLE)
        .search(NOTE_TITLE) // ?q=abc: titles starting with "abc"
        .hide(NOTE_BODY)
        .hide(NOTE_AUTHOR)
        .page_size(20, 100) // ?size=1..100; ?after=<sealed cursor> or ?page=n
        .default_sort(SortKey::Field(NOTE_CREATED_DAY), true)
        .csv()
        .finish(schema)
}

fn notes_page(cx: &Cx, app: &App) -> Result<Response, Error> {
    let q = match query_from(&app.notes, cx) {
        Ok(q) => q,
        Err(e) => return Ok(error_response(&e)), // 400 {"code":"lists.query_invalid","issues":[..]}
    };
    let mut conn = app.conn.lock().map_err(|_| Error::internal("lock"))?;
    // A list declared with `.tenant(FIELD)` needs `Some(&allowed.tenant())` instead of `None`.
    let select = |s: &db_query::Select| store::select(&mut *conn, &app.schema, s);
    match fetch(&app.notes, &q, None, &app.cursor_key, select) {
        Ok(page) => Ok(Response::html(table(&app.notes, &q, &page, &|| notes_route().path()))),
        Err(e) => Ok(error_response(&e)),
    }
}
```

This is `examples/notes.rs` (checked: `check-with-rattle.sh` fails if the two differ, and runs
the example's `--self-check`, which follows every `Next` link and downloads the CSV).
Register the page with `Router::public().public_get(notes_route(), notes_page)`; the CSV route calls
`export_csv(..)` and answers `csv_response(bytes)`.

- **Columns**: by default every field that is not hidden is shown (table and CSV), in field
  order. `.columns(&[F1, F2])` shows exactly those, in that order; a field that is neither a
  column nor hidden may still be filtered, sorted and searched (a back office lists a few
  fields and filters on others). `ListDecl::shown()` is the order; `filter_fields()` and
  `sort_fields()` say what the declaration permits (proved against its columns), for an
  adapter that must check a derived declaration (`admin/` does).
- **Your own transaction**: `fetch` runs `statement` through your `select`. To run the
  statement inside a transaction you hold (with a `count` in the same snapshot, say), call
  `statement`, run it, then `finish_page(decl, &q, key, rows)`; `count_filter` gives the filter
  of all pages. `export_csv` takes the same `select`, so it can run inside one read transaction.
- **Tenant rows**: declare `.tenant(ACCOUNT_FIELD)` (a non-null Int field). Then `fetch`,
  `statement` and `export_csv` need `Some(&allowed.tenant())`, where `allowed` comes from
  `cascabel_authz::authorize`; without it they fail with `lists.tenant_required`.
- **Cursor key**: one `Hmac` per app, made from a configured `Secret`
  (`Hmac::from_secret`). A cursor made under another key, for another list or another sort is
  refused with `lists.bad_cursor` (HTTP 400).
- **Query string** (all derived; see `--describe`): `FIELD=v` (repeat for "any of"),
  `FIELD.min`/`FIELD.max` (Int), `FIELD.prefix` (Text), `q` (search), `sort=[-]FIELD|id`,
  `size`, `after` (keyset) or `page` (offset, at most 10000). Empty values are ignored.

## Joined columns, formatted columns, aggregates

A list may show more than stored values, still declared once:

```rust usage-columns
use cascabel_lists::{aggregate, list, AggDecl, Bucket, DurationUnit, Epoch, ListDecl};
use cascabel_lists_web::agg::{agg_query_from, agg_table, export_agg_csv, fetch_aggregate};

struct Lists {
    clients: ListDecl,
    projects: ListDecl,
    entries: ListDecl,
    weekly: AggDecl,
}

/// The declarations a person reviews (`--describe` prints them as tables).
fn lists(schema: &Schema) -> Result<Lists, Vec<cascabel_lists::DeclIssue>> {
    let clients = list("clients", CLIENT).sort(CLIENT_NAME).finish(schema)?;
    let projects = list("projects", PROJECT)
        .columns(&[PROJECT_NAME, PROJECT_RATE, PROJECT_STATUS]) // the client id is not shown...
        .join("client_name", PROJECT_CLIENT, &clients, CLIENT_NAME) // ...its name is, read through `clients`
        .money(PROJECT_RATE, "USD") // 15000 shows as "150.00 USD"
        .labels(PROJECT_STATUS, &["Active", "Archived"])
        .filter(PROJECT_CLIENT)
        .csv()
        .finish(schema)?;
    let entries = list("entries", ENTRY)
        .join("project_name", ENTRY_PROJECT, &projects, PROJECT_NAME)
        .date(ENTRY_DAY, Epoch::Unix) // days since 1970-01-01, shown 2024-01-31
        .duration(ENTRY_MINUTES, DurationUnit::Minutes) // shown 7:30
        .filter(ENTRY_DAY) // ?spent_day.min=..&spent_day.max=..
        .filter(ENTRY_PROJECT)
        .csv()
        .finish(schema)?;
    // Hours per project per week: same filters as `entries`, plus ?size= and ?page= of groups.
    let weekly = aggregate("weekly_hours")
        .group(ENTRY_PROJECT) // shown as the joined project name
        .group_by(ENTRY_DAY, Bucket::Week)
        .sum(ENTRY_MINUTES)
        .page_size(20, 100)
        .csv()
        .finish(&entries)?;
    Ok(Lists { clients, projects, entries, weekly })
}

fn weekly_page(cx: &Cx, app: &App) -> Result<Response, Error> {
    let q = match agg_query_from(&app.lists.weekly, cx) {
        Ok(q) => q,
        Err(e) => return Ok(cascabel_lists_web::error_response(&e)),
    };
    let mut conn = app.conn.lock().map_err(|_| Error::internal("lock"))?;
    let select = |s: &db_query::Select| store::select(&mut *conn, &app.schema, s);
    // Every row is read with `entries`' own statements; past 100000 rows the page is refused.
    match fetch_aggregate(&app.lists.weekly, &q, None, &app.cursor_key, 100_000, select) {
        Ok(page) => Ok(Response::html(agg_table(&app.lists.weekly, &q, &page, &|| weekly_route().path()))),
        Err(e) => Ok(cascabel_lists_web::error_response(&e)),
    }
}
```

This is `examples/report.rs` (checked like the notes example; its `--self-check` requests the
projects page and CSV and the weekly report and CSV through the router).

- **Formats** (`.money(F, "USD")`, `.fixed(F, scale)`, `.date(F, Epoch)`, `.duration(F, unit)`,
  `.labels(F, &[..])`): checked by `finish` against the field (Int for money, fixed, date and
  duration; an Enum with one label per name for labels, each one line: not empty, no control
  characters). Money and fixed text up to 18 digits comes from the proved `cascabel_money` codec,
  and 19-digit values (which `Decimal` does not hold) are written in the same grammar, so every
  i64 shows exactly (`92233720368547758.07 USD` for i64::MAX cents), never as bare minor units.
  Dates come from the proved `cascabel_civil` codec. `format_value` is total: Null shows empty,
  and a day outside 0001-01-01..=9999-12-31 or a value of another kind shows as its digits. A format yields text, never `Html`: the table escapes it, the CSV neutralises it.
  Filters still take stored values (`?hourly_rate_minor=15000`).
- **Joined columns** (`.join(NAME, REF_FIELD, &through, FIELD)`): `through` is the list of the
  referenced entity, and `finish` refuses the join unless `through` *shows* `FIELD` and is
  tenant-scoped exactly when this list is. `fetch` then runs one lookup statement per join and
  page (`id IN (..)`, at most 500 ids, with `through`'s tenant comparison first, the same tenant),
  so a joined cell never shows a row the caller could not read through `through`. A Ref to a
  row it does not find (another account's, a deleted one) shows an empty cell. Joined columns
  follow the stored columns; leave the Ref field out of `.columns(..)` to show only the name.
  Joined columns are not filterable or sortable (filter on the Ref field itself). If you run the
  statement yourself (`finish_page`), call `attach_lookups(decl, &mut page, tenant, select)`.
- **Aggregates** (`aggregate(NAME).group(F).group_by(F, Bucket).sum(F)..finish(&list)`): group
  by up to 4 fields the list shows (or a Ref it shows through a join, shown by name), a date
  field by `Bucket::{Day, Week, Month}`; sum up to 8 shown Int fields; a count always. The query
  is the list's (`parse_agg`: same filters and search, its `size` and `page` of groups;
  `sort` and `after` are refused). Rows are read with the list's own statements, every page,
  and refused past the row bound you pass (at most 100000), never cut short. Groups come in key
  order; each page's table ends with a totals row over **all** groups; the CSV holds every group
  and the same totals. A sum past i64 refuses the aggregate (`lists.sum_overflow`). If you fold
  rows yourself: `grouping(&agg)`, `add(&agg, &row)` for each row, then `finish()` for the
  `Groups`; `add` refuses (`lists.mismatch`) a row through any declaration other than the one the
  grouping was made from (another name, base list, groups or sums), and grouping costs about the
  same whatever order the rows come in.
- **Review**: `describe_markdown` lists each format and a table of joined columns (through which
  list, which field, tenant rule); declared text in it (labels) is escaped by `md_cell`, so a `|`
  in a label cannot end a cell or forge a row; `describe_agg_markdown` lists every group, sum and the count,
  with how each is shown. JSON forms: `describe_json` (`formats`, `joins`), `describe_agg_json`.

## What is refused, and how it looks

| You write | You get |
|---|---|
| `.sort(F)` on a nullable, Real or Blob field | `finish` → `Err` with `lists.decl.not_sortable` (every issue listed) |
| `.filter(TENANT)`, `.hide(F).sort(F)`, `page_size(0, ..)` | `lists.decl.tenant_exposed`, `lists.decl.hidden_exposed`, `lists.decl.page_bounds` |
| `.hide(F).columns(&[F])`, `.columns(&[TENANT])`, `.columns(&[])` | `lists.decl.hidden_exposed`, `lists.decl.tenant_exposed`, `lists.decl.no_columns` |
| `?colour=red`, `?size=1000`, `?status=open` | 400 `{"code":"lists.query_invalid","issues":[{"code":"lists.query.unknown_param","key":"colour"},..]}` |
| a changed `after=` cursor | 400 `lists.bad_cursor` |
| `ListDecl { .. }`, `ListQuery { .. }`, `Tenant { account: 2 }` | compile error: `` `ListDecl` has no visible field `name` `` (see `broken/`) |
| `statement(&decl, "status = 'x'", ..)` | compile error: `` expected `&ListQuery`, found `&str` `` |
| `Cell { bytes: b"=1+1"..., number: true }` | compile error: `` `Cell` has no visible field `bytes` `` |
| `.money(NAME_FIELD, "USD")`, `.money(F, "XYZ")`, `.labels(F, &["One"])` on a 2-name enum | `lists.decl.format_kind`, `lists.decl.unknown_currency`, `lists.decl.format_kind` |
| `.join(..)` through a list that hides the field, or with a different tenant rule, or via a non-Ref | `lists.decl.join_not_shown`, `lists.decl.join_tenant`, `lists.decl.join_target` |
| `aggregate(..).group(TENANT)`, `.sum(TEXT_FIELD)`, a bucket on a field with no date format | `lists.decl.not_permitted`, `lists.decl.not_summable`, `lists.decl.not_groupable` |
| `?sort=..` or `?after=..` on an aggregate | 400 `lists.query.unknown_param` |
| `Join { tenant: None, .. }`, `GroupRow { sums: .. }`, `AggQuery { size: 100000, .. }` | compile error: `` has no visible field `` (see `broken/`) |
| `let h: Html = format_value(..)` | compile error: `` expected `Html`, found `String` `` |

Every error type has `code() -> &'static str`: `DeclCode`, `QueryCode`, `ListError`,
`CsvError`, `WebError` (plus `status()` and `to_json()`).

## What is proved, tested, trusted

| Claim | Status |
|---|---|
| No index out of bounds, no overflow, every function ends (whole crate) | proved (`bazel build //lists:cascabel_lists`) |
| Page sizes: every `ListDecl` has `1 ≤ default ≤ max ≤ 500`; every `ListQuery` has `1 ≤ size ≤ 500`, and a parsed one `size ≤` its declaration's `max` | proved (ghost invariants; `parse` ensures `sized`) |
| `filter_fields()` / `sort_fields()` are exactly the columns declared filterable / sortable, in field order | proved (`≡ specs.filter_fields` / `specs.sort_fields`) |
| A list with a tenant column: the statement's filter is `And [tenant = account, ..]` | proved (`statement`, `base_filter`, `tenant_filter`) |
| CSV: field quoting = RFC 4180 spec; neutralised cells never start with `= + - @` TAB CR | proved (`push_field`, `neutralise`) |
| LIKE escaping leaves no wildcard (ready for a `db_query` LIKE filter) | proved (`like_escape`) |
| Keyset: the next page starts right after the last row shown (sorted snapshot) | proved over a spec (`proofs/Keyset.antt`); its SQL tested |
| Joined columns: the lookup statement's filter is `And [tenant = account, id IN ..]` for a join through a scoped list, and is refused without a tenant | proved (`lookup_statement` ensures `scoped` and `required`; `bazel build //lists:cascabel_lists`) |
| Aggregates: every `AggDecl` has `1 ≤ default ≤ max ≤ 500`, every `AggQuery` `1 ≤ size ≤ 500`, a parsed one `≤` its declaration's `max` | proved (ghost invariants; `parse_agg` ensures `sized`) |
| Formats: total, no overflow; money/date text from the proved money and civil codecs | totality and no overflow proved; the texts tested |
| `parse(print(q)) = q`; pages = brute force on memory and SQLite; CSV round trip | tested (`lists_check`) |
| Joined cells = brute force (cross-account Refs show empty); every statement tenant-first; aggregate pages = brute-force grouping; totals = sums of groups = the list's row count; CSV = table; `parse_agg(print_agg(q)) = q` | tested (`lists_columns_check`, memory and SQLite) |
| HMAC is HMAC; SQLite's order equals the in-memory backend's | trusted / tested |

Details and commands: `PROOF-STATUS.md`; machine-readable: `status.json`.

## Do not

- Do not build SQL or a `db_query::Filter` from request text yourself; take a `ListQuery`.
- Do not pass `None` as the tenant to dodge `lists.tenant_required`: declare the list without
  `.tenant` only if its rows really belong to no account.
- Do not clamp or ignore query issues; answer `error_response(&e)` (400 with codes).
- Do not truncate exports: `export_csv` refuses past its bound (`lists.too_many_rows`).
- Do not share one cursor key between apps, and do not log it.
