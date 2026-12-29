# cascabel_pdf

Writes PDF documents such as invoices, statements and receipts, from a value that describes them. It does
no IO: you get the bytes of a PDF 1.4 file.

```rust
use cascabel_civil::Instant;
use cascabel_pdf::{render, Align, Column, Document, Error, Font, FontSize, Info, Length, Margins, Page, Style, Table, Text};

fn invoice() -> Result<Vec<u8>, Error> {
    // You give the creation time.
    let info = Info::new(Instant::from_unix(1797681600, 0).unwrap()).title(Text::new(b"Invoice 42")?);
    let mut doc = Document::new(Page::a4(Margins::all(Length::mm(20)))?, info);

    let title = Style::new(Font::HelveticaBold, FontSize::pt(20)?);
    let body = Style::new(Font::Helvetica, FontSize::pt(10)?);
    doc.paragraph(title, Align::Left, Text::new(b"Invoice 42")?)?;

    let columns = vec![
        Column::share(1, Align::Left, Text::new(b"Description")?),
        Column::fixed(Length::mm(30), Align::Right, Text::new(b"Amount")?),
    ];
    let mut lines = Table::new(columns, body, body)?;
    lines.row(vec![Text::new(b"Design")?, Text::new("€1,000.00".as_bytes())?])?;
    doc.table(lines)?;
    render(&doc)
}

fn main() {
    match invoice() {
        Ok(bytes) => assert!(bytes.starts_with(b"%PDF-1.4")),
        Err(e) => println!("refused: {}", e.code()),
    }
}
```

## What to know

- A document is made of paragraphs, tables, rules, rectangles and spacers. Text wraps, tables run over
  pages and repeat their header, and pages can be numbered.
- Text is limited to the characters of WinAnsiEncoding: Latin letters, the euro sign, dashes and curly
  quotes. Any other character is refused with its place, never dropped.
- What does not fit on a page is refused with an error.
- The fonts are twelve of the standard ones, which a PDF reader supplies.
- There are no images, embedded fonts, links, forms, compression or encryption.

[USAGE.md](USAGE.md) has the whole interface and a longer invoice.

## What is proved, and what is tested

Proved: text is escaped so that it cannot end its string early; numbers and cross-reference entries are
written exactly; breaking lines always moves forward; and every function, on any input its `requires`
allows, ends without a panic, an overflow or a read out of bounds.

Tested only: that the file as a whole is well formed, that lines fit their width and stay on the page, and
that the same document gives the same bytes. The tests open files with pdfminer.six and PDFium.

[PROOF-STATUS.md](PROOF-STATUS.md) lists the contracts. The widths of the characters come from Adobe's
font metrics; `src/widths.rt` keeps their notices, and [NOTICE](NOTICE) repeats them.

## Part of Cascabel

`cascabel_pdf` comes from [Cascabel](https://github.com/jsl/cascabel), an experimental web framework for
Rattle. You can use it without the framework: it needs Rattle's standard library and
`cascabel_civil`, for the creation time.

Licensed under [Apache-2.0](https://github.com/jsl/cascabel/blob/main/LICENSE-APACHE) or
[MIT](https://github.com/jsl/cascabel/blob/main/LICENSE-MIT), at your option.
