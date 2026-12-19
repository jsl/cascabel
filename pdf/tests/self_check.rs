//! Self-check of cascabel_pdf (Rust dialect; built as `pdf_check`). What the proofs cover is in
//! ../PROOF-STATUS.md; this checks behaviour at run time, with counted checks:
//! number formatting against an independent formatter; every byte through the literal-string
//! escape, checked by the string automaton and a reference decoder; every Unicode scalar
//! through `Text::new` against the WinAnsi table and malformed UTF-8; widths against values
//! read from the AFM files; line breaking on random text; tables (widths, repeated headers,
//! refusals); and whole files, read back structurally (every xref offset, every /Length,
//! startxref) and rendered twice to the same bytes.
//! `pdf_check DIR` also writes the files it renders into DIR, for scripts/validate.py.

use cascabel_civil::Instant;
use cascabel_pdf::layout::column_widths;
use cascabel_pdf::num::{milli, whole, xref_entry, MAX_WHOLE};
use cascabel_pdf::text::{push_literal, push_utf16_hex, unicode_of, winansi_of};
use cascabel_pdf::{
    content, layout, line_after, line_width, render, text_width, wrap_text, Align, Line, Block, Color, Column, Document, Error, Font, FontSize, Footer, Info, Length,
    Margins, Op, Page, Stroke, Style, Table, Text, MAX_TEXT,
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

/// xorshift64*, for reproducible random inputs.
struct Rng(u64);

impl Rng {
    fn next(&mut self) -> u64 {
        self.0 ^= self.0 >> 12;
        self.0 ^= self.0 << 25;
        self.0 ^= self.0 >> 27;
        self.0.wrapping_mul(2685821657736338717)
    }
    fn below(&mut self, n: u64) -> u64 {
        self.next() % n
    }
}

fn t(s: &str) -> Text {
    Text::new(s.as_bytes()).ok().unwrap()
}

/// The reference: v/1000 with the fraction's trailing zeros dropped.
fn reference_milli(v: u64) -> String {
    let whole = v / 1000;
    let f = v % 1000;
    if f == 0 {
        return format!("{}", whole);
    }
    let mut s = format!("{}.{:03}", whole, f);
    while s.ends_with('0') {
        s.pop();
    }
    s
}

/// The literal-string automaton of specs/Lib.antt, written again.
fn lit_ok(body: &[u8]) -> bool {
    let mut s = 0u8;
    for &b in body {
        let oct = b >= 48 && b <= 55;
        s = match s {
            0 => {
                if b == 92 {
                    1
                } else if b == 40 || b == 41 || b < 32 || b > 126 {
                    9
                } else {
                    0
                }
            }
            1 => {
                if b == 40 || b == 41 || b == 92 {
                    0
                } else if oct {
                    2
                } else {
                    9
                }
            }
            2 => if oct { 3 } else { 9 },
            3 => if oct { 0 } else { 9 },
            _ => 9,
        };
    }
    s == 0
}

/// A reader's decoding of a literal string body (ISO 32000-1 §7.3.4.2, the forms we write).
fn unescape(body: &[u8]) -> Option<Vec<u8>> {
    let mut out = Vec::new();
    let mut i = 0;
    while i < body.len() {
        if body[i] == 92 {
            let c = *body.get(i + 1)?;
            if c == 40 || c == 41 || c == 92 {
                out.push(c);
                i += 2;
            } else {
                let d = body.get(i + 1..i + 4)?;
                let v = (d[0] - 48) as u32 * 64 + (d[1] - 48) as u32 * 8 + (d[2] - 48) as u32;
                out.push(v as u8);
                i += 4;
            }
        } else {
            out.push(body[i]);
            i += 1;
        }
    }
    Some(out)
}

/// WinAnsiEncoding's 128..159 (ISO 32000-1 Annex D.2), as Unicode; 0 where undefined.
const HIGH: [u32; 32] = [
    0x20AC, 0, 0x201A, 0x0192, 0x201E, 0x2026, 0x2020, 0x2021, 0x02C6, 0x2030, 0x0160, 0x2039, 0x0152, 0, 0x017D, 0,
    0, 0x2018, 0x2019, 0x201C, 0x201D, 0x2022, 0x2013, 0x2014, 0x02DC, 0x2122, 0x0161, 0x203A, 0x0153, 0, 0x017E, 0x0178,
];

fn reference_winansi(c: u32) -> Option<u8> {
    if c == 10 || (32..=126).contains(&c) || (160..=255).contains(&c) {
        return Some(c as u8);
    }
    for (i, &u) in HIGH.iter().enumerate() {
        if u != 0 && u == c {
            return Some(128 + i as u8);
        }
    }
    None
}

fn utf8(c: u32) -> Vec<u8> {
    let mut v = Vec::new();
    if c < 0x80 {
        v.push(c as u8);
    } else if c < 0x800 {
        v.push(0xC0 | (c >> 6) as u8);
        v.push(0x80 | (c & 63) as u8);
    } else if c < 0x10000 {
        v.push(0xE0 | (c >> 12) as u8);
        v.push(0x80 | ((c >> 6) & 63) as u8);
        v.push(0x80 | (c & 63) as u8);
    } else {
        v.push(0xF0 | (c >> 18) as u8);
        v.push(0x80 | ((c >> 12) & 63) as u8);
        v.push(0x80 | ((c >> 6) & 63) as u8);
        v.push(0x80 | (c & 63) as u8);
    }
    v
}

fn find(hay: &[u8], needle: &[u8], from: usize) -> Option<usize> {
    if needle.len() > hay.len() {
        return None;
    }
    let mut i = from;
    while i + needle.len() <= hay.len() {
        if &hay[i..i + needle.len()] == needle {
            return Some(i);
        }
        i += 1;
    }
    None
}

fn count(hay: &[u8], needle: &[u8]) -> usize {
    let mut n = 0;
    let mut i = 0;
    while let Some(at) = find(hay, needle, i) {
        n += 1;
        i = at + 1;
    }
    n
}

fn digits(bytes: &[u8]) -> u64 {
    let mut v = 0u64;
    for &b in bytes {
        v = v * 10 + (b - 48) as u64;
    }
    v
}

/// Reads a file back as a reader would: `startxref` names the table, every entry is 20 bytes
/// and points at `N 0 obj`, every stream's /Length is its byte count. Returns (objects, streams).
fn structure(c: &mut Checks, pdf: &[u8], what: &str) -> (usize, usize) {
    c.check(pdf.starts_with(b"%PDF-1.4\n%"), &format!("{}: header", what));
    c.check(pdf.ends_with(b"\n%%EOF\n"), &format!("{}: ends with %%EOF", what));
    let sx = match find(pdf, b"startxref\n", pdf.len().saturating_sub(40)) {
        Some(i) => i,
        None => {
            c.check(false, &format!("{}: startxref", what));
            return (0, 0);
        }
    };
    let xref = digits(&pdf[sx + 10..pdf.len() - 7]) as usize;
    c.check(pdf[xref..].starts_with(b"xref\n0 "), &format!("{}: startxref points at xref", what));
    let line_end = find(pdf, b"\n", xref + 7).unwrap();
    let size = digits(&pdf[xref + 7..line_end]) as usize;
    let entries = line_end + 1;
    c.check(&pdf[entries..entries + 20] == b"0000000000 65535 f\r\n", &format!("{}: free entry", what));
    for n in 1..size {
        let e = &pdf[entries + 20 * n..entries + 20 * n + 20];
        c.check(&e[10..] == b" 00000 n\r\n", &format!("{}: entry {} form", what, n));
        let off = digits(&e[..10]) as usize;
        let head = format!("{} 0 obj\n", n);
        c.check(pdf[off..].starts_with(head.as_bytes()), &format!("{}: entry {} points at its object", what, n));
    }
    c.check(pdf[entries + 20 * size..].starts_with(b"trailer\n<< /Size "), &format!("{}: trailer after the table", what));
    let mut streams = 0;
    let mut i = 0;
    while let Some(at) = find(pdf, b"<< /Length ", i) {
        let close = find(pdf, b" >>\nstream\n", at).unwrap();
        let len = digits(&pdf[at + 11..close]) as usize;
        let start = close + 11;
        c.check(&pdf[start + len..start + len + 11] == b"\nendstream\n", &format!("{}: /Length {} exact", what, len));
        streams += 1;
        i = start;
    }
    (size - 1, streams)
}

fn instant() -> Instant {
    Instant::from_unix(1797681600, 0).unwrap()
}

fn a4() -> Page {
    Page::a4(Margins::all(Length::mm(20))).ok().unwrap()
}

fn style(font: Font, pt: u64) -> Style {
    Style::new(font, FontSize::pt(pt).ok().unwrap())
}

fn sample(rows: usize) -> Document {
    let mut doc = Document::new(a4(), Info::new(instant()).title(t("Statement")).author(t("Ünïcode Äuthor")));
    doc.paragraph(style(Font::TimesBold, 18), Align::Center, t("Statement (December)")).ok().unwrap();
    doc.rule(Length::pt(1), Color::gray(300)).ok().unwrap();
    doc.rect(Length::pt(20), Some(Color::rgb(900, 950, 1000).ok().unwrap()),
             Some(Stroke { width: Length::milli(500), color: Color::black() })).ok().unwrap();
    doc.spacer(Length::pt(4)).ok().unwrap();
    let mut table = Table::new(
        vec![Column::share(2, Align::Left, t("Item")), Column::fixed(Length::pt(80), Align::Right, t("Amount"))],
        style(Font::HelveticaBold, 9),
        style(Font::Courier, 9),
    ).ok().unwrap();
    table.rules(Color::gray(800));
    for i in 0..rows {
        table.row(vec![t(&format!("Line {} \\ (paren) ç", i)), t(&format!("{}.00", i * 7))]).ok().unwrap();
    }
    doc.table(table).ok().unwrap();
    doc.page_break().ok().unwrap();
    doc.paragraph(style(Font::HelveticaOblique, 10), Align::Left, t("Last page.")).ok().unwrap();
    doc.footer(Footer::page_numbers(style(Font::Helvetica, 8), Align::Right, t("p. "), t("/")));
    doc
}

/// Every placed operation of `pages` stays where it belongs on `doc`'s page: body text, rules
/// and rectangles inside the content box (text measured with its width, from the baseline to
/// four fifths of the size above it); page numbers inside the bottom margin.
fn placed(c: &mut Checks, doc: &Document, pages: &[Vec<Op>], name: &str) {
    let page = doc.page();
    let (left, right) = (page.left(), page.left() + page.content_width());
    let (bottom, top) = (page.bottom(), page.height() - page.top());
    let mut bad = 0;
    for ops in pages {
        for op in ops {
            let ok = match op {
                Op::Text(t) => {
                    let utf8: String = t.codes().iter().map(|&b| char::from_u32(unicode_of(b)).unwrap()).collect();
                    let codes = Text::new(utf8.as_bytes()).ok().unwrap();
                    let w = text_width(t.font(), t.size(), &codes);
                    let rise = t.size() * 4 / 5;
                    let across = t.x() >= left && t.x() + w <= right;
                    let body = t.y() >= bottom && t.y() + rise <= top;
                    let footer = t.y() + rise <= bottom;
                    across && (body || footer)
                }
                Op::Line(l) => {
                    let (x1, y1, x2, y2) = l.ends();
                    x1 >= left && x2 <= right && x1 <= x2 && y1 >= bottom && y2 <= top
                }
                Op::Rect(r) => {
                    let (x, y, w, h) = r.bounds();
                    x >= left && x + w <= right && y >= bottom && y + h <= top
                }
            };
            if !ok {
                bad += 1;
            }
        }
    }
    c.check(bad == 0, &format!("{}: every placed operation within its box ({} outside)", name, bad));
}

fn main() {
    let mut c = Checks { passed: 0, failed: 0 };
    let out_dir = std::env::args().nth(1);
    let mut rng = Rng(20261219);

    // Numbers.
    for v in 0..20000u64 {
        c.check(milli(v) == Some(reference_milli(v).into_bytes()), &format!("milli({})", v));
    }
    for _ in 0..20000 {
        let v = rng.below(1_000_000_000_000_000);
        c.check(milli(v) == Some(reference_milli(v).into_bytes()), &format!("milli({})", v));
        c.check(whole(v) == Some(format!("{}", v).into_bytes()), &format!("whole({})", v));
    }
    for v in [0u64, 7, 1234567890, 9999999999] {
        let out = xref_entry(v).unwrap();
        c.check(out.len() == 20 && out == format!("{:010} 00000 n\r\n", v).into_bytes(), &format!("xref entry {}", v));
    }
    // The public number writers check their range at run time (an unproved app gets None,
    // never a truncated number).
    c.check(whole(MAX_WHOLE) == Some(format!("{}", MAX_WHOLE).into_bytes()), "whole at MAX_WHOLE");
    c.check(whole(MAX_WHOLE + 1).is_none() && whole(u64::MAX).is_none(), "whole refuses past MAX_WHOLE");
    c.check(milli(MAX_WHOLE + 1).is_none() && milli(u64::MAX).is_none(), "milli refuses past MAX_WHOLE");
    c.check(xref_entry(10_000_000_000).is_none() && xref_entry(u64::MAX).is_none(), "xref_entry refuses 11 digits");

    // The literal-string escape: every byte, and random strings.
    let all: Vec<u8> = (0..=255u8).collect();
    for b in 0..=255u8 {
        let mut out = Vec::new();
        push_literal(&mut out, &[b]);
        let body = &out[1..out.len() - 1];
        c.check(out[0] == 40 && out[out.len() - 1] == 41, &format!("literal({}) is parenthesised", b));
        c.check(lit_ok(body), &format!("escape({}) passes the automaton", b));
        c.check(unescape(body) == Some(vec![b]), &format!("escape({}) decodes back", b));
    }
    for _ in 0..2000 {
        let n = rng.below(40) as usize;
        let s: Vec<u8> = (0..n).map(|_| all[rng.below(256) as usize]).collect();
        let mut out = Vec::new();
        push_literal(&mut out, &s);
        let body = &out[1..out.len() - 1];
        c.check(lit_ok(body) && unescape(body) == Some(s.clone()), "random escape is safe and decodes back");
    }

    // Text: every scalar, against the WinAnsi table.
    let mut accepted = 0;
    for cp in 0..=0x10FFFFu32 {
        if (0xD800..=0xDFFF).contains(&cp) {
            continue;
        }
        let want = reference_winansi(cp);
        let got = winansi_of(cp);
        if got != want {
            c.check(false, &format!("winansi_of({:#x})", cp));
            continue;
        }
        let text = Text::new(&utf8(cp));
        match (text, want) {
            (Ok(t), Some(code)) => {
                accepted += 1;
                c.check(t.as_bytes() == [code] && unicode_of(code) == cp, &format!("Text::new(U+{:04X})", cp));
            }
            (Err(Error::NotWinAnsi(0)), None) => {}
            _ => c.check(false, &format!("Text::new(U+{:04X}) wrong outcome", cp)),
        }
    }
    c.check(accepted == 1 + 95 + 96 + 27, &format!("{} scalars accepted (LF + 95 + 96 + 27)", accepted));
    c.check(winansi_of(0xD800).is_none(), "a surrogate has no code");
    let bad: [(&[u8], usize); 9] = [
        (b"ab\xC0\x80", 2), (b"\xE0\x80\x80", 0), (b"x\xED\xA0\x80", 1), (b"\xF4\x90\x80\x80", 0), (b"\xC3", 0),
        (b"ok\xE2\x82", 2), (b"\x80", 0), (b"\xF5\x80\x80\x80", 0), (b"caf\xC3\xA9\xFF", 5),
    ];
    for (bytes, at) in bad.iter() {
        let r = Text::new(bytes);
        c.check(matches!(r, Err(Error::NotUtf8(i)) if i == *at), &format!("malformed UTF-8 {:?} refused at {}", bytes, at));
    }
    let r = Text::new("Café\r\n".as_bytes());
    c.check(matches!(r, Err(Error::NotWinAnsi(5))), "CR refused, at its offset");
    let r = Text::new("tab\there".as_bytes());
    c.check(matches!(r, Err(Error::NotWinAnsi(3))), "tab refused");
    let r = Text::new("≠".as_bytes());
    c.check(matches!(r, Err(Error::NotWinAnsi(0))) && r.err().unwrap().code() == "not_winansi", "≠ refused with its code");
    let long = vec![b'a'; MAX_TEXT];
    c.check(Text::new(&long).is_ok(), "MAX_TEXT codes accepted");
    let longer = vec![b'a'; MAX_TEXT + 1];
    c.check(matches!(Text::new(&longer), Err(Error::TooLong)), "MAX_TEXT + 1 refused");
    let mut hex = Vec::new();
    push_utf16_hex(&mut hex, &t("A€é"));
    c.check(hex == b"<FEFF004120AC00E9>".to_vec(), "UTF-16BE text string");

    // Widths: values from the AFM files (Helvetica H 722, e 556, l 222, o 556; Times-Roman W 944).
    let h = t("Hello");
    c.check(text_width(Font::Helvetica, 1000, &h) == 722 + 556 + 222 + 222 + 556, "Helvetica Hello");
    c.check(text_width(Font::HelveticaOblique, 1000, &h) == 2278, "Helvetica-Oblique shares Helvetica's widths");
    c.check(Font::TimesRoman.glyph_width(b'W') == 944 && Font::TimesBold.glyph_width(b'W') == 1000, "Times W");
    c.check(text_width(Font::Courier, 1000, &h) == 3000, "Courier is 600 throughout");
    c.check(Font::Helvetica.glyph_width(128) == 556 && Font::Helvetica.glyph_width(0x97) == 1000, "euro and em dash");
    c.check(text_width(Font::Helvetica, 10000, &h) == 22780, "Hello at 10 pt is 22.78 pt");
    c.check(line_width(Font::Helvetica, 10000, &h, Line { from: 1, to: 3 }) == Some(7780), "a line's width");
    // Out-of-range lines are refused at run time, not read past the text.
    c.check(line_width(Font::Helvetica, 10000, &t("ABC"), Line { from: 0, to: 4000 }).is_none(), "line past the text");
    c.check(line_width(Font::Helvetica, 10000, &h, Line { from: 3, to: 2 }).is_none(), "line ending before it starts");
    c.check(line_after(Font::Courier, 10000, &t("abc"), 7, 100000).is_none(), "line_after past the text");
    c.check(line_after(Font::Courier, 10000, &t("abc"), 3, 100000).is_none(), "line_after at the end");
    for i in 0..12 {
        c.check(Font::from_index(i).index() == i, &format!("font index {} round trip", i));
    }

    // Line breaking on random words.
    let words = ["", " ", "a", "to", "the", "invoice", "statement", "W", "Supercalifragilisticexpialidocious", "€1,000.00", "é"];
    for round in 0..600 {
        let mut s = String::new();
        let n = 1 + rng.below(30);
        for k in 0..n {
            if k > 0 {
                s.push(if rng.below(15) == 0 { '\n' } else { ' ' });
            }
            s.push_str(words[rng.below(words.len() as u64) as usize]);
        }
        let text = t(&s);
        let codes = text.as_bytes();
        let font = Font::from_index(rng.below(12) as usize);
        let size = 6000 + rng.below(10000);
        let width = 20000 + rng.below(200000);
        let lines = wrap_text(font, size, &text, width);
        let mut joined: Vec<u8> = Vec::new();
        let mut ok = true;
        let mut no_spurious_empty = true;
        for (k, l) in lines.iter().enumerate() {
            let w = line_width(font, size, &text, *l).unwrap();
            if w > width && l.to - l.from > 1 {
                ok = false;
            }
            if l.from == l.to && codes[l.from..].iter().find(|&&b| b != 32) != Some(&10) {
                no_spurious_empty = false;
            }
            if k > 0 {
                joined.push(b' ');
            }
            joined.extend_from_slice(&codes[l.from..l.to]);
        }
        let plain: Vec<u8> = codes.iter().cloned().filter(|&b| b != 10 && b != 32).collect();
        let joined: Vec<u8> = joined.into_iter().filter(|&b| b != 32).collect();
        c.check(ok, &format!("wrap round {}: no line wider than the width but single codes", round));
        c.check(joined == plain, &format!("wrap round {}: the lines hold every non-space code, in order", round));
        c.check(no_spurious_empty, &format!("wrap round {}: no empty line unless an LF ends it", round));
    }
    let b = line_after(Font::Courier, 10000, &t("aaaa"), 0, 1).unwrap();
    c.check(b.line.from == 0 && b.line.to == 1 && b.next == 1, "a line holds at least one code");
    c.check(wrap_text(Font::Helvetica, 10000, &t(""), 100000).is_empty(), "empty text has no line");
    // A leading space before a word longer than a line: the first line is the space and the
    // start of the word, not an empty line (Courier 10 pt in 60 pt is 10 codes a line).
    let long = t(&format!(" {}", "a".repeat(58)));
    let lines = wrap_text(Font::Courier, 10000, &long, 60000);
    c.check(lines.len() == 6 && lines[0].from == 0 && lines[0].to == 10 && lines.iter().all(|l| l.from < l.to),
            "a leading space before an overlong word gives no empty line");
    let after_lf = t(&format!("ab\n {}", "a".repeat(20)));
    let lines = wrap_text(Font::Courier, 10000, &after_lf, 60000);
    c.check(lines.iter().all(|l| l.from < l.to), "a space after an LF before an overlong word gives no empty line");
    let spaces = t(&format!("{}x", " ".repeat(30)));
    let lines = wrap_text(Font::Courier, 10000, &spaces, 60000);
    c.check(lines.len() == 1 && lines[0].from < lines[0].to, "spaces wider than a line give no empty line");
    let blank_lines = wrap_text(Font::Courier, 10000, &t("a\n\nb\n  "), 60000);
    c.check(blank_lines.len() == 3 && blank_lines[1].from == blank_lines[1].to,
            "an LF-ended blank line is kept, trailing spaces after the last LF are not a line");

    // Tables.
    let cols = vec![
        Column::share(1, Align::Left, t("A")),
        Column::fixed(Length::pt(100), Align::Right, t("B")),
        Column::share(2, Align::Center, t("C")),
    ];
    let mut table = Table::new(cols, style(Font::Helvetica, 10), style(Font::Helvetica, 10)).ok().unwrap();
    let widths = column_widths(&table, 481890).ok().unwrap();
    c.check(widths.iter().sum::<u64>() == 481890 && widths[1] == 100000, "column widths fill the content width");
    c.check(matches!(table.row(vec![t("x")]), Err(Error::CellCount)), "a short row is refused");
    c.check(table.row(vec![t("x"), t("y"), t("z")]).is_ok(), "a full row is accepted");
    let wide = Table::new(vec![Column::fixed(Length::pt(600), Align::Left, t("A"))], style(Font::Helvetica, 10),
                          style(Font::Helvetica, 10)).ok().unwrap();
    c.check(matches!(column_widths(&wide, 481890), Err(Error::ColumnsTooWide)), "fixed columns wider than the page");
    c.check(matches!(Table::new(vec![], style(Font::Helvetica, 10), style(Font::Helvetica, 10)), Err(Error::NoColumns)),
            "a table needs a column");
    let mut tall = Table::new(vec![Column::share(1, Align::Left, t("A"))], style(Font::Helvetica, 10),
                              style(Font::Helvetica, 400)).ok().unwrap();
    tall.row(vec![t("one two three four five six")]).ok().unwrap();
    let mut doc = Document::new(a4(), Info::new(instant()));
    doc.table(tall).ok().unwrap();
    c.check(matches!(render(&doc), Err(Error::RowTooTall)), "a row taller than a page is refused");

    // Declarations refuse bad values.
    c.check(matches!(FontSize::pt(0), Err(Error::BadSize)) && matches!(FontSize::pt(501), Err(Error::BadSize)), "font sizes");
    c.check(matches!(Color::rgb(0, 1001, 0), Err(Error::BadColor)), "colour channels");
    c.check(matches!(Page::new(Length::pt(100), Length::pt(100), Margins::all(Length::pt(40))), Err(Error::BadPage)), "margins");
    c.check(Length::mm(210).get() == 595275 && Length::pt(612).get() == 612000, "lengths");
    c.check(Length::pt(u64::MAX).get() == 14400000, "lengths saturate at 14,400 pt");

    // Whole documents.
    let doc = sample(120);
    let pages = layout(&doc).ok().unwrap();
    let pdf = render(&doc).ok().unwrap();
    let again = render(&sample(120)).ok().unwrap();
    c.check(pdf == again, "the same document renders to the same bytes");
    let (objects, streams) = structure(&mut c, &pdf, "sample");
    c.check(streams == pages.len() && objects == 3 + 5 + 2 * pages.len(), "one font object per font used, two per page");
    c.check(count(&pdf, b"/BaseFont /") == 5, "five fonts in use");
    c.check(find(&pdf, b"/CreationDate (D:20261219120000Z)", 0).is_some(), "creation date from the injected instant");
    c.check(find(&pdf, b"(Line 7 \\\\ \\(paren\\) \\347)", 0).is_some(), "cell text escaped in the stream");
    let table_pages = pages.len() - 1;
    let mut heads = 0;
    for p in pages.iter().take(table_pages) {
        let stream = content(p);
        heads += count(&stream, b"(Amount) Tj");
    }
    c.check(table_pages >= 3 && heads == table_pages, &format!("the header repeats on each of {} table pages", table_pages));
    let last = content(&pages[pages.len() - 1]);
    c.check(find(&last, format!("(p. {}/{}) Tj", pages.len(), pages.len()).as_bytes(), 0).is_some(), "page numbers");
    let mut in_page = true;
    for p in pages.iter() {
        for op in p.iter() {
            if let Op::Text(t) = op {
                in_page = in_page && t.x() <= 595275 && t.y() <= 841889;
            }
        }
    }
    c.check(in_page, "every text starts inside the page");
    placed(&mut c, &doc, &pages, "sample");

    // Content that cannot stay on the page is refused, not placed off it.
    let letter = Page::letter(Margins::all(Length::pt(36))).ok().unwrap();
    let mut doc = Document::new(letter, Info::new(instant()));
    doc.paragraph(style(Font::Helvetica, 10).leading(Length::pt(5000)), Align::Left, t("x")).ok().unwrap();
    c.check(matches!(layout(&doc), Err(Error::TooTall)), "leading taller than the page is refused");
    let mut doc = Document::new(letter, Info::new(instant()));
    doc.rect(Length::pt(5000), Some(Color::black()), None).ok().unwrap();
    c.check(matches!(layout(&doc), Err(Error::TooTall)), "a rectangle taller than the page is refused");
    let mut doc = Document::new(letter, Info::new(instant()));
    doc.rule(Length::pt(5000), Color::black()).ok().unwrap();
    c.check(matches!(layout(&doc), Err(Error::TooTall)), "a rule thicker than the page is refused");
    let mut doc = Document::new(letter, Info::new(instant()));
    doc.rect(Length::pt(720), Some(Color::black()), None).ok().unwrap();
    let pages = layout(&doc).ok().unwrap();
    c.check(pages.len() == 1, "a rectangle exactly the content height fits");
    placed(&mut c, &doc, &pages, "full-height rect");
    let narrow = Page::new(Length::pt(100), Length::pt(800), Margins::all(Length::pt(10))).ok().unwrap();
    let mut doc = Document::new(narrow, Info::new(instant()));
    doc.paragraph(style(Font::Helvetica, 500), Align::Left, t("W")).ok().unwrap();
    c.check(matches!(layout(&doc), Err(Error::TooWide)), "a glyph wider than the content is refused");
    let mut cell = Table::new(vec![Column::fixed(Length::pt(10), Align::Left, t("")), Column::share(1, Align::Left, t("B"))],
                              style(Font::Helvetica, 10), style(Font::Helvetica, 10)).ok().unwrap();
    cell.row(vec![t("W"), t("ok")]).ok().unwrap();
    let mut doc = Document::new(a4(), Info::new(instant()));
    doc.table(cell).ok().unwrap();
    c.check(matches!(layout(&doc), Err(Error::TooWide)), "a glyph wider than its cell is refused");
    let small = Page::new(Length::pt(200), Length::pt(200), Margins { left: Length::pt(10), right: Length::pt(10),
                          top: Length::pt(10), bottom: Length::zero() }).ok().unwrap();
    let mut doc = Document::new(small, Info::new(instant()));
    doc.paragraph(style(Font::Helvetica, 10), Align::Left, t("body")).ok().unwrap();
    doc.footer(Footer::page_numbers(style(Font::Helvetica, 20), Align::Left, t(""), t("/")));
    c.check(matches!(layout(&doc), Err(Error::BadFooter)), "page numbers taller than the bottom margin are refused");
    let mut doc = Document::new(a4(), Info::new(instant()));
    doc.footer(Footer::page_numbers(style(Font::Helvetica, 8), Align::Left, t("page\n"), t("/")));
    c.check(matches!(layout(&doc), Err(Error::BadFooter)), "page numbers with an LF are refused");
    let mut doc = Document::new(narrow, Info::new(instant()));
    doc.footer(Footer::page_numbers(style(Font::Helvetica, 8), Align::Left, t("A very long page number caption "), t(" of ")));
    c.check(matches!(layout(&doc), Err(Error::BadFooter)), "page numbers wider than the content are refused");
    let mut doc = Document::new(letter, Info::new(instant()));
    for _ in 0..80 {
        doc.paragraph(style(Font::TimesRoman, 11), Align::Right, t("A line of body text, right aligned.")).ok().unwrap();
    }
    doc.footer(Footer::page_numbers(style(Font::Helvetica, 24), Align::Center, t("Page "), t(" of ")));
    let pages = layout(&doc).ok().unwrap();
    c.check(pages.len() == 2, "body text over two pages");
    placed(&mut c, &doc, &pages, "large footer");
    // A spacer on an empty page makes no blank page.
    let mut doc = Document::new(letter, Info::new(instant()));
    doc.spacer(Length::pt(10000)).ok().unwrap();
    doc.paragraph(style(Font::Helvetica, 10), Align::Left, t("first")).ok().unwrap();
    let pages = layout(&doc).ok().unwrap();
    c.check(pages.len() == 1 && !pages[0].is_empty(), "a spacer taller than an empty page makes no blank page");
    let mut doc = Document::new(letter, Info::new(instant()));
    doc.paragraph(style(Font::Helvetica, 10), Align::Left, t("first")).ok().unwrap();
    doc.spacer(Length::pt(10000)).ok().unwrap();
    doc.paragraph(style(Font::Helvetica, 10), Align::Left, t("second")).ok().unwrap();
    let pages = layout(&doc).ok().unwrap();
    c.check(pages.len() == 2 && !pages[1].is_empty(), "a spacer that does not fit ends a page that has content");

    let mut empty = Document::new(a4(), Info::new(instant()));
    let blank = render(&empty).ok().unwrap();
    let (objects, streams) = structure(&mut c, &blank, "empty");
    c.check(objects == 5 && streams == 1, "an empty document is one blank page");
    empty.push(Block::Spacer(Length::pt(10000))).ok().unwrap();
    let one = render(&empty).ok().unwrap();
    let (objects, _) = structure(&mut c, &one, "spacer only");
    c.check(objects == 5, "a spacer taller than an empty page leaves one page");

    let errors = [
        Error::NotUtf8(0), Error::NotWinAnsi(0), Error::TooLong, Error::BadSize, Error::BadColor, Error::BadPage,
        Error::NoColumns, Error::TooManyColumns, Error::CellCount, Error::TooManyRows, Error::TooManyBlocks,
        Error::ColumnsTooWide, Error::RowTooTall, Error::TooManyPages, Error::TooLarge, Error::TooTall, Error::TooWide,
        Error::BadFooter,
    ];
    let codes = [
        "not_utf8", "not_winansi", "text_too_long", "bad_size", "bad_color", "bad_page", "no_columns", "too_many_columns",
        "cell_count", "too_many_rows", "too_many_blocks", "columns_too_wide", "row_too_tall", "too_many_pages", "too_large",
        "too_tall", "too_wide", "bad_footer",
    ];
    for (e, code) in errors.iter().zip(codes.iter()) {
        c.check(e.code() == *code, &format!("error code {}", code));
    }

    if let Some(dir) = out_dir {
        let _ = std::fs::write(format!("{}/sample.pdf", dir), &pdf);
        let _ = std::fs::write(format!("{}/blank.pdf", dir), &blank);
    }
    println!("pdf_check: {} checks, {} failed", c.passed + c.failed, c.failed);
    if c.failed > 0 {
        std::process::exit(1);
    }
}
