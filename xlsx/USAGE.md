# cascabel_xlsx: spreadsheet export (.xlsx) from a declared sheet

For an agent building an app. You declare **one value per sheet**: its name and each column's
header, kind and width. Rows are lists of typed `Cell`s; the workbook writer derives the XML,
the escaping, the styles and the ZIP container. Lists already declared with `cascabel_lists`
need no sheet declaration at all: `cascabel_xlsx_lists::export_xlsx` derives it (below).

## What to write

```rust usage
use cascabel_xlsx::{sheet, Cell, DeclIssue, Error, SheetDecl, Workbook};

/// The declaration a person reviews: the sheet's name and each column's header, kind and
/// width. Decimals declare their places; nothing here says how to escape or encode.
fn hours_sheet() -> Result<SheetDecl, Vec<DeclIssue>> {
    sheet("Hours")
        .text("Project", 28)
        .date("Day", 12)
        .decimal("Hours", 2, 8)
        .decimal("Rate", 2, 10)
        .boolean("Billable", 9)
        .finish()
}

/// Every entry as a row; any value a spreadsheet could not hold exactly is an `Err`.
fn export(decl: &SheetDecl, entries: &[Entry]) -> Result<Vec<u8>, Error> {
    let mut data = decl.data();
    for e in entries {
        data.push_row(vec![
            Cell::text(e.project)?, // always text, never a formula, escaped when written
            Cell::date(e.day)?,
            Cell::decimal(e.hours)?, // exact: written as "7.50", never through a float
            Cell::decimal(e.rate)?,
            Cell::boolean(e.billable),
        ])?;
    }
    Workbook::new(data).to_bytes()
}
```

This is `examples/export.rs` (checked: `check-with-rattle.sh` fails if the two differ, and runs
the example's `--self-check`). Serve the bytes with
`cascabel_xlsx_lists::xlsx_response(bytes)` (media type, `nosniff`, `no-store`).

- **Column kinds**: `.text`, `.integer`, `.decimal(header, places, width)` (places 0..=15),
  `.date`, `.boolean`. Widths are characters, 1..=255. The header row is bold and frozen.
- **Cells**: `Cell::text(&str)`, `Cell::integer(i64)`, `Cell::decimal(cascabel_money::Decimal)`,
  `Cell::date(cascabel_civil::Date)`, `Cell::boolean(bool)`, `Cell::empty()` (any column).
- **Several sheets**: `let mut book = Workbook::new(first); book.add(second)?;` names must
  differ ignoring case (folded for ASCII, Latin-1, Latin Extended-A, Greek and Cyrillic;
  letters of other scripts are compared exactly).
- **A declared list**: `export_xlsx(&decl, &q, tenant, &key, MAX_EXPORT_ROWS, select)` from
  `cascabel_xlsx_lists`, the same arguments as `cascabel_lists_web::export_csv`. The sheet is
  `id` plus the list's shown columns: `Int` (15-digit range) and `Ref` as integers, `Bool` as
  booleans, everything else as text. The sheet is named after the list (`Sheet1` when the list's
  name is not a valid sheet name). Allowed exactly when the list has `.csv()`; refused, not
  cut short, past the row bound (`lists.too_many_rows`, 413). Any stored text exports (control
  characters included, as ST_Xstring escapes); a value no cell can hold (text past 32767 UTF-16
  units, an integer past 15 digits) is refused with 422 and the field's name, where CSV would
  export it. Errors: `error_response(&e)`.

## What is refused, and how it looks

| You write | You get |
|---|---|
| `sheet("a/b")`, `sheet("S_x0041_")`, `.text("", 5)`, `.text("bell\u{7}", 5)`, width `0`, `.decimal(.., 16, ..)`, no column | `finish` → `Err(Vec<DeclIssue>)`, every issue with its column: `xlsx.decl.bad_sheet_name`, `bad_header`, `bad_width`, `bad_places`, `no_columns` |
| `Cell::text` of 32768 UTF-16 units | `xlsx.text_too_long` (a control character is not refused: it is written `_x0007_`) |
| `Cell::integer(10_i64.pow(15))`, a decimal of 16 digits | `xlsx.integer_too_large`, `xlsx.decimal_too_large` (a reader would round it) |
| `Cell::date(1900-02-28)` | `xlsx.date_too_early` (serials before 1900-03-01 are not day counts) |
| a row of the wrong length, an integer in a text column, 3 places in a 2-place column | `xlsx.row_length`, `xlsx.cell_kind`, `xlsx.decimal_places`; the sheet is unchanged |
| two sheets `Totals` and `totals`, or `Ä` and `ä` | `xlsx.duplicate_sheet` |
| `Zip::new().add(b"../evil", ..)` (the generic ZIP writer) | `xlsx.bad_entry_name`: only safe relative paths |
| `Cell { kind: .., value: .. }`, `SheetDecl { .. }`, `sheet.rows.push(..)` | compile error: `` `Cell` has no visible field `kind` `` (see `broken/`) |
| `Cell::formula(..)` | compile error: `` has no member `formula` ``: there is no formula cell |
| `Cell::decimal(0.1 + 0.2)` | compile error: `` expected `Decimal`, found `f64` `` |
| `data.push_row(vec!["<script>"])` | compile error: `` expected `Cell`, found `&str` `` |

Every error type has `code() -> &'static str`: `Error`, `DeclCode`, and in the lists seam
`ExportError` (plus `status()` and `to_json()`).

## What the file holds

- Cell text and header text are always inline strings, XML-escaped (`& < > " '`, and TAB LF
  CR as references, so they survive parsing), and ST_Xstring-protected: a literal `_xHHHH_` is
  written `_x005F_xHHHH_`, and a character XML cannot carry (other control characters,
  U+FFFE, U+FFFF) is written as its `_xHHHH_` escape, so a reader gets the text back exactly.
  Sheet names are XML-escaped; a name holding `_xHHHH_` is refused instead (readers disagree
  on unescaping sheet names). No cell is ever a formula; text starting with `= + - @` also gets a quote-prefix style, so editing it in a
  spreadsheet keeps it text.
- Decimals are their exact text (`1234.50`) with a `0.00`-style format of the column's places;
  dates are serial numbers styled `yyyy-mm-dd`; booleans are `t="b"`.
- The ZIP is stored (no compression), with CRC-32 and sizes; the output is deterministic.

## What is proved, tested, trusted

See `PROOF-STATUS.md` for the commands and the exact list; in short:

| Claim | Status |
|---|---|
| No overflow, no index out of range, every function ends (whole crate, 78 functions) | proved (`bazel build //xlsx:cascabel_xlsx`) |
| XML escaping is `specs.escape`, and escaped text holds no `< > " '` TAB LF CR | proved (`push_escaped`, `escape`) |
| A1 references: column letters are bijective base 26 (`A`..`XFD`), then the row in decimal | proved (`column_letters`, `push_cell_ref`, `push_u64`) |
| `=`, `+`, `-`, `@` are the formula starts given the quote-prefix style | proved (`is_formula_start`) |
| ZIP fields are little-endian | proved (`push_u16`, `push_u32`) |
| No formula cell, no forged cell, declaration or row; decimals never floats | types (`broken/`) |
| CRC-32 is CRC-32; the ZIP records are well formed; the file opens with the right values | tested (self-check; Python `zipfile` and `xml.etree`; openpyxl 3.1.5) |
| ST_Xstring protection round-trips any text; case folding of sheet names; safe ZIP entry names | tested (self-check; `validate.py`) |
| Same input, same bytes | tested |
| The lists seam (`cascabel_xlsx_lists`) | tested, not proved |

Details and commands: `PROOF-STATUS.md`; machine-readable: `status.json`.

## Do not

- Do not write a cell's text to look like a formula on purpose: there is no formula cell, and
  the writer will not make one.
- Do not turn a `Decimal` into a float or a string to fit a column: declare the column
  `.decimal(header, places, width)` with the places the values have.
- Do not cut an export short: refuse past a bound (`export_xlsx` does), and say so.
- Do not match on error message text; use `code()`.
