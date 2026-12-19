//! Self-check of cascabel_xlsx_lists (Rust dialect; built as `xlsx_lists_check`): the worked
//! `note` entity of db_schema, a list over it, 250 notes in an in-memory database, exported
//! page by page to .xlsx.
//!
//!   xlsx_lists_check                 every check
//!   xlsx_lists_check --write DIR     also writes DIR/notes.xlsx (for tests/validate.py)

use std::sync::Arc;

use cascabel_authz::Hmac;
use cascabel_lists::{list, parse, ListDecl};
use cascabel_xlsx::{CellKind, Error as XlsxError};
use cascabel_xlsx_lists::{
    error_response, export_xlsx, list_sheet, sheet_decl, sheet_name, xlsx_response, ExportError, FALLBACK_SHEET_NAME,
    XLSX_CONTENT_TYPE,
};
use db_query::{store, Backend, MigratePolicy, OpenMode};
use db_schema::example::{NOTE, NOTE_BODY, NOTE_CREATED_DAY, NOTE_PRIORITY, NOTE_STATUS, NOTE_TITLE};
use db_schema::{Changeset, Schema, Value};
use db_sqlite::{MemBackend, MemConn};

struct Checks {
    passed: u64,
    failed: u64,
}

impl Checks {
    fn check(&mut self, ok: bool, what: &str) {
        if ok {
            self.passed += 1;
        } else {
            self.failed += 1;
            println!("FAIL {}", what);
        }
    }
}

fn contains(hay: &[u8], needle: &[u8]) -> bool {
    hay.windows(needle.len()).any(|w| w == needle)
}

fn count(hay: &[u8], needle: &[u8]) -> usize {
    hay.windows(needle.len()).filter(|w| *w == needle).count()
}

fn notes_list(schema: &Schema, exported: bool) -> ListDecl {
    let b = list("notes", NOTE).filter(NOTE_PRIORITY).hide(NOTE_BODY).page_size(20, 100);
    let b = if exported { b.csv() } else { b };
    match b.finish(schema) {
        Ok(d) => d,
        Err(_) => panic!("list declaration"),
    }
}

fn database(schema: &Schema) -> MemConn {
    let mut conn = match MemBackend::new().connect(OpenMode::ReadWrite) {
        Ok(c) => c,
        Err(_) => panic!("connect"),
    };
    if store::migrate(&mut conn, schema, MigratePolicy::Safe).is_err() {
        panic!("migrate");
    }
    let def = Arc::clone(schema.entity(NOTE).unwrap());
    let statuses = ["draft", "published", "archived"];
    for i in 0..250i64 {
        let mut cs = Changeset::for_insert(&def);
        // Every 50th note from 7 looks like a formula; every 50th from 13 holds control
        // characters (ESC, form feed), which XML cannot carry and CSV exports as they are.
        let title = if i % 50 == 7 {
            format!("=HYPERLINK(\"x\") {}", i)
        } else if i % 50 == 13 {
            format!("esc \u{1b}[31m {} \u{c}", i)
        } else {
            format!("note {:03} <b> & co", i)
        };
        cs.put(NOTE_TITLE, Value::Text(title));
        cs.put(NOTE_STATUS, Value::Text(statuses[(i % 3) as usize].to_string()));
        cs.put(NOTE_PRIORITY, Value::Int(1 + i % 5));
        cs.put(NOTE_CREATED_DAY, Value::Int(1000 + (i * 7) % 40));
        match cs.validate() {
            Ok(row) => {
                if store::insert(&mut conn, schema, &row).is_err() {
                    panic!("insert");
                }
            }
            Err(_) => panic!("invalid note"),
        }
    }
    conn
}

fn main() {
    let mut c = Checks { passed: 0, failed: 0 };
    let schema = db_schema::example::schema();
    let decl = notes_list(&schema, true);
    let key = Hmac::new(b"self-check key; use a configured Secret");
    let mut conn = database(&schema);

    // The derived declaration: id, then the shown fields in field order (body hidden).
    match sheet_decl(&decl) {
        Ok(d) => {
            let names: Vec<String> = d.columns().iter().map(|c| String::from_utf8_lossy(c.header()).to_string()).collect();
            c.check(
                names == ["id", "title", "priority", "pinned", "status", "created_day", "due_day", "author"],
                &format!("derived columns {:?}", names),
            );
            let kinds: Vec<CellKind> = d.columns().iter().map(|c| c.kind()).collect();
            c.check(
                kinds
                    == [
                        CellKind::Integer,
                        CellKind::Text,
                        CellKind::Integer,
                        CellKind::Boolean,
                        CellKind::Text,
                        CellKind::Integer,
                        CellKind::Integer,
                        CellKind::Text,
                    ],
                "derived kinds: Int as integer, Bool as boolean, Enum and Blob as text",
            );
            c.check(d.name() == b"notes", "the sheet is named after the list");
        }
        Err(_) => c.check(false, "sheet_decl"),
    }

    // Everything, page by page (250 rows in pages of 100).
    let q = match parse(&decl, &[]) {
        Ok(q) => q,
        Err(_) => panic!("query"),
    };
    let all = export_xlsx(&decl, &q, None, &key, 1000, |s| store::select(&mut conn, &schema, s));
    let bytes = match all {
        Ok(b) => b,
        Err(e) => {
            c.check(false, &format!("export_xlsx: {}", e.code()));
            Vec::new()
        }
    };
    c.check(bytes.starts_with(b"PK\x03\x04"), "the export is a ZIP");
    c.check(count(&bytes, b"<row r=") == 251, "a header row and 250 data rows");
    c.check(contains(&bytes, b"note 000 &lt;b&gt; &amp; co"), "titles are escaped");
    c.check(contains(&bytes, b"t=\"inlineStr\"><is><t xml:space=\"preserve\">=HYPERLINK"), "formula-like titles are inline strings");
    c.check(!contains(&bytes, b"<f>"), "no formula element");
    c.check(contains(&bytes, b"<c r=\"D2\" t=\"b\"><v>0</v></c>"), "pinned is a boolean cell");
    // Regression: one control character in stored text made the whole export fail (500)
    // while CSV of the same list worked. Now both export, and the xlsx carries the
    // characters as ST_Xstring escapes.
    let csv = cascabel_lists_web::export_csv(&decl, &q, None, &key, 1000, |s| store::select(&mut conn, &schema, s));
    c.check(csv.is_ok(), "CSV of the list with control characters exports");
    c.check(contains(&bytes, b">esc _x001B_[31m 13 _x000C_</t>"), "ESC and form feed are written _x001B_ and _x000C_");
    c.check(count(&bytes, b"_x001B_[31m") == 5, "all five titles with ESC are exported");
    c.check(!contains(&bytes, b"\x1b[31m") && !contains(&bytes, b"\x0c</t>"), "no raw ESC or form feed in the sheet text");

    // A filter applies; the bound refuses rather than cuts.
    let q5 = match parse(&decl, &[("priority.min".to_string(), "5".to_string())]) {
        Ok(q) => q,
        Err(_) => panic!("query"),
    };
    match export_xlsx(&decl, &q5, None, &key, 1000, |s| store::select(&mut conn, &schema, s)) {
        Ok(b) => c.check(count(&b, b"<row r=") == 51, "priority >= 5: 50 rows"),
        Err(e) => c.check(false, &format!("filtered export: {}", e.code())),
    }
    match export_xlsx(&decl, &q, None, &key, 249, |s| store::select(&mut conn, &schema, s)) {
        Err(ExportError::Web(e)) => c.check(e.code() == "lists.too_many_rows" && e.status() == 413, "past the bound: 413"),
        _ => c.check(false, "past the bound is refused"),
    }
    let hidden = notes_list(&schema, false);
    match export_xlsx(&hidden, &q, None, &key, 1000, |s| store::select(&mut conn, &schema, s)) {
        Err(e) => {
            c.check(e.code() == "lists.not_exported" && e.status() == 404, "a list without .csv() is not exported");
            let r = error_response(&e);
            c.check(r.status == 404 && contains(&r.body, b"lists.not_exported"), "error_response carries the code");
        }
        Ok(_) => c.check(false, "a list without .csv() is refused"),
    }

    // list_sheet over rows the caller already holds.
    let rows = match cascabel_lists_web::fetch(&decl, &q, None, &key, |s| store::select(&mut conn, &schema, s)) {
        Ok(page) => page.rows,
        Err(_) => Vec::new(),
    };
    match list_sheet(&decl, &rows) {
        Ok(s) => c.check(s.rows().len() == 20, "list_sheet: one page of 20 rows"),
        Err(e) => c.check(false, &format!("list_sheet: {}", e.code())),
    }

    // The sheet name: the list's name, or Sheet1 when that is not a valid sheet name.
    c.check(sheet_name(&decl) == "notes", "the sheet name is the list's name");
    let escaped_name = match list("n_x0041_", NOTE).csv().finish(&schema) {
        Ok(d) => d,
        Err(_) => panic!("list declaration"),
    };
    c.check(sheet_name(&escaped_name) == FALLBACK_SHEET_NAME, "a list name holding _x0041_ gives Sheet1");
    c.check(sheet_decl(&escaped_name).is_ok(), "and its sheet declaration is accepted");

    // What a cell cannot hold is a data condition: 422 with the field, not 500.
    let too_long = ExportError::Cell { field: "title".to_string(), error: XlsxError::TextTooLong };
    c.check(too_long.status() == 422 && contains(&too_long.to_json(), b"\"field\":\"title\""), "a cell error is 422 with its field");

    let r = xlsx_response(bytes.clone());
    c.check(r.status == 200 && r.body == bytes, "xlsx_response carries the bytes");
    c.check(XLSX_CONTENT_TYPE == "application/vnd.openxmlformats-officedocument.spreadsheetml.sheet", "media type");

    let args: Vec<String> = std::env::args().collect();
    if args.len() == 3 && args[1] == "--write" {
        let path = format!("{}/notes.xlsx", args[2]);
        c.check(std::fs::write(&path, &bytes).is_ok(), &format!("wrote {}", path));
    }

    println!("cascabel_xlsx_lists self-check: {} checks, {} failed", c.passed + c.failed, c.failed);
    if c.failed > 0 {
        std::process::exit(1);
    }
}
