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
