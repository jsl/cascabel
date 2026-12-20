# cascabel_csv: delimited export for reports

A small writer for comma-, semicolon-, tab- or other delimited text. It writes only;
there is no parser in this crate. Plain Rattle, no dependency beyond `std`.

```rust
use cascabel_csv::{encode, push_row, push_utf8_bom, Delimiter};

let rows: Vec<Vec<Vec<u8>>> = vec![
    vec![b"id".to_vec(), b"customer".to_vec(), b"note".to_vec()],
    vec![b"1".to_vec(), "Zoë, Ltd.".as_bytes().to_vec(), b"said \"ok\"".to_vec()],
    vec![b"2".to_vec(), b"".to_vec(), b"line one\nline two".to_vec()],
];
let body = encode(Delimiter::comma(), &rows);
// id,customer,note\r\n
// 1,"Zoë, Ltd.","said ""ok"""\r\n
// 2,"","line one\nline two"\r\n

// Streaming, row by row, with a BOM for spreadsheets that need one:
let mut out: Vec<u8> = Vec::new();
push_utf8_bom(&mut out);
push_row(&mut out, Delimiter::semicolon(), &[b"a".to_vec(), b"1;2".to_vec()]);
// EF BB BF a;"1;2"\r\n
```

## API

| Item | What it does |
|---|---|
| `Delimiter::comma()`, `semicolon()`, `tab()` | The common delimiters |
| `Delimiter::new(b)` | Any ASCII byte except `"`, CR and LF; otherwise `Err(Error::BadDelimiter)` (code `csv.bad_delimiter`) |
| `push_field(out, d, field)` | Appends one field, quoted when needed |
| `push_row(out, d, fields)` | Appends one record: fields joined by `d`, then CR LF |
| `encode(d, rows)` | A whole table as one `Vec<u8>` |
| `needs_quotes(d, field)` | Whether `push_field` will quote `field` |
| `push_utf8_bom(out)` | Appends EF BB BF |
| `formula_risk(field)` | Whether the field starts with `=`, `+`, `-`, `@`, TAB or CR |

## Byte semantics

- A field is a byte string and is copied byte for byte. Nothing is decoded, validated,
  trimmed or normalised. Invalid UTF-8 passes through unchanged too.
- A field is quoted exactly when it is **empty** or contains `"` (34), the delimiter, CR (13)
  or LF (10). Inside quotes each `"` becomes `""`. CR and LF are kept as they are, inside the
  quotes. They are not converted to CR LF or escaped. Leading and trailing spaces are kept
  and do not cause quoting.
- An empty field is always `""`. A reader can then tell an empty string from a missing value.
  PostgreSQL `COPY ... CSV` reads an unquoted empty field as NULL and `""` as `''`. A row with
  one empty field is `""` CR LF. A row with no fields is a bare CR LF, which most readers skip
  as an empty line.
- Every record, including the last, ends with CR LF (RFC 4180).
- Unicode: the delimiter is ASCII and every byte of a multi-byte UTF-8 sequence is 128 or
  above, so UTF-8 text is never split, quoted because of a non-ASCII character or changed.
  Other ASCII-compatible encodings pass through the same way. UTF-16 is not supported.
- No byte order mark is written unless you call `push_utf8_bom`.
- Output size: a field of n bytes is written as at most 2n + 2 bytes.

## Spreadsheet limitations

The writer produces valid delimited text. It does not make a file behave the same way in
every spreadsheet:

- **Formulas.** A cell that starts with `=`, `+`, `-` or `@` (and in some programs TAB or CR)
  may be evaluated as a formula when the file is opened ("CSV injection", CWE-1236). The
  writer never changes data. Use `formula_risk` on any field that untrusted users can control,
  then refuse the value or change it before writing, for example by prefixing `'`. Note that a
  prefix changes the data for every other reader.
- **Encoding.** Excel opens a UTF-8 file without a BOM using the system code page on many
  systems. Write `push_utf8_bom` first when the file is mainly for Excel. Some non-spreadsheet
  readers treat the BOM as part of the first field.
- **Delimiter.** Excel uses the locale's list separator when it opens a `.csv` file. In many
  European locales that is `;`, not `,`. Choose `Delimiter::semicolon()` for those users, or
  let users import the file and choose the delimiter.
- **Type guessing.** Spreadsheets may convert text that looks like a number, date or
  percentage, for example `00123`, `1E5`, `3/4`, long card or account numbers and `TRUE`. They
  may drop leading zeros or lose digits beyond 15 significant figures. Quoting does not prevent
  this in Excel.
- **Size.** Excel holds at most 1,048,576 rows, 16,384 columns and 32,767 characters per cell.
  Nothing here checks those limits.
- **Line breaks in cells.** Line breaks are quoted correctly. Some programs show a bare LF or
  CR inside a cell differently, or split the row when they import with a "legacy" text wizard.

## Not included

There is no parser and no type formatting (numbers, dates, money: format them first, for
example with `cascabel_money`'s `format`). There is no streaming I/O. The caller owns the
`Vec<u8>` and writes it where needed. This crate also adds no formula neutralisation by
default. The `lists` package's CSV export (`lists/src/csv.rt`) is a separate encoder with a
parser and neutralisation for list views. This crate does not depend on it.

For a small UTF-8 import and writer round trip, see the optional
[coilcsv example](../examples/upstream/README.md).
