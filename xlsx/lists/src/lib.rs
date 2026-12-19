//! cascabel_xlsx_lists: a declared list (`cascabel_lists::ListDecl`) as a spreadsheet, the
//! seam between `cascabel_lists` and `cascabel_xlsx` (Rust dialect; tested, not proved).
//!
//! The sheet is derived from the list declaration, so there is nothing to declare twice: one
//! column `id`, then the list's shown columns in the list's order, each typed from the field:
//!
//! | Field kind | Sheet column |
//! |---|---|
//! | `Int { min, max }` within ±999 999 999 999 999 | integer |
//! | `Int` with a wider range | text (the decimal digits, so no digit is lost) |
//! | `Ref` | integer |
//! | `Bool` | boolean |
//! | `Text`, `Enum` | text |
//! | `Real`, `Blob` | text, as the list's HTML table shows it (`value_text`) |
//!
//! A null is an empty cell. Any stored text exports: a character XML cannot carry (a control
//! character, say) is written as its ST_Xstring escape by cascabel_xlsx, so data that exports
//! to CSV exports here too. What a spreadsheet cell cannot hold at all (text past 32767
//! UTF-16 units, an integer past 15 digits) is refused with 422 and the field's name, never
//! cut short. Export is allowed exactly when the list allows CSV export
//! (`.csv()`), and is bounded by the same row limit; the rows are read page by page from the
//! first, whatever page was asked for, as `export_csv` does. Text is never a formula (see
//! cascabel_xlsx), so the CSV's `'` neutralisation is not needed and the cell text is the
//! value itself.

use cascabel::{HeaderName, HeaderValue, Response};
use cascabel_authz::{Hmac, Tenant};
use cascabel_json::{encode as json_encode, Json, Member};
use cascabel_lists::{parse, print, Column, Kind, ListDecl, ListQuery};
use cascabel_lists_web::{fetch, shown, value_text, WebError, MAX_EXPORT_ROWS};
use cascabel_xlsx::{
    sheet, valid_sheet_name, Cell, DeclIssue, Error as XlsxError, Sheet, SheetBuilder, SheetDecl, Workbook, MAX_INTEGER,
};
use db_query::{DbError, Select};
use db_schema::{Row, Value};

/// The media type of an .xlsx file.
pub const XLSX_CONTENT_TYPE: &str = "application/vnd.openxmlformats-officedocument.spreadsheetml.sheet";

/// Everything that can go wrong in an export, with a stable code and an HTTP status.
pub enum ExportError {
    /// From the list shell: not exported, too many rows, a bad query or cursor, the database.
    Web(WebError),
    /// The derived sheet declaration was refused (cannot happen for a checked `ListDecl`
    /// with at most 16383 shown columns; kept so nothing is silently dropped).
    Decl(Vec<DeclIssue>),
    /// A stored value a spreadsheet cell cannot hold (text past 32767 UTF-16 units, an
    /// integer past 15 digits), with its field name: 422, a data condition, not a fault.
    Cell { field: String, error: XlsxError },
    /// The workbook could not be written (past 4 GiB).
    Write(XlsxError),
}

impl ExportError {
    pub fn code(&self) -> &'static str {
        match self {
            ExportError::Web(e) => e.code(),
            ExportError::Decl(_) => "xlsx.lists.decl",
            ExportError::Cell { error, .. } => error.code(),
            ExportError::Write(e) => e.code(),
        }
    }

    pub fn status(&self) -> u16 {
        match self {
            ExportError::Web(e) => e.status(),
            ExportError::Write(XlsxError::TooLarge) => 413,
            ExportError::Cell { .. } => 422,
            _ => 500,
        }
    }

    /// `{"code": ...}`, plus `"field"` for a cell error; a list error as the list shell writes it.
    pub fn to_json(&self) -> Vec<u8> {
        if let ExportError::Web(e) = self {
            return e.to_json();
        }
        let mut members = vec![member("code", jstr(self.code()))];
        if let ExportError::Cell { field, .. } = self {
            members.push(member("field", jstr(field)));
        }
        json_encode(&Json::Object(members))
    }
}

fn member(key: &str, value: Json) -> Member {
    Member { key: key.as_bytes().to_vec(), value }
}

fn jstr(text: &str) -> Json {
    Json::Str(text.as_bytes().to_vec())
}

fn header(text: &'static str) -> HeaderValue {
    match HeaderValue::new(text.as_bytes()) {
        Some(v) => v,
        None => panic!("header value"),
    }
}

/// An .xlsx download: its media type, not sniffed, not cached.
pub fn xlsx_response(bytes: Vec<u8>) -> Response {
    Response::new(200)
        .header(HeaderName::ContentType, header(XLSX_CONTENT_TYPE))
        .header(HeaderName::XContentTypeOptions, header("nosniff"))
        .header(HeaderName::CacheControl, header("no-store"))
        .body(bytes)
}

/// The error as a JSON response with its status.
pub fn error_response(e: &ExportError) -> Response {
    Response::new(e.status())
        .header(HeaderName::ContentType, header("application/json"))
        .header(HeaderName::XContentTypeOptions, header("nosniff"))
        .body(e.to_json())
}

/// Whether an `Int` field's declared range fits an integer cell.
fn int_fits(min: i64, max: i64) -> bool {
    min >= -MAX_INTEGER && max <= MAX_INTEGER
}

/// The sheet column a list column becomes (see the table at the top).
fn add_column(b: SheetBuilder, c: &Column) -> SheetBuilder {
    match &c.kind {
        Kind::Int { min, max } if int_fits(*min, *max) => b.integer(&c.name, 12),
        Kind::Ref => b.integer(&c.name, 12),
        Kind::Bool => b.boolean(&c.name, 8),
        Kind::Text { max_len } => b.text(&c.name, (*max_len).clamp(10, 60) as u8),
        _ => b.text(&c.name, 20),
    }
}

/// The name used when the list's name is not a valid sheet name.
pub const FALLBACK_SHEET_NAME: &str = "Sheet1";

/// The sheet's name: the list's name (an identifier), cut to the 31 characters a sheet name
/// holds; `Sheet1` when that is not a valid sheet name (`History`, or one holding an
/// ST_Xstring escape such as `_x0041_`).
pub fn sheet_name(decl: &ListDecl) -> String {
    let name: String = decl.name().chars().take(31).collect();
    if valid_sheet_name(name.as_bytes()) {
        name
    } else {
        FALLBACK_SHEET_NAME.to_string()
    }
}

/// The sheet declaration derived from the list: `id`, then the shown columns.
pub fn sheet_decl(decl: &ListDecl) -> Result<SheetDecl, ExportError> {
    let mut b = sheet(&sheet_name(decl)).integer("id", 10);
    for c in shown(decl) {
        b = add_column(b, c);
    }
    b.finish().map_err(ExportError::Decl)
}

/// The cell of `value` in the column derived from `c`.
fn cell_of(c: &Column, value: Option<&Value>) -> Result<Cell, XlsxError> {
    let v = match value {
        None | Some(Value::Null) => return Ok(Cell::empty()),
        Some(v) => v,
    };
    match (&c.kind, v) {
        (Kind::Int { min, max }, Value::Int(n)) if int_fits(*min, *max) => Cell::integer(*n),
        (Kind::Ref, Value::Int(n)) => Cell::integer(*n),
        (Kind::Bool, Value::Int(n)) => Ok(Cell::boolean(*n != 0)),
        _ => Cell::text(&value_text(c, v)),
    }
}

/// Appends one row of the list to a sheet made by `sheet_decl`.
pub fn push_row(decl: &ListDecl, sheet: &mut Sheet, row: &Row) -> Result<(), ExportError> {
    let mut cells = vec![Cell::integer(row.id()).map_err(|error| ExportError::Cell { field: "id".to_string(), error })?];
    for c in shown(decl) {
        let cell = cell_of(c, row.get(c.field)).map_err(|error| ExportError::Cell { field: c.name.clone(), error })?;
        cells.push(cell);
    }
    sheet.push_row(cells).map_err(|error| ExportError::Cell { field: String::new(), error })
}

/// The sheet of `rows` (rows the list's own statements returned).
pub fn list_sheet(decl: &ListDecl, rows: &[Row]) -> Result<Sheet, ExportError> {
    let mut sheet = sheet_decl(decl)?.data();
    for row in rows {
        push_row(decl, &mut sheet, row)?;
    }
    Ok(sheet)
}

/// The query's pairs with `size` set to the declared maximum (as `export_csv` pages).
fn resized(decl: &ListDecl, q: &ListQuery) -> Vec<(String, String)> {
    let mut pairs: Vec<(String, String)> = print(decl, q).into_iter().filter(|(k, _)| k != "size").collect();
    pairs.push(("size".to_string(), decl.max_size().to_string()));
    pairs
}

/// Every row of the query (all pages, from the first) as an .xlsx workbook of one sheet.
/// Refused for a list without `.csv()` (404 `lists.not_exported`), and past `max_rows` rows
/// (at most `MAX_EXPORT_ROWS`; 413 `lists.too_many_rows`): never silently cut short.
pub fn export_xlsx<F>(
    decl: &ListDecl,
    q: &ListQuery,
    tenant: Option<&Tenant>,
    key: &Hmac,
    max_rows: usize,
    mut select: F,
) -> Result<Vec<u8>, ExportError>
where
    F: FnMut(&Select) -> Result<Vec<Row>, DbError>,
{
    if !decl.csv() {
        return Err(ExportError::Web(WebError::NotExported));
    }
    let max_rows = max_rows.min(MAX_EXPORT_ROWS);
    let mut sheet = sheet_decl(decl)?.data();
    let mut current = match parse(decl, &resized(decl, &q.first())) {
        Ok(big) => big,
        Err(_) => q.first(),
    };
    let mut count: usize = 0;
    loop {
        let page = fetch(decl, &current, tenant, key, &mut select).map_err(ExportError::Web)?;
        for row in page.rows.iter() {
            count += 1;
            if count > max_rows {
                return Err(ExportError::Web(WebError::TooManyRows));
            }
            push_row(decl, &mut sheet, row)?;
        }
        match page.next {
            Some(n) => current = n,
            None => break,
        }
    }
    Workbook::new(sheet).to_bytes().map_err(ExportError::Write)
}
