# cascabel_pdf: proof status

`pdf/src/*.rt` is plain Rattle. All 150 contracted items are `#[total]` (they end; no
overflow, out-of-bounds index or panic on any input their `requires` allows). The specs are
in `specs/Lib.antt`. The proofs are in `proofs/`: `Lib.antt` (the default tactic),
`Invariants.antt` (loop invariants and measures) and `Lemmas.antt` (the escape automaton, the
`Text` invariant over appends, and numbers holding only digits and `.`). There are no axioms,
no holes, and no module marked unproved.

Checked on 2026-12-19 at commit `c005cf6` (branch `lane/pdf`), with the Rattle checkout at
`$RATTLE_CHECKOUT/..` (commit `3237c1496`, read-only) and Bazel 9.3.1. The two commands that
ran:

```
PDF_PYTHON=... pdf/check-with-rattle.sh         # tools/agent/check pdf --planted --write-status
                                                # (whose verify step runs the verified Bazel build), then the steps below
```

`check-with-rattle.sh` reported: unproved build passed; self-check 64,968 counted checks,
0 failed; 5 of 5 `broken/` demos refused; verified build `//pdf:cascabel_pdf` **proved**
(150 of 150 items, no axioms, no unproved modules, read from `bazel aquery` by `verify.sh`);
16 of 16 planted bugs refused by the verified build; USAGE.md quotes `examples/invoice.rs`;
real files read back by the independent readers (below). `status.json` is that run's output.

Status key: **proved**: in the theorem that `bazel build //pdf:cascabel_pdf` accepted.
**types**: the compiler refuses the alternative (a `broken/` demo shows it). **tested**: the
self-check or the validators, not proved. **drafted**: written down, not checked.

## Proved

| Claim | Where |
|---|---|
| Every `Text` holds only LF and codes WinAnsiEncoding defines (`specs.all_text`), and at most 65,536 of them | `Text` ghost `valid`, kept by `Text::new` |
| `winansi_of c ≡ Some b` only for a `b` with `specs.text_byte b` | `winansi_of` `defined` |
| A literal string is exactly `(` + `specs.escape bytes` + `)` | `push_literal` |
| `specs.escape` of *any* bytes is a safe string body: the automaton `specs.lit_ok` accepts it, so it has no unescaped `(` or `)` (it cannot end the string early), no bare `\`, and only printable ASCII | `push_literal` `safe`, from `proofs/Lemmas.antt` `escape-safe` |
| Numbers: `push_fixed ≡ specs.fixed`, `push_whole ≡ specs.whole`, `push_milli ≡ specs.milli` (whole part, then `.` and one to three digits with trailing zeros dropped) | `num.rt` |
| A number token holds only digits and `.` (`specs.numeric (specs.milli v)`) | `push_milli` `token`, from `milli-numeric` |
| A cross-reference entry is `specs.xref_entry offset`, exactly 20 bytes | `push_xref_entry` |
| Every `/BaseFont` name is letters and `-` only | `Font::base_name` |
| A glyph is at most `MAX_GLYPH` (1,100) units wide; a run of n codes at most n × 1,100 | `Font::glyph_width`, `Font::units` (crate-private) |
| Line breaking always progresses (`start < next ≤ length`), and every line is a range inside the text | `next_line` |
| Bounds of the declarations: `Length ≤ 14,400 pt`; `FontSize` in 1..500 pt; colour channels ≤ 1000; leading ≥ size; a `Page` leaves at least 36 pt of content each way; a `Table` has 1 to 64 columns and padding ≤ 72 pt | ghost invariants in `doc.rt` |
| `render`, `layout`, `content`, the measuring helpers and everything they call are total | `#[total]` |
| No public function has a `requires` clause (the ones that need one, `width_of`, `next_line`, `wrap`, `Font::units`, `push_fixed`, `push_whole`, `push_milli`, `push_xref_entry`, are crate-private), so an app built unproved cannot call a function outside its precondition; the public `text_width`, `line_width`, `line_after`, `wrap_text`, `whole`, `milli`, `xref_entry` take a `Text` or check their range at run time | visibility, and the verified build of the callers |

## Enforced by types (broken/, refused by the compiler)

| Demo | What it shows |
|---|---|
| `forge_text.rs` | A `Text` cannot be built around unchecked codes (private field) |
| `raw_string.rs` | A paragraph takes a `Text`, never a `&str` |
| `forge_op.rs` | A placed text operation cannot be made outside the crate, so no app-chosen position or code reaches `content` |
| `forge_size.rs`, `forge_page.rs` | A `FontSize` or `Page` exists only through its checking constructor |

No public function takes PDF operators, content-stream bytes, object numbers or a coordinate.

## Planted bugs: the verified build refuses each (`planted.json`)

`push_literal` not escaping `)`, passing DEL through, or writing a wrong octal digit;
`winansi_of` admitting DEL; `Text::new` storing the UTF-8 lead byte, or one code past
`MAX_TEXT`; `hex_digit` off by one; `push_milli` dropping a digit or keeping a trailing zero;
an xref entry one byte short; a font name with a space; `glyph_width` without its bound;
`next_line` returning without progress; `Page::new`, `FontSize::milli` and `Color::rgb`
admitting what they must refuse. All 16 refused (`status.json`, `tested.planted_refused`).

## Tested, not proved

- `tests/self_check.rs` (`pdf_check`, 64,968 counted checks): `milli` and `whole`
  against an independent formatter (20,000 consecutive and 20,000 random values), and refusing past `MAX_WHOLE` (and
  `xref_entry` past ten digits); every byte
  and 2,000 random strings through `push_literal`, each accepted by the automaton written
  again in Rust and decoded back to the input by a reference decoder; every Unicode scalar
  through `winansi_of` and `Text::new` against the Annex D.2 table, `unicode_of` as its
  inverse, nine malformed UTF-8 inputs refused at the right offset, CR and tab refused,
  `MAX_TEXT` at the edge; widths against values read from the AFM files; out-of-range lines refused by
  `line_width` and `line_after`; 600 random texts, with empty words, runs of spaces and LFs,
  wrapped (no line wider than the width unless it is a single code; every non-space code kept,
  in order; no empty line unless an LF ends it), plus a leading space before an overlong word,
  a space after an LF, spaces wider than a line and blank lines; column widths filling the content width; `CellCount`, `ColumnsTooWide`,
  `NoColumns`, `RowTooTall`, bad sizes, colours and margins; whole files read back (every
  xref entry points at its object, every `/Length` exact, `startxref` exact), rendered twice to
  the same bytes, one font object per font in use, the header repeated on every table page,
  page numbers, every text inside the page; every placed operation inside its box (body
  text measured with its width, rules and rectangles in the content box, page numbers in the
  bottom margin) for the sample, a full-height rectangle and a 24 pt footer over two pages;
  `TooTall` for leading, a rule and a rectangle taller than the page; `TooWide` for a glyph
  wider than the content or a cell; `BadFooter` for page numbers taller than the margin, wider
  than the content or holding an LF; a spacer on an empty page making no blank page, and
  ending a page that has content; every error code. Each of these layout checks was confirmed
  to fail with its fix reverted.
- **Independent readers** (`scripts/validate.py`, run by `check-with-rattle.sh` on the
  example invoice and the self-check's two files; the Python is `PDF_PYTHON`, default
  `python3`, and a reader it lacks is reported as `not available`, never as a pass): **pdfminer.six 20250506 in strict mode**
  (parses the xref and every object, extracts text) and **PDFium 156.0.8076.0 through
  pypdfium2** (opens, counts pages, extracts text, renders each page, which must have ink).
  Both found every expected string, including `Café`, `—` and `€`, and decoded the expected
  Title, Author and (for the invoice) CreationDate, including a non-ASCII author. The run above
  used an existing virtualenv on the build host that has both readers. Nothing was installed. qpdf, poppler, mutool and Ghostscript are not on this machine.
- The width tables equal the AFM files: `scripts/gen_widths.py` generates `widths.rt` and
  asserts that the Oblique faces share their upright widths, that Courier is 600 throughout,
  and that no width exceeds `MAX_GLYPH`.

## Not proved (said plainly)

- That every xref offset points at its object, and that `/Length` equals the stream length,
  are **tested** (self-check and validators), not proved: the proofs cover each piece's bytes
  (numbers, entries, escaping), not the whole file's layout.
- That a wrapped line fits its width is **tested**, not proved. Proved: breaking progresses and
  stays inside the text.
- Layout arithmetic saturates rather than overflows (proved total). That positions stay
  inside the page is **tested**, not proved: layout refuses what cannot fit (`TooTall`,
  `TooWide`, `RowTooTall`, `BadFooter`) and the self-check confirms placement on its
  documents. A stroke may spread half its width past the box it outlines. The writer clamps numbers to `MAX_WHOLE` and offsets to
  `MAX_FILE`. Layout never reaches either limit, so the clamps never change a value; they let
  the proofs avoid tracking those bounds through layout.
- `glyph_width` ends with a clamp to `MAX_GLYPH` that never fires (the generator checks it),
  so the bound is proved without the checker reading the tables.

## Trusted

The Rattle compiler and checker, and AnTT; Adobe's AFM metrics as published; the readers
named above, as evidence and not as proof.
