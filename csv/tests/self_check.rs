//! Self-check of cascabel_csv (Rust dialect; built as `csv_check`). What the proofs cover is
//! in ../PROOF-STATUS.md; this checks behaviour at run time, with counted checks.
//!
//!   csv_check                 the checks
//!   csv_check --write DIR     also writes, for each delimiter NAME in comma, tab, semicolon
//!                             and pipe: DIR/cases-NAME.csv (the fixed cases, which
//!                             scripts/validate.py also holds as its own copy) and
//!                             DIR/random-NAME.csv with DIR/random-NAME.hex (pseudo-random
//!                             rows and, per line, each field in hex: `-` for an empty field,
//!                             an empty line for a row with no fields). scripts/validate.py
//!                             reads them back with Python's csv module.

use cascabel_csv::{encode, formula_risk, needs_quotes, push_field, push_row, push_utf8_bom, Delimiter, Error};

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
            if self.failed <= 40 {
                println!("FAIL {}", what);
            }
        }
    }
}

struct Rng(u64);

impl Rng {
    fn next(&mut self) -> u64 {
        let mut x = self.0;
        x ^= x << 13;
        x ^= x >> 7;
        x ^= x << 17;
        self.0 = x;
        x
    }

    fn below(&mut self, n: u64) -> u64 {
        self.next() % n
    }
}

fn field_of(d: Delimiter, f: &[u8]) -> Vec<u8> {
    let mut out: Vec<u8> = Vec::new();
    push_field(&mut out, d, f);
    out
}

fn row_of(d: Delimiter, fields: &[Vec<u8>]) -> Vec<u8> {
    let mut out: Vec<u8> = Vec::new();
    push_row(&mut out, d, fields);
    out
}

fn v(s: &str) -> Vec<u8> {
    s.as_bytes().to_vec()
}

/// A second, independent statement of the field rule, written from the prose in USAGE.md.
fn reference_field(d: u8, f: &[u8]) -> Vec<u8> {
    let mut quote = f.len() == 0;
    for &c in f {
        if c == 34 || c == d || c == 13 || c == 10 {
            quote = true;
        }
    }
    if !quote {
        return f.to_vec();
    }
    let mut out: Vec<u8> = vec![34];
    for &c in f {
        out.push(c);
        if c == 34 {
            out.push(34);
        }
    }
    out.push(34);
    out
}

/// The fixed cases; scripts/validate.py holds the same rows as its own copy.
fn cases() -> Vec<Vec<Vec<u8>>> {
    vec![
        vec![v("id"), v("name"), v("note")],
        vec![v("1"), v("plain"), v("ok")],
        vec![v("2"), v("comma, inside"), v("say \"hi\"")],
        vec![v("3"), v("line\nbreak"), v("cr\rhere")],
        vec![v("4"), v(""), v("trailing empty"), v("")],
        vec![v("")],
        vec![],
        vec![v("5"), v("Ünïcødé – 日本語 🎉"), v("crlf\r\nend")],
        vec![v("6"), v(" leading space"), v("trailing space ")],
        vec![v("7"), v("=SUM(A1:A2)"), v("@cmd")],
        vec![v("8"), v("\""), v("\"\"")],
        vec![v("9"), v("tab\there"), v("semi;colon"), v("pipe|bar")],
    ]
}

const ALPHABET: [u8; 16] = [34, 44, 9, 59, 124, 13, 10, 32, 0, 97, 98, 122, 48, 200, 255, 39];

fn random_rows(r: &mut Rng, n: u64) -> Vec<Vec<Vec<u8>>> {
    let mut rows: Vec<Vec<Vec<u8>>> = Vec::new();
    for _ in 0..n {
        let nf = r.below(6);
        let mut row: Vec<Vec<u8>> = Vec::new();
        for _ in 0..nf {
            let len = r.below(9);
            let mut f: Vec<u8> = Vec::new();
            for _ in 0..len {
                let pick = r.below(24);
                if pick < 16 {
                    f.push(ALPHABET[pick as usize]);
                } else {
                    f.push(r.below(256) as u8);
                }
            }
            row.push(f);
        }
        rows.push(row);
    }
    rows
}

fn hex_manifest(rows: &[Vec<Vec<u8>>]) -> Vec<u8> {
    let digits = b"0123456789abcdef";
    let mut out: Vec<u8> = Vec::new();
    for row in rows {
        let mut first = true;
        for f in row {
            if !first {
                out.push(32);
            }
            first = false;
            if f.len() == 0 {
                out.push(45);
            }
            for &b in f {
                out.push(digits[(b >> 4) as usize]);
                out.push(digits[(b & 15) as usize]);
            }
        }
        out.push(10);
    }
    out
}

fn main() {
    let mut c = Checks { passed: 0, failed: 0 };
    let comma = Delimiter::comma();

    // Delimiters
    c.check(comma.as_byte() == 44, "comma is 44");
    c.check(Delimiter::semicolon().as_byte() == 59, "semicolon is 59");
    c.check(Delimiter::tab().as_byte() == 9, "tab is 9");
    for b in 0..=255u8 {
        let want_ok = b < 128 && b != 34 && b != 13 && b != 10;
        match Delimiter::new(b) {
            Ok(d) => c.check(want_ok && d.as_byte() == b, &format!("Delimiter::new({}) accepted, keeps the byte", b)),
            Err(e) => c.check(!want_ok && e.code() == "csv.bad_delimiter", &format!("Delimiter::new({}) refused", b)),
        }
    }
    c.check(Error::BadDelimiter.code() == "csv.bad_delimiter", "stable error code");

    // Fields, exact bytes
    c.check(field_of(comma, b"plain") == b"plain".to_vec(), "plain field unchanged");
    c.check(field_of(comma, b"") == b"\"\"".to_vec(), "empty field is \"\"");
    c.check(field_of(comma, b"a,b") == b"\"a,b\"".to_vec(), "comma quoted");
    c.check(field_of(comma, b"a\"b") == b"\"a\"\"b\"".to_vec(), "quote doubled");
    c.check(field_of(comma, b"\"") == b"\"\"\"\"".to_vec(), "lone quote");
    c.check(field_of(comma, b"a\rb") == b"\"a\rb\"".to_vec(), "CR quoted, kept");
    c.check(field_of(comma, b"a\nb") == b"\"a\nb\"".to_vec(), "LF quoted, kept");
    c.check(field_of(comma, b"a\r\nb") == b"\"a\r\nb\"".to_vec(), "CRLF quoted, kept");
    c.check(field_of(comma, b"a;b\tc") == b"a;b\tc".to_vec(), "other delimiters unquoted under comma");
    c.check(field_of(Delimiter::tab(), b"a\tb") == b"\"a\tb\"".to_vec(), "tab quoted under tab");
    c.check(field_of(Delimiter::tab(), b"a,b") == b"a,b".to_vec(), "comma unquoted under tab");
    c.check(field_of(Delimiter::semicolon(), b"1;2") == b"\"1;2\"".to_vec(), "semicolon quoted under semicolon");
    c.check(field_of(comma, b" x ") == b" x ".to_vec(), "spaces kept, not quoted");
    let uni = "Grüße, 世界 🎉";
    c.check(field_of(comma, uni.as_bytes()) == "\"Grüße, 世界 🎉\"".as_bytes().to_vec(), "UTF-8 kept byte for byte");
    let uni2 = "naïve 日本";
    c.check(field_of(comma, uni2.as_bytes()) == uni2.as_bytes().to_vec(), "UTF-8 without specials unquoted");
    c.check(field_of(comma, &[0, 200, 255]) == vec![0u8, 200, 255], "arbitrary bytes copied");
    c.check(needs_quotes(comma, b""), "needs_quotes empty");
    c.check(!needs_quotes(comma, b"abc"), "needs_quotes plain");
    c.check(needs_quotes(comma, b"a,"), "needs_quotes comma");

    // Rows and tables
    c.check(row_of(comma, &[]) == b"\r\n".to_vec(), "no fields: bare CRLF");
    c.check(row_of(comma, &[v("")]) == b"\"\"\r\n".to_vec(), "one empty field");
    c.check(row_of(comma, &[v(""), v("")]) == b"\"\",\"\"\r\n".to_vec(), "two empty fields");
    c.check(row_of(comma, &[v("a"), v("b,c"), v("")]) == b"a,\"b,c\",\"\"\r\n".to_vec(), "mixed row");
    c.check(row_of(Delimiter::tab(), &[v("a"), v("b")]) == b"a\tb\r\n".to_vec(), "tab row");
    let mut appended: Vec<u8> = b"head".to_vec();
    push_row(&mut appended, comma, &[v("x")]);
    c.check(appended == b"headx\r\n".to_vec(), "push_row appends");
    let table = vec![vec![v("a"), v("b")], vec![], vec![v("1\"")]];
    c.check(encode(comma, &table) == b"a,b\r\n\r\n\"1\"\"\"\r\n".to_vec(), "encode table");
    c.check(encode(comma, &[]).len() == 0, "empty table is empty");
    let mut bom: Vec<u8> = Vec::new();
    push_utf8_bom(&mut bom);
    c.check(bom == vec![239u8, 187, 191], "BOM bytes");

    // Formula risk
    for (text, want) in [("=1+1", true), ("+1", true), ("-1", true), ("@x", true), ("\tx", true), ("\rx", true),
                         ("", false), ("a=1", false), ("1", false), (" =1", false), ("'=1", false)] {
        c.check(formula_risk(text.as_bytes()) == want, &format!("formula_risk({:?}) == {}", text, want));
    }

    // Sweep against the reference rule
    let mut r = Rng(20261219);
    let delims = [Delimiter::comma(), Delimiter::tab(), Delimiter::semicolon()];
    for i in 0..20000u64 {
        let d = delims[(i % 3) as usize];
        let len = r.below(10);
        let mut f: Vec<u8> = Vec::new();
        for _ in 0..len {
            let pick = r.below(24);
            if pick < 16 { f.push(ALPHABET[pick as usize]); } else { f.push(r.below(256) as u8); }
        }
        c.check(field_of(d, &f) == reference_field(d.as_byte(), &f), &format!("sweep field {:?}", f));
    }

    // Files for scripts/validate.py
    let args: Vec<String> = std::env::args().collect();
    if args.len() == 3 && args[1] == "--write" {
        let dir = &args[2];
        let named = [("comma", Delimiter::comma()), ("tab", Delimiter::tab()), ("semicolon", Delimiter::semicolon()),
                     ("pipe", match Delimiter::new(124) { Ok(d) => d, Err(_) => Delimiter::comma() })];
        let mut seed = 77u64;
        for (name, d) in named {
            let fixed = encode(d, &cases());
            c.check(std::fs::write(&format!("{}/cases-{}.csv", dir, name), fixed).is_ok(), &format!("wrote cases-{}", name));
            seed += 1000003;
            let mut rr = Rng(seed);
            let rows = random_rows(&mut rr, 3000);
            c.check(std::fs::write(&format!("{}/random-{}.csv", dir, name), encode(d, &rows)).is_ok(), &format!("wrote random-{}", name));
            c.check(std::fs::write(&format!("{}/random-{}.hex", dir, name), hex_manifest(&rows)).is_ok(), &format!("wrote random-{} hex", name));
        }
    }

    println!("csv_check: {} checks, {} failed", c.passed + c.failed, c.failed);
    if c.failed > 0 {
        std::process::exit(1);
    }
}
