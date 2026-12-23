# `shed_zip32` Proof Status (`//zip32:shed_zip32`)

Shed source candidate (`Shed.toml`: `status = "candidate-unreviewed"`). No `CONTRACTS.lock` exists yet; human contract review is required before locking, admission, or publication.

## Toolchain pin

| Component | Exact value |
| --- | --- |
| Rattle commit (`MODULE.bazel`) | `3237c1496bb7566637d2bacf51c67d8c984d4e56` |
| Compiler binary (`build/rattle`) SHA-256 | `f33002fbf311d44a0c1d4df229dbcbed5bdb06e401a992fb12f615fdc35747e0` |
| Bazel version | `9.3.1` |
| Target attribute (`src/lib.rt`) | `#![targets("x86_64-linux")]` |

## Strict Bazel verdict

`//zip32:shed_zip32` builds and passes strict verification (`VERIFY_STRICT=1 ./verify.sh //zip32:shed_zip32`):

- **Status**: `proved`
- **Package axioms**: `none` (`BUILD.bazel` declares no axioms; no `specs/Allows.antt`)
- **Unproved modules**: `none`
- **Proof holes (`?`)**: `0` (verified by search across `zip32/proofs/*.antt`)
- **Trusted/axiom/sorry lemmas**: `0` (verified by search across `zip32/proofs/*.antt` and `zip32/specs/*.antt`)
- **Proof files checked in `RattleTheorem`**: 15 `.antt` files (`ProfileLemmas.antt`, `CodecLemmas.antt`, `CrcLemmas.antt`, `Invariants.antt`, `LayoutLemmas.antt`, `Lemmas.antt`, `Lib.antt`, `LocalProgress.antt`, `Located.antt`, `Lookup.antt`, `NameLemmas.antt`, `ReadbackLayout.antt`, `RoundTripLemmas.antt`, `SnocFrame.antt`, `WriterLayout.antt`)
- **Note on unproved executables**: `tools/agent/build zip32` compiles unproved executables (`zip32_check`, `zip32_bench`, `zip32_compare`, `zip32_demo`) for testing, benchmarking, and demoing. Those binaries are **not** proof evidence; only the strict Bazel build of `//zip32:shed_zip32` checks contracts and theorems.

## Contract surface summary

From `PYTHONDONTWRITEBYTECODE=1 python3 -I -B tools/contracts/surface.py zip32`:

| Metric | Count |
| --- | ---: |
| Source files | 9 (`src/codec.rt`, `src/crc.rt`, `src/error.rt`, `src/layout.rt`, `src/lib.rt`, `src/limits.rt`, `src/name.rt`, `src/reader.rt`, `src/writer.rt`) |
| Public items | 145 |
| Public functions (`pub fn`) | 117 |
| Public functions with `requires` or `ensures` | 117 |
| Public functions marked `#[total]` | 117 |
| Public functions with neither | 0 |

Compiler-derived trait implementations (no user-written bodies or custom contracts):

- `error::Error`: `Drop`, `Clone`, `Copy`, `PartialEq`, `Eq`
- `codec::LocalHeader`, `codec::CentralHeader`, `codec::EocdRecord`: `Drop`, `Clone`, `Copy`, `PartialEq`, `Eq`
- `limits::PlacedEntry`, `limits::ArchiveGeometry`, `limits::LayoutCursor`: `Drop`, `Clone`, `Copy`
- `layout::EntryDim`: `Drop`, `Clone`, `Copy`
- `layout::LayoutPlan`: `Drop`
- `crc::Crc32Hasher`: `Drop`, `Clone`, `Copy`
- `writer::ArchiveEntry`: `Drop`, `Clone`
- `writer::ZipWriter`: `Drop`
- `reader::ParsedEntry`: `Drop`, `Clone`

## Reviewing the contract surface

Run `python3 tools/contracts/surface.py zip32` for the complete inventory and
`python3 tools/contracts/coverage.py scan zip32 --format text` for a count of
reachable functions. Each of the 117 has an `ensures` clause, including
`Error::code`, which cites `specs.error_code`. Coverage counts clauses.
Review their actual strength before approving a lock.

Contract lint reports 18 existential witnesses over types with ghost invariants.
Where a clause promises a successful result, the witness equals the returned
value. Inspect the type invariant separately before relying on a property of
the witness. The remaining warning concerns the fixed central record example.
Its successful result fixes field values as well as offsets. It does not
establish general parser behavior.

## Named proved statements

Separated intentionally into (A) helper-model AnTT theorems and (B) user-called Rattle API contracts.

### (A) Helper-model AnTT theorems (`zip32/proofs/*.antt`)

- **`Lemmas.antt`** (5 declarations): `max-single-entry-fits`, `entry-count-boundary`, `name-len-boundary`, `underflow-boundary`, `step_fits-no-sentinels`.
- **`LayoutLemmas.antt`** (33 declarations):
  - Fold composition & inversion: `layout_fold_matches_pairs-iff`, `layout_fold-append`, `layout_fold-append-none`, `layout_fold-append-inv`, `layout_fold-append-inv-unique`, `layout_fold-append-snd-none`.
  - Prefix invariant & structural guarantees: `prefix_inv-empty`, `mk_placed-ok`, `prefix_inv-push`, `layout_fold-preserves-prefix-inv`, `layout_fold_from_zero-prefix-inv`, `prefix_inv-local-contiguity`, `prefix_inv-central-contiguity`, `prefix_inv-order-ends`, `prefix_inv-body-disjoint`, `prefix_inv-cd-after-bodies`, `prefix_inv-local_offset-unique`.
  - Exact error pinning: `step_error-none-of-fits`, `layout_fold_err-none-of-fold-some`, `layout_fold_err-append-some`, `layout_fold_err-some-implies-fold-none`.
  - Support lemmas: `map-append`, `take-drop-id`, `take-all`, `eqb-refl-nat`, `bool-and-true`, `placed_spec-ext`, `placed_spec_eq_bool-refl`, `placed_spec_eq_bool-sound`, `placed_specs_eq_bool-refl`, `placed_specs_eq_bool-sound`, `layout_state_eq_bool-refl`, `layout_state_eq_bool-sound`.
- **`NameLemmas.antt`** (34 declarations):
  - Byte-equality / duplicate specs: `bytes_eq_spec-refl`, `bytes_eq_spec-sound`, `bytes_eq_spec-len-ne`, `bytes_eq_spec-sym`, `bytes_eq_spec-iff`, `contains_bytes_spec-iff`, `has_dups_spec-iff`.
  - Relative-name DFA vs independent structural segment spec: `valid_name-bounds`, `valid_name-no-leading-slash`, `name_scan-snoc-slash`, `valid_name-no-trailing-slash`, `valid_name-no-dots`, `name_step-byte-ok`, `name_scan-all-bytes-ok`, `valid_name-all-bytes-ok`, `seg_scan-snoc`, `name_step-slash`, `name_step-non-slash`, `seg_scan-is-some-all-ok`, `seg_scan-none-not-all-ok`, `scan-stay-3`, `seg_scan-none-of-not-all`, `valid_segment-eq-scan`, `split_slash_acc-none`, `name_scan-eq-split_slash`, `valid_name_bytes-eq-structural`, `valid_name-eq-structural`.
  - Standard XLSX-shaped part-name witnesses: `xlsx-name-content-types`, `xlsx-name-root-rels`, `xlsx-name-workbook`, `xlsx-name-workbook-rels`, `xlsx-name-styles`, `xlsx-name-sheet1`, `valid_name-xlsx-set`.
- **`CodecLemmas.antt`** (19 declarations): `le16-len`, `le32-len`, `read_le16-truncated`, `read_le32-truncated`, `le16-roundtrip`, `le32-roundtrip`, `read_le16_after`, `read_le32_after`, `encode_local_header-len`, `encode_central_header-len`, `encode_eocd-len`, `parse_local_header-truncated`, `parse_central_header-truncated`, `parse_eocd-truncated`, `read_le16_sub`, `read_le32_sub`, `local_header-roundtrip`, `central_header-roundtrip`, `eocd-roundtrip`.
- **`CrcLemmas.antt`** (11 declarations): `bit_xor-mask-invol`, `crc32_bit_step-bound`, `crc32_byte_step-bound`, `crc32_raw_fold-bound`, `crc32_raw_fold-append`, `crc32_spec-empty`, `crc32_update_spec-empty`, `crc32_spec-eq-update-zero`, `crc32_update_spec-append`, `crc32_spec-append`, `crc32_spec-check-vector`.
- **`RoundTripLemmas.antt`** (38 declarations):
  - Byte/slice/length lemmas: `all_u8-append`, `all_u8-snoc`, `all_u8_entries-snoc`, `crc32_spec-bound`, `between_bytes-empty`, `take-append-left`, `drop-append-left`, `between_bytes-mid`, `between_bytes-len`, `between_bytes-snoc`, `encode_local_entry-len`, `encode_central_entry-len`, `encode_locals-append`, `encode_locals-snoc`, `layout_fold_locals_aux`, `encode_locals-len-sum`, `encode_centrals_from-append`, `encode_centrals-snoc`, `encode_archive_spec-len`.
  - Validation & error pinning: `all_valid_names-append`, `all_valid_names-snoc`, `has_dups_spec-snoc`, `has_dups_spec-snoc-false`, `has_dups_spec-false-split`, `entries_valid_and_fit-empty`, `entries_valid_and_fit-snoc`, `write_step_error-none-of-ok`, `write_entries_err_from-none-of-valid`, `write_entries_err_spec-none-of-valid`.
  - Archive round-trip & structural agreement: `parse_entries_from-encode`, `archive-roundtrip`, `parse_entries_step-unpack`, `parse_entries_from-no-dups`, `parse_entries_from-local-central-agreement`, `unpack_parse_archive_ok`, `parse_archive_spec-no-dups`, `parse_archive_spec-local-central-agreement`, `encode_archive_spec-local-central-agreement`.

- **`Located.antt`** (13 declarations): position-exact agreement of the reader model. `parse_archive_spec-located` says that entry `k` of an accepted archive is at record `k` of the directory and at the matching local offset, that both stored names equal the entry's name, that both records are in bounds, and that the extra and comment lengths are 0.
  - `ok_agreement` and the `ok_local_*` clauses already placed the local records. The directory position is what this adds. Its hypothesis is the conclusion of `parse_archive`'s `ok_spec` clause, so it applies to that function's results. It is **not** a clause itself: other crates cannot use it, and no clause changed.
  - `scripts/check_located.py` builds nine temporary copies: two positive controls and seven negative. The positive ones are an unchanged copy, and a copy that adds the statement as a clause of `parse_archive` and proves it with this lemma from the function's own loop facts. The seven negative ones must be refused. The script removes only folders that it created; `scripts/test_check_located.py` checks that.
  - `scripts/conformance.py` replays the audit fixtures and generated inputs against a t91 build. The archive parser is unchanged. The metadata helper now rejects the ZIP64 size sentinel, covered separately in the self-check.

### (B) User-called Rattle API contracts (`src/*.rt` checked via `Invariants.antt` & `Lib.antt`)

- `Invariants.antt` supplies the loop invariants binding the imperative loops in `src/*.rt` to the pure functional models in `specs/Lib.antt`.
- `Lib.antt` closes the proof obligations generated for all 117 public functions and private helpers (supporting internal lemmas: `bit_and-255`, `private_step_error_eq_some`, `private_parse_archive_spec_eq_entries`, `private_parse_archive_err_from_loop`, `private_parsed_names_map`, `private_elim_cons_append`).
- **Closing the model-to-API gap**:
  - `writer::ZipWriter::add` directly proves `self.new ≡ self.old` on every `Err`, exact append equivalence to `specs.encode_local_entry` / `specs.encode_central_entry` on `Ok`, and `result ≡ Err err ↔ specs.write_step_error ... ≡ Some err`.
  - `writer::ZipWriter::finish` has `ensures bytes` proving exact concatenation `result ≡ self.local_buf ++ self.central_buf ++ specs.encode_eocd self.plan.cursor.count self.plan.cursor.central_len self.plan.cursor.local_end`, `ensures len` proving exact length `<= 4294967295`, and `ensures spec` stating there exist accumulated entries `es` (`(es : List (List ℕ × List ℕ)) × ...`) with `result ≡ specs.encode_archive_spec es`. Unlike `finish`, `write_archive` binds `es` directly to the caller's input slice `entries.now`.
  - `writer::write_archive` directly connects user-supplied `&[ArchiveEntry]` to `specs.encode_archive_spec` on success (`ok_bytes`, `ok_complete`) and exact `specs.write_entries_err_spec` on error (`err_spec`).
  - `reader::parse_archive` directly connects user-supplied `&[u8]` to `specs.parse_archive_spec` on both `Ok` (`ok_spec`, `ok_complete`) and `Err` (`err_iff`), plus `ok_no_dups`.
  - `reader::roundtrip_verify` directly composes `write_archive` followed by `parse_archive` on user-called code, proving exact recovery of `specs.expected_parsed_entries (specs.entry_pairs entries.now)`, no duplicates (`ok_no_dups`), completeness (`ok_complete`), and exact error equivalence (`err_iff`).

## Tests, oracles, mutations, benchmarks, and comparison

Measured directly in this checkout (unproved executables built via `tools/agent/build zip32`):

| Check | Result |
| --- | --- |
| `zip32_check` (`tests/self_check.rs`) | `600 passed, 0 failed` |
| `zip32_demo --self-check` (`examples/archive_demo.rs`) | `49 checks, 0 failed` |
| `zip32_demo demo.zip` + Python `zipfile.ZipFile.testzip()` | `50 checks, 0 failed`; `python zipfile ok: ['manifest.txt', 'data/notes.txt', 'data/empty.bin']` |
| `scripts/validate.py` (forward oracle, reverse oracle, 47 systematic corruption mutations) | `236 passed, 0 failed`; `mutations: 47/47 refused with exact expected code` |
| `zip32_compare` (`tests/compare_xlsx.rs`) | `34 passed, 0 failed` |
| Compile-fail encapsulation tests (`broken/forge_{cursor,header,parsed,writer}.rs`) | Verified via `tools/agent/check zip32 --fast --md` |
| Falsified proof controls (`planted.json`) | 15 defined controls across `limits.rt` (3), `layout.rt` (2), `name.rt` (3), `codec.rt` (3), `crc.rt` (1), `writer.rt` (1), `reader.rt` (2) (re-run with the finding 8 patch: 15 refused, 0 failed) |

### Benchmarks (`scripts/bench.py`, unproved `zip32_bench` with default Rattle build flags)

| Operation | Size | Sample | Elapsed (s) | Throughput | Peak RSS |
| --- | ---: | --- | ---: | ---: | ---: |
| `crc` | 1 MiB | median/3 | 0.0068 | 147.18 MiB/s (154,332,514 B/s) | 1,152 KiB (1.12 MiB) |
| `write` | 1 MiB | median/3 | 0.0085 | 118.04 MiB/s (123,778,419 B/s) | 2,432 KiB (2.38 MiB) |
| `parse` | 1 MiB | median/3 | 0.0080 | 124.48 MiB/s (130,528,821 B/s) | 3,584 KiB (3.50 MiB) |
| `crc` | 10 MiB | median/3 | 0.0669 | 149.51 MiB/s (156,770,259 B/s) | 10,368 KiB (10.12 MiB) |
| `write` | 10 MiB | median/3 | 0.0834 | 119.90 MiB/s (125,721,479 B/s) | 20,864 KiB (20.38 MiB) |
| `parse` | 10 MiB | median/3 | 0.0807 | 123.90 MiB/s (129,921,435 B/s) | 31,104 KiB (30.38 MiB) |
| `crc` | 32 MiB | 1 run | 0.2138 | 149.64 MiB/s (156,907,066 B/s) | 32,896 KiB (32.12 MiB) |
| `write` | 32 MiB | 1 run | 0.2663 | 120.15 MiB/s (125,985,527 B/s) | 65,920 KiB (64.38 MiB) |
| `parse` | 32 MiB | 1 run | 0.2568 | 124.62 MiB/s (130,669,126 B/s) | 98,688 KiB (96.38 MiB) |

Bazel proof check timing (`//zip32/bench_proof_tmp:shed_zip32`, client-process RSS only):

- `clean_uncached_proof`: `rc=0`, `wall=5.23s`, `peak_rss=11896 KiB`
- `warm_replay_proof`: `rc=0`, `wall=0.47s`, `peak_rss=12024 KiB`

### Comparison vs `xlsx/src/zip.rt` (`zip32_compare`)

| Case | `shed_zip32` | `cascabel_xlsx::zip::Zip` | Result |
| --- | --- | --- | --- |
| `empty` | 22 bytes | 22 bytes | Byte-for-byte identical |
| `single_empty` | 116 bytes | 116 bytes | Byte-for-byte identical |
| `multi_entry` (3 entries) | 321 bytes | 321 bytes | Byte-for-byte identical |
| `xlsx_shaped` (6 SpreadsheetML parts) | 770 bytes | 770 bytes | Byte-for-byte identical |
| `duplicate_entry_name` | `Err(zip32.duplicate_entry_name)` | `Ok(count=2)` | Known difference; `shed_zip32::parse_archive` rejects the duplicate archive with `zip32.duplicate_entry_name` |

In addition, `shed_zip32` provides a proved bounded archive reader (`parse_archive`), proved `write_archive`/`parse_archive` round-trip composition (`roundtrip_verify`), proved IEEE 802.3 CRC-32, and proved widened `u64` layout planning (`LayoutPlan`), whereas `xlsx/src/zip.rt` is writer-only.

## Skipped checks

- The staging workspace passed Shed planning, license screening and dry-run packing. This source branch leaves the release workspace unchanged. Contract approval remains pending.
- A proposed lock is generated outside the package for review. No approved lock ships here.
- **External spreadsheet GUI applications (Excel, LibreOffice, openpyxl)**: Not run on `demo.zip` (Python stdlib `zipfile.ZipFile.testzip()` was run).
- **Live 4 GiB buffer allocation**: Not run; 4 GiB boundaries are proved and tested via widened `u64` arithmetic instead.
- **Custom `-Copt-level=3` Bazel benchmark**: Not run; `scripts/bench.py` measures the unproved `tools/agent/build` binary with default Rattle build flags.

## Foreign assumptions and TCB

- **Foreign/FFI/unsafe code in `shed_zip32`**: None (`0` lines).
- **Crate dependencies**: `@rattle//library/std` only.
- **TCB**: Rattle compiler (`build/rattle`), AnTT proof checker, `@rattle//library/std` specifications, and target platform assumptions from `#![targets("x86_64-linux")]`.

## How to reproduce

From the repository root:

```sh
: "${Z:?Set Z to a fresh scratch directory and configure RATTLE_CHECKOUT first}"
export CASCABEL_AGENT_OUT="$Z/agent-zip32"
tools/agent/build zip32
"$CASCABEL_AGENT_OUT/zip32_demo" --self-check
"$CASCABEL_AGENT_OUT/zip32_demo" "$CASCABEL_AGENT_OUT/demo.zip"
PYTHONDONTWRITEBYTECODE=1 python3 -I -B -c "import zipfile; z=zipfile.ZipFile('$CASCABEL_AGENT_OUT/demo.zip'); assert z.testzip() is None; print('python zipfile ok:', z.namelist())"
"$CASCABEL_AGENT_OUT/zip32_check"
"$CASCABEL_AGENT_OUT/zip32_compare"
PYTHONDONTWRITEBYTECODE=1 python3 -I -B zip32/scripts/validate.py "$CASCABEL_AGENT_OUT" "$CASCABEL_AGENT_OUT/oracle-out"
PYTHONDONTWRITEBYTECODE=1 python3 -I -B zip32/scripts/bench.py "$CASCABEL_AGENT_OUT"
tools/agent/check zip32 --fast --md
BAZEL=bazel python3 -B zip32/scripts/check_located.py . "$Z/logs-located"
python3 -I -B zip32/scripts/conformance.py "$CASCABEL_AGENT_OUT/zip32_conformance" "${T91_BIN:?Supply the reference conformance executable}" "$CASCABEL_AGENT_OUT/conformance-out"
LOGS="$Z/logs-zip32" VERIFY_STRICT=1 ./verify.sh //zip32:shed_zip32
```
