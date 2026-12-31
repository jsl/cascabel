# Unicode source distribution and reproducibility

Rattle Shed links to this source tree. Build the adapter from source using
[the usage guide](USAGE.md). The current Shed CLI requires a plain Rattle
crate root. The adapter uses generated data and Rust-dialect source, so it
cannot be installed with Shed. No reviewed package lock is included.

The [plain Rattle kernel](proved/) can be built separately with Bazel.
It contains no Unicode tables. See [proof status](PROOF-STATUS.md) for
the conditions on inputs and what remains outside the proof.

When distributing the adapter, include [LICENSE-UNICODE](LICENSE-UNICODE)
with generated tables and builds, alongside the applicable project license.
Record the release commit, Unicode version, enabled features, data hashes
and compiler revision. Keep different Unicode versions in separate output
directories. Check the [version manifests](versions/) before changing
versions and compare application keys before replacing stored results.

## Pinned inputs

| Input | Pin |
| --- | --- |
| Table source | CPython whose `unicodedata.unidata_version` is `"15.0.0"` (CPython 3.12); `generate.py` refuses any other Unicode version or Python implementation, but does not check the Python version itself |
| Generated tables, first version | `tests/data.sha256` (props, pairs, nfkd, fold, values) |
| Generated tables, added later | `tests/data-extra.sha256` (nfd, nfd_values, digits) |
| Independent fixtures | NormalizationTest.txt, CaseFolding.txt and UnicodeData.txt from https://www.unicode.org/Public/15.0.0/ucd/, SHA-256 in `tests/ucd.py` and USAGE.md |
| Opt-in grapheme table source | GraphemeBreakProperty.txt and emoji-data.txt (15.0.0), SHA-256 in `generate_grapheme.py`, `tests/grapheme_ucd.py` and USAGE.md |
| Opt-in grapheme table | `tests/data-grapheme.sha256` (grapheme); its reference fixture GraphemeBreakTest.txt is pinned in `tests/grapheme_ucd.py` |
| Opt-in word table source | WordBreakProperty.txt and emoji-data.txt (15.0.0), SHA-256 in `generate_word.py`, `versions/15.0.0/sources.sha256`, `tests/word_ucd.py` and USAGE.md |
| Opt-in word table | `tests/data-word.sha256` (word); its reference fixture WordBreakTest.txt is pinned in `tests/word_ucd.py` and `versions/15.0.0/fixtures.sha256` |
| Opt-in NFKC_Casefold table source | DerivedNormalizationProps.txt (15.0.0), SHA-256 in `versions/15.0.0/sources.sha256` (read by `generate_nfkc_casefold.py`) and in `tests/caseless_reference.py` |
| Opt-in NFKC_Casefold table | `tests/data-nfkc-cf.sha256` (nfkc_cf, nfkc_cf_values), for identifier caseless matching with the feature `nfkc_casefold` |
| Compiler | Use the Rattle revision pinned in [MODULE.bazel](../MODULE.bazel) and [Shed.toml](../Shed.toml) for this checkout. The original recipe pinned `3237c1496bb7566637d2bacf51c67d8c984d4e56`. |
| Licence text | `LICENSE-UNICODE` (Unicode License v3, from https://www.unicode.org/license.txt) |
| Alternative table source, any version | the official UCD files listed in `versions/VERSION/sources.sha256`, read by `generate_ucd.py`; for 15.0.0 its output is byte-for-byte the CPython output (all nine tables), so either source reproduces the same 15.0.0 package |
| Test-only files of a version | `versions/VERSION/fixtures.sha256` (NormalizationTest.txt, GraphemeBreakTest.txt, WordBreakTest.txt; for both 15.0.0 and 18.0.0) |
| Tables of another version | `versions/VERSION/tables.sha256` (today 18.0.0, the demonstration: the eight transform tables), `versions/VERSION/tables-grapheme.sha256` (18.0.0 `grapheme.txt`, profile `uax29-r49`, also reading `DerivedCoreProperties.txt`), and `versions/VERSION/tables-word.sha256` (18.0.0 `word.txt`, profile `uax29-r49`) |
| Version difference and migration listings | `versions/VERSION/reports.sha256` (15.0.0 to 18.0.0 listing of `version_diff.py --json`) and `versions/VERSION/migration.sha256` (15.0.0 to 18.0.0 listing of `migration_report.py --json`) |
| Version identity | `UNICODE_VERSION` in the generated `lib.rs`, `grapheme.rs` and `word.rs` |

The generator is deterministic. With the same CPython Unicode data it writes
byte-identical tables, and each generation is checked against the pins before
anything is compiled. A different CPython build that still reports 15.0.0 is
accepted only if its output matches the pins.
