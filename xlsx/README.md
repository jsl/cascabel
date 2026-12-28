# cascabel_xlsx

Writes spreadsheets as .xlsx files. You declare each column's name, kind and width, and add rows of typed
cells. It writes only, and does no IO: you get the bytes of the file.

```rust
use cascabel_civil::Date;
use cascabel_money::Decimal;
use cascabel_xlsx::{sheet, Cell, Error, SheetDecl, Workbook};

fn export(decl: &SheetDecl, day: Date, hours: Decimal) -> Result<Vec<u8>, Error> {
    let mut data = decl.data();
    data.push_row(vec![
        Cell::text("=SUM(A1:A9) is text here")?, // never a formula
        Cell::date(day)?,
        Cell::decimal(hours)?, // written as 7.50, never through a float
    ])?;
    Workbook::new(data).to_bytes()
}

fn main() {
    let decl = sheet("Hours").text("Project", 28).date("Day", 12).decimal("Hours", 2, 8).finish();
    let day = Date::new(2026, 12, 14).ok().unwrap();
    let hours = Decimal::parse(b"7.50").ok().unwrap();
    match decl {
        Ok(decl) => match export(&decl, day, hours) {
            Ok(bytes) => assert!(bytes.starts_with(b"PK\x03\x04")),
            Err(e) => println!("refused: {}", e.code()),
        },
        Err(issues) => println!("the declaration has {} mistakes", issues.len()),
    }
}
```

## What to know

- A row that does not fit its columns is refused, and the sheet stays as it was.
- There is no formula cell. Text that starts with `=` stays text.
- Decimals are written as their exact text. Integers and decimals have at most 15 digits, since a
  spreadsheet rounds longer ones.
- Dates start on 1 March 1900.
- The file is not compressed, so it is larger than one that a spreadsheet program saves.

[USAGE.md](USAGE.md) has the whole interface. Its part on declared lists is about `cascabel_xlsx_lists`,
which is not part of this package.

## What is proved, and what is tested

Proved: XML escaping follows its specification and leaves no raw `<`, `>` or quote; cell references such as
`AB12` follow theirs; and every function, on any input its `requires` allows, ends without a panic,
an overflow or a read out of bounds.

Tested only: that the ZIP container, its checksums and the workbook as a whole are well formed. The tests
read files back with Python's `zipfile` and with openpyxl. Excel and LibreOffice were not used.

[PROOF-STATUS.md](PROOF-STATUS.md) lists the contracts.

## Part of Cascabel

`cascabel_xlsx` comes from [Cascabel](https://github.com/jsl/cascabel), an experimental web framework for
Rattle. You can use it without the framework: it needs Rattle's standard library,
`cascabel_civil` for dates and `cascabel_money` for decimals.

Licensed under [Apache-2.0](https://github.com/jsl/cascabel/blob/main/LICENSE-APACHE) or
[MIT](https://github.com/jsl/cascabel/blob/main/LICENSE-MIT), at your option.
