# Optional Unicode 15.0.0 adapter

Use this when a Rattle service must reproduce another system's Unicode
comparison keys. Keep the original display string. Define application
validation, length limits, reserved words and confusable mappings separately.

Generate into an empty disk-backed output directory with CPython 3.12
and unicodedata 15.0.0. Verify the table checksums before compiling.

```sh
out=$(mktemp -d "$CASCABEL_SCRATCH/unicode.XXXXXXXX")
python3 unicode/generate.py "$out"
(cd "$out" && sha256sum -c "$OLDPWD/unicode/tests/data.sha256")
```

Pass `cascabel_unicode=$out/lib.rs,core,std` to the Rattle build and add
`cascabel_unicode` to the consuming crate's dependencies. Python is only
used to generate data and run the comparison. No generated tables are
committed. Include LICENSE-UNICODE with distributed tables and builds.

- `nfkc(&str)` performs compatibility decomposition, canonical ordering
  and canonical composition, including Hangul.
- `nfkc_then_casefold(&str)` applies default full case folding to that
  result, matching Python's `normalize("NFKC", s).casefold()`. This
  preserves default ignorables and performs no extra normalization pass.
- `is_other(char)` tests general category C on Unicode scalar values.
- `is_python_whitespace(char)` follows Python's str.isspace semantics,
  including U+001C through U+001F.

Use checked_nfkc(text, max_bytes) or checked_nfkc_then_casefold(text, max_bytes)
on untrusted input. Both reject UTF-8 byte lengths above the supplied inclusive
maximum with InputTooLarge before decomposition or allocation. Empty input is
valid with a zero limit. Set the limit at the application boundary. A scalar
can occupy four bytes, and normalization and folding can expand output.
The budget covers input only. The unchecked transforms and casefold(text)
require separately bounded input. They allocate in proportion
to decomposed length, sorting each run of combining marks. They do not
provide locale tailoring, identifier authorization or spoof detection.
Pin the Unicode version for both sides of a migration. A version change
requires rechecking persisted keys for collisions before deployment.

## Data and independent checks

Unicode data © 1991–2026 Unicode, Inc. This adapter generates a new table
format from CPython Unicode 15.0.0 data. The generator copies the Unicode
permission notice from LICENSE-UNICODE into the output directory. Preserve it
with derived data and binaries. The notice comes from
https://www.unicode.org/license.txt. The independent source fixtures stay
outside the repository. The checker pins their SHA-256 digests in tests/ucd.py.

Run from the repository root with RATTLE, RATTLE_CHECKOUT and a disk-backed
CASCABEL_SCRATCH set. Supply a populated directory for offline checks or
fetch the two official files as follows.

```sh
set -eu
export UNICODE_UCD_DIR=$(mktemp -d "$CASCABEL_SCRATCH/ucd.XXXXXXXX")
for name in NormalizationTest.txt CaseFolding.txt; do
    curl -fsSL "https://www.unicode.org/Public/15.0.0/ucd/$name" -o "$UNICODE_UCD_DIR/$name"
done
bash unicode/check-with-rattle.sh
```

With UNICODE_UCD_DIR unset the script reports the independent check as
skipped. The Python comparison still runs. The independent fold check
uses statuses C and F for default full folding. Locale-specific Turkic
mappings and simple-only alternatives are excluded.

## Migrating persisted keys

Record the Unicode version, transform order, whitespace rule and application
policy revision alongside the comparison key. Preserve original display
strings. Python whitespace includes the four information separators
U+001C through U+001F beyond the Unicode White_Space property. No transform
here trims input implicitly.

Build new keys from the original text in a separate versioned column or
index. Keep the old lookup authoritative while writing both versions.
Inspect collisions, newly reserved keys and length changes. Stop on missing
originals or unresolved conflicts. Verify a complete backfill including
concurrent writes and enforce the new uniqueness constraint before switching
readers together. Retain the old index and dual writes through the rollback
window. Retire the old version only after all clients and writers agree.
