# CSV verification

On 2026-12-19 the pinned Rattle build proved 16 of 16 functions with no
package axioms or unproved modules. It rejected all seven planted bugs.
The self-check passed 20,299 checks, plus 12 file writes in export mode.
Python passed 12,068 checks on exported files and 12,064 on the independent
transcription of the specification.

## Contracts (src/lib.rt against specs/Lib.antt)

| Claim | Where | Status |
|---|---|---|
| `Delimiter` invariant: byte < 128, and not `"`, CR or LF | `Delimiter` ghost `ok` | checked |
| `Delimiter::new` refuses exactly the bytes `specs.delimiter_ok` rejects, and keeps the byte when it accepts | `Delimiter::new` | checked |
| `comma`/`semicolon`/`tab` are 44/59/9 | constructors | checked |
| `needs_quotes` ≡ `specs.needs_quotes` (empty, or holds `"`, delimiter, CR, LF) | `needs_quotes`, `has_special` | checked |
| `push_field` appends exactly `specs.field` (quote when needed, `"` doubled) | `push_field`, `push_doubled`, `push_bytes` | checked |
| `push_row` appends exactly `specs.row` (fields joined by the delimiter, then CR LF) | `push_row` | checked |
| `encode` is exactly `specs.table` (rows in order) | `encode` | checked |
| `push_utf8_bom` appends EF BB BF | `push_utf8_bom` | checked |
| `formula_risk` ≡ `specs.formula_risk` (first byte `=`, `+`, `-`, `@`, TAB, CR) | `formula_risk` | checked |
| Every public function is `#[total]` (it ends; no overflow, out-of-bounds access or panic) | src/lib.rt | checked |

The proofs use only the default tactic (`auto`, list and element rules, `append-nil`,
`append_assoc`) and the five loop invariants in `proofs/Invariants.antt`. There are no new
axioms, no holes and no trusted lemmas. If the tactic leaves a goal open, it must be answered
with a proof. The contract must not be weakened, and the module must not be marked unproved.

## Tests

| Claim | Where | Status |
|---|---|---|
| Exact bytes for quoting, doubling, CR/LF/CRLF, empty fields, empty rows, UTF-8, arbitrary bytes, each delimiter | `tests/self_check.rs` | tested |
| `Delimiter::new` on all 256 bytes | `tests/self_check.rs` | tested |
| 20,000 random fields equal a second, independent implementation of the field rule | `tests/self_check.rs` | tested |
| Files for comma, tab, semicolon, pipe read back by Python's `csv.reader` (strict) as the rows written: 12 fixed cases (UTF-8) and 3,000 random rows each (all byte values) | `scripts/validate.py DIR` | tested |
| The written bytes equal `specs/Lib.antt` transcribed into Python | `scripts/validate.py DIR` | tested |
| The spec itself, transcribed, round-trips through `csv.reader` | `scripts/validate.py --model` | tested |
| `Delimiter`'s field cannot be set from outside the crate | `broken/forge_delimiter.rs` | tested |
| 7 planted bugs are each refused by the verified build | `planted.json` | tested |

## Not covered

- No contract states that the output can be *parsed back*. There is no parser here, so that
  claim is only tested, against Python's reader.
- The USAGE.md example is not compiled by any script.
- Spreadsheet behaviour (formulas, type guessing, encoding detection) is documented, not
  tested. See USAGE.md.
- `CONTRACTS.lock` does not exist. `Shed.toml` says `candidate-unreviewed`. A person must
  review the contracts and generate and adopt a lock.

## How to check

Follow [Building](../docs/building.md) to set up the compiler and Bazel.
Run the following from the repository root.

```sh
CASCABEL_AGENT_OUT="$CASCABEL_SCRATCH/csv" csv/check-with-rattle.sh
```
