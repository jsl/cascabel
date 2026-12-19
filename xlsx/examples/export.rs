//! A worked export: hours worked per project as an .xlsx file. USAGE.md quotes the lines
//! between `usage:begin` and `usage:end`, and check-with-rattle.sh fails if the two differ.
//!
//!   xlsx_example --self-check     build the workbook and check it, write nothing
//!   xlsx_example FILE             write the workbook to FILE

use cascabel_civil::Date;
use cascabel_money::Decimal;

/// One line of the report, as the app holds it.
struct Entry {
    project: &'static str,
    day: Date,
    hours: Decimal,
    rate: Decimal,
    billable: bool,
}

// usage:begin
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
// usage:end

fn d(coefficient: i128, scale: u8) -> Decimal {
    match Decimal::from_i128(coefficient, scale) {
        Ok(x) => x,
        Err(_) => panic!("decimal"),
    }
}

fn day(y: u32, m: u32, dd: u32) -> Date {
    match Date::new(y, m, dd) {
        Ok(x) => x,
        Err(_) => panic!("date"),
    }
}

fn entries() -> Vec<Entry> {
    vec![
        Entry { project: "Website redesign", day: day(2026, 12, 14), hours: d(750, 2), rate: d(9500, 2), billable: true },
        Entry { project: "Website redesign", day: day(2026, 12, 15), hours: d(625, 2), rate: d(9500, 2), billable: true },
        Entry { project: "=SUM(A1:A9) internal", day: day(2026, 12, 16), hours: d(1, 0), rate: d(0, 0), billable: false },
        Entry { project: "Support <tier 2> & on-call", day: day(2026, 12, 17), hours: d(1233, 2), rate: d(11000, 2), billable: true },
    ]
}

fn main() {
    let decl = match hours_sheet() {
        Ok(d) => d,
        Err(issues) => {
            for i in issues.iter() {
                eprintln!("sheet declaration refused: {} (column {:?})", i.code.code(), i.column);
            }
            std::process::exit(2);
        }
    };
    let bytes = match export(&decl, &entries()) {
        Ok(b) => b,
        Err(e) => {
            eprintln!("export refused: {}", e.code());
            std::process::exit(1);
        }
    };
    let args: Vec<String> = std::env::args().collect();
    match args.get(1).map(|s| s.as_str()) {
        Some("--self-check") => {
            let mut failed = 0;
            let text = String::from_utf8_lossy(&bytes).to_string();
            for (ok, what) in [
                (bytes.starts_with(b"PK\x03\x04"), "a ZIP"),
                (text.contains("<v>7.50</v>"), "hours as exact decimal text"),
                (text.contains("Support &lt;tier 2&gt; &amp; on-call"), "escaped project"),
                (text.contains("s=\"3\" t=\"inlineStr\"><is><t xml:space=\"preserve\">=SUM"), "formula-like text quoted"),
                (!text.contains("<f>"), "no formula"),
            ] {
                if !ok {
                    println!("FAIL {}", what);
                    failed += 1;
                }
            }
            println!("xlsx example: 5 checks, {} failed", failed);
            if failed > 0 {
                std::process::exit(1);
            }
        }
        Some(path) => {
            if std::fs::write(path, &bytes).is_err() {
                eprintln!("cannot write {}", path);
                std::process::exit(1);
            }
            println!("wrote {} ({} bytes)", path, bytes.len());
        }
        None => {
            eprintln!("usage: xlsx_example --self-check | FILE");
            std::process::exit(2);
        }
    }
}
