//! A tiny report consumer of four Rattle packages: a month of billed work, priced exactly with
//! cascabel_money, dated with cascabel_civil, handed out as a PDF statement (cascabel_pdf) and
//! as a spreadsheet (cascabel_xlsx). No server, no IO but the files it is asked to write.
//!
//!   shed_reports --self-check     build both documents, check them, write nothing
//!   shed_reports pdf FILE         write the PDF statement to FILE
//!   shed_reports xlsx FILE        write the workbook to FILE

use cascabel_civil::text::format_date;
use cascabel_civil::{CivilError, Date, Instant};
use cascabel_money::{Decimal, Money, Percent, Rounding, TaxLine, EUR};
use cascabel_pdf::{render, Align, Color, Column, Document, Font, FontSize, Footer, Info, Length, Margins, Page, Style, Table, Text};
use cascabel_xlsx::{sheet, Cell, SheetDecl, Workbook};

/// Why a report was not made: the package that refused and its stable error code.
struct Fail {
    stage: &'static str,
    code: &'static str,
}

fn pdf<T>(r: Result<T, cascabel_pdf::Error>) -> Result<T, Fail> {
    match r {
        Ok(v) => Ok(v),
        Err(e) => Err(Fail { stage: "pdf", code: e.code() }),
    }
}

fn xlsx<T>(r: Result<T, cascabel_xlsx::Error>) -> Result<T, Fail> {
    match r {
        Ok(v) => Ok(v),
        Err(e) => Err(Fail { stage: "xlsx", code: e.code() }),
    }
}

fn money<T>(r: Result<T, cascabel_money::Error>) -> Result<T, Fail> {
    match r {
        Ok(v) => Ok(v),
        Err(e) => Err(Fail { stage: "money", code: e.code() }),
    }
}

fn civil<T>(r: Result<T, CivilError>) -> Result<T, Fail> {
    match r {
        Ok(v) => Ok(v),
        Err(e) => Err(Fail { stage: "civil", code: e.code() }),
    }
}

/// One line of work as the app holds it: hours are an exact decimal, the rate is euros.
struct Line {
    day: Date,
    what: &'static str,
    hours: Decimal,
    rate: Money<EUR>,
    amount: Money<EUR>,
}

/// The priced report: its lines, and net, VAT (rounded once) and gross for the whole.
struct Report {
    issued: Date,
    lines: Vec<Line>,
    totals: TaxLine<EUR>,
}

/// (day of December 2026, description, hours in hundredths, hourly rate as text)
const WORK: [(u32, &str, i128, &str); 3] = [
    (1, "Shed planner design", 750, "95.00"),
    (3, "Bazel module wiring", 625, "95.00"),
    (8, "Proof review <cascabel_xlsx> & follow-up", 1233, "110.00"),
];

fn build_report() -> Result<Report, Fail> {
    let mut lines: Vec<Line> = Vec::new();
    let mut net = Money::<EUR>::zero();
    for (day, what, hundredths, rate) in WORK.iter() {
        let day = civil(Date::new(2026, 12, *day))?;
        let hours = money(Decimal::from_i128(*hundredths, 2))?;
        let rate = money(Money::<EUR>::parse(rate.as_bytes()))?;
        // Priced once, half-even, to the cent; the sum below is exact.
        let amount = money(rate.times(hours, Rounding::HalfEven))?;
        net = money(net.add(amount))?;
        lines.push(Line { day, what: *what, hours, rate, amount });
    }
    let vat = money(Percent::parse(b"21"))?;
    let totals = money(TaxLine::compute(net, vat, Rounding::HalfEven))?;
    let issued = match lines[lines.len() - 1].day.add_days(11) {
        Some(d) => d,
        None => return Err(Fail { stage: "civil", code: "civil.out_of_range" }),
    };
    Ok(Report { issued, lines, totals })
}

fn eur(m: Money<EUR>) -> String {
    format!("€{}", String::from_utf8_lossy(&m.format()))
}

fn day_text(d: Date) -> String {
    String::from_utf8_lossy(&format_date(d)).to_string()
}

fn t(s: &str) -> Result<Text, Fail> {
    pdf(Text::new(s.as_bytes()))
}

/// The statement as PDF bytes. The creation time is injected, so the bytes are deterministic.
fn statement_pdf(r: &Report) -> Result<Vec<u8>, Fail> {
    let created = match Instant::from_unix(1797681600, 0) {
        Some(i) => i, // 2026-12-19T12:00:00Z
        None => return Err(Fail { stage: "civil", code: "civil.out_of_range" }),
    };
    let info = Info::new(created).title(t("Shed report December 2026")?).author(t("Shed Reports")?);
    let page = pdf(Page::a4(Margins::all(Length::mm(20))))?;
    let mut doc = Document::new(page, info);

    let body = Style::new(Font::Helvetica, pdf(FontSize::pt(10))?);
    let bold = Style::new(Font::HelveticaBold, pdf(FontSize::pt(10))?);
    pdf(doc.paragraph(Style::new(Font::HelveticaBold, pdf(FontSize::pt(18))?), Align::Left, t("Shed report December 2026")?))?;
    pdf(doc.paragraph(body, Align::Right, t(&format!("Issued {}", day_text(r.issued)))?))?;
    pdf(doc.spacer(Length::pt(10)))?;

    let mut table = pdf(Table::new(
        vec![
            Column::fixed(Length::mm(25), Align::Left, t("Day")?),
            Column::share(1, Align::Left, t("Work")?),
            Column::fixed(Length::mm(16), Align::Right, t("Hours")?),
            Column::fixed(Length::mm(22), Align::Right, t("Rate")?),
            Column::fixed(Length::mm(26), Align::Right, t("Amount")?),
        ],
        bold,
        body,
    ))?;
    table.header_fill(Color::gray(900));
    table.rules(Color::gray(700));
    for l in r.lines.iter() {
        let hours = String::from_utf8_lossy(&l.hours.format()).to_string();
        pdf(table.row(vec![t(&day_text(l.day))?, t(l.what)?, t(&hours)?, t(&eur(l.rate))?, t(&eur(l.amount))?]))?;
    }
    pdf(doc.table(table))?;
    pdf(doc.spacer(Length::pt(8)))?;
    pdf(doc.rule(Length::pt(1), Color::black()))?;
    pdf(doc.paragraph(body, Align::Right, t(&format!("Net {}", eur(r.totals.net())))?))?;
    pdf(doc.paragraph(body, Align::Right, t(&format!("VAT 21% {}", eur(r.totals.tax())))?))?;
    pdf(doc.paragraph(bold, Align::Right, t(&format!("Total due {}", eur(r.totals.gross())))?))?;
    let small = Style::new(Font::Helvetica, pdf(FontSize::pt(8))?).color(Color::gray(400));
    doc.footer(Footer::page_numbers(small, Align::Center, t("Page ")?, t(" of ")?));
    pdf(render(&doc))
}

/// The reviewed sheet declaration: names, kinds, widths and decimal places, nothing else.
fn lines_sheet() -> Result<SheetDecl, Fail> {
    let built = sheet("December 2026")
        .date("Day", 12)
        .text("Work", 40)
        .decimal("Hours", 2, 8)
        .decimal("Rate EUR", 2, 10)
        .decimal("Amount EUR", 2, 12)
        .finish();
    match built {
        Ok(d) => Ok(d),
        Err(issues) => {
            let code = if issues.is_empty() { "xlsx.decl" } else { issues[0].code.code() };
            Err(Fail { stage: "xlsx", code })
        }
    }
}

/// The same lines as a workbook, amounts as exact decimals; totals as a second sheet.
fn lines_xlsx(r: &Report) -> Result<Vec<u8>, Fail> {
    let decl = lines_sheet()?;
    let mut data = decl.data();
    for l in r.lines.iter() {
        xlsx(data.push_row(vec![
            xlsx(Cell::date(l.day))?,
            xlsx(Cell::text(l.what))?,
            xlsx(Cell::decimal(l.hours))?,
            xlsx(Cell::decimal(l.rate.to_decimal()))?,
            xlsx(Cell::decimal(l.amount.to_decimal()))?,
        ]))?;
    }
    let totals_decl = match sheet("Totals").text("Line", 12).decimal("EUR", 2, 12).finish() {
        Ok(d) => d,
        Err(_) => return Err(Fail { stage: "xlsx", code: "xlsx.decl" }),
    };
    let mut totals = totals_decl.data();
    let rows = [("Net", r.totals.net()), ("VAT 21%", r.totals.tax()), ("Gross", r.totals.gross())];
    for (label, amount) in rows.iter() {
        xlsx(totals.push_row(vec![xlsx(Cell::text(*label))?, xlsx(Cell::decimal(amount.to_decimal()))?]))?;
    }
    let mut book = Workbook::new(data);
    xlsx(book.add(totals))?;
    xlsx(book.to_bytes())
}

fn has(hay: &[u8], needle: &str) -> bool {
    String::from_utf8_lossy(hay).contains(needle)
}

/// Checks the money, both documents and their determinism. Returns the number of failures.
fn self_check(r: &Report, pdf_bytes: &[u8], xlsx_bytes: &[u8]) -> u32 {
    let (again_pdf, again_xlsx) = match make_all() {
        Ok((_, p, x)) => (p, x),
        Err(_) => (Vec::new(), Vec::new()),
    };
    let mut sum = Money::<EUR>::zero();
    for l in r.lines.iter() {
        sum = match sum.add(l.amount) {
            Ok(s) => s,
            Err(_) => Money::<EUR>::zero(),
        };
    }
    let gross_is_net_plus_tax = match r.totals.net().add(r.totals.tax()) {
        Ok(g) => g.equals(r.totals.gross()),
        Err(_) => false,
    };
    let mut failed = 0;
    for (ok, what) in [
        (eur(r.lines[2].amount) == "€1356.30", "12.33 h at 110.00 is 1356.30"),
        (sum.equals(r.totals.net()), "lines add up to net"),
        (eur(r.totals.net()) == "€2662.55", "net 2662.55"),
        (eur(r.totals.tax()) == "€559.14", "VAT 559.1355 rounds half-even once to 559.14"),
        (gross_is_net_plus_tax, "gross = net + VAT exactly"),
        (day_text(r.issued) == "2026-12-19", "issued 11 days after the last line"),
        (pdf_bytes.starts_with(b"%PDF-1.4"), "a PDF 1.4 file"),
        // Info strings are UTF-16BE hex with a BOM: "Shed" is 0053 0068 0065 0064.
        (has(pdf_bytes, "/Title <FEFF0053006800650064"), "PDF title from Info"),
        (has(pdf_bytes, "(Total due "), "PDF total line"),
        (has(pdf_bytes, "(Page 1 of 1)"), "PDF page-number footer"),
        (pdf_bytes == again_pdf.as_slice(), "same report, same PDF bytes"),
        (xlsx_bytes.starts_with(b"PK\x03\x04"), "a ZIP"),
        (has(xlsx_bytes, "<v>1356.30</v>"), "amount as exact decimal text"),
        (has(xlsx_bytes, "<v>3221.69</v>"), "gross on the Totals sheet"),
        (has(xlsx_bytes, "Proof review &lt;cascabel_xlsx&gt; &amp; follow-up"), "work text escaped"),
        (!has(xlsx_bytes, "<f>"), "no formula"),
        (xlsx_bytes == again_xlsx.as_slice(), "same report, same xlsx bytes"),
    ] {
        if !ok {
            println!("FAIL {}", what);
            failed += 1;
        }
    }
    println!("shed_reports: 17 checks, {} failed", failed);
    failed
}

fn write(path: &str, bytes: &[u8]) {
    if std::fs::write(path, bytes).is_err() {
        eprintln!("cannot write {}", path);
        std::process::exit(1);
    }
    println!("wrote {} ({} bytes)", path, bytes.len());
}

/// The priced report and both documents made from it.
fn make_all() -> Result<(Report, Vec<u8>, Vec<u8>), Fail> {
    let r = build_report()?;
    let p = statement_pdf(&r)?;
    let x = lines_xlsx(&r)?;
    Ok((r, p, x))
}

fn main() {
    let (report, pdf_bytes, xlsx_bytes) = match make_all() {
        Ok(v) => v,
        Err(f) => {
            eprintln!("refused by {}: {}", f.stage, f.code);
            std::process::exit(1);
        }
    };
    let args: Vec<String> = std::env::args().collect();
    match (args.get(1).map(|s| s.as_str()), args.get(2)) {
        (Some("--self-check"), None) => {
            if self_check(&report, &pdf_bytes, &xlsx_bytes) > 0 {
                std::process::exit(1);
            }
        }
        (Some("pdf"), Some(path)) => write(path, &pdf_bytes),
        (Some("xlsx"), Some(path)) => write(path, &xlsx_bytes),
        _ => {
            eprintln!("usage: shed_reports --self-check | pdf FILE | xlsx FILE");
            std::process::exit(2);
        }
    }
}
