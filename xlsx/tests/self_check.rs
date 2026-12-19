//! Self-check of cascabel_xlsx (Rust dialect; built as `xlsx_check`). What the proofs cover is
//! in ../PROOF-STATUS.md; this checks behaviour at run time, with counted checks.
//!
//!   xlsx_check                 every check
//!   xlsx_check --write DIR     also writes DIR/sample.xlsx, DIR/two.xlsx and DIR/edge.xlsx for
//!                              the external validators (tests/validate.py)

use cascabel_civil::Date;
use cascabel_money::Decimal;
use cascabel_xlsx::{
    column_letters, crc32, crc32_update, escape, protect, push_cell_ref, push_u16, push_u32, push_u64, safe_entry_name,
    sheet, utf16_len, valid_sheet_name, valid_text, Cell, CellKind, DeclCode, Error, Sheet, Workbook, Zip, MAX_INTEGER,
};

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

/// Column letters by repeated division, the textbook way, to compare with the crate's.
fn reference_letters(index: u32) -> Vec<u8> {
    let mut n = index + 1;
    let mut out = Vec::new();
    while n > 0 {
        let r = (n - 1) % 26;
        out.insert(0, 65 + r as u8);
        n = (n - 1) / 26;
    }
    out
}

fn le32(bytes: &[u8], at: usize) -> u32 {
    (bytes[at] as u32) | ((bytes[at + 1] as u32) << 8) | ((bytes[at + 2] as u32) << 16) | ((bytes[at + 3] as u32) << 24)
}

fn le16(bytes: &[u8], at: usize) -> u32 {
    (bytes[at] as u32) | ((bytes[at + 1] as u32) << 8)
}

fn contains(hay: &[u8], needle: &[u8]) -> bool {
    hay.windows(needle.len()).any(|w| w == needle)
}

fn dec(coefficient: i128, scale: u8) -> Decimal {
    match Decimal::from_i128(coefficient, scale) {
        Ok(d) => d,
        Err(_) => panic!("decimal"),
    }
}

fn date(y: u32, m: u32, d: u32) -> Date {
    match Date::new(y, m, d) {
        Ok(d) => d,
        Err(_) => panic!("date"),
    }
}

fn ok_cell(r: Result<Cell, Error>) -> Cell {
    match r {
        Ok(c) => c,
        Err(e) => panic!("cell refused: {}", e.code()),
    }
}

/// An invoice-style sheet with every kind of column.
fn sample() -> Workbook {
    let decl = match sheet("Invoices")
        .text("Client", 24)
        .integer("Hours", 8)
        .decimal("Amount", 2, 14)
        .date("Issued", 12)
        .boolean("Paid", 6)
        .finish()
    {
        Ok(d) => d,
        Err(_) => panic!("declaration"),
    };
    let mut data = decl.data();
    let rows: Vec<Vec<Cell>> = vec![
        vec![
            ok_cell(Cell::text("Northwind & Co <draft>")),
            ok_cell(Cell::integer(12)),
            ok_cell(Cell::decimal(dec(123450, 2))),
            ok_cell(Cell::date(date(2026, 12, 19))),
            Cell::boolean(true),
        ],
        vec![
            ok_cell(Cell::text("=HYPERLINK(\"http://example.invalid\")")),
            ok_cell(Cell::integer(-7)),
            ok_cell(Cell::decimal(dec(-5, 1))),
            ok_cell(Cell::date(date(1900, 3, 1))),
            Cell::boolean(false),
        ],
        vec![
            ok_cell(Cell::text("  tabs\tand\nlines\r\n 'quotes' \"too\" _x0041_ \u{00e9}\u{1F600}")),
            Cell::empty(),
            ok_cell(Cell::decimal(dec(999999999999999, 2))),
            Cell::empty(),
            Cell::empty(),
        ],
        vec![
            ok_cell(Cell::text("+1 555")),
            ok_cell(Cell::integer(MAX_INTEGER)),
            ok_cell(Cell::decimal(dec(7, 0))),
            ok_cell(Cell::date(date(9999, 12, 31))),
            Cell::boolean(true),
        ],
    ];
    for r in rows {
        if data.push_row(r).is_err() {
            panic!("row");
        }
    }
    Workbook::new(data)
}

fn two_sheets() -> Workbook {
    let mut book = sample();
    let decl = match sheet("Summary 'Q4' & <more>").text("Name", 30).integer("Count", 10).finish() {
        Ok(d) => d,
        Err(_) => panic!("declaration"),
    };
    let mut data = decl.data();
    for i in 0..300i64 {
        let label = format!("row {}", i);
        if data.push_row(vec![ok_cell(Cell::text(&label)), ok_cell(Cell::integer(i * i))]).is_err() {
            panic!("row");
        }
    }
    if book.add(data).is_err() {
        panic!("add");
    }
    book
}

/// A wide sheet: 30 columns (to AD) and one header-only sheet.
fn edge() -> Workbook {
    let mut b = sheet("Wide");
    let names: Vec<String> = (0..30).map(|i| format!("c{}", i)).collect();
    for n in names.iter() {
        b = b.integer(n, 5);
    }
    let decl = match b.finish() {
        Ok(d) => d,
        Err(_) => panic!("wide"),
    };
    let mut data = decl.data();
    let cells: Vec<Cell> = (0..30).map(|i| ok_cell(Cell::integer(i))).collect();
    if data.push_row(cells).is_err() {
        panic!("row");
    }
    let mut book = Workbook::new(data);
    let empty = match sheet("Empty").date("When", 12).finish() {
        Ok(d) => d,
        Err(_) => panic!("empty"),
    };
    if book.add(empty.data()).is_err() {
        panic!("add");
    }
    let escapes = match sheet("Escapes").text(ESCAPE_HEADER, 20).finish() {
        Ok(d) => d,
        Err(_) => panic!("escapes"),
    };
    let mut data = escapes.data();
    for t in ESCAPE_TEXTS {
        if data.push_row(vec![ok_cell(Cell::text(t))]).is_err() {
            panic!("row");
        }
    }
    if book.add(data).is_err() {
        panic!("add");
    }
    book
}

/// The header and texts of edge.xlsx's third sheet (tests/validate.py reads them back): text
/// XML cannot carry, written as ST_Xstring escapes, and literal escapes, protected.
const ESCAPE_HEADER: &str = "_x0041_hdr";
const ESCAPE_TEXTS: [&str; 5] = ["esc \u{1b}[31m red", "nul \u{0} bell \u{7}", "ff \u{c} vt \u{b} us \u{1f}", "\u{FFFE} and \u{FFFF}", "_x001B_ literal"];

/// ST_Xstring unescaping as a spreadsheet reader does it: `_xHHHH_` is U+HHHH (as UTF-8).
fn unescape_xstring(s: &[u8]) -> Vec<u8> {
    let mut out = Vec::new();
    let mut i = 0;
    while i < s.len() {
        if i + 7 <= s.len() && s[i] == b'_' && s[i + 1] == b'x' && s[i + 6] == b'_' && s[i + 2..i + 6].iter().all(|b| b.is_ascii_hexdigit()) {
            let hex = std::str::from_utf8(&s[i + 2..i + 6]).unwrap_or("0");
            let cp = u32::from_str_radix(hex, 16).unwrap_or(0);
            let ch = char::from_u32(cp).unwrap_or('\u{FFFD}');
            let mut buf = [0u8; 4];
            out.extend_from_slice(ch.encode_utf8(&mut buf).as_bytes());
            i += 7;
        } else {
            out.push(s[i]);
            i += 1;
        }
    }
    out
}

fn bytes_of(book: &Workbook) -> Vec<u8> {
    match book.to_bytes() {
        Ok(b) => b,
        Err(e) => panic!("to_bytes: {}", e.code()),
    }
}

fn main() {
    let mut c = Checks { passed: 0, failed: 0 };

    // CRC-32: the standard check value, the empty string, and incremental use.
    c.check(crc32(b"123456789") == 0xCBF43926, "crc32(123456789) == CBF43926");
    c.check(crc32(b"") == 0, "crc32 of nothing is 0");
    c.check(crc32(b"The quick brown fox jumps over the lazy dog") == 0x414FA339, "crc32 of the fox sentence");
    c.check(crc32_update(crc32(b"1234"), b"56789") == 0xCBF43926, "crc32_update continues a prefix");

    // Little-endian fields.
    let mut v: Vec<u8> = Vec::new();
    push_u16(&mut v, 0x1234);
    push_u32(&mut v, 0xA1B2C3D4);
    c.check(v == vec![0x34, 0x12, 0xD4, 0xC3, 0xB2, 0xA1], "push_u16 / push_u32 are little-endian");

    // Column letters: every column against the textbook algorithm, and the named edges.
    let mut all_ok = true;
    for i in 0..16384u32 {
        let got = column_letters(i);
        if got != reference_letters(i) || got.is_empty() || got.len() > 3 || got.iter().any(|b| *b < 65 || *b > 90) {
            all_ok = false;
            println!("FAIL column_letters({}) = {:?}", i, got);
        }
    }
    c.check(all_ok, "column_letters equals the reference on all 16384 columns");
    for (i, want) in [(0u32, "A"), (25, "Z"), (26, "AA"), (51, "AZ"), (52, "BA"), (701, "ZZ"), (702, "AAA"), (16383, "XFD")] {
        c.check(column_letters(i) == want.as_bytes(), &format!("column_letters({}) == {}", i, want));
    }
    let mut r: Vec<u8> = Vec::new();
    push_cell_ref(&mut r, 27, 1048576);
    c.check(r == b"AB1048576", "push_cell_ref(27, 1048576) == AB1048576");

    // Decimal digits.
    for n in [0u64, 1, 9, 10, 99, 100, 12345, 999999999999999, 1000000000000000, 999999999999999999] {
        let mut out: Vec<u8> = Vec::new();
        push_u64(&mut out, n);
        c.check(out == n.to_string().as_bytes(), &format!("push_u64({})", n));
    }

    // Escaping.
    c.check(escape(b"a&b<c>d\"e'f") == b"a&amp;b&lt;c&gt;d&quot;e&apos;f", "escape of the five markup bytes");
    c.check(escape(b"\t\n\r") == b"&#9;&#10;&#13;", "escape of TAB LF CR as references");
    c.check(escape("\u{00e9}x".as_bytes()) == "\u{00e9}x".as_bytes(), "escape keeps UTF-8 as is");
    let mut markup_free = true;
    for b in 0..=255u8 {
        let e = escape(&[b]);
        if e.iter().any(|x| *x == b'<' || *x == b'>' || *x == b'"' || *x == b'\'' || *x == 9 || *x == 10 || *x == 13) {
            markup_free = false;
        }
    }
    c.check(markup_free, "escape of every byte holds no < > \" ' TAB LF CR");

    // Text validity and length.
    c.check(valid_text(b"ok\ttab\nline\r"), "TAB LF CR are valid text");
    c.check(!valid_text(b"bell\x07"), "a control character is not valid text");
    c.check(!valid_text("\u{FFFE}".as_bytes()) && !valid_text("\u{FFFF}".as_bytes()), "U+FFFE / U+FFFF are not valid text");
    c.check(valid_text("\u{FFFD}".as_bytes()), "U+FFFD is valid text");
    c.check(utf16_len("a\u{00e9}\u{20ac}\u{1F600}".as_bytes()) == 5, "utf16_len counts a supplementary character twice");

    // Text XML cannot carry is escaped (ST_Xstring), never refused: one stored control
    // character must not make an export fail.
    match Cell::text("bad\x01") {
        Ok(cell) => c.check(cell.value() == b"bad_x0001_", "Cell::text writes a control character as _x0001_"),
        Err(_) => c.check(false, "Cell::text takes a control character"),
    }
    match Cell::text("\u{1b}[31m") {
        Ok(cell) => c.check(cell.value() == b"_x001B_[31m", "Cell::text writes ESC as _x001B_"),
        Err(_) => c.check(false, "Cell::text takes ESC"),
    }
    match Cell::text("\u{FFFE}\u{FFFF}\u{FFFD}") {
        Ok(cell) => c.check(cell.value() == "_xFFFE__xFFFF_\u{FFFD}".as_bytes(), "Cell::text writes U+FFFE / U+FFFF as escapes"),
        Err(_) => c.check(false, "Cell::text takes U+FFFE"),
    }
    let mut every_byte_ok = true;
    for b in 0..128u8 {
        let text = vec![b'a', b, b'_', b'x', b'0', b'0', b'4', b'1', b'_', b];
        let p = protect(&text);
        if !valid_text(&p) || unescape_xstring(&p) != text {
            every_byte_ok = false;
            println!("FAIL protect of byte {}", b);
        }
    }
    c.check(every_byte_ok, "protect of every ASCII byte is valid XML text and unescapes back to itself");
    for t in ESCAPE_TEXTS.iter().chain([ESCAPE_HEADER, "\u{FFFE}\u{FFFF}_xFFFE_", "_x005F_"].iter()) {
        let p = protect(t.as_bytes());
        c.check(valid_text(&p) && unescape_xstring(&p) == t.as_bytes(), &format!("protect({:?}) round-trips", t));
    }
    c.check(protect(b"_x00") == b"_x00" && protect(b"\xEF\xBF") == b"\xEF\xBF", "protect stops at the end of short text");

    // Cells.
    let long: String = "x".repeat(32767);
    c.check(Cell::text(&long).is_ok(), "Cell::text takes 32767 units");
    let too_long: String = "x".repeat(32768);
    c.check(matches!(Cell::text(&too_long), Err(Error::TextTooLong)), "Cell::text refuses 32768 units");
    let emoji: String = "\u{1F600}".repeat(16384);
    c.check(matches!(Cell::text(&emoji), Err(Error::TextTooLong)), "Cell::text counts UTF-16 units, not characters");
    c.check(Cell::integer(MAX_INTEGER).is_ok() && Cell::integer(-MAX_INTEGER).is_ok(), "Cell::integer takes 15 digits");
    c.check(matches!(Cell::integer(MAX_INTEGER + 1), Err(Error::IntegerTooLarge)), "Cell::integer refuses 16 digits");
    c.check(matches!(Cell::integer(i64::MIN), Err(Error::IntegerTooLarge)), "Cell::integer refuses i64::MIN");
    match Cell::integer(-42) {
        Ok(cell) => c.check(cell.value() == b"-42" && cell.kind() == Some(CellKind::Integer), "Cell::integer(-42) is -42"),
        Err(_) => c.check(false, "Cell::integer(-42)"),
    }
    match Cell::decimal(dec(-123456, 3)) {
        Ok(cell) => c.check(cell.value() == b"-123.456" && cell.places() == 3, "Cell::decimal writes the exact text"),
        Err(_) => c.check(false, "Cell::decimal(-123.456)"),
    }
    match Cell::decimal(dec(1, 15)) {
        Ok(cell) => c.check(cell.value() == b"0.000000000000001", "Cell::decimal keeps leading zeros of the fraction"),
        Err(_) => c.check(false, "Cell::decimal(1e-15)"),
    }
    c.check(matches!(Cell::decimal(dec(1000000000000000, 2)), Err(Error::DecimalTooLarge)), "Cell::decimal refuses 16 digits");
    match Cell::date(date(1900, 3, 1)) {
        Ok(cell) => c.check(cell.value() == b"61", "1900-03-01 is serial 61"),
        Err(_) => c.check(false, "Cell::date(1900-03-01)"),
    }
    match Cell::date(date(2026, 12, 19)) {
        Ok(cell) => c.check(cell.value() == b"46375", "2026-12-19 is serial 46375"),
        Err(_) => c.check(false, "Cell::date(2026-12-19)"),
    }
    match Cell::date(date(9999, 12, 31)) {
        Ok(cell) => c.check(cell.value() == b"2958465", "9999-12-31 is serial 2958465"),
        Err(_) => c.check(false, "Cell::date(9999-12-31)"),
    }
    c.check(matches!(Cell::date(date(1900, 2, 28)), Err(Error::DateTooEarly)), "Cell::date refuses 1900-02-28");
    match Cell::text("=1+1") {
        Ok(cell) => c.check(cell.formula_like() && cell.value() == b"=1+1", "=1+1 is kept as text, marked formula-like"),
        Err(_) => c.check(false, "Cell::text(=1+1)"),
    }
    for t in ["+x", "-x", "@x"] {
        c.check(Cell::text(t).map(|x| x.formula_like()).unwrap_or(false), &format!("{} is formula-like", t));
    }
    c.check(!Cell::text("x=1").map(|x| x.formula_like()).unwrap_or(true), "x=1 is not formula-like");
    match Cell::text("_x0041_ and _x00zz_") {
        Ok(cell) => c.check(cell.value() == b"_x005F_x0041_ and _x00zz_", "a literal _xHHHH_ is protected"),
        Err(_) => c.check(false, "Cell::text(_x0041_)"),
    }

    // Declarations.
    match sheet("").finish() {
        Ok(_) => c.check(false, "an empty declaration is refused"),
        Err(issues) => {
            c.check(issues.iter().any(|i| i.code == DeclCode::BadSheetName), "empty sheet name refused");
            c.check(issues.iter().any(|i| i.code == DeclCode::NoColumns), "no columns refused");
        }
    }
    for bad in ["a/b", "a:b", "a?b", "a*b", "[a]", "a\\b", "'a", "a'", "History", "HISTORY", "1234567890123456789012345678901x", "tab\tname"] {
        let refused = match sheet(bad).text("x", 5).finish() {
            Ok(_) => false,
            Err(i) => i.iter().any(|j| j.code == DeclCode::BadSheetName),
        };
        c.check(refused, &format!("sheet name {:?} refused", bad));
    }
    for bad in ["S_x0041_", "_x005F_", "a_xFFFE_b"] {
        let refused = match sheet(bad).text("x", 5).finish() {
            Ok(_) => false,
            Err(i) => i.iter().any(|j| j.code == DeclCode::BadSheetName),
        };
        c.check(refused && !valid_sheet_name(bad.as_bytes()), &format!("sheet name {:?} (an ST_Xstring escape) refused", bad));
    }
    for good in ["Sheet1", "a'b", "Résumé", "1234567890123456789012345678901", "Q4 & <totals>", "S_x00zz_", "_x004"] {
        c.check(sheet(good).text("x", 5).finish().is_ok(), &format!("sheet name {:?} accepted", good));
    }
    match sheet("S").text("", 5).integer("ok", 0).decimal("d", 16, 5).text("bell\x07", 5).finish() {
        Ok(_) => c.check(false, "bad columns refused"),
        Err(issues) => {
            c.check(issues.len() == 4, "every column issue is listed");
            c.check(issues[0].code == DeclCode::BadHeader && issues[0].column == Some(0), "empty header refused at column 0");
            c.check(issues[1].code == DeclCode::BadWidth && issues[1].column == Some(1), "width 0 refused at column 1");
            c.check(issues[2].code == DeclCode::BadPlaces && issues[2].column == Some(2), "16 places refused at column 2");
            c.check(issues[3].code == DeclCode::BadHeader && issues[3].column == Some(3), "control header refused at column 3");
            c.check(issues[0].code.code() == "xlsx.decl.bad_header", "DeclCode has a stable code");
        }
    }

    // Rows.
    let decl = match sheet("T").text("a", 5).decimal("b", 2, 5).finish() {
        Ok(d) => d,
        Err(_) => panic!("decl"),
    };
    let mut s: Sheet = decl.data();
    c.check(matches!(s.push_row(vec![Cell::empty()]), Err(Error::RowLength)), "a short row is refused");
    c.check(
        matches!(s.push_row(vec![Cell::empty(), Cell::empty(), Cell::empty()]), Err(Error::RowLength)),
        "a long row is refused",
    );
    c.check(
        matches!(s.push_row(vec![ok_cell(Cell::integer(1)), Cell::empty()]), Err(Error::CellKind)),
        "an integer in a text column is refused",
    );
    c.check(
        matches!(s.push_row(vec![Cell::empty(), ok_cell(Cell::decimal(dec(1, 3)))]), Err(Error::DecimalPlaces)),
        "3 places in a 2-place column are refused",
    );
    c.check(s.rows().is_empty(), "refused rows leave the sheet unchanged");
    c.check(
        s.push_row(vec![ok_cell(Cell::text("x")), ok_cell(Cell::decimal(dec(1, 1)))]).is_ok(),
        "1 place in a 2-place column is accepted",
    );
    c.check(s.push_row(vec![Cell::empty(), Cell::empty()]).is_ok(), "an all-empty row is accepted");
    c.check(s.rows().len() == 2, "two rows kept");

    // Workbooks.
    let mut book = Workbook::new(s.clone());
    let dup = match sheet("t").integer("n", 5).finish() {
        Ok(d) => d,
        Err(_) => panic!("decl"),
    };
    c.check(matches!(book.add(dup.data()), Err(Error::DuplicateSheet)), "a sheet name differing only in case is refused");
    c.check(book.sheets().len() == 1, "a refused sheet leaves the workbook unchanged");
    // Case beyond ASCII: names a spreadsheet application treats as the same name.
    for (first, second) in [("Ä", "ä"), ("Ÿ", "ÿ"), ("Ā", "ā"), ("Ł", "ł"), ("Ž", "ž"), ("Σ", "σ"), ("Ά", "ά"), ("Ж", "ж"), ("Ё", "ё"), ("Ѣ", "ѣ"), ("Résumé", "RÉSUMÉ")] {
        let one = match sheet(first).integer("n", 5).finish() {
            Ok(d) => d,
            Err(_) => panic!("decl"),
        };
        let two = match sheet(second).integer("n", 5).finish() {
            Ok(d) => d,
            Err(_) => panic!("decl"),
        };
        let mut b2 = Workbook::new(one.data());
        c.check(matches!(b2.add(two.data()), Err(Error::DuplicateSheet)), &format!("sheet names {} and {} are one name", first, second));
    }
    for (first, second) in [("Ä", "Ö"), ("ß", "SS"), ("İ", "i"), ("ς", "σ"), ("Ж", "Ш")] {
        let one = match sheet(first).integer("n", 5).finish() {
            Ok(d) => d,
            Err(_) => panic!("decl"),
        };
        let two = match sheet(second).integer("n", 5).finish() {
            Ok(d) => d,
            Err(_) => panic!("decl"),
        };
        let mut b2 = Workbook::new(one.data());
        c.check(b2.add(two.data()).is_ok(), &format!("sheet names {} and {} are distinct", first, second));
    }

    // The file: deterministic, a well-formed stored ZIP, with the expected parts.
    let a = bytes_of(&sample());
    let b = bytes_of(&sample());
    c.check(a == b, "the same workbook gives the same bytes");
    c.check(le32(&a, 0) == 0x04034b50, "the file starts with a local file header");
    let end = a.len() - 22;
    c.check(le32(&a, end) == 0x06054b50, "the file ends with the end-of-central-directory record");
    c.check(le16(&a, end + 10) == 6, "six entries for one sheet");
    let cd_size = le32(&a, end + 12) as usize;
    let cd_at = le32(&a, end + 16) as usize;
    c.check(cd_at + cd_size == end, "the central directory ends where the end record starts");
    // Walk the local headers: each CRC and size matches its data.
    let mut at = 0usize;
    let mut entries = 0;
    let mut crc_ok = true;
    while at < cd_at {
        if le32(&a, at) != 0x04034b50 {
            crc_ok = false;
            break;
        }
        let crc = le32(&a, at + 14);
        let size = le32(&a, at + 18) as usize;
        let size2 = le32(&a, at + 22) as usize;
        let name_len = le16(&a, at + 26) as usize;
        let data_at = at + 30 + name_len;
        if size != size2 || crc32(&a[data_at..data_at + size]) != crc || le16(&a, at + 8) != 0 {
            crc_ok = false;
        }
        at = data_at + size;
        entries += 1;
    }
    c.check(crc_ok && at == cd_at && entries == 6, "every entry is stored with a matching CRC-32 and size");
    c.check(!contains(&a, b"<f>") && !contains(&a, b"<f "), "no formula element anywhere");
    c.check(contains(&a, b"Northwind &amp; Co &lt;draft&gt;"), "text is escaped in the sheet");
    c.check(contains(&a, b"<v>1234.50</v>"), "the decimal is written as exact text");
    c.check(contains(&a, b"<c r=\"A3\" s=\"3\" t=\"inlineStr\">"), "formula-like text gets the quote-prefix style");
    c.check(contains(&a, b"state=\"frozen\""), "the header is frozen");
    c.check(contains(&a, b"<col min=\"3\" max=\"3\" width=\"14\" customWidth=\"1\"/>"), "column widths are declared");
    c.check(contains(&a, b"<dimension ref=\"A1:E5\"/>"), "the used range is A1:E5");
    let two = bytes_of(&two_sheets());
    c.check(le16(&two, two.len() - 22 + 10) == 7, "seven entries for two sheets");
    c.check(contains(&two, b"name=\"Summary &apos;Q4&apos; &amp; &lt;more&gt;\""), "the sheet name is escaped");

    // Entry names: only safe relative paths.
    for bad in ["", "../evil", "../../evil", "/abs", "a//b", "a/", "/", "a/./b", ".", "..", "a/..", "a\\b", "C:x", "a b", "a\u{1}b", "\u{e9}"] {
        let mut z = Zip::new();
        c.check(!safe_entry_name(bad.as_bytes()) && matches!(z.add(bad.as_bytes(), b"x"), Err(Error::BadEntryName)) && z.count() == 0,
            &format!("entry name {:?} refused", bad));
    }
    for good in ["a", "[Content_Types].xml", "_rels/.rels", "xl/worksheets/sheet1.xml", "..a", "a..", ".rels"] {
        c.check(safe_entry_name(good.as_bytes()), &format!("entry name {:?} accepted", good));
    }
    c.check(Error::BadEntryName.code() == "xlsx.bad_entry_name", "BadEntryName has a stable code");

    // Edge workbook: the header and the cells of the third sheet are ST_Xstring-protected.
    let e = bytes_of(&edge());
    c.check(contains(&e, b">_x005F_x0041_hdr</t>"), "a header that looks like an escape is protected");
    c.check(contains(&e, b">esc _x001B_[31m red</t>"), "ESC in a cell is written _x001B_");
    c.check(contains(&e, b">nul _x0000_ bell _x0007_</t>"), "NUL and BEL in a cell are escaped");
    c.check(contains(&e, b">_x005F_x001B_ literal</t>"), "a literal _x001B_ is protected");

    // Zip limits that can be shown cheaply.
    let mut z = Zip::new();
    c.check(z.add(b"a", b"x").is_ok() && z.count() == 1, "Zip::add counts entries");
    let long_name = vec![b'n'; 65536];
    c.check(matches!(z.add(&long_name, b""), Err(Error::TooLarge)), "a name over 65535 bytes is refused");
    c.check(z.count() == 1, "a refused entry leaves the archive unchanged");

    let error = Error::DuplicateSheet;
    c.check(error.code() == "xlsx.duplicate_sheet", "Error has a stable code");

    let args: Vec<String> = std::env::args().collect();
    if args.len() == 3 && args[1] == "--write" {
        let dir = &args[2];
        let files: Vec<(&str, Vec<u8>)> = vec![("sample.xlsx", a.clone()), ("two.xlsx", two.clone()), ("edge.xlsx", bytes_of(&edge()))];
        for (name, bytes) in files.iter() {
            let path = format!("{}/{}", dir, name);
            c.check(std::fs::write(&path, bytes).is_ok(), &format!("wrote {}", path));
        }
    }

    println!("cascabel_xlsx self-check: {} checks, {} failed", c.passed + c.failed, c.failed);
    if c.failed > 0 {
        std::process::exit(1);
    }
}
