# cascabel_csv

Writes CSV and other delimited text, for reports and exports. It writes only: there is no parser. It
does no IO.

```rust
use cascabel_csv::{encode, formula_risk, Delimiter};

fn main() {
    let rows: Vec<Vec<Vec<u8>>> = vec![
        vec![b"id".to_vec(), b"customer".to_vec(), b"note".to_vec()],
        vec![b"1".to_vec(), "Zoë, Ltd.".as_bytes().to_vec(), b"said \"ok\"".to_vec()],
    ];
    let bytes = encode(Delimiter::comma(), &rows);
    assert!(bytes == "id,customer,note\r\n1,\"Zoë, Ltd.\",\"said \"\"ok\"\"\"\r\n".as_bytes().to_vec());

    // A spreadsheet may run this cell as a formula. The writer never changes data; ask first.
    assert!(formula_risk(b"=SUM(A1:A9)"));
}
```

## What to know

- A field is bytes, copied unchanged. It is quoted when it is empty or holds a quote, the delimiter,
  CR or LF.
- Every row ends with CR LF, the last one too.
- The delimiter is any ASCII byte except a double quote, CR and LF.
- `formula_risk` tells you that a field starts like a formula. The writer does not change the field, so
  refuse it or change it yourself.
- `push_row` writes one row at a time, and `push_utf8_bom` the mark that some spreadsheets want.

[USAGE.md](USAGE.md) has the whole interface and what spreadsheets do with such files.

## What is proved, and what is tested

Proved: `encode`, `push_row` and `push_field` write exactly the bytes that `specs/Lib.antt` describes,
`formula_risk` matches its specification, and every public function ends without a panic, an overflow
or a read out of bounds.

Tested only: that a CSV reader gets the same rows back. The check uses Python's `csv` module.

[PROOF-STATUS.md](PROOF-STATUS.md) lists the contracts.

## Part of Cascabel

`cascabel_csv` comes from [Cascabel](https://github.com/jsl/cascabel), an experimental web framework for
Rattle. You can use it without the framework: it needs only Rattle's standard library.

Licensed under [Apache-2.0](https://github.com/jsl/cascabel/blob/main/LICENSE-APACHE) or
[MIT](https://github.com/jsl/cascabel/blob/main/LICENSE-MIT), at your option.
