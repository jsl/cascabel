# cascabel_xlsx: proof status

Checked on 2026-12-19 in the worktree of branch `lane/xlsx` (based on `origin/main` 99b9b02),
with the Rattle checkout at `$RATTLE_CHECKOUT/..` (commit `3237c1496`, read-only), Bazel
`bazel` and `.bazelrc.user` holding
`common --override_module=rattle=$RATTLE_CHECKOUT`. Command, from the repository root:

```sh
CASCABEL_AGENT_OUT=$CASCABEL_SCRATCH/gaps/xlsx/agent \
  flock $CASCABEL_SCRATCH/gaps/bazel.lock tools/agent/check xlsx --planted --write-status --md
```

Result (after the review fixes): every step passed (unproved build, 3 self-check binaries with
199 counted checks, 6 of 6 `broken/` demos refused, verified build of `//xlsx:cascabel_xlsx`,
18 of 18 planted bugs refused, contract tools); `status.json` was written by that run.

## Verdict

`bazel build //xlsx:cascabel_xlsx` **passes** (verify.sh: `proved`). No module is `unproved`,
the theorem has no `--axiom`, there are no `?` holes and no `trust` lemmas. All 78 functions of
`src/*.rt` are `#[total]` and proved: each ends, and none overflows, indexes out of range or
panics on any input its `requires` allows. The crate depends on `cascabel_money` (for
`Decimal`, `pow10`) and `cascabel_civil` (for `Date`), both proved on `main`.

Status key:
- **proved**: in the theorem that `bazel build //xlsx:cascabel_xlsx` accepted.
- **types**: enforced by the compiler (private fields, signatures); see `broken/`.
- **tested**: by `xlsx_check` (170 checks; 173 with `--write`), `xlsx_lists_check` (24; 25 with
  `--write`), `xlsx_example --self-check` (5), and `tests/validate.py` on the written files.
- **drafted**: written, neither proved nor tested.

## What is proved beyond termination and safety

| Function | Contract | Status |
|---|---|---|
| `xml::push_escaped` | `out.new ≡ out.old ++ specs.escape text`: `& < > " '` as entities, TAB LF CR as `&#9;` `&#10;` `&#13;`, every other byte unchanged | proved |
| `xml::escape` | `result ≡ specs.escape text` and `specs.markup_free result ≡ true`: no `<`, `>`, `"`, `'`, TAB, LF or CR anywhere in escaped text (lemma `escape-safe`, `proofs/Lemmas.antt`) | proved |
| `xml::is_formula_start` | `≡ specs.formula_start b` (`=`, `+`, `-`, `@`) | proved |
| `xml::push_u64` | `out.new ≡ out.old ++ specs.whole n` (decimal, no leading zeros), for `n < 10^18` | proved |
| `cellref::column_letters` | `≡ specs.column_letters index` (bijective base 26), every byte `A..Z`, length 1..3, for `index < 16384` | proved |
| `cellref::push_cell_ref` | appends `specs.column_letters column ++ specs.whole row` | proved |
| `zip::push_u16`, `zip::push_u32` | append `specs.le16 n` / `specs.le32 n` (little-endian) | proved |

The planted bugs (`planted.json`) show these contracts say enough to refuse real mistakes:
an entity without `;`, a raw `'`, `<` or CR, a missing `@`, dropped interior zeros, column
letters off by one or swapped, the row before the letters, swapped ZIP bytes, big-endian
fields, and out-of-range reads (a U+FFFE probe in `valid_text` and in `protect`, an `_xHHHH_`
probe near the end of the text, a row longer than its declaration, a cut two-byte sequence in
`fold_name`, the byte past the end in `safe_entry_name`), plus a case fold leaving the two-byte
range (`fold_code_point`'s `ensures result < 2048`). The verified build refused all 18. The
probes added after the review show safety only: `protect`, `fold_name` and `safe_entry_name`
have no functional spec (below).

## Enforced by types

| Claim | Demo |
|---|---|
| A `Cell` comes only from its checked constructors (no forged kind or value) | `broken/forge_cell.rs` |
| A `SheetDecl` comes only from `SheetBuilder::finish` | `broken/forge_decl.rs` |
| A row reaches a sheet only through `push_row` | `broken/skip_rows_check.rs` |
| There is no formula cell | `broken/formula_cell.rs` |
| A decimal cell takes a `Decimal`, never a float | `broken/float_decimal.rs` |
| A row is `Vec<Cell>`, never raw strings | `broken/raw_row.rs` |

## Tested, not proved

- **CRC-32 is CRC-32.** No spec of CRC-32 is written; the proof covers termination and safety
  only. Tested: the check value `crc32("123456789") = 0xCBF43926`, the empty string, a
  sentence, incremental use, every entry of the written files against Python's
  `zipfile.testzip()` (which recomputes `zlib.crc32`).
- **The ZIP records are well formed** (signatures, field order, offsets, sizes, entry count).
  The little-endian fields are proved; the record layout is tested: the self-check walks every
  local header and the end record, and Python's `zipfile` opens every file and finds every
  entry stored (method 0).
- **The parts are valid SpreadsheetML** that real readers accept with the right values: tested
  with Python's `xml.etree.ElementTree` (every part parses, every cell read back) and with
  **openpyxl 3.1.5** (already installed in another virtual environment on this machine; run
  read-only with `PYTHONDONTWRITEBYTECODE=1 .../bin/python -I -B`). openpyxl reads back
  text exactly, integers, decimals (`Decimal(repr(value))` equals the written text), dates
  with `yyyy-mm-dd`, booleans, the frozen pane `A2`, widths, number formats, and the quote
  prefix; 155 checks over 5 files, 0 failed. **LibreOffice and Excel are not installed here and
  were not used.**
- **ST_Xstring protection (`xml::protect`), for cell text and header text.** ECMA-376
  (ST_Xstring) says a reader turns `_xHHHH_` into U+HHHH; the writer therefore writes a literal
  `_x0041_` as `_x005F_x0041_`, and writes each character XML 1.0 cannot carry (a control
  character other than TAB LF CR, U+FFFE, U+FFFF) as its escape (`_x001B_`, `_xFFFE_`), so
  `Cell::text` never refuses text for its characters and a list with a stored control
  character exports (it used to fail with 500 `xlsx.bad_character`). Tested: every ASCII byte
  and the edge texts round-trip through a reference unescape and come out `valid_text`;
  `edge.xlsx` (sheet `Escapes`) and `notes.xlsx` (titles with ESC and form feed) are read back
  by `xml.etree` and openpyxl and unescaped to the original text. openpyxl 3.1 does not apply
  the unescape itself, so the validator does. That a spreadsheet application shows the
  original text is from the standard, not tested here (no Excel or LibreOffice). Not proved:
  `protect` has no spec. Sheet names are not protected: a name holding `_xHHHH_` is refused
  (`bad_sheet_name`), because readers disagree on unescaping sheet names; the lists seam then
  names the sheet `Sheet1`.
- **Sheet-name case (`sheet::fold_name`).** `Workbook::add` compares names with case folded
  for ASCII, Latin-1, Latin Extended-A (except dotted/dotless I), Greek and Cyrillic
  (U+0000..U+04BF). Tested with pairs from each block. Letters of other scripts (and special
  cases such as `ß`/`SS`, final sigma) are compared exactly, so two names a spreadsheet
  application treats as one can still be accepted there.
- **ZIP entry names (`zip::safe_entry_name`).** `Zip::add` refuses names that are not safe
  relative paths (empty, absolute, `.`/`..` segments, empty segments, `\`, `:`, bytes outside
  printable ASCII) with `xlsx.bad_entry_name`. Tested. The workbook uses fixed names only.
- **Cell checks**: control characters and U+FFFE/U+FFFF escaped, 32767 UTF-16 units, 15-digit integers
  and decimals, dates from 1900-03-01 (serial 61) to 9999-12-31 (serial 2958465), declaration
  issues (every one listed, with its column), row length/kind/places, duplicate sheet names.
- **Determinism**: the same workbook gives the same bytes (self-check).
- **The lists seam** (`lists/`, crate `cascabel_xlsx_lists`, Rust dialect): derived columns
  and kinds, 250 rows over 3 pages (five titles with ESC and form feed, which CSV of the same
  list also exports), a filter, the row bound (413), `.csv()` required (404), a cell error as
  422 with its field, the `Sheet1` fallback name, the response. Not proved; its Bazel target depends on `//lists/web`, which `lists/web/BUILD.bazel`
  says is not analysed yet, so `verify.sh` was not run on it.

## Not done, or limits

- No deflate: entries are stored, so files are larger than a spreadsheet application's (about
  the size of the XML). Every reader accepts stored entries.
- No ZIP64: a workbook past 4 GiB or 65534 entries is refused (`xlsx.too_large`), not written.
- Sheet-name case folding covers U+0000..U+04BF only (see above).
- In the lists seam, a value no cell can hold (text past 32767 UTF-16 units, an integer past
  15 digits in a `Ref` or a narrow-range `Int`) still refuses the whole export (422), where
  CSV would export it.
- Integers and decimals are limited to 15 significant digits so that a reader's IEEE double
  keeps every digit; wider numbers must be declared as text columns.
- No CRC-32 spec, no spec of the record layout, no spec of the worksheet XML: those are the
  next contracts to write. The ghost invariants "every stored row has one cell per column" and
  "a declaration has 1..=16384 columns" hold by the code (and are tested) but are not stated
  as invariants; the writer guards its indexes instead.
