# Using cascabel_pdf

For an AI agent building an app that must hand out documents (invoices, statements, receipts)
as PDF. One crate, `cascabel_pdf`: plain Rattle, pure (no IO), deterministic. It depends on
`cascabel_civil` for the creation time.

## What you declare

A `Document`: a `Page` (size and margins), an `Info` (creation `Instant`, which you pass in;
optional title, author, subject, keywords, creator), the blocks in reading order, and an
optional page-number `Footer`. Then `render(&doc)` gives the bytes of a PDF 1.4 file; serve
them as `application/pdf` or store them. The same document always renders to the same bytes.

| Block | Made with | Notes |
|---|---|---|
| Paragraph | `doc.paragraph(style, align, text)` | wraps at spaces (inside a word only when the word is wider than a line); LF forces a break (two LFs give a blank line; no other line is empty); lines move to the next page one at a time |
| Table | `Table::new(columns, head_style, body_style)?`, `table.row(cells)?` | `Column::fixed(len, align, header)` or `Column::share(n, align, header)`; the header repeats on every page; a row never splits; `header_fill`, `rules`, `padding` |
| Rule | `doc.rule(thickness, color)` | a line across the content width |
| Rectangle | `doc.rect(height, fill, stroke)` | across the content width; `Stroke { width, color }` |
| Spacer, page break | `doc.spacer(len)`, `doc.page_break()` | a spacer that does not fit in what is left of a page ends the page; on a page that is still empty it does nothing (a spacer never makes a blank page; `page_break` always ends the page) |
| Page numbers | `doc.footer(Footer::page_numbers(style, align, before, between))` | `before` N `between` COUNT, its line centred in the bottom margin; refused (`bad_footer`) if the line is taller than the bottom margin, wider than the content, or `before`/`between` holds an LF |

Everything is placed on the page or refused: a line of text, a rule or a rectangle taller
than the page's content is `too_tall`; a line wider than its box (only a single character
wider than the content width or a table cell can be) is `too_wide`; a table whose header and
one row exceed a page is `row_too_tall`. A stroke may spread half its width past the box it
outlines.

Values: `Length::pt(n)`, `Length::mm(n)`, `Length::milli(n)` (thousandths of a point; they
saturate at 14,400 pt); `FontSize::pt(n)?` (1 to 500); `Color::rgb(r, g, b)?` (each 0 to 1000),
`Color::gray(n)`, `Color::black()`; `Style::new(font, size)` with `.leading(len)` and
`.color(c)`; `Page::a4(margins)?`, `Page::letter(margins)?`, `Page::new(w, h, margins)?`.
Fonts: the twelve Latin standard fonts (`Font::Helvetica`, `HelveticaBold`, `TimesRoman`,
`Courier`, their bold, oblique and italic faces), measured with Adobe's published widths.

## A complete example (examples/invoice.rs, built and run by check-with-rattle.sh)

```rust
// The USAGE.md example, built and run by check-with-rattle.sh (which also checks that
// USAGE.md quotes this file exactly). An invoice: a title, the parties, a table of lines with
// a repeating header, a total, page numbers. `pdf_invoice OUT.pdf` writes the file.
use cascabel_civil::Instant;
use cascabel_pdf::{render, Align, Color, Column, Document, Error, Font, FontSize, Footer, Info, Length, Margins, Page, Style, Table, Text};

fn t(s: &str) -> Result<Text, Error> {
    Text::new(s.as_bytes())   // NotUtf8 / NotWinAnsi(offset) / TooLong: never dropped silently
}

fn invoice() -> Result<Vec<u8>, Error> {
    // The creation time is injected: the same document always gives the same bytes.
    let created = Instant::from_unix(1797681600, 0).unwrap();   // 2026-12-19T12:00:00Z
    let info = Info::new(created).title(t("Invoice 2026-0042")?).author(t("Example Studio")?);
    let page = Page::a4(Margins::all(Length::mm(20)))?;
    let mut doc = Document::new(page, info);

    let title = Style::new(Font::HelveticaBold, FontSize::pt(20)?);
    let body = Style::new(Font::Helvetica, FontSize::pt(10)?);
    let small = Style::new(Font::Helvetica, FontSize::pt(8)?).color(Color::gray(400));
    doc.paragraph(title, Align::Left, t("Invoice 2026-0042")?)?;
    doc.spacer(Length::pt(6))?;
    doc.paragraph(body, Align::Left, t("Example Studio, 1 Main Street\nBilled to: Client Café S.A. — due 2027-01-18")?)?;
    doc.paragraph(body, Align::Right, t("Issued 19 December 2026")?)?;
    doc.spacer(Length::pt(12))?;

    let mut lines = Table::new(
        vec![
            Column::share(1, Align::Left, t("Description")?),
            Column::fixed(Length::mm(20), Align::Right, t("Hours")?),
            Column::fixed(Length::mm(25), Align::Right, t("Rate")?),
            Column::fixed(Length::mm(30), Align::Right, t("Amount")?),
        ],
        Style::new(Font::HelveticaBold, FontSize::pt(10)?),
        body,
    )?;
    lines.header_fill(Color::gray(900));
    lines.rules(Color::gray(700));
    let mut n = 0;
    while n < 40 {
        n += 1;
        let what = format!("Design and build, week {} (layout, review and the follow-up changes)", n);
        lines.row(vec![t(&what)?, t("12.50")?, t("€80.00")?, t("€1,000.00")?])?;
    }
    doc.table(lines)?;
    doc.spacer(Length::pt(8))?;
    doc.rule(Length::pt(1), Color::black())?;
    doc.paragraph(Style::new(Font::HelveticaBold, FontSize::pt(12)?), Align::Right, t("Total due: €40,000.00")?)?;
    doc.footer(Footer::page_numbers(small, Align::Center, t("Page ")?, t(" of ")?));
    render(&doc)
}

fn main() {
    match invoice() {
        Ok(bytes) => {
            println!("invoice: {} bytes", bytes.len());
            if let Some(path) = std::env::args().nth(1) {
                let _ = std::fs::write(path, &bytes);
            }
        }
        Err(e) => println!("refused: {}", e.code()),
    }
    // Text outside WinAnsi is refused with its offset, not dropped.
    match t("Total ≈ 10") {
        Ok(_) => println!("unexpected: accepted"),
        Err(e) => println!("refused: {} at byte {}", e.code(), e.offset().unwrap_or(0)),
    }
}
```

It prints `invoice: N bytes` and `refused: not_winansi at byte 6`; the file has two pages, the
table header on both, and `Page 1 of 2`, `Page 2 of 2` at the foot.

## Text

Every string on a page is a `Text`, and `Text::new(utf8)` is the only way to make one. It
accepts the characters WinAnsiEncoding has (ASCII, Latin-1, and the euro sign, curly quotes,
dashes, bullet, ellipsis, trademark, ...) and LF. Anything else is refused, never dropped:
`NotWinAnsi(offset)` (the offset of the character's first byte; tab and CR are refused too),
`NotUtf8(offset)`, `TooLong` (past 65,536 characters). There is no way to put PDF operators,
content-stream bytes or a coordinate into a document: blocks are values, and text is written
escaped (`(`, `)`, `\` get a backslash, every other byte outside 32..126 becomes `\ooo`).

## Errors (stable codes, `e.code()`)

`not_utf8`, `not_winansi`, `text_too_long`, `bad_size`, `bad_color`, `bad_page` (margins leave
less than 36 pt), `no_columns`, `too_many_columns` (64), `cell_count` (a row's cells are not
the column count), `too_many_rows` (100,000), `too_many_blocks` (100,000), `columns_too_wide`
(fixed columns wider than the content), `row_too_tall` (the header and one row exceed a page),
`too_many_pages` (10,000), `too_large`, `too_tall` (a line, rule or rectangle taller than the
content), `too_wide` (a character wider than its line or cell), `bad_footer`.

## Measuring

`text_width(font, size, &text)`, `line_width(font, size, &text, line)` (`None` for a line
outside the text) and `wrap_text(font, size, &text, width)` / `line_after(font, size, &text,
start, width)` (`None` past the end) give the widths and line breaks layout uses, in
thousandths of a point. They take a `Text`, so their bounds hold by construction and are
checked at run time where they cannot be (the crate's internal helpers carry `requires`
clauses that only a verified build checks, so they are not public). `cascabel_pdf::num`'s
`whole`, `milli` and `xref_entry` return `None` for a value they cannot print.

## What the compiler refuses (broken/)

`Text { bytes: .. }`, `FontSize { milli: 0 }`, `Page { .. }` and `TextOp { .. }` outside the
crate (private fields), and a `&str` where a `Text` is expected.

## What is proved, tested, trusted

| Claim | How |
|---|---|
| Every page string is a checked `Text`; apps cannot place raw operations | types (`broken/`) |
| A `Text` holds only WinAnsi codes and LF | proved (ghost invariant) |
| Escaped text is exactly `specs.escape`, and that can never end the string early (no unescaped parenthesis, no bare backslash, printable ASCII only) | proved |
| Numbers print exactly (`specs.milli`) and hold only digits and `.`; xref entries are 20 bytes | proved |
| Everything in the crate is total: no panic, overflow or out-of-bounds index | proved (`bazel build //pdf:cascabel_pdf`) |
| xref offsets and `/Length`s are exact; lines fit their width; no spurious empty line; placed content stays in the content box (page numbers in the bottom margin); headers repeat; same input, same bytes | tested (`pdf_check`) |
| Real files open and read back in pdfminer.six (strict) and PDFium, with the expected text and metadata | tested (`scripts/validate.py`, when a Python with those readers is given as `PDF_PYTHON`) |
| The compiler, the checker, Adobe's metrics | trusted |

Details and commands: PROOF-STATUS.md and `status.json`.

## Not in scope

Embedded fonts (so text outside WinAnsi), Symbol and ZapfDingbats, images, compression, links,
forms, outlines, encryption, PDF/A, kerning, hyphenation, right-to-left text.

## Do not

- Do not build PDF bytes by hand next to this crate; add a block here instead.
- Do not match on error message text; use `code()` (and `offset()` for text errors).
- Do not weaken a contract, add an axiom, or mark a module unproved to get a pass.
