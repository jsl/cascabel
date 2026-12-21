# Unicode adapter (15.0.0 default, 18.0.0 opt-in)

Use this when a Rattle service must reproduce another system's Unicode
comparison keys. Keep the original display string. Define application
validation, length limits, reserved words and confusable mappings separately.

Generate into an empty disk-backed output directory with CPython 3.12
and unicodedata 15.0.0. Verify the table checksums before compiling.

```sh
out=$(mktemp -d "$CASCABEL_SCRATCH/unicode.XXXXXXXX")
python3 unicode/generate.py "$out"
(cd "$out" && sha256sum -c "$OLDPWD/unicode/tests/data.sha256" \
    && sha256sum -c "$OLDPWD/unicode/tests/data-extra.sha256")
```

`tests/data.sha256` pins the five tables of the first version (props, pairs,
nfkd, fold, values), which are unchanged. `tests/data-extra.sha256` pins the
three tables added later (nfd, nfd_values, digits). The output directory holds
`lib.rs`, the eight tables and `LICENSE-UNICODE`. The opt-in grapheme step
adds `grapheme.rs` and `grapheme.txt` (see Grapheme clusters), the opt-in word
step adds `word.rs` and `word.txt` (see Word boundaries), and the opt-in
NFKC_Casefold step adds `nfkc_cf.txt` and `nfkc_cf_values.txt` (see Caseless
matching).

The tables and `UNICODE_VERSION` are Unicode 15.0.0. Another version is
built only explicitly, from its official files (see Unicode versions).

Pass `cascabel_unicode=$out/lib.rs,core,std` to the Rattle build and add
`cascabel_unicode` to the consuming crate's dependencies. Python is only
used to generate data and run the comparison. No generated tables are
committed. Include LICENSE-UNICODE with distributed tables and builds.
The adapter and generated tables are licensed under
`(MIT OR Apache-2.0) AND Unicode-3.0`; the plain-Rattle helper crate
`unicode/proved/` holds no Unicode tables and is licensed under
`MIT OR Apache-2.0`.
[SHED-RECIPE.md](SHED-RECIPE.md) covers regenerating, verifying and shipping
the tables.

## Framework-independent core

`src/lib.rs` depends only on Rattle's `core` and `std` and names no Cascabel
crate. `check-with-rattle.sh` fails if the generated `lib.rs` contains
`use cascabel…` or `extern crate cascabel…`. The consumer chooses the crate
name. Cascabel builds it as `cascabel_unicode`, and those builds are
unchanged.

### Neutral import demonstration

`demo/neutral.rs` is a consumer outside Cascabel. It imports the same
generated `lib.rs` under the crate name `unicode_core`, with `core` and `std`
as its only dependencies:

```rust
use unicode_core::{bounded, decimal_digit_value, nfc, Limits, Transform};
```

For each line of standard input it prints three fields:

- the NFC form;
- the bounded NFKC-then-casefold key, with limits of 256 input and 256 output
  bytes, or the refusal;
- each scalar's decimal digit value.

`demo/build.sh` builds it with `unicode_core=$out/lib.rs,core,std`, the same
file as `cascabel_unicode`. It compares the output on `demo/sample.txt` with
`demo/expect.py` (CPython). The last two sample lines are refused with
`OutputTooLong` and `InputTooLong`.

```sh
bash unicode/demo/build.sh "$out"   # $out from generate.py above
```

### Calling the proved helpers (opt-in)

The plain-Rattle crate `unicode_bounds` (`unicode/proved/`) holds 2 `pub struct`
(`GraphemeCursor`, `WordCursor`), 60 `pub fn`, and 2 internal `fn`
(`continues`, `word_lookahead_from`) — all 62 functions `#[total]` — with
checked AnTT proofs across 15 proof modules (10 declarative) in
`//unicode/proved:unicode_bounds` (zero axioms, zero holes, zero unproved
modules; see [PROOF-STATUS.md](PROOF-STATUS.md)). It depends only on `core`
and `std` and holds no Unicode tables.

By default nothing changes for consumers: `lib.rs`, `grapheme.rs`, and
`word.rs` each keep standalone unproved copies so their single-file builds
need only `core` and `std`. To make any of the three crates call the proved
functions from `unicode_bounds` instead, pass `--feature CRATE/unicode_bounds`
and add `unicode_bounds` to that crate's dependencies (`L` is
`$RATTLE_CHECKOUT/library`):

1. **Normalization / adapter (`cascabel_unicode`, 14 helpers imported):**
   `ascii_digit_value_of_scalar`, `digit_in_run`, `fits`,
   `floor_record_start` (calls `lex_le_at` transitively), `in_inclusive_range`
   (under `nfkc_casefold`), `decomposed_fits_output_limit`, `bounded_add`,
   `bounded_emit_bytes`, `utf8_scalar_len`, `compose_can_try`,
   `compose_next_last`, `hangul_compose`, `hangul_decomposed_len`, and
   `hangul_decompose` (13 called unconditionally under `unicode_bounds`, plus
   `in_inclusive_range` under `nfkc_casefold`).

   ```sh
   "$RATTLE" build --unproved --crate-name unicode_check --output "$out/unicode_check_linked" \
       --feature cascabel_unicode/unicode_bounds \
       --library-crates core,os,access,heap,global,alloc,std \
       core="$L/core/src/lib.rt" os="$L/os/src/lib.rt,core" access="$L/access/src/lib.rt,core,os" \
       heap="$L/heap/src/lib.rt,core,access,os" global="$L/global/src/lib.rt,core" \
       alloc="$L/alloc/src/lib.rt,core,global" std="$L/std/src/lib.rt,core,access,alloc,global,heap,os" \
       "unicode_bounds=unicode/proved/src/lib.rt,core,std" \
       "cascabel_unicode=$out/lib.rs,core,std,unicode_bounds" \
       "unicode_check=unicode/tests/main.rs,core,std,cascabel_unicode,unicode_bounds"
   ```

2. **Grapheme clusters (`cascabel_unicode_grapheme`, 17 items linked):**
   `is_utf8_continuation`, `scalar_start`, `next_scalar_boundary`,
   `pair_joins`, `conjunct_step`, `conjunct_joins`, `pictographic_step`,
   `pictographic_joins`, `regional_step`, `regional_joins`,
   `grapheme_joins`, `GraphemeCursor`, `grapheme_cursor_new`,
   `grapheme_cursor_from`, `grapheme_cursor_start_step`,
   `grapheme_cursor_feed`, and `grapheme_cursor_eof`. Under `unicode_bounds`,
   `GraphemeBoundaries<'a>` stores and drives `unicode_bounds::GraphemeCursor`
   directly (and `grapheme_boundaries_from` uses `grapheme_cursor_from`).

   ```sh
   "$RATTLE" build --unproved --crate-name grapheme_check --output "$out/grapheme_check_linked" \
       --feature cascabel_unicode_grapheme/unicode_bounds \
       --library-crates core,os,access,heap,global,alloc,std \
       core="$L/core/src/lib.rt" os="$L/os/src/lib.rt,core" access="$L/access/src/lib.rt,core,os" \
       heap="$L/heap/src/lib.rt,core,access,os" global="$L/global/src/lib.rt,core" \
       alloc="$L/alloc/src/lib.rt,core,global" std="$L/std/src/lib.rt,core,access,alloc,global,heap,os" \
       "unicode_bounds=unicode/proved/src/lib.rt,core,std" \
       "cascabel_unicode_grapheme=$out/grapheme.rs,core,std,unicode_bounds" \
       "grapheme_check=unicode/tests/grapheme.rs,core,std,cascabel_unicode_grapheme,unicode_bounds"
   ```

3. **Word boundaries (`cascabel_unicode_word`, 18 items linked):**
   `is_utf8_continuation`, `scalar_start`, `next_scalar_boundary`,
   `word_is_ignorable`, `word_is_hard`, `word_advance_left`,
   `word_advance_left2`, `word_advance_odd_ri`, `word_breaks_locally`,
   `word_needs_lookahead`, `word_breaks_context`, `WordCursor`,
   `word_cursor_new`, `word_cursor_from`, `word_cursor_start_step`,
   `word_cursor_needs_lookahead`, `word_cursor_feed`, and `word_cursor_eof`
   (`is_utf8_continuation` and `word_is_hard` are called transitively via
   `scalar_start`, `next_scalar_boundary`, and `word_advance_*`, and exposed in
   `test_bridge`). Under `unicode_bounds`, `WordBoundaries<'a>` stores and
   drives `unicode_bounds::WordCursor` directly (and `word_boundaries_from`
   uses `word_cursor_from`).

   ```sh
   "$RATTLE" build --unproved --crate-name word_check --output "$out/word_check_linked" \
       --feature cascabel_unicode_word/unicode_bounds \
       --library-crates core,os,access,heap,global,alloc,std \
       core="$L/core/src/lib.rt" os="$L/os/src/lib.rt,core" access="$L/access/src/lib.rt,core,os" \
       heap="$L/heap/src/lib.rt,core,access,os" global="$L/global/src/lib.rt,core" \
       alloc="$L/alloc/src/lib.rt,core,global" std="$L/std/src/lib.rt,core,access,alloc,global,heap,os" \
       "unicode_bounds=unicode/proved/src/lib.rt,core,std" \
       "cascabel_unicode_word=$out/word.rs,core,std,unicode_bounds" \
       "word_check=unicode/tests/word.rs,core,std,cascabel_unicode_word,unicode_bounds"
   ```

For each crate, enabling `unicode_bounds` without adding `unicode_bounds` to
its dependencies fails with "nothing named `unicode_bounds` is in scope".
What opting in costs: one more source file (`proved/src/lib.rt`, std only, no
table), one more crate in the build line, and the feature flag. The public
API and its outputs match the default standalone build. An unproved build
like the ones above checks no proof: the called helpers are the same source
that the verified build of `//unicode/proved:unicode_bounds` proves, while
the Rust-dialect adapter/scanner/cursor code that calls them remains unproved
(see [PROOF-STATUS.md](PROOF-STATUS.md)).

**Differential bridge tests and live bypass controls.** Each crate also has
a test-only feature, `test_bridge` (do not enable in consumer builds), that
exposes the helpers the build actually executes so the three bridge binaries
can compare default standalone fallback copies with `unicode_bounds` (and
with sequence-level reference functions):

- `tests/bridge.rs` (`cascabel_unicode`): compares the standalone copies of
  the adapter helpers with `unicode_bounds`.
- `tests/grapheme_bridge.rs` (`cascabel_unicode_grapheme`): compares all
  standalone grapheme copies on every input (132,096 + ≥67,600 comparisons),
  all 262,144 `(state, value)` combinations of `advance` and `joins` (all
  four state fields), and ≥200,000 pseudo-random texts against the proved
  sequence functions (`conjunct_joins_after`, `pictographic_joins_after`,
  `regional_joins_after`, `grapheme_joins_after`) and
  `collect_grapheme_boundaries` (plus the empty text `""`).
- `tests/word_bridge.rs` (`cascabel_unicode_word`): compares all standalone
  word copies on every input (372,676 comparisons) and ≥50,000 pseudo-random
  texts against the proved sequence functions (`word_lookahead`,
  `word_ri_joins_after`, `first_word_break_offset`) and
  `collect_word_boundaries` (plus the empty text `""`).

Each bridge refuses to run on a `unicode_bounds`-linked build (because the
copies are replaced by `unicode_bounds`, so it would compare `unicode_bounds`
with itself). Agreement in a bridge test is NOT proof transfer. To verify
that the linked builds actually execute `unicode_bounds` rather than
silently falling back to their copies, `tests/planted.py` provides three live
bypass controls totaling **24 plants** that mutate a scratch copy of
`unicode/proved/src/lib.rt` and require the linked builds to catch the fault
(while the default standalone build stays unaffected):

- `python3 -I unicode/tests/planted.py --lib-linked-control DIR OUT` (6 plants)
- `python3 -I unicode/tests/planted.py --grapheme-linked-control DIR OUT` (10 plants)
- `python3 -I unicode/tests/planted.py --word-linked-control DIR OUT` (8 plants)

`check-with-rattle.sh` runs all three linked builds, all three bridge tests,
and all three live bypass controls for 15.0.0 (and grapheme/word for 18.0.0
when `UNICODE_UPGRADE_UCD_DIR` is set).

## Transforms

The first five functions below and the `checked_*` functions further down are
the original API. Their signatures and outputs are unchanged.

- `nfkc(text: &str) -> String` performs compatibility decomposition,
  canonical ordering and canonical composition, including Hangul.
- `nfkc_then_casefold(text: &str) -> String` applies default full case
  folding to that result, matching Python's `normalize("NFKC", s).casefold()`.
  This preserves default ignorables and performs no extra normalization pass.
- `casefold(text: &str) -> String` is default full case folding alone, with
  no normalization.
- `is_other(ch: char) -> bool` tests general category C on Unicode scalar
  values.
- `is_python_whitespace(ch: char) -> bool` follows Python's str.isspace
  semantics, including U+001C through U+001F.
- `nfc(text: &str) -> String` (new) is Normalization Form C per UAX #15:
  canonical decomposition, canonical ordering and canonical composition,
  including Hangul. It matches Python's `normalize("NFC", s)`.
- `nfd` and `nfkd` (new) are Normalization Forms D and KD, and the caseless
  matching functions (new) implement D144 to D147 of the Unicode Standard;
  see Caseless matching. `nfkc_then_casefold` is none of those relations.

### NFC and NFKC

NFC uses canonical mappings only and keeps compatibility characters as they
are. NFC leaves `ﬁ` (U+FB01), `①` (U+2460), fullwidth forms and U+FDFA
unchanged. NFKC maps them to `fi`, `1`, the ASCII forms and an 18-scalar
phrase. Use NFC to compare canonically equivalent text without changing its
meaning, for example `é` written as U+00E9 or as `e` U+0301. Use NFKC, or
NFKC-then-casefold, only for keys that should also merge compatibility
variants.

Neither form recomposes composition exclusions (U+0915 U+093C never becomes
U+0958), singletons or non-starter decompositions. Both put combining marks in
canonical order and keep the input order of marks with equal class. `nfc` uses
only the canonical decomposition tables (nfd, nfd_values). Existing keys are
not renormalized: the NFKC functions return what they returned before.

## Decimal digit values

- `decimal_digit_value(ch: char) -> Option<u8>` returns the Unicode decimal
  digit value, 0..=9, for a scalar of general category Nd. Every other scalar
  gives `None`. It covers all 680 Nd scalars of Unicode 15.0.0, which form 68
  runs of ten. For example, `٣` U+0663 gives 3, `۴` U+06F4 gives 4 and `９`
  U+FF19 gives 9. Other numeric characters have no value: superscripts (`²`),
  fractions (`½`), Roman numerals (`Ⅻ`), circled digits (`①`) and CJK
  numerals (`三`, `〇`).
- `ascii_decimal_digit_value(ch: char) -> Option<u8>` is the explicit
  ASCII-only alternative: only `0`..`9` (U+0030..U+0039) have a value.

Both look at one scalar at a time. Neither parses a number, accepts or rejects
mixed scripts, or applies any scoring or validation policy. A caller that
wants digits from one script only, or ASCII digits only, decides that itself.

## Input limits

Use checked_nfkc(text, max_bytes) or checked_nfkc_then_casefold(text, max_bytes)
on untrusted input:

```rust
pub struct InputTooLarge;
pub fn checked_nfkc(text: &str, max_bytes: usize) -> Result<String, InputTooLarge>;
pub fn checked_nfkc_then_casefold(text: &str, max_bytes: usize) -> Result<String, InputTooLarge>;
```

Both reject UTF-8 byte lengths above the supplied inclusive
maximum with InputTooLarge before decomposition or allocation. Empty input is
valid with a zero limit. Set the limit at the application boundary. A scalar
can occupy four bytes, and normalization and folding can expand output.
The budget covers input only: `checked_nfkc("\u{fdfa}", 3)` still returns the
33-byte expansion. The unchecked transforms and casefold(text)
require separately bounded input. They allocate in proportion
to decomposed length, sorting each run of combining marks. They do not
provide locale tailoring, identifier authorization or spoof detection.
Pin the Unicode version for both sides of a migration. A version change
requires rechecking persisted keys for collisions before deployment.

### Bounded transforms (opt-in)

To limit the output and the intermediate allocation as well, use the bounded
API:

```rust
pub enum Transform { Nfc, Nfkc, NfkcThenCasefold, Casefold }
pub struct Limits { pub max_input_bytes: usize, pub max_output_bytes: usize }
pub enum BoundedError { InputTooLong, InvalidUtf8 { valid_up_to: usize }, OutputTooLong }
pub const MAX_SCALARS_PER_INPUT_BYTE: usize = 6;
pub fn bounded(transform: Transform, text: &str, limits: Limits) -> Result<String, BoundedError>;
pub fn bounded_utf8(transform: Transform, bytes: &[u8], limits: Limits) -> Result<String, BoundedError>;
```

Each `Transform` gives exactly the output of the unbounded function of the
same name. Both limits are inclusive UTF-8 byte counts: an output of exactly
`max_output_bytes` is accepted, and one byte more is refused.

- **Input limit.** Checked first. Over the limit, the call returns
  `InputTooLong` before reading the text, and nothing is allocated.
- **UTF-8 (`bounded_utf8` only).** Checked second with `std::str::from_utf8`,
  without allocating. Invalid bytes give `InvalidUtf8 { valid_up_to }`, where
  `valid_up_to` is the length of the valid prefix. This covers a scalar cut
  off at the end, an overlong form, a surrogate and a value above U+10FFFF.
- **Output limit before the scratch.** A normalizing transform first counts
  D, the number of decomposed scalars, without allocating. If D is more than
  4 × `max_output_bytes`, it returns `OutputTooLong` before any scratch
  exists. Such an output cannot fit: each output scalar is composed from at
  most 4 decomposed scalars and takes at least one byte, and case folding
  never removes a scalar. `generate.py` refuses data that breaks either fact.
  This check never refuses an output that fits.
- **Intermediate allocation.** Otherwise the transform allocates one scratch
  vector of exactly D entries of 16 bytes.
  - D ≤ `MAX_SCALARS_PER_INPUT_BYTE` × `max_input_bytes`, so the scratch is at
    most 96 × `max_input_bytes` bytes.
  - D ≤ 4 × `max_output_bytes`, so the scratch is also at most 64 ×
    `max_output_bytes` bytes. The smaller of the two bounds applies.
  - U+FDFA reaches the input bound: 3 input bytes, 18 scalars under NFKD.
  - `generate.py` refuses data in which any scalar decomposes to more than 6
    scalars per UTF-8 byte, under NFD or NFKD.
  - `Casefold` and ASCII input need no scratch.
- **Output limit.** The output length is computed and checked before the
  output is allocated. The output is then allocated once, at exactly that
  length.
- **Refusal.** Any error returns no partial output, and the scratch is freed.

The bound is documented and tested, not proved (see PROOF-STATUS.md). There is
no separate scratch limit: the scratch follows from the two byte limits as
above. `tests/alloc.py` measures peak RSS of these refusals on a 1 MiB
U+FDFA input, each against a bound from the formula above plus a 16 MiB RSS
margin:

- input one byte over the limit, and invalid UTF-8: bound 0;
- output limits 0 and 65,536 for every transform: bound 64 × the limit (0
  and 4,096 KiB). On this input all of them are refused by the early check,
  before any scratch, and their peaks stayed at the floor;
- per normalizing transform, an output limit of ceil(D / 4) − 1, the largest
  limit the early check (D > 4 × the limit) refuses: bound 0, as it must be
  refused before any scratch. A looser check, for example 5 decomposed
  scalars per output byte instead of 4, lets Nfkc and NfkcThenCasefold
  allocate their scratch here (16 × 6,291,450 B, about 96 MiB), far above
  the margin; `tests/planted.py` plants exactly that bug and requires this
  test to fail. The Nfc scratch on this input (5,461 KiB) is below the
  margin, so the Nfc edge case cannot see a looser check;
- per normalizing transform, an output limit of ceil(D / 4), which passes the
  early check: the refusal comes only when the output length is checked,
  after the scratch exists. Its peak must be at most 64 × the limit above the
  floor (plus the margin) and at least the computed scratch, 16 × D bytes,
  less the margin, so a library that refused it before allocating would
  fail. That lower bound is below zero for Nfc (scratch 5,461 KiB), so it
  only checks Nfkc and NfkcThenCasefold (98,304 KiB).

Peak memory is the child's own VmHWM from `/proc/self/status`, which starts
at zero at exec. `ru_maxrss` from `wait4` would also carry the measuring
Python's peak at fork (about 11 MiB), hiding anything smaller.

The observed peaks above the floor, in KiB, per check run (one run of three
measurements each):

| Run | early and edge refusals | late Nfc | late Nfkc, NfkcThenCasefold |
| --- | --- | --- | --- |
| three runs before the edge cases were added | −8 to +8 | 5,460–5,468 | 97,704–97,960 |
| two runs with the edge cases (commits e1a37c2 and 9c64a0f) | −4 to +4 | 5,464 | 97,440–97,956 |

The computed scratch is 16 × 349,525 B = 5,461 KiB for Nfc and 98,304 KiB
for Nfkc and NfkcThenCasefold; the observed late peaks sit up to about 900 KiB
below the latter because the scratch reuses pages already resident.

Checked by hand: a generated `lib.rs` with the early check disabled fails the
test, both output-limit cases peaking over 103,000 KiB above the floor. With
`python3 -I unicode/tests/alloc.py "$out/unicode_check" 3495253` (10,485,759
bytes, as in the review; it needs about 1 GB free), every case passed too: the early refusals stayed
within 4 KiB of the floor, late Nfc rose 54,616 KiB (bound 54,613 KiB plus
the margin) and late Nfkc 982,696 KiB (bound 983,040 KiB).

Only these refusals are tested. A refusal after the early check still
allocates the scratch. RSS cannot see allocations much below the margin, so
the claim that nothing at all is allocated before the input check rests on
reading `src/lib.rs`. `bounded` with `Casefold` measures the folded length first and
then writes the output, so it folds twice.

## Caseless matching

The Unicode Standard defines four case-insensitive comparisons in chapter 3,
section 3.13 (Default Case Algorithms), definitions D144 to D147. Each is
here as its own operation, with a key function and an equality predicate.
The definitions below are quoted from the Unicode 15.0.0 core specification
(`https://www.unicode.org/versions/Unicode15.0.0/ch03.pdf`, SHA-256
`cca252ce22090e0825d20621de504070636d9fe1bb5ba5d4271c9b7281635030` as fetched
on 2026-12-20):

| | Match of X and Y when | Key here |
| --- | --- | --- |
| D144 default | toCasefold(X) = toCasefold(Y) | `default_caseless_key` (= `casefold`), not normalized |
| D145 canonical | NFD(toCasefold(NFD(X))) = NFD(toCasefold(NFD(Y))) | `canonical_caseless_key`, decomposed (NFD) |
| D146 compatibility | NFKD(toCasefold(NFKD(toCasefold(NFD(X))))) = the same of Y | `compatibility_caseless_key`, decomposed (NFKD) |
| D147 identifier | toNFKC_Casefold(NFD(X)) = toNFKC_Casefold(NFD(Y)) | `identifier_caseless_key`, composed (NFC); opt-in |

toCasefold (R4) maps each character to its Case_Folding value: the mappings
of status C and F in CaseFolding.txt (full folding, no Turkic T mappings).
toNFKC_Casefold (R5) maps each character to its NFKC_Casefold value (property
NFKC_CF of DerivedNormalizationProps.txt, which also removes
Default_Ignorable_Code_Point characters) and then normalizes to NFC. Every
key is computed literally from its definition, including the inner NFD: NFD
puts combining marks in canonical order before folding, and folding can turn
a mark into a starter (U+0345 COMBINING GREEK YPOGEGRAMMENI, class 240, folds
to U+03B9, class 0), which changes where later marks may move.

There is no locale tailoring (Turkic dotted and dotless i, Lithuanian), no
simple-only folding, no collation or ordering, no substring search, no
confusable or spoof detection and no identifier authorization: those are the
caller's policy. Under the untailored default, `İ` (U+0130) matches `i`
U+0307 but not `i`, and `ı` (U+0131) matches only itself.

### API

```rust
pub fn nfd(text: &str) -> String;
pub fn nfkd(text: &str) -> String;

pub fn default_caseless_key(text: &str) -> String;
pub fn default_caseless_match(first: &str, second: &str) -> bool;
pub fn canonical_caseless_key(text: &str) -> String;
pub fn canonical_caseless_match(first: &str, second: &str) -> bool;
pub fn compatibility_caseless_key(text: &str) -> String;
pub fn compatibility_caseless_match(first: &str, second: &str) -> bool;

pub enum CaselessMatch { Default, Canonical, Compatibility }
pub enum Operand { First, Second }
pub struct CaselessMatchError { pub operand: Operand, pub error: BoundedError }
pub fn bounded_caseless_key(kind: CaselessMatch, text: &str, limits: Limits) -> Result<String, BoundedError>;
pub fn bounded_caseless_key_utf8(kind: CaselessMatch, bytes: &[u8], limits: Limits) -> Result<String, BoundedError>;
pub fn bounded_caseless_match(kind: CaselessMatch, first: &str, second: &str, limits: Limits)
    -> Result<bool, CaselessMatchError>;
pub fn bounded_caseless_match_utf8(kind: CaselessMatch, first: &[u8], second: &[u8], limits: Limits)
    -> Result<bool, CaselessMatchError>;

// Only with the feature `nfkc_casefold` and the tables of generate_nfkc_casefold.py:
pub fn identifier_caseless_key(text: &str) -> String;
pub fn identifier_caseless_match(first: &str, second: &str) -> bool;
pub fn bounded_identifier_caseless_key(text: &str, limits: Limits) -> Result<String, BoundedError>;
pub fn bounded_identifier_caseless_key_utf8(bytes: &[u8], limits: Limits) -> Result<String, BoundedError>;
pub fn bounded_identifier_caseless_match(first: &str, second: &str, limits: Limits)
    -> Result<bool, CaselessMatchError>;
pub fn bounded_identifier_caseless_match_utf8(first: &[u8], second: &[u8], limits: Limits)
    -> Result<bool, CaselessMatchError>;
```

`nfd` and `nfkd` are Normalization Forms D and KD of UAX #15
(decomposition and canonical ordering, no composition). For every key
function, `x` and `y` match exactly when their keys are equal; the tests
check this on every tested pair. Nothing else changed: `Transform`,
`BoundedError` and every existing function keep their variants, signatures
and outputs, and the new operations only read the existing tables (D147 also
reads its own opt-in table).

### How they differ from each other and from `nfkc_then_casefold`

`nfkc_then_casefold` is Python's `normalize("NFKC", s).casefold()`: NFKC
first, then one folding, with no normalization after it. It is none of the
four relations and keeps its name and behaviour. Its result is composed but
not necessarily normalized, it keeps default ignorables, and it has no inner
NFD.

| X | Y | D144 | D145 | D146 | D147 | `nfkc_then_casefold` equal |
| --- | --- | --- | --- | --- | --- | --- |
| `ß` U+00DF | `ss` | yes | yes | yes | yes | yes |
| `ẞ` U+1E9E | `ß` U+00DF | yes | yes | yes | yes | yes |
| `ΣΑΣ` | `σας` (final sigma) | yes | yes | yes | yes | yes |
| `Å` U+00C5 | `A` U+030A | no | yes | yes | yes | yes |
| `각` U+AC01 | U+1100 U+1161 U+11A8 | no | yes | yes | yes | yes |
| `Ａ` U+FF21 | `a` | no | no | yes | yes | yes |
| `㎒` U+3392 | `MHz` | no | no | yes | yes | yes |
| `①` U+2460 | `1` | no | no | yes | yes | yes |
| `a` U+00AD `b` | `ab` | no | no | no | yes | no |
| U+0345 U+0313 | U+03B9 U+0313 | yes | no | no | no | no |
| `a` U+0345 U+0301 | `a` U+03B9 U+0301 | yes | no | no | no | no |
| `Ϋ` U+0301 (U+03AB U+0301) | `ΰ` U+03B0 | no | yes | yes | yes | no |
| `S` `Ś` (U+0053 U+015A) | `ẞ` U+0301 | no | yes | yes | yes | no |
| `Ω` `ῖ` (U+03A9 U+1FD6) | `ῼ` U+0342 (U+1FFC U+0342) | yes | no | no | no | yes |
| `İ` U+0130 | `i` | no | no | no | no | no |
| `İ` U+0130 | `i` U+0307 | yes | yes | yes | yes | yes |
| `ı` U+0131 | `i` | no | no | no | no | no |
| U+1F80 U+FF9E | U+03B1 U+0313 U+03B9 U+3099 | no | no | yes | yes | yes |
| U+1F80 U+FF9E | U+1F80 U+3099 | no | no | no | no | yes |
| U+037A U+1ACB | U+0020 U+1ACB U+0345 | no | no | yes | no | yes |

Every row is in `tests/caseless.rs` (`PAIRS`), with values from the
independent reference (`tests/caseless_reference.py`); `tests/caseless_ucd.py`
checks the same strings against it again. The rows from U+0345 U+0313 down
were found by searching the official data for pairs on which the relations
disagree, not constructed by hand. What they show:

- **D144 does not imply D145.** U+0345 U+0313 and U+03B9 U+0313 fold to the
  same string, but NFD first moves U+0313 (class 230) before U+0345 (class
  240), and after folding U+03B9 is a starter, so the D145 keys are
  U+0313 U+03B9 and U+03B9 U+0313. The independent test found 166 such
  ordered pairs in its sample (run on commit 37d3df9). D145 does imply D146: the D146 key is
  NFKD(toCasefold(NFKD(K))) of the D145 key K, so equal D145 keys give equal
  D146 keys (checked on every tested pair).
- **Python's key is not a canonical caseless key.** For U+03AB U+0301 against
  U+03B0, NFKC leaves the first as is and folding gives U+03CB U+0301, while
  U+03B0 folds to U+03C5 U+0308 U+0301: canonically equivalent, so D145 to
  D147 match, but the Python keys differ. The same happens with `S` `Ś`
  against `ẞ` U+0301 (`sś` against `ss` U+0301). The other way round, `Ω`
  `ῖ` and `ῼ` U+0342 have equal Python keys but differ under D145 to D147
  because of U+0345 inside U+1FFC.
- **Why D146 folds twice.** In U+1F80 U+FF9E, NFD gives U+03B1 U+0313
  U+0345 U+FF9E; the first folding turns U+0345 into the starter U+03B9
  before NFKD turns the halfwidth U+FF9E into U+3099 (class 8), so U+3099
  stays after the iota: the D146 key is U+03B1 U+0313 U+03B9 U+3099. Without
  the first folding, U+3099 would move before U+0313 and U+0345, and the
  string would match U+1F80 U+3099 instead (the two U+1F80 rows above). A
  review's search of strings built from the official data found only two
  such strings (U+1F80 U+FF9E and U+1FA3 U+FF9E), so the tests name U+1F80
  U+FF9E rather than rely on sampling.
- **D146 does not imply D147.** D147 removes default ignorables (U+00AD,
  U+200B, ...), so it equates strings D146 keeps apart; but the converse
  fails too. U+037A GREEK YPOGEGRAMMENI is U+0020 U+0345 under NFKD and
  U+0020 U+03B9 under NFKC_Casefold (DerivedNormalizationProps.txt). In
  U+037A U+1ACB the mark U+1ACB (class 230) therefore stays before the iota
  in the D146 key (U+0020 U+1ACB U+03B9, as for U+0020 U+1ACB U+0345) but
  after it in the D147 key (U+0020 U+03B9 U+1ACB): the pair matches under
  D146 and not under D147. `tests/caseless_ucd.py --identifier` must find
  this pair and counts the others in its sample (4 ordered pairs in the run
  on commit 37d3df9, the known pair and its reverse among them).
- On single scalars, D146 and `nfkc_then_casefold` group all scalars the
  same way; they differ only on sequences such as the ones above.

The key forms differ too: D145 and D146 keys are decomposed, D147 keys and
Python's are composed, and D144 keys are not normalized at all. Keys of
different relations, or of a relation and `nfkc_then_casefold`, are not
interchangeable; persist the relation's name with the key.

### Bounded forms

The bounded functions take the existing `Limits` and `BoundedError`.
`bounded_caseless_key` gives exactly the key of the unbounded function for
its kind, and the bytes entry points reject invalid UTF-8 the way
`bounded_utf8` does.

- **Key, order of checks.** Input length first (nothing read). Then, for
  Default, Canonical and Compatibility, the exact UTF-8 length of the key is
  measured by streaming its scalars without allocating: a key's scalars are
  the same multiset whatever the order, so their count and length are known
  before canonical ordering. Over `max_output_bytes`, the call returns
  `OutputTooLong` having allocated nothing. Only then are the stage vectors
  and the output (once, at its exact length) allocated.
- **Key, allocation.** 16 bytes per entry of each stage vector. Canonical
  keeps the NFD of the input (D1 entries) and the key's vector (D2); Compatibility
  at most two of its three stages (D1 ≤ D3 ≤ D5). Folding never removes a
  scalar and decomposition never shrinks, so every stage is at most the
  key's scalar count, which is at most `max_output_bytes`: scratch at most
  32 × `max_output_bytes`. Stage counts are sums over the input's scalars,
  and `tests/caseless_ucd.py` checks the largest per-scalar ratio over all
  scalars (1.5 key scalars per input byte for D145, 6 for D146, U+FDFA), so
  each stage also has at most `MAX_SCALARS_PER_INPUT_BYTE` ×
  `max_input_bytes` entries. Default and ASCII input need no scratch.
- **Identifier key.** Its length is only known after composition. The
  decomposed count D of the key is computed without allocating, and the call
  is refused before any scratch when ceil(D / 4) exceeds `max_output_bytes`
  (a composed scalar stands for at most 4 decomposed ones; measured by
  `tests/caseless_alloc.py --identifier`, below); then the NFD
  scratch (D1 ≤ 6 × `max_input_bytes`) and the key's vector (D ≤ 4 ×
  `max_output_bytes`) are allocated and the composed length is checked before
  the output. So an identifier refusal after the early check has allocated
  the scratch. D can be 0 for a non-empty input (only default ignorables), so
  a zero output limit can succeed.
- **Match.** `limits` apply to each argument and its key separately. Order:
  input length of the first, then of the second; then (bytes entry points)
  validity of the first, then of the second; then the key length of the
  first, then of the second. The error names the operand. A result is `Ok`
  only when both keys fit, and is then exactly whether they are equal.

What a predicate allocates (unbounded and bounded alike):

- `default_caseless_match` and Default: nothing; the two foldings are
  compared scalar by scalar as they are produced.
- Canonical and Compatibility: nothing for two ASCII strings (ASCII
  case-insensitive equality, which equals the keys' equality because
  folding maps exactly A..Z within ASCII and no ASCII scalar decomposes,
  checked on every scalar), and nothing when the keys' scalar counts differ
  (counted by streaming); otherwise both keys' stage vectors, never an output
  string.
- Identifier: nothing for two ASCII strings (compared mapping by mapping) and
  nothing when the decomposed counts differ (equal NFC forms have equal NFD
  forms) in the unbounded predicate. The bounded identifier match builds both
  keys whenever both early checks pass, because its result is `Ok` only when
  both composed keys fit.

`tests/caseless_alloc.py` measures peak RSS (VmHWM) of bounded calls on
about 1 MiB of input (U+1F82 for Canonical, U+FDFA otherwise), each against a
bound from the formula above plus the 16 MiB margin of `tests/alloc.py`: a
key refused at one byte under its exact length, and a match of keys with
unequal scalar counts, must stay at the floor; the same key at exactly its
length must reach its last stage's scratch (less the margin) and stay within
32 × `max_output_bytes` plus the output. Quoted from the check run on
commit 63c6b50 (floor 2,964 KiB):

| Case | Canonical | Default | Compatibility |
| --- | --- | --- | --- |
| early refusal, above floor | 0 KiB | −4 KiB | 0 KiB |
| unequal counts, above floor | 1,028 KiB | 1,028 KiB | 1,028 KiB |
| whole key, above floor | 46,428 KiB | 1,028 KiB | 201,372 KiB |

The 1,028 KiB of the unequal-count case is the test's own copy of the
1 MiB input (the second argument). `tests/planted.py` makes the bounded key
build its stage vectors before measuring the key, and requires this test to
catch it.

With `--identifier` (the build with the feature `nfkc_casefold`; the check
script runs it in step 6c) the test also measures the bounded identifier
forms on the same U+FDFA input, whose key has D = 18 decomposed scalars per
copy (D = 6,291,450): the key, and a match refusing its first or second
operand, at `max_output_bytes` = ceil(D / 4) − 1 = 1,572,862, the largest
limit the early check must refuse, must stay at the floor; the key at
ceil(D / 4) passes the early check and is refused only after composition, so
its peak must reach the NFD and key scratch, 16 × (D1 + D) bytes (103,765
KiB), less the margin, and stay within the documented 16 × (6 ×
`max_input_bytes` + 4 × `max_output_bytes`). In the check run on commit
37d3df9 (floor 3,144 KiB) the three early refusals were 0 KiB above the floor
and the late refusal 103,376 KiB. `tests/planted.py` removes the early check
from the key, removes it from the match, and loosens it by one byte, and
requires an early Identifier case to catch each (with both early checks
removed, the three early cases measured 103,380 to 103,636 KiB above the
floor).

### Identifier caseless matching (opt-in)

D147 needs NFKC_Casefold, which CPython's `unicodedata` does not have, so it
is opt-in like the grapheme crate. A consumer who does not use it generates
and builds exactly as before (no new step, file or dependency). To use it,
run one more step into the same output directory and enable the feature:

```sh
# $out from generate.py above; UNICODE_UCD_DIR holds DerivedNormalizationProps.txt (15.0.0).
python3 -I unicode/generate_nfkc_casefold.py "$out" "$UNICODE_UCD_DIR"
(cd "$out" && sha256sum -c "$OLDPWD/unicode/tests/data-nfkc-cf.sha256")
"$RATTLE" build --unproved --crate-name caseless_check --output "$out/caseless_check_identifier" \
    --feature cascabel_unicode/nfkc_casefold --feature caseless_check/nfkc_casefold \
    --library-crates core,os,access,heap,global,alloc,std \
    core="$L/core/src/lib.rt" os="$L/os/src/lib.rt,core" access="$L/access/src/lib.rt,core,os" \
    heap="$L/heap/src/lib.rt,core,access,os" global="$L/global/src/lib.rt,core" \
    alloc="$L/alloc/src/lib.rt,core,global" std="$L/std/src/lib.rt,core,access,alloc,global,heap,os" \
    "cascabel_unicode=$out/lib.rs,core,std" \
    "caseless_check=unicode/tests/caseless.rs,core,std,cascabel_unicode"
"$out/caseless_check_identifier" --tiny
```

(A consumer passes only `--feature CRATE/nfkc_casefold` for its own name of
the adapter crate; the second flag is the self-check's own.) The step reads
only DerivedNormalizationProps.txt, after checking the SHA-256 in
`versions/15.0.0/sources.sha256` and the version in its header, and writes
`nfkc_cf.txt` (6,091 ranges, 121,820 bytes) and `nfkc_cf_values.txt` (3,919
distinct mappings, 13,298 bytes), pinned in `tests/data-nfkc-cf.sha256`. It
refuses, writing nothing, when the input does not match its pin or the
output directory's `lib.rs` does not state `UNICODE_VERSION` 15.0.0 (so it
never pairs the 15.0.0 table with another version's tables);
`tests/nfkc_casefold_refusals.py` checks five such cases. It also writes
`LICENSE-UNICODE` (a copy of `unicode/LICENSE-UNICODE`) beside the tables,
so the derived data carries the Unicode license even in a directory where
generate.py's copy is missing; the same test checks that. Without the
feature the table is never read; with the feature and no table the build
fails. Because D147 applies NFD first, the NFKC_CF records of scalars that
have a canonical decomposition (for example U+212A KELVIN SIGN) are never
consulted; their decomposition's records are.

### Tests

- `tests/caseless.rs` (`caseless_check --tiny`, always): the keys of 28 hard
  cases (sharp s, capital sharp s, final sigma, U+0345, Turkic i, ligatures,
  Cherokee, Deseret, Adlam, reordering after folding, Hangul, fullwidth and
  other compatibility forms, default ignorables, D146's first folding with
  U+1F80 U+FF9E, and U+037A U+1ACB), the 36 pairs of `PAIRS` (including two
  pairs of ASCII strings, which take the ASCII fast path of every
  predicate), NFD and NFKD examples, and the bounded forms (exact limits,
  one byte under, order of checks, operands, invalid UTF-8).
- `tests/caseless_cpython.py` (always; shares the data source, so not
  independent): NFD, NFKD and the keys of D144 to D146, from the definitions
  with CPython's `unicodedata.normalize` and `str.casefold`, on every scalar
  and 20,023 strings; then the D144 to D146 predicates on 87,866 pairs (each
  string against its upper-, lower- and swapped-case forms and the next
  string, and seeded ASCII strings against case variants and one-character
  changes; 7,819 pairs of two ASCII strings) must equal the equality of
  CPython's keys. CPython has no NFKC_Casefold, so D147 is not checked
  here.
- `tests/caseless_ucd.py` (with UNICODE_UCD_DIR holding UnicodeData.txt,
  CaseFolding.txt, DerivedNormalizationProps.txt and NormalizationTest.txt):
  the independent reference `tests/caseless_reference.py`, written from the
  definitions, parses those files itself and never imports `unicodedata`. It
  first passes all 19,074 NormalizationTest.txt lines (NFC, NFD, NFKC, NFKD)
  and leaves the 1,095,035 scalars not in Part 1 unchanged. Then NFD, NFKD
  and all four keys must match it on all 1,112,064 scalars and 113,592
  strings: the 95,370 NormalizationTest.txt strings (whose NFD and NFKD must
  also equal columns 3 and 5), 85 hard cases and 18,137 seeded pseudo-random
  strings (case variants, NFD and NFKD forms and foldings of strings over the
  scalars that interact under folding, and over the scalars whose
  compatibility decomposition brings in a combining mark, such as U+FF9E and
  U+037A). On 347,257 pairs every predicate must equal the equality of the
  reference keys, and on the predicates' results each relation must be
  reflexive and symmetric, transitive on all 136,080 chosen triples, and
  D145 must imply D146; the known pairs showing that D144 does not imply
  D145, and (with D147) that D146 does not imply D147, must be found. Every
  one of those strings and pairs also goes through the bounded forms in
  `caseless_check`. Counts from the check run on commit 37d3df9.
- `tests/caseless_alloc.py` (always; with `--identifier` in step 6c): see
  Bounded forms.
- `tests/planted.py`: twelve caseless bugs (skipped inner ordering, no
  second folding in D146, no first folding in D146, a case-sensitive ASCII
  fast path in the D145 and in the D146 match, a prefix match, a wrong early
  count test, an output check one byte over, the wrong operand, an unchecked
  input length of the second operand, a dropped Hangul trailing consonant in
  the streaming decomposition, NFD with the compatibility table) and, when
  the NFKC_CF tables exist, four identifier bugs (ignorables kept, no NFC, a
  table record dropped, a D147 ASCII fast path without the mapping) must
  each fail `caseless_check --tiny`; one allocation bug, and with the NFKC_CF
  tables three identifier allocation bugs (no early check in the key, none
  in the match, a check one byte loose), must fail
  `tests/caseless_alloc.py`; three generator bugs (no digest check, no
  version check, no LICENSE-UNICODE) must fail
  `tests/nfkc_casefold_refusals.py`.

### Caseless measurements

`bench/bench_short_caseless.rs` and `bench/measure_short_caseless.py` time
one call per item on the short-input corpora of Short inputs (`ascii`,
`names`, `marks`, `mixed`; 256 items each, 2 to 403 bytes), with the timing
and memory reading of `measure_short.py`: 10 repetitions, 5 fresh processes
per mode, so 12,800 samples per cell, pooled p50 and p95, and the process's
own peak memory (VmHWM). `nfkc_casefold` (the existing
`nfkc_then_casefold`) is in the same run for comparison. Before timing,
every key mode's total output and every match mode's count is checked
against CPython's NFD, NFKD and `str.casefold` composed as in the
definitions (not the identifier modes: CPython has no NFKC_Casefold).

```sh
run_dir="$CASCABEL_SCRATCH/caseless-bench-$(date -u +%Y%m%dT%H%M%SZ)"   # new for every run
python3 -I unicode/bench/short_corpus.py "$run_dir/corpus"
python3 -I unicode/bench/measure_short_caseless.py unicode "$run_dir/run" \
    "$run_dir/corpus" 10 5 1 "$UNICODE_UCD_DIR"
```

One run, dev build, on a shared host with load average 12.8 at the start
and 12.7 at the end (so treat differences under about 20% as noise). Each
cell is p50 / p95 in ns, then VmHWM in KiB; `read` is the floor:

| Mode | ascii | names | marks | mixed |
| --- | --- | --- | --- | --- |
| read (VmHWM KiB) | 572 | 572 | 552 | 552 |
| `nfkc_casefold` | 3,937 / 23,304 (688) | 9,548 / 80,641 (3,036) | 15,298 / 103,454 (3,040) | 11,261 / 87,945 (992) |
| `default_key` | 3,747 / 22,201 (688) | 1,573 / 12,804 (692) | 2,625 / 17,392 (676) | 1,783 / 13,105 (676) |
| `canonical_key` | 3,818 / 22,652 (692) | 13,476 / 113,984 (2,932) | 21,641 / 145,143 (884) | 14,357 / 108,854 (2,920) |
| `compatibility_key` | 3,898 / 23,104 (688) | 22,432 / 190,518 (3,060) | 34,134 / 227,336 (1,012) | 27,271 / 209,463 (3,068) |
| `identifier_key` | 9,557 / 58,239 (3,044) | 22,362 / 187,862 (3,120) | 21,220 / 146,285 (3,124) | 18,645 / 146,615 (3,124) |
| `bounded_canonical_key` | 7,134 / 43,301 (688) | 18,625 / 158,347 (2,928) | 30,637 / 207,529 (884) | 20,789 / 158,628 (2,928) |
| `bounded_compatibility_key` | 7,574 / 46,236 (692) | 31,259 / 266,660 (3,056) | 44,203 / 307,647 (1,012) | 38,412 / 295,324 (3,068) |
| `default_match_self` | 7,605 / 46,257 (692) | 2,995 / 25,368 (692) | 4,979 / 33,623 (676) | 3,657 / 27,171 (676) |
| `canonical_match_self` | 50 / 91 (624) | 35,818 / 307,527 (2,960) | 62,988 / 432,421 (912) | 50,004 / 384,782 (2,956) |
| `compatibility_match_self` | 50 / 81 (628) | 62,157 / 534,583 (3,088) | 82,204 / 566,503 (1,040) | 73,027 / 568,737 (3,108) |
| `identifier_match_self` | 10,770 / 73,007 (820) | 63,879 / 552,757 (3,148) | 54,852 / 384,531 (1,100) | 47,769 / 378,741 (3,160) |
| `canonical_match_next` | 40 / 51 (624) | 19,526 / 61,416 (688) | 20,349 / 66,915 (676) | 17,513 / 55,535 (672) |
| `compatibility_match_next` | 40 / 60 (628) | 34,304 / 105,939 (820) | 35,326 / 117,040 (800) | 30,978 / 99,517 (808) |

`*_match_self` compares each item with a separate copy of itself (equal
keys, the whole work); `*_match_next` with the next item (unequal, decided
by the scalar counts, so without building keys). Read from it:

- On non-ASCII items a canonical key costs about 1.3 to 1.4 times
  `nfkc_casefold` at p50, a compatibility key about 2.2 to 2.4 times, an
  identifier key about 1.4 to 2.3 times; the bounded forms add the streaming
  measurement (about 30 to 45% more). At p50 a match of equal strings
  (`*_match_self`) costs 2.4 to 3.5 keys of its relation (canonical 2.7,
  2.9 and 3.5 on `names`, `marks` and `mixed`; compatibility 2.8, 2.4 and
  2.7; identifier 2.9, 2.6 and 2.6). Unequal counts (`*_match_next`) cost
  0.32 to 0.55 of the equal match (canonical 0.55, 0.32 and 0.35;
  compatibility 0.55, 0.43 and 0.42) and allocate no scratch (VmHWM within
  about 250 KiB of the floor).
- ASCII keys are a table lookup per scalar (the same cost as `casefold`);
  two ASCII strings match in about 50 ns under D145 and D146.
- Peak memory stays within about 2.6 MB of the floor in every mode, the same
  as `nfkc_casefold`'s on `names`. The -O3 build gave similar figures (in
  `measurements-short-caseless.json`). The binary of the self-contained
  benchmark is 589,752 bytes (dev).

The engine was not tuned: each key makes several passes (count, then
build, per stage). This is one session on a loaded host, not a latency
guarantee.

## Grapheme clusters (opt-in)

`src/grapheme.rs` finds extended grapheme cluster boundaries with the default
rules of UAX #29 (GB1 to GB999, including GB9a SpacingMark, GB9b Prepend, GB11
emoji ZWJ sequences and GB12/GB13 pairs of regional indicators), for one
Unicode version and one *rule profile* chosen together at generation time:

| Unicode data version | Rule profile (`GRAPHEME_RULE_PROFILE`) | Annex | Rules | Status |
| --- | --- | --- | --- | --- |
| 15.0.0 (default) | `uax29-r41` | UAX #29 revision 41 | GB1 to GB999, no GB9c | supported; table bytes unchanged |
| 18.0.0 (opt-in) | `uax29-r49` | UAX #29 revision 49 | the same plus GB9c, which reads Indic_Conjunct_Break | supported |
| any other | none | — | — | generation refused, nothing written |

Under `uax29-r41`, `क्ष` (U+0915 U+094D U+0937) is two clusters: Unicode
15.0.0 has no Indic conjunct rule. Under `uax29-r49` it is one, by GB9c
`\p{InCB=Linker} \p{InCB=Extend}* × \p{InCB=Consonant}`. Unicode 15.1.0 to
17.0.0 have no profile: revisions 43 to 47 state GB9c in a different form
(it also requires an InCB=Consonant before the linker), which this crate does
not implement, so those versions are refused rather than approximated. See
"Rule profiles" below for every difference between revisions 41 and 49.
There is no tailoring, no locale, no display width and no regex.

### Why a separate crate and an opt-in step

CPython's `unicodedata` has no Grapheme_Cluster_Break property, so this table
is built from two official files, not from CPython. Keeping it out of
`generate.py` and `lib.rs` means:

- a consumer who does not want graphemes runs `generate.py` exactly as before,
  needs none of these files, and builds the same `lib.rs` with the same eight
  tables (`generate.py` and `src/lib.rs` are unchanged by this feature);
- a consumer who wants graphemes runs one more step into the same output
  directory and builds `grapheme.rs` as its own crate. It depends only on
  `core` and `std`, not on `lib.rs`, and names no Cascabel crate
  (`check-with-rattle.sh` checks this too).

```sh
# $out from generate.py above; UNICODE_UCD_DIR holds the files listed below.
python3 unicode/generate_grapheme.py "$out" "$UNICODE_UCD_DIR"
(cd "$out" && sha256sum -c "$OLDPWD/unicode/tests/data-grapheme.sha256")
```

The step checks the SHA-256 of every input file of the version's profile
before reading them and writes `grapheme.txt` (pinned in
`tests/data-grapheme.sha256`), `grapheme.rs` and `LICENSE-UNICODE` into the
output directory. It touches none of the files of `generate.py`. Pass
`cascabel_unicode_grapheme=$out/grapheme.rs,core,std` to the Rattle build
(Cascabel's name; any other crate name works the same way).
GraphemeBreakTest.txt is never read by generation. For 15.0.0 this command
and its `grapheme.txt` and `LICENSE-UNICODE` are byte-identical to what they
were before profiles existed (`tests/data-grapheme.sha256` is unchanged).
`grapheme.rs` is not: it is a verbatim copy of `src/grapheme.rs`, which now
adds `GRAPHEME_RULE_PROFILE`, `IndicConjunctBreak`, `indic_conjunct_break`,
a fourth `State` field and the GB9c code behind `GB9C = false`. Every item
that existed keeps its signature, and its behaviour and outputs are unchanged
(the 15.0.0 fixed tests, all 602 GraphemeBreakTest.txt lines and the 15.0.0
rules reference pass, and review found the old-API outputs byte-identical to
the earlier crate's on sampled strings; that comparison is not part of the
check script). The command's summary line also changed, from
`generate_grapheme: 1851 runs, ...` to `generate_grapheme: Unicode 15.0.0,
profile uax29-r41 (UAX #29 revision 41, no GB9c): 1851 runs, ...`.

`OUT_DIR` holds one Unicode data version. `generate.py`, `generate_ucd.py`,
`generate_grapheme.py` and `generate_word.py` refuse, before writing
anything, to write into a directory whose `lib.rs`, `grapheme.rs` or
`word.rs` states another `UNICODE_VERSION` (or none), or, for a version
other than 15.0.0, one holding `nfkc_cf.txt`:

```text
generate_grapheme: refusing to write Unicode 18.0.0 output into OUT: its lib.rs states Unicode 15.0.0. One output directory holds one Unicode data version; use a separate directory. Nothing is written.
```

Running a step again with the same version into the same directory is
accepted, as before.

The Unicode 18.0.0 crate is built only by naming the version, from the
18.0.0 files (see "Unicode versions" for the whole 18.0.0 build):

```sh
# UNICODE_UPGRADE_UCD_DIR holds the 18.0.0 files of versions/18.0.0/sources.sha256.
next=$(mktemp -d "$CASCABEL_SCRATCH/unicode-18.XXXXXXXX")
python3 -I unicode/generate_ucd.py 18.0.0 "$next" "$UNICODE_UPGRADE_UCD_DIR" --grapheme
(cd "$next" && sha256sum -c "$OLDPWD/unicode/versions/18.0.0/tables.sha256" \
    && sha256sum -c "$OLDPWD/unicode/versions/18.0.0/tables-grapheme.sha256")
# or the grapheme step alone: python3 unicode/generate_grapheme.py "$next" "$UNICODE_UPGRADE_UCD_DIR" 18.0.0
```

The 18.0.0 `grapheme.rs` is `src/grapheme.rs` with three lines rewritten:
`UNICODE_VERSION` "18.0.0", `GRAPHEME_RULE_PROFILE` "uax29-r49" and the
private `GB9C` true. Both generators refuse a version without a profile
(`generate_grapheme: refusing Unicode 17.0.0: no grapheme rule profile ...`,
`generate_ucd: refusing --grapheme for Unicode 15.0.1: no grapheme rule
profile ...`) and an input that is missing or fails its digest;
`generate_ucd.py` also refuses an incomplete profile, one whose inputs are
not all pinned in `versions/VERSION/sources.sha256` or whose
GraphemeBreakTest.txt is not pinned in `fixtures.sha256`. Every refusal
happens before anything is written. A profile is listed in
`generate_grapheme.PROFILES` only after its version's GraphemeBreakTest.txt
passed in full against the built crate; generation does not itself run the
test file (it never reads it), and `check-with-rattle.sh` reruns it for every
profile whose files are present.

### API

```rust
pub enum GraphemeClusterBreak { Other, CR, LF, Control, Extend, ZWJ, RegionalIndicator,
                                Prepend, SpacingMark, L, V, T, LV, LVT }
pub fn grapheme_cluster_break(ch: char) -> GraphemeClusterBreak;
pub fn is_extended_pictographic(ch: char) -> bool;

pub const UNICODE_VERSION: &str;        // "15.0.0", or "18.0.0" in the 18.0.0 crate
pub const GRAPHEME_RULE_PROFILE: &str;  // "uax29-r41", or "uax29-r49" in the 18.0.0 crate
pub enum IndicConjunctBreak { None, Linker, Consonant, Extend }
pub fn indic_conjunct_break(ch: char) -> IndicConjunctBreak; // None for every scalar under uax29-r41

pub fn grapheme_boundaries(text: &str) -> GraphemeBoundaries<'_>; // Iterator<Item = usize>
pub fn graphemes(text: &str) -> Graphemes<'_>;                     // Iterator<Item = &str>
pub fn grapheme_count(text: &str) -> usize;
pub fn is_grapheme_boundary(text: &str, offset: usize) -> bool;
pub fn next_grapheme_boundary(text: &str, offset: usize) -> Option<usize>;
pub fn grapheme_boundaries_from(text: &str, offset: usize) -> GraphemeBoundaries<'_>;
pub fn previous_scalar_boundary(text: &str, offset: usize) -> Option<usize>;

pub struct TextLengths { pub utf8_bytes: usize, pub scalars: usize, pub graphemes: usize }
pub fn text_lengths(text: &str) -> TextLengths;

pub struct GraphemeLimits { pub max_input_bytes: usize }
pub enum GraphemeError { InputTooLong, InvalidUtf8 { valid_up_to: usize } }
pub fn bounded_text_lengths(text: &str, limits: GraphemeLimits) -> Result<TextLengths, GraphemeError>;
pub fn bounded_text_lengths_utf8(bytes: &[u8], limits: GraphemeLimits) -> Result<TextLengths, GraphemeError>;
pub fn bounded_grapheme_boundaries_utf8(bytes: &[u8], limits: GraphemeLimits)
    -> Result<GraphemeBoundaries<'_>, GraphemeError>;
```

- **Byte offsets.** Every boundary is a UTF-8 byte offset into the text and
  always falls between scalars. `grapheme_boundaries` yields 0 first and
  `text.len()` last, in increasing order, so it yields one more offset than
  there are clusters. For empty text it yields only 0, and the count is 0.
- **Cursor.** `next_grapheme_boundary(text, offset)` is the first boundary at
  or after `offset`. An offset inside a scalar moves forward to a later
  boundary, and an offset past the end gives `None`. It reads backwards only
  as far as the rules need: a run of regional indicators, a run of Extend
  before a possible emoji, or (profile `uax29-r49`, GB9c) a run of
  InCB=Extend back to a possible InCB=Linker. Its cost is linear in that
  distance and in the distance to the boundary. Inside one very long cluster,
  calling it at many offsets is quadratic, so use `grapheme_boundaries` to
  visit every boundary. `grapheme_boundaries_from(text, offset)` is the
  forward cursor: an iterator over every boundary at or after `offset`,
  the same as `grapheme_boundaries(text)` without the boundaries before
  `offset` (an offset inside a scalar moves forward; past the end it yields
  nothing; at 0 it is `grapheme_boundaries`). It does the backward read of
  `next_grapheme_boundary` once, then steps forward like the iterator, so
  visiting every later boundary costs one backward read plus time linear in
  the rest of the text. `next_grapheme_boundary(text, offset)` is its first
  item. `is_grapheme_boundary` reads one scalar on each side,
  and reads further back only after a ZWJ before an emoji (GB11), between two
  regional indicators (GB12/GB13), or (GB9c) before an InCB=Consonant that
  follows an InCB=Linker or InCB=Extend scalar. That backward read is linear
  in the length of the regional indicator run, of the Extend run before the
  ZWJ, or of the InCB=Extend run after the last linker, that ends at the
  offset. One call is therefore not bounded by a constant, and calling it at
  every offset of such a run is quadratic, as with the cursor. Use
  `grapheme_boundaries` to visit every boundary.
- **GB9c needs unbounded context.** Revision 49's GB9c needs no consonant
  before the linker, so the backward read for it is only the InCB=Extend run
  (not the whole conjunct chain): a chain such as (KA VIRAMA)^n KA costs one
  scalar of backward reading at each consonant. A linker followed by n
  combining marks that are InCB=Extend (nuktas, ZWJ, U+0300..) and then a
  consonant costs n scalars at that consonant; `tests/grapheme.rs` checks
  such a run of 100,000 NUKTA (300,000 bytes) in both directions, with and
  without a linker and with a ZWNJ before the consonant. Forward iteration
  carries one more bit of state and stays one pass.
- **No allocation.** The iterators, the count, the cursors and the lengths
  allocate nothing.
- **Bounded entry points.** These follow the style of `Limits`. The input
  length is checked first, before the bytes are read, and gives
  `InputTooLong`. The `_utf8` forms then validate the whole input with
  `std::str::from_utf8` and give `InvalidUtf8 { valid_up_to }`. Only then is
  anything computed, so a refusal never follows a partial result: the
  iterator of `bounded_grapheme_boundaries_utf8` is returned only for input
  that is valid throughout. There is no output limit, because nothing is
  written.

### Three lengths

| Text | UTF-8 bytes (`text.len()`) | Scalars (`text.chars().count()`) | Grapheme clusters |
| --- | --- | --- | --- |
| `é` (U+00E9) | 2 | 1 | 1 |
| `e` U+0301 | 3 | 2 | 1 |
| `Nguyễn` (precomposed) | 8 | 6 | 6 |
| `Nguyễn` (`e` U+0302 U+0303) | 10 | 8 | 6 |
| `👩‍💻` (U+1F469 U+200D U+1F4BB) | 11 | 3 | 1 |
| `🇺🇸` (two regional indicators) | 8 | 2 | 1 |
| `1️⃣` (`1` U+FE0F U+20E3) | 7 | 3 | 1 |
| `\r\n` | 2 | 2 | 1 |

Precomposed and decomposed accents give the same number of clusters but
different scalar and byte counts. `text_lengths` returns all three at once
(under feature `unicode_bounds`, `text_lengths`, `bounded_text_lengths`, and
`bounded_text_lengths_utf8` drive the proved `GraphemeCursor` in one pass via
`grapheme_cursor_new`, `grapheme_cursor_start_step`, `grapheme_cursor_feed`,
and `grapheme_cursor_eof`).
None of them is a display width. Which one a length limit should count is the
caller's decision; this crate applies no such policy.

### Rule profiles: UAX #29 revision 41 against revision 49

Unicode 18.0.0 specifies UAX #29 revision 49 (its header: "Version Unicode
18.0.0", "This Version tr29-49.html", dated 2026-09-01). Revision 41 is the
one for 15.0.0. The grapheme section (section 3, Tables 1a to 2, section 3.1)
of both, compared line by line (HTML from
`https://www.unicode.org/reports/tr29/tr29-41.html`, SHA-256
`11c4f0a61ae1a2dccfc8c703160f813948591c916ccf345d731857f3707cb1e0`, and
`tr29-49.html`, `60fb49ee640a154d9e40468306c6b283edcef73be3af5ede778107b4787bdec8`;
not committed), differs in:

1. **Rule GB9c (added).** Revision 49: `\p{InCB=Linker} \p{InCB=Extend}* ×
   \p{InCB=Consonant}` ("Do not break within certain combinations with
   Indic_Conjunct_Break (InCB)=Linker"), between GB9b and GB11. It applies to
   extended grapheme clusters only: the legacy clusters omit GB9a, GB9b and
   now GB9c. Revisions 43 to 47 (Unicode 15.1.0 to 17.0.0) had
   `\p{InCB=Consonant} [\p{InCB=Extend} \p{InCB=Linker}]* \p{InCB=Linker}
   [\p{InCB=Extend} \p{InCB=Linker}]* × \p{InCB=Consonant}`; revision 49's
   Modifications section records the change (UTC decision 187-C47). The new
   form needs no consonant before the linker, so U+094D U+0915 is one cluster
   under it and was two under revisions 43 to 47.
2. **The Indic_Conjunct_Break property (new since 15.1.0).** For 18.0.0 it is
   in `DerivedCoreProperties.txt` (lines `X ; InCB; Value`, `@missing:
   0000..10FFFF; InCB; None`), not in an auxiliary file. Values: None,
   Linker, Consonant, Extend. UAX #44 (revision 38, the 18.0.0 version,
   section 5.3.1) derives it: Linker and Consonant from
   Indic_Syllabic_Category within the "virama scripts" (Bengali, Devanagari,
   Gujarati, Malayalam, Oriya, Telugu, and since 17.0.0 Balinese and
   Javanese) and the "invisible stacker scripts" (Chakma, Dives Akuru, Kawi,
   Kharoshthi, Khmer, Meetei Mayek, Myanmar, Soyombo, Sundanese, Tai Tham,
   Tulu-Tigalari, Zanabazar Square), plus U+1B0B and U+1B0C; Extend is
   Grapheme_Cluster_Break Extend or ZWJ minus Linker, minus Consonant, minus
   U+200C. The 18.0.0 file has 23 Linker, 913 Consonant and 2,254 Extend
   scalars (the derivation of Extend checks out against
   GraphemeBreakProperty.txt). Three linkers are Grapheme_Cluster_Break
   Other (U+1CF5, U+1CF6, U+11A3A), so GB9c can join scalars that no other
   rule joins. ZWJ is InCB=Extend; ZWNJ is None. Tamil, Gurmukhi and the
   Myanmar asat are InCB=Extend, not Linker, so they never start GB9c.
3. **Table 1c, regex definitions (informative).** `crlf` becomes
   `CR LF | CR | LF`; `legacy-core` and `core` are restructured and gain
   `core-linker-conjunct` (`[\p{InCB=Linker} - Extend] \p{InCB=Extend}*
   \p{InCB=Consonant}`) and `postcore` gains `conjunct-extension`
   (`[\p{InCB=Linker} & Extend] \p{InCB=Extend}* \p{InCB=Consonant}`).
4. **Table 2, Grapheme_Cluster_Break values.** The value set is unchanged
   (the same thirteen values and Other). V is "extended beyond characters of
   Hangul_Syllable_Type=V" to conjoining vowel signs (Kirat Rai U+16D63 and
   U+16D67..U+16D6A), and the GB6 to GB8 heading reads "Do not break Hangul
   syllable or other conjoining sequences". The rules GB6 to GB8 themselves
   are unchanged.
5. **Extended_Pictographic.** GB11 is unchanged. The note on emoji sequences
   is corrected: each RGI emoji sequence is one cluster, and some valid
   non-RGI sequences are several. Only the data changes (below).
6. **Removed:** the note that a boundary "can be determined by just the two
   adjacent characters" (false since GB11 and GB12). **Added:** a note that a
   grapheme count is not a data-size limit, and the description of legacy
   grapheme clusters as a profile kept for backward compatibility. The rest
   of section 3 is reworded without changing a rule.

No rule other than GB9c changed. The data does change between the versions
(`version_diff.py` lists every scalar): among scalars assigned in both, 26
move from SpacingMark to Extend (U+0CC0, U+1B44, U+A9C0 among them), one from
Extend to SpacingMark (U+1171E), U+11A3A from Prepend to Other, and 660 lose
Extended_Pictographic; newly assigned scalars add 119 Extend, 11 SpacingMark,
5 V and 1 Prepend. With the 15.0.0 rules (no GB9c) and the 18.0.0 properties,
26 of the 853 lines of the 18.0.0 GraphemeBreakTest.txt come out wrong; those
26 lines are kept verbatim in `tests/fixtures/grapheme-gb9c-18.0.0.txt` as
minimal reproducible examples.

What changes for a consumer of the 18.0.0 crate: Indic consonant conjuncts
are one cluster (क्ष, Bengali, Malayalam, Khmer COENG, Myanmar, Balinese,
Javanese...), also after ZWJ and combining marks that are InCB=Extend, and
not after ZWNJ, a spacing vowel sign or a non-linking virama; a linker at the
start of a text, or after a non-consonant, joins the consonant after it; and
the data changes above move other boundaries. A text's cluster count can
therefore differ between a 15.0.0 and an 18.0.0 build; nothing here converts
stored counts or offsets.

### Fixtures

Fetch the three files (from different subdirectories of the 15.0.0 UCD) into
the same directory as the other fixtures:

```sh
for path in auxiliary/GraphemeBreakProperty.txt emoji/emoji-data.txt auxiliary/GraphemeBreakTest.txt; do
    curl -fsSL "https://www.unicode.org/Public/15.0.0/ucd/$path" -o "$UNICODE_UCD_DIR/${path##*/}"
done
```

| File | Role | SHA-256 |
| --- | --- | --- |
| GraphemeBreakProperty.txt | table source | `5a0f8748575432f8ff95e1dd5bfaa27bda1a844809e17d6939ee912bba6568a1` |
| emoji-data.txt | table source (Extended_Pictographic) | `29071dba22c72c27783a73016afb8ffaeb025866740791f9c2d0b55cc45a3470` |
| GraphemeBreakTest.txt | independent reference only | `0d2080d0def294a4b7660801cc03ddfe5866ff300c789c2cc1b50fd7802b2d97` |

The same three digests appear inside the 15.0.0 UCD.zip (as
`auxiliary/GraphemeBreakProperty.txt`, `emoji/emoji-data.txt` and
`auxiliary/GraphemeBreakTest.txt`). `generate_grapheme.py` also refuses data
in which an Extended_Pictographic scalar has a Grapheme_Cluster_Break value
other than Other, because the rules rely on it.

The 18.0.0 profile reads four official 18.0.0 files, pinned in
`versions/18.0.0/sources.sha256` (sources) and `fixtures.sha256` (the test
file, which never feeds generation):

| File (under `https://www.unicode.org/Public/18.0.0/ucd/`) | Role | SHA-256 |
| --- | --- | --- |
| auxiliary/GraphemeBreakProperty.txt | table source | `0839dcb79e4ac639ecd538b1abf7c9d22e3f9dd265b7e182d33627aa4d75b45a` |
| emoji/emoji-data.txt | table source (Extended_Pictographic) | `80d00f8e616a0ef27fd6b8de3b758c06383b5d917e2977709578e68baf733bf1` |
| DerivedCoreProperties.txt | table source (Indic_Conjunct_Break) | `09c928886a178fcafd93c29e4bd59073a058e5a100b716d425cb563ab50f68c9` |
| auxiliary/GraphemeBreakTest.txt | independent reference only | `b0cf047ee94485bbdc846de2b902f5f8a815f6b674f9d04223cddadd91c9df31` |

The same four digests appear inside the 18.0.0 UCD.zip (SHA-256
`7b3e555514060b92290d154f53655c5eb0fa62b16eb04c03434ff72d1a66a0d8`, fetched
2026-12-20). For the 18.0.0 profile `generate_grapheme.py` also refuses an
Indic_Conjunct_Break value other than Linker, Consonant or Extend, a scalar
listed twice, an Indic_Conjunct_Break scalar that is CR, LF or Control (GB4
and GB5 come before GB9c; the code checks this too), and a
DerivedCoreProperties.txt without Linker or Consonant data. The 18.0.0
`grapheme.txt` is 17,464 bytes (2,183 runs), pinned in
`versions/18.0.0/tables-grapheme.sha256`. The table stores
Indic_Conjunct_Break in bits 5 and 6 of each run's value, which are 0 in
every 15.0.0 run, so the 15.0.0 table keeps its pinned bytes.

### Grapheme measurements

`bench/bench_grapheme.rs` and `bench/measure_grapheme.py` measure the crate
with the corpora of `bench/corpus.py`, plus a fixed 1 MiB `emoji` corpus of
ZWJ sequences, flags, modifiers and keycaps:

```sh
run_dir="$CASCABEL_SCRATCH/grapheme-measure-$(date -u +%Y%m%dT%H%M%SZ)"   # new for every run
python3 -I unicode/bench/corpus.py "$run_dir/corpus"
python3 -I unicode/bench/measure_grapheme.py unicode "$run_dir/current" \
    "$run_dir/corpus" "$UNICODE_UCD_DIR" 3 5   # REPS RUNS
```

One run on 2026-12-20, with load average about 5 to 7, n = 5 processes of 3
repetitions per row. The figures are median MiB/s of input:

| Corpus (bytes / scalars / clusters) | `grapheme_count` dev / `-O3` | `text_lengths` dev / `-O3` | `bounded_text_lengths_utf8` dev / `-O3` |
| --- | --- | --- | --- |
| ascii (1,048,577 / 1,048,577 / 1,048,577) | 135.5 / 217.7 | 181.5 / 329.3 | 177.8 / 325.4 |
| latin (1,048,578 / 829,084 / 780,201) | 68.6 / 78.9 | 73.5 / 84.1 | 74.3 / 81.1 |
| mixed (1,048,576 / 482,805 / 423,977) | 48.4 / 51.2 | 53.6 / 52.8 | 52.3 / 52.0 |
| marks (1,048,569 / 524,285 / 1) | 46.1 / 43.6 | 46.3 / 44.1 | 46.3 / 44.4 |
| worst_fdfa (1,048,575 / 349,525 / 349,525) | 62.3 / 55.4 | 66.7 / 59.1 | 63.4 / 58.2 |
| emoji (1,048,580 / 423,461 / 258,543) | 71.3 / 76.0 | 75.7 / 79.8 | 74.8 / 77.6 |

- **Other modes.** The `grapheme_boundaries` and `graphemes` iterators ran
  within about 15% of `grapheme_count` on every corpus.
- **Cursor.** `next_grapheme_boundary` called at every 64th byte offset
  processed 3,975 MiB/s of ascii text in dev, about 15 ns a call. On the other
  corpora it processed 406 to 1,142 MiB/s. It was not run on `marks`, where
  each call reads through the whole 1 MiB cluster.
- **Memory.** Iteration allocates nothing. Every mode's peak RSS stayed within
  160 KiB of the floor for reading the same input, which was about 11,200 KiB.
  This is within RSS noise.
- **Table and binary size.** `grapheme.txt` is 14,808 B (1,851 runs of 8
  bytes). A probe program that reads standard input and prints
  `grapheme_count` is 21,008 B larger than the same program printing
  `text.len()` in dev, and 16,608 B larger at `-O3`. That difference covers the
  code and the table.
- **No change for other consumers.** `bench.rs` (transforms only) built to
  412,152 B dev and 431,456 B at `-O3`, the same sizes as in the Measurements
  section below. `generate.py` and `src/lib.rs` are unchanged.
- **Not measured.** The `scalars` reference mode (`text.chars().count()`)
  reported over 29,000 MiB/s, which suggests the compiler simplified the loop,
  so it is not a comparison point. No baseline exists for graphemes.
- **Cost of the rule profiles to the 15.0.0 crate.** The 15.0.0 crate now
  carries the GB9c code behind the constant `GB9C = false`. Measured the same
  way, base a303d5c against the code of e81a8f1, two alternating runs of
  each (n = 5 processes of 3 repetitions each), load average 1.4 to 1.9 on
  2026-12-20: at `-O3` the head/base ratio of median MiB/s over the 35
  corpus and grapheme-mode pairs was 0.971 to 1.067 (median 1.002), inside
  the 6% that the two base runs differed by; in dev it was 0.903 to 1.066
  (median 0.963), with base runs differing by up to 18%. So no slowdown was
  measured at `-O3`, and none can be told apart from noise in dev. Every
  result was identical. The `-O3` probe grew by 56 bytes (16,664 B against
  16,608 B); the dev probe and `grapheme.txt` (14,808 B) did not change. The
  18.0.0 crate (`GB9C = true`) was not measured by this script, which
  generates 15.0.0 only; its GB9c cost is described under "GB9c needs
  unbounded context" and exercised (not timed) by the long-chain tests.

## Word boundaries (opt-in)

`src/word.rs` finds default word boundaries as defined by UAX #29: rules WB1
to WB4, WB3a to WB3d, WB5 to WB13, WB13a, WB13b, WB15, WB16 and WB999, with
no tailoring, for the one Unicode version chosen at generation time. Two
versions have a word rule profile (see Word rule profiles below): 15.0.0, the
default, as `uax29-r41` (revision 41), and 18.0.0, opt-in, as `uax29-r49`
(revision 49, whose word rules are the same; only the data differs). Every
other version is refused. It is a third crate, built from the same tree as
the transforms and the grapheme crate, with the same layout as the grapheme
crate: its own opt-in generation step from official files, its own pinned
table, `core` and `std` only.

Out of scope, by design:

- **Scripts written without spaces.** The default rules do not find words
  in Thai, Lao, Khmer, Myanmar, Chinese or Japanese; that needs dictionary
  segmentation, which this crate does not do. What the default rules
  actually return is shown below.
- **Locale tailoring** (for example the annex's WB5a for French and Italian
  apostrophes, hyphens as MidLetter, spaces as MidNum, Hebrew `"` as
  MidLetter), **sentence and line breaking**, **search, stemming, regex**
  and any **application policy** (what counts as a token, a name or a
  length).

### Generating

```sh
# $out from generate.py above; UNICODE_UCD_DIR holds the files listed below.
python3 unicode/generate_word.py "$out" "$UNICODE_UCD_DIR"
(cd "$out" && sha256sum -c "$OLDPWD/unicode/tests/data-word.sha256")
```

The step checks the SHA-256 of both input files before parsing them, and
reads both before writing anything. It writes `word.txt` (pinned in
`tests/data-word.sha256`), `word.rs` and `LICENSE-UNICODE` into the output
directory and touches no file of the other steps. Pass
`cascabel_unicode_word=$out/word.rs,core,std` to the Rattle build. The crate
names no Cascabel crate (`check-with-rattle.sh` checks this) and does not use
`lib.rs` or `grapheme.rs`. A consumer who does not want word boundaries runs
exactly the same steps as before. For 15.0.0 this command's `word.txt` and
`LICENSE-UNICODE` are byte-identical to what they were before word rule
profiles existed (`tests/data-word.sha256` is unchanged). `word.rs` is not:
it is a verbatim copy of `src/word.rs`, whose doc comments were rewritten for
the two versions and which adds one public item, `WORD_RULE_PROFILE`. No
code changed; every item that existed keeps its signature and behaviour (the
15.0.0 fixed tests, all 1823 WordBreakTest.txt lines and the 15.0.0 rules
reference pass, and review found the output of the earlier `tests/word.rs`
byte-identical against the new crate; that comparison is not part of the
check script). The command's summary line also changed: `generate_word:
1978 runs, 33293 listed scalars, 3537 Extended_Pictographic` now ends with
` (Unicode 15.0.0, profile uax29-r41, UAX #29 revision 41)`.
WordBreakTest.txt is never read by
generation. `generate_ucd.py 15.0.0 OUT UCD_DIR --word` runs the same step
from the versioned generator (see Unicode versions).

| File | Role | SHA-256 |
| --- | --- | --- |
| `auxiliary/WordBreakProperty.txt` | table source | `5188a56e91593467c2e912601ebc78750e6adc9b04541b8c5becb5441e388ce2` |
| `emoji/emoji-data.txt` | table source (Extended_Pictographic, for WB3c) | `29071dba22c72c27783a73016afb8ffaeb025866740791f9c2d0b55cc45a3470` |
| `auxiliary/WordBreakTest.txt` | independent reference only | `2a676130c71194245e7c74a837e58330f202600d8ddcf4518129dd476f26e18e` |

```sh
for path in auxiliary/WordBreakProperty.txt auxiliary/WordBreakTest.txt; do
    curl -fsSL "https://www.unicode.org/Public/15.0.0/ucd/$path" -o "$UNICODE_UCD_DIR/${path##*/}"
done
```

The same two digests appear inside the 15.0.0 UCD.zip. emoji-data.txt is the
file the grapheme step already pins. The generator refuses a property value
it does not know (including the obsolete E_Base, E_Modifier, Glue_After_Zwj
and E_Base_GAZ, which 15.0.0 and 18.0.0 assign to nothing), a scalar listed
twice, a surrogate with a value other than Other, and data whose ASCII values
differ from those `src/word.rs` answers without the table.

For Unicode 18.0.0 (profile `uax29-r49`), into a directory of its own (one
output directory holds one Unicode data version; a directory holding 15.0.0
output is refused):

```sh
# $next: a new directory; UNICODE_UPGRADE_UCD_DIR holds the 18.0.0 files below and those of
# versions/18.0.0/sources.sha256 (see Unicode versions).
python3 -I unicode/generate_ucd.py 18.0.0 "$next" "$UNICODE_UPGRADE_UCD_DIR" --grapheme --word
(cd "$next" && sha256sum -c "$OLDPWD/unicode/versions/18.0.0/tables-word.sha256")
# or the word step alone: python3 -I unicode/generate_word.py "$next" "$UNICODE_UPGRADE_UCD_DIR" 18.0.0
```

| File (under `https://www.unicode.org/Public/18.0.0/ucd/`) | Role | SHA-256 |
| --- | --- | --- |
| `auxiliary/WordBreakProperty.txt` | table source (pinned in `versions/18.0.0/sources.sha256`) | `8dbfa17063e11084201f33c3e76d485d3b9166930c71db8e39ed1c9234171aec` |
| `emoji/emoji-data.txt` | table source (the 18.0.0 grapheme step's file) | `80d00f8e616a0ef27fd6b8de3b758c06383b5d917e2977709578e68baf733bf1` |
| `auxiliary/WordBreakTest.txt` | independent reference only (`versions/18.0.0/fixtures.sha256`) | `3dd70c071781276067c680d87303f60434adce7b067bd063194af374edad86a5` |

```sh
for path in auxiliary/WordBreakProperty.txt auxiliary/WordBreakTest.txt; do
    curl -fsSL "https://www.unicode.org/Public/18.0.0/ucd/$path" -o "$UNICODE_UPGRADE_UCD_DIR/${path##*/}"
done
```

Both were fetched on 2026-12-20 (headers "WordBreakProperty-18.0.0.txt",
dated 2026-06-29, and "WordBreakTest-18.0.0.txt", dated 2026-06-12), and
their digests match those inside the 18.0.0 UCD.zip (SHA-256
`7b3e555514060b92290d154f53655c5eb0fa62b16eb04c03434ff72d1a66a0d8`, the zip
named under Unicode versions). The
18.0.0 `word.txt` has 2,237 runs (17,896 bytes), SHA-256
`e5efca00e9111cdc41893ff1552f08ea542c9b3709119061460198f3582bf977`, pinned
in `versions/18.0.0/tables-word.sha256`. The 18.0.0 `word.rs` is
`src/word.rs` with two lines changed: `UNICODE_VERSION` "18.0.0" and
`WORD_RULE_PROFILE` "uax29-r49". The generation printed:

```text
generate_word: 2237 runs, 38516 listed scalars, 2830 Extended_Pictographic (Unicode 18.0.0, profile uax29-r49, UAX #29 revision 49)
```

A version with no word rule profile, or a profile whose inputs are not all
present with their pins, is refused and nothing is written:

```text
generate_word: refusing Unicode 17.0.0: no word rule profile (src/word.rs implements 15.0.0 as uax29-r41, UAX #29 revision 41; 18.0.0 as uax29-r49, UAX #29 revision 49); no word table is written.
generate_ucd: refusing --word for Unicode 18.0.0: incomplete profile uax29-r49: WordBreakTest.txt is not pinned in versions/18.0.0/fixtures.sha256
```

### Word rule profiles: UAX #29 revision 41 against revision 49

A word rule profile names the rules `src/word.rs` implements for one Unicode
version, and the official files those rules read; it is the mechanism of the
grapheme rule profiles (`generate_word.PROFILES`, refused through the same
`generate_grapheme.profile_of`; `WORD_RULES` in `generate_ucd.py` must equal
it). The crate states it (`WORD_RULE_PROFILE`) and `word_check --profile`
prints it. These names are this library's: the crate implements the default
rules with the UCD property values, which revision 49 calls UAX29-C2-1; it
claims no tailoring profile in the sense of UAX29-C2-2.

| Unicode | Profile | Annex | Inputs | Test file |
| --- | --- | --- | --- | --- |
| 15.0.0 | `uax29-r41` | UAX #29 revision 41 | WordBreakProperty.txt, emoji-data.txt | WordBreakTest.txt, 1,823 lines |
| 18.0.0 | `uax29-r49` | UAX #29 revision 49 | WordBreakProperty.txt, emoji-data.txt | WordBreakTest.txt, 1,944 lines |

Unicode 18.0.0 specifies revision 49 (the HTML pinned under Rule profiles,
for graphemes). Its word section (section 4: the introduction, Table 3,
Table 3a, the rules of section 4.1.1 and section 4.2), compared line by line
with revision 41's, differs in:

1. **The rules: no difference.** WB1, WB2, WB3, WB3a to WB3d, WB4, WB5 to
   WB7c, WB8 to WB13b, WB15, WB16 and WB999 read exactly the same, and so do
   the macros AHLetter and MidNumLetQ (Table 3a). Only the headings changed:
   "4.1.1 Word Boundary Rules" became "4.1.1 Default Word Boundary Rules",
   and "the table of word boundary rules" became "the table of default word
   boundary rules". The Word_Break value set is unchanged (the obsolete
   E_Base, E_Modifier, Glue_After_Zwj and E_Base_GAZ are still listed as
   unused).
2. **Format** (Table 3) adds "and not Grapheme_Cluster_Break = Prepend".
3. **ALetter** adds U+00B8 CEDILLA and U+070F SYRIAC ABBREVIATION MARK to its
   list of characters.
4. **MidNum** adds "and not U+00B7 MIDDLE DOT" and "and not U+0387 GREEK ANO
   TELEIA" (both stay MidLetter, as in revision 41).
5. **Numeric**: "or any of the following: U+FF10..U+FF19" became "or
   General_Category = Decimal_Number".
6. **Introduction**: the paragraph on Line_Break CB, SA and XX characters
   needing special handling, and the one relating word and line
   boundaries, are replaced by a discussion of three styles of context
   analysis (default word boundaries adequate for scripts with letters of
   Line_Break AL; not adequate, needing tailoring, for ID, AK and AS, and
   for SA). Informative.
7. **Section 4.2**: the "Notes" become "4.2 Non-default Word Boundaries" with
   subsections (Hyphens, Apostrophe, Colon, Identifiers, which now mentions
   UUIDs, URLs and UTS #58 link detection, Scripts, Other Tailorings); the
   Hebrew, Korean, Format-character and modifier-letter notes move there.
   Informative tailoring advice; this crate applies none of it.
8. **Section 2 (Conformance)** is new in revision 49: UAX29-C2 for word
   boundaries, C2-1 (the UCD values and the rules of section 4.1) or C2-2 (a
   declared profile). It also states that boundaries never occur within a
   combining character sequence, so the rules can be applied to non-NFD
   text. No rule follows from it.

Revision 49's Modifications section lists no change to the word rules or
properties. Its only word entry, "Expand notes in Section 4.2.1 into new
section 4.2.2", is an editorial expansion of the informative tailoring notes
of section 4.2 (Non-default Word Boundaries; see item 7). Revisions 43 to 47
(Unicode 15.1.0 to 17.0.0) were not compared, so those versions have no word
profile and are refused.

The data differs. Of the scalars assigned in 15.0.0, 17 change their
Word_Break value: U+0600..U+0605, U+06DD, U+0890, U+0891, U+08E2, U+110BD
and U+110CD Format to Numeric (Prepend, so no longer Format; Line_Break
Numeric); U+070F Format to ALetter; U+00B8 Other to ALetter; U+19DA Other to
Numeric; U+FE10 and U+FE14 MidNum to Other. 660 lose Extended_Pictographic
(707 code points in all, for example U+2701, U+2610 and U+1F000..U+1F003),
which moves WB3c: U+200D before them no longer joins. None gains it. Of the
23,622 newly assigned scalars, 4,997 are ALetter, 130 Extend, 6 Katakana, 90
Numeric and 18,399 Other. No ASCII value changes (the crate's ASCII path is
the same for both). Counts per value: 15.0.0 has Format 71, MidNum 15,
Numeric 681, ALetter 29,489, Extended_Pictographic 3,537; 18.0.0 has Format
58, MidNum 13, Numeric 784, ALetter 34,488, Extended_Pictographic 2,830 (the
full lists are in the word_ucd lines of the check logs).

Because the rules are the same, keeping the 15.0.0 data with the 18.0.0 test
file gets 4 of its 1,944 lines wrong (lines 1831 and 1832: U+06DD and U+070F,
no longer Format, join the digit or letter after them; lines 1853 and 1854:
U+2701 is no longer Extended_Pictographic), and the 18.0.0 data gets 2 of
the 1,823 lines of the 15.0.0 file wrong (lines 1730 and 1731). These counts
come from `tests/word_ucd.py`'s rules reference run on each version's data
against the other version's file (a scratch cross-version run, not part of
the check; see PROOF-STATUS.md). Any word
boundary persisted under one version can move under the other at these
scalars; the migration report of `version_diff.py` does not list Word_Break
(its listing is pinned and was not changed for this).

### API

```rust
pub const UNICODE_VERSION: &str = "15.0.0";            // "18.0.0" in an 18.0.0 build
pub const WORD_RULE_PROFILE: &str = "uax29-r41";       // "uax29-r49" in an 18.0.0 build
pub enum WordBreak { Other, CR, LF, Newline, Extend, ZWJ, RegionalIndicator, Format, Katakana,
                     HebrewLetter, ALetter, SingleQuote, DoubleQuote, MidNumLet, MidLetter,
                     MidNum, Numeric, ExtendNumLet, WSegSpace }
pub fn word_break(ch: char) -> WordBreak;
pub fn is_extended_pictographic(ch: char) -> bool;

pub fn word_boundaries(text: &str) -> WordBoundaries<'_>;   // Iterator<Item = usize>
pub fn word_segments(text: &str) -> WordSegments<'_>;       // Iterator<Item = &str>, every segment
pub fn words(text: &str) -> Words<'_>;                      // Iterator<Item = &str>, word segments only
pub fn is_word_segment(segment: &str) -> bool;
pub fn segment_count(text: &str) -> usize;
pub fn word_count(text: &str) -> usize;
pub fn is_word_boundary(text: &str, offset: usize) -> bool;
pub fn next_word_boundary(text: &str, offset: usize) -> Option<usize>;
pub fn word_boundaries_from(text: &str, offset: usize) -> WordBoundaries<'_>;

pub struct WordCounts { pub utf8_bytes: usize, pub scalars: usize, pub segments: usize, pub words: usize }
pub fn word_counts(text: &str) -> WordCounts;

pub struct WordLimits { pub max_input_bytes: usize }
pub enum WordError { InputTooLong, InvalidUtf8 { valid_up_to: usize } }
pub fn bounded_word_counts(text: &str, limits: WordLimits) -> Result<WordCounts, WordError>;
pub fn bounded_word_counts_utf8(bytes: &[u8], limits: WordLimits) -> Result<WordCounts, WordError>;
pub fn bounded_word_boundaries_utf8(bytes: &[u8], limits: WordLimits)
    -> Result<WordBoundaries<'_>, WordError>;
pub fn bounded_word_segments_utf8(bytes: &[u8], limits: WordLimits)
    -> Result<WordSegments<'_>, WordError>;
```

- **Byte offsets.** Every boundary is a UTF-8 byte offset into the text, on a
  scalar boundary. `word_boundaries` yields 0 first and `text.len()` last, in
  increasing order. For empty text it yields only 0: there are no segments
  and no words.
- **Segments are not all words.** The rules split the whole text: words, but
  also runs of spaces, line ends, single punctuation marks, emoji sequences,
  single ideographs and so on. Their concatenation is the text.
- **Word segments.** `is_word_segment` is true exactly when the segment holds
  at least one scalar whose Word_Break value is ALetter, Hebrew_Letter,
  Numeric or Katakana: the values the rules join into letter, number and
  Katakana runs. `words` yields only those segments (it reads the text once
  and tracks this while iterating). Every other segment is not a word:
  WSegSpace runs, CR LF and other line ends, punctuation (MidLetter,
  MidNum, MidNumLet, quotes, and ExtendNumLet alone such as `_`), flags
  (Regional_Indicator), and every scalar whose value is Other. Other includes
  ideographs, Hiragana, the letters of Thai, Lao, Khmer and Myanmar, and most
  symbols and emoji. Symbols and emoji are not words unless they hold an
  ALetter, Hebrew_Letter, Numeric or Katakana scalar: digit keycaps such as
  1 U+FE0F U+20E3 are words (the digit is Numeric; `#` U+FE0F U+20E3 is not),
  and so are the enclosed Latin letters U+24B6..U+24E9 (`Ⓜ` U+24C2 among
  them), U+1F130..U+1F149, U+1F150..U+1F169 and U+1F170..U+1F189 (an emoji
  such as U+1F170 U+FE0F too), the circled and squared Katakana
  U+32D0..U+32FE and U+3300..U+3357, and the ALetter modifier letters of
  general category Sk. No language or script is consulted beyond the
  Word_Break value. Consequences worth knowing: `a` U+200D U+1F4BB is one word
  segment (WB4 then WB3c); a tab is Other, not WSegSpace, so it is a segment
  of its own; a Chinese sentence has no word segments.
- **Counts.** `word_counts` returns four separate numbers: UTF-8 bytes,
  scalars, segments and word segments. Grapheme clusters are a fifth, counted
  by the grapheme crate; a segment can hold several clusters and (see below)
  a cluster can hold a word boundary.
- **Cursor.** `next_word_boundary(text, offset)` is the first boundary at or
  after `offset`; an offset inside a scalar moves forward, an offset past the
  end gives `None`. `word_boundaries_from(text, offset)` is the forward
  cursor: an iterator over every boundary at or after `offset`, equal to
  `word_boundaries(text)` without the earlier boundaries (empty past the end;
  `word_boundaries` at 0). It reads backwards once, as `next_word_boundary`
  does, then steps like the iterator, linear in the rest of the text;
  `next_word_boundary` is its first item. `is_word_boundary` is true at 0 and `text.len()` and at
  every offset the iterator yields, and false inside a scalar or past the
  end. `is_word_boundary` first reads the scalar before the offset and the
  scalar at it: when rules WB3 to WB4 decide from those two (the scalar at
  the offset is Extend, Format, ZWJ, CR, LF or Newline, the one before is
  CR, LF or Newline, or WB3c or WB3d applies), that is the answer, in
  constant time. Otherwise, and always for the cursor, they read backwards
  two items (each across its run of Extend, Format and ZWJ, which WB4
  attaches), then, when the last item is a regional indicator, the run of
  regional indicator items before it. They read forwards over the scalar at
  the offset and, for WB6, WB7b and WB12, across the Extend, Format and ZWJ
  after it to one more scalar; the cursor then reads on to the next
  boundary. Each of these runs can be arbitrarily long, so one call is not
  bounded by a constant. Calling `is_word_boundary` at every offset of a
  long run of regional indicators costs time quadratic in its length (inside
  a run of Extend, Format and ZWJ only the offset at its end reads back), and
  calling the cursor at every offset of a long run or inside one long segment
  does too. Use
  `word_boundaries` to visit every boundary: it reads each scalar once, and
  its lookahead for WB6, WB7b and WB12 reads only the Extend, Format and ZWJ
  after one separator, so it is linear in the text.
- **No allocation.** The iterators, counts, cursors and predicate allocate
  nothing.
- **Bounded entry points.** As for graphemes: the input length is checked
  first (`InputTooLong`), then the `_utf8` forms validate the whole input
  with `std::str::from_utf8` (`InvalidUtf8 { valid_up_to }`), and only then
  is anything computed or an iterator returned. There is no output limit,
  because nothing is written.

### The subtle rules, as implemented

- **WB4.** After a scalar other than CR, LF and Newline (and not at the
  start of text), Extend, Format and ZWJ attach to the item before them:
  there is no boundary before them, and the rules after WB4 skip them, on
  both sides of a position. After sot, CR, LF and Newline they are an item
  of their own: `U+0301 a` has a boundary at 2. `a` U+00AD `b` and `a`
  U+200E `b` are one word; U+200E `a` breaks before `a`, as the annex says.
- **Two-scalar lookahead.** WB6 (letter before MidLetter or MidNumLetQ),
  WB7b (Hebrew letter before `"`) and WB12 (digit before MidNum or
  MidNumLetQ) look at the next item after the separator, across Extend,
  Format and ZWJ: `a.` U+0301 `b` is one word, `a.` U+0301 is three
  segments. WB7, WB7c and WB11 look at the item two back, carried by the
  iterator.
- **WB3c and WB3d** look at the scalars as written, before WB4: U+200D then
  an Extended_Pictographic scalar never breaks, even at the start of text,
  and a space, U+0301 and a space are two segments (the second space follows
  U+0301, not a space, as written).
- **WB15 and WB16.** Regional indicators pair from the left, counted after
  WB4, so Extend, Format and ZWJ between them do not interrupt the count:
  five regional indicators in a row give segments of 2, 2 and 1 indicators,
  and U+1F1FA U+0301 U+1F1F8 is one segment (where it is two grapheme
  clusters).

### What the default rules return

From the fixed tests (each also checked against the rules reference):

| Text | Segments (word segments in bold) |
| --- | --- |
| `The quick ("brown") fox can't jump 32.3 feet, right?` (curly quotes and apostrophe) | **The**, ` `, **quick**, ` `, `(`, `“`, **brown**, `”`, `)`, ` `, **fox**, ` `, **can’t**, ` `, **jump**, ` `, **32.3**, ` `, **feet**, `,`, ` `, **right**, `?` |
| `e.g.` | **e.g**, `.` |
| `'tis`, `dogs'` | `'`, **tis**; **dogs**, `'` |
| `1,234.56`, `1,,2` | **1,234.56**; **1**, `,`, `,`, **2** |
| `x86_64`, `foo_bar`, `_` | **x86_64**; **foo_bar**; `_` |
| `צה"ל` (with `"`), `צה״ל` (with U+05F4) | **צה"ל**; **צה״ל** |
| `カタカナひらがな` | **カタカナ**, `ひ`, `ら`, `が`, `な` |
| `中文字` | `中`, `文`, `字` (no word segments) |
| `日本語のテキスト` | `日`, `本`, `語`, `の`, **テキスト** |
| `ภาษาไทย` (Thai) | seven segments, one per letter, no word segments |
| `ພາສາລາວ` (Lao) | seven segments, one per letter, no word segments |
| `ភាសាខ្មែរ` (Khmer) | five segments: each consonant with its signs, no word segments |
| `나는 Chicago에 산다.` | **나는**, ` `, **Chicago에**, ` `, **산다**, `.` |
| U+1F469 U+200D U+1F4BB | one segment, not a word |
| 1 U+FE0F U+20E3, `#` U+FE0F U+20E3 (keycaps) | **1 U+FE0F U+20E3**; `#` U+FE0F U+20E3 |
| U+1F170 U+FE0F (negative squared A, emoji) | **U+1F170 U+FE0F** (ALetter) |
| `a\r\nb` | **a**, `\r\n`, **b** |

Hangul syllables are ALetter, so Korean written without spaces stays one
segment, and Latin and Hangul are not split (the annex leaves script
boundaries to tailoring).

### Word boundaries and grapheme clusters

Word segmentation and grapheme navigation are independent: the word crate
does not read the grapheme crate or its table, the grapheme crate does not
read the word crate, and neither result is adjusted to fit the other. The
default word rules do not guarantee that a word boundary is a grapheme
cluster boundary, and the official test files show it, in both versions.
`tests/fixtures/word-in-grapheme-15.0.0.txt` and
`word-in-grapheme-18.0.0.txt` keep minimal examples, each as a `word:` line
and a `grapheme:` line in the notation of the official test files; lines
copied from WordBreakTest.txt or GraphemeBreakTest.txt cite their line
numbers, the others are checked against the two rules references:

| Text | 15.0.0 | 18.0.0 | Why |
| --- | --- | --- | --- |
| `a` U+1F1E6 U+200D U+1F1E7 U+1F1E8 `b` | word boundary at byte 12 inside a cluster (WordBreakTest.txt line 1725, GraphemeBreakTest.txt line 613) | the same (lines 1848 and 837) | WB16 counts U+1F1E6 and U+1F1E7 as a pair across the ZWJ (WB4); GB12 counts only the adjacent U+1F1E7 U+1F1E8 |
| U+0600 `a`, U+070F `a` | at byte 2 | no word boundary inside | Prepend for graphemes; Format for words in 15.0.0, Numeric and ALetter in 18.0.0 |
| U+0D4E space | at byte 3 | at byte 3 | Prepend; ALetter for words |
| U+0E01 U+0E33 (Thai), U+0E81 U+0EB3 (Lao) | at byte 3 | at byte 3 | SpacingMark; Other for words |
| U+1000 U+1039 U+1001 (Myanmar), U+1780 U+17D2 U+1781 (Khmer) | no (two clusters) | at byte 6 | one cluster by GB9c (Linker, Consonant); the consonants are Other for words |

`tests/word_ucd.py` checks every example against the cited official lines
(or the references) and both crates of its version, requires a word boundary
inside a cluster in each, and reports how often it happens on its whole
corpus. `tests/word.rs` asserts the same cases.

**Cursor editing uses grapheme boundaries.** Moving a caret, deleting a
character or selecting by keyboard must land on extended grapheme cluster
boundaries (`next_grapheme_boundary`, `is_grapheme_boundary`,
`grapheme_boundaries` of the grapheme crate), never on word boundaries alone:
a word boundary can split a cluster, as above. Word boundaries are for
finding words (double-click selection, word counts, search tokens). A
caller that needs a word position a caret may use picks it from both crates
built for the same Unicode version, without changing either result:

```rust
use cascabel_unicode_grapheme::is_grapheme_boundary;
use cascabel_unicode_word::word_boundaries;

// Word boundaries that are also grapheme cluster boundaries: positions a caret may take when
// moving by words. The word and grapheme results themselves are unchanged.
fn caret_word_stops(text: &str) -> impl Iterator<Item = usize> + '_ {
    word_boundaries(text).filter(move |&b| is_grapheme_boundary(text, b))
}
```

(For U+1000 U+1039 U+1001 in an 18.0.0 build, `word_boundaries` yields 0, 6
and 9, `grapheme_boundaries` 0 and 9, and these stops 0 and 9; `tests/word.rs`
checks exactly this. `is_grapheme_boundary` reads context backwards on each
call; for long texts, walk both iterators together instead.) Whether to drop,
keep or report such a boundary is the caller's policy; this library sets
none.

### Tests

- `tests/word.rs` (`word_check --tiny`): fixed tests of every rule and of
  the cases above, including contractions, numbers with separators, mixed
  alphanumerics, Hebrew with quotation marks, Katakana, ExtendNumLet, CRLF,
  ZWJ emoji sequences, odd runs of regional indicators, format characters
  inside words, Extend runs of 100,000 scalars after a letter and after a
  separator, empty input and scripts without spaces, Newline then Extend,
  Hebrew letters with a quotation mark beside Latin letters, every ASCII
  scalar's Word_Break value, and keycaps and enclosed letters as word
  segments. Runs of 100,000 scalars (Extend, Format, regional indicators
  alone and each followed by an Extend) are read by the iterator, and the
  Extend and Format runs by `is_word_boundary` at every offset, under a
  30-second time budget checked between boundaries or offsets: linear code
  takes well under a second, so a cost quadratic in a run fails there
  instead of hanging (inside one segment the iterator returns only at its
  end, so there the budget is checked only then). On every text up to
  4 KiB it checks `next_word_boundary` and `is_word_boundary` against the
  iterator at every byte offset (and one past the end), the segments,
  words and counts against each other, and the bounded forms at the exact
  limit and one byte under it. It also checks the invalid UTF-8 classes.
  The same binary runs against either profile: `r49()` reads
  `WORD_RULE_PROFILE` and `UNICODE_VERSION` (and stops on any other pair,
  or a grapheme crate of another profile), and where the data of the two
  versions differ a test states both answers (`profiled`): the 17 changed
  Word_Break values and the narrower Extended_Pictographic (WB3c, including
  WordBreakTest.txt 18.0.0 lines 1853 and 1854), Indic conjuncts (Devanagari,
  Bengali, Malayalam with virama, ZWJ and ZWNJ, which are Extend for words,
  and Myanmar and Khmer, whose consonants are Other), a run of 100,000
  linkers and nuktas after a consonant, a run of 100,000 Format at the start
  of text, and the word-inside-cluster examples of each version.
- `tests/word_ucd.py WORD_CHECK UCD_DIR [GRAPHEME_CHECK [VERSION]]`: the
  binaries must report VERSION (default 15.0.0) and its profiles
  (`--unicode-version`, `--profile`); every scalar's Word_Break and
  Extended_Pictographic against its own parse of the official files (no
  generator code); every WordBreakTest.txt line with exact byte offsets and
  segment counts (1,823 lines and 6,244 boundaries for 15.0.0; 1,944 lines
  and 6,588 boundaries for 18.0.0; strings are sent with a length before each,
  as the 18.0.0 file holds U+0000); a rules reference written from the annex
  position by position (not as a state machine), which must first reproduce
  every test line and is then compared with the crate on 30,000 seeded
  strings rich in Extend, Format, ZWJ, regional indicators, the scalars whose
  values differ between the versions and the parts of Indic conjuncts; the
  word classification of every segment; and the grapheme report and
  fixtures above. Through `word_check --ucd-framed` every test line, sampled
  string and fixed text is also read every other way: segments, words,
  counts, and `next_word_boundary` and `is_word_boundary` at every byte
  offset (including offsets inside a scalar and one past the end), against
  the iterator.
- `tests/planted.py`: twenty-one word bugs (two in the forward cursor
  `word_boundaries_from`: an offset past the end yielding the end, and the
  backward state not read; and nineteen older ones: WB4 attachment, the WB4 skip in
  the lookahead and in the backward read, WB6, WB7b and WB12 lookahead, WB11
  context, WB15/WB16 pairing and its count across Extend, the cursor's
  backward parity, WB3c, WB3d, WB13b, the classification, two table rows
  and one value of the ASCII path, and two that keep every answer but are
  quadratic: `is_word_boundary` reading the context before WB3 to WB4, and
  the iterator recounting a regional indicator run), each caught by
  `word_check --tiny` (the last two by its time budget). `tests/planted.py
  --word-profile` plants, in an 18.0.0 word crate, eight bugs of what
  differs between the profiles (the crate stating profile `uax29-r41`, or
  `UNICODE_VERSION` 15.0.0; the 15.0.0 value of U+0600, U+00B8, U+070F,
  U+FE10 or U+19DA; U+2701 Extended_Pictographic), and, in copies of
  `generate_word.py`, three whose 18.0.0 output is wrong (`word.rs` copied
  unchanged, the profile line not rewritten, the last data line ignored);
  each is caught by `word_check --tiny`.

### Word measurements

`bench/bench_word.rs` and `bench/measure_word.py` measure the crate with the
corpora of `bench/corpus.py`, plus two fixed corpora of about 1 MiB: `prose`
(ASCII words with apostrophes, numbers with separators, punctuation, CR LF)
and `emoji` (the grapheme measurement's ZWJ sequences, flags, modifiers and
keycaps):

```sh
run_dir="$CASCABEL_SCRATCH/word-measure-$(date -u +%Y%m%dT%H%M%SZ)"   # new for every run
python3 -I unicode/bench/corpus.py "$run_dir/corpus"
python3 -I unicode/bench/measure_word.py unicode "$run_dir/current" \
    "$run_dir/corpus" "$UNICODE_UCD_DIR" 3 5   # REPS RUNS
```

One run on 2026-12-20, load average 0.6 to 1.2, n = 5 processes of 3
repetitions per row. Median MiB/s of input:

| Corpus (bytes / scalars / segments / words) | `word_boundaries` dev / `-O3` | `words` dev / `-O3` | `word_counts` dev / `-O3` | `bounded_word_counts_utf8` dev / `-O3` |
| --- | --- | --- | --- | --- |
| ascii (1,048,577 / 1,048,577 / 432,929 / 205,124) | 116.9 / 209.6 | 110.3 / 218.2 | 116.4 / 208.4 | 111.2 / 210.0 |
| prose (1,048,577 / 1,029,381 / 409,063 / 165,093) | 94.6 / 157.5 | 89.7 / 163.0 | 92.8 / 154.9 | 91.7 / 164.3 |
| latin (1,048,578 / 829,084 / 292,740 / 146,370) | 62.9 / 77.9 | 60.5 / 76.9 | 61.9 / 74.2 | 58.1 / 76.1 |
| mixed (1,048,576 / 482,805 / 229,499 / 76,421) | 46.0 / 49.6 | 47.2 / 49.8 | 47.5 / 49.8 | 44.9 / 49.1 |
| marks (1,048,569 / 524,285 / 1 / 1) | 41.7 / 38.5 | 42.6 / 40.1 | 42.4 / 40.5 | 40.5 / 39.8 |
| worst_fdfa (1,048,575 / 349,525 / 1 / 1) | 72.8 / 64.7 | 70.0 / 64.8 | 68.8 / 62.0 | 67.3 / 62.1 |
| emoji (1,048,580 / 423,461 / 211,768 / 35,094) | 68.8 / 74.4 | 67.5 / 74.3 | 67.8 / 74.7 | 64.9 / 72.5 |

- **Other modes.** `word_segments` and `word_count` ran within about 8% of
  `word_boundaries` on every corpus.
- **ASCII.** ASCII scalars take their value from a match, not the table.
  Before that path was added, an aborted run of the same benchmark
  segmented `ascii` at about 18 MiB/s in dev, `latin` at 22 and `mixed` at
  37 (dev only; that run is not reproducible from the committed tree).
- **Cursor.** `next_word_boundary` at every 64th byte offset processed
  1,427 MiB/s of `ascii` and 1,040 of `prose` in dev, and 239 to 505 on
  `mixed`, `emoji` and `latin`. It was not run on `marks` and `worst_fdfa`:
  each is one segment of about 1 MiB (`U+FDFA` is ALetter), every call reads
  forwards to its end, and 16,384 calls are quadratic by design. The first
  run, which did call it on `worst_fdfa`, was stopped after more than five
  minutes in that one mode.
- **Memory.** Iteration allocates nothing. Every mode's highest peak RSS
  was at most 116 KiB above the `read` floor (the highest peak RSS of the
  `read` mode on the same corpus and build); the per-mode medians range from
  11,044 to 11,424 KiB and the `read` medians from 11,080 to 11,376 KiB,
  within RSS noise.
- **After the review fixes.** The figures above are from the run on the
  code of 93bb464. `is_word_boundary` now applies WB3 to WB4 first, through
  a function the iterator also calls (inlined). Rerun one after the other
  with the same parameters, the tree with that change ran at 0.97 to 1.11
  times the mean of three runs of the earlier code per corpus and mode in
  dev, and 0.94 to 1.08 at `-O3` (medians 1.03 and 0.995), and every binary
  had the same size. Without the inlining, the dev build iterated `ascii`
  9% to 11% and `prose` 4% to 10% slower (means of two runs).
- **Table and binary size.** `word.txt` is 15,824 B (1,978 runs of 8 bytes).
  A probe program that prints `word_count` of standard input is 21,288 B
  larger than the same program printing `text.len()` in dev and 20,800 B
  larger at `-O3`, code and table together.
- **No change for other consumers.** `src/lib.rs`, `generate.py` and the
  grapheme crate are unchanged by this feature; `bench.rs` (transforms only)
  built to 412,208 B dev and 431,456 B at `-O3` in this run.
- **No baseline.** There is no earlier word implementation to compare with.

## Data and independent checks

Unicode data © 1991–2026 Unicode, Inc. This adapter generates a new table
format from CPython Unicode 15.0.0 data (or, with `generate_ucd.py`, from the
official files of a named version). The generator copies the Unicode
permission notice from LICENSE-UNICODE into the output directory. Preserve it
with derived data and binaries. The notice comes from
https://www.unicode.org/license.txt. The independent source fixtures stay
outside the repository. The checker pins their SHA-256 digests in tests/ucd.py.

The checks fall into two separate kinds:

- **Source table generation.** `generate.py` derives every table from
  CPython's `unicodedata` (Unicode 15.0.0). `tests/compare.py` compares the
  Rattle build with that same CPython data. It therefore checks the Rattle
  code and the table format, not the data source.
- **Independent reference testing.** `tests/ucd.py` never imports
  `unicodedata`. It parses the official Unicode 15.0.0 files and checks:
  - the full NFC and NFKC matrix of NormalizationTest.txt, plus Part 1
    invariance; every one of those strings also goes through `bounded` and
    `bounded_utf8`, which must equal the unbounded functions;
  - CaseFolding.txt, statuses C and F;
  - field 6 of UnicodeData.txt, the decimal digit value, which must be
    present exactly for general category Nd.
- **Grapheme reference testing.** `tests/grapheme_ucd.py` shares no code with
  `generate_grapheme.py`. It parses GraphemeBreakProperty.txt,
  emoji-data.txt and (18.0.0) the Indic_Conjunct_Break lines of
  DerivedCoreProperties.txt on its own and compares every scalar's
  properties (for 15.0.0, Indic_Conjunct_Break must be None everywhere). It
  then checks every line of GraphemeBreakTest.txt (15.0.0: 602 lines, 1,716
  boundaries; 18.0.0: 853 lines, 2,400 boundaries): the exact byte offset of
  every boundary and the cluster count, with every other reading (clusters,
  counts, cursor and boundary test at every byte offset, bounded entry
  points) checked on each line by `grapheme_check`. It also has its own rules
  reference, written from the annex's rule list and deciding each position
  by reading back over the prefix (not with a carried state like the crate).
  The reference must agree with every test line first; then the crate must
  agree with it on seeded pseudo-random strings (15.0.0: 30,000 strings,
  179,423 boundaries; 18.0.0: 40,000 strings, 257,616 boundaries, 10,000 of
  them drawn mostly from conjunct scalars) and, for 18.0.0, on the 26 GB9c
  lines of `tests/fixtures/grapheme-gb9c-18.0.0.txt`, each checked to be a
  line of the pinned official file that needs GB9c. The table is generated
  from the official property files, not from CPython, so this test is
  independent of the rules engine but shares the property data's source.
- **Word reference testing.** `tests/word_ucd.py` likewise shares no code
  with `generate_word.py` or `src/word.rs`. It compares every scalar's
  Word_Break and Extended_Pictographic with its own parse, checks every line
  of WordBreakTest.txt (1,823 lines for 15.0.0; 1,944 for the opt-in 18.0.0
  crate) by exact byte offsets and segment
  counts, and compares the crate with a position-by-position rules
  reference on a seeded sample (see Word boundaries, Tests).

| Fixture | SHA-256 |
| --- | --- |
| NormalizationTest.txt | `fb9ac8cc154a80cad6caac9897af55a4e75176af6f4e2bb6edc2bf8b1d57f326` |
| CaseFolding.txt | `cdd49e55eae3bbf1f0a3f6580c974a0263cb86a6a08daa10fbf705b4808a56f7` |
| UnicodeData.txt | `806e9aed65037197f1ec85e12be6e8cd870fc5608b4de0fffd990f689f376a73` |

All three files come from https://www.unicode.org/Public/15.0.0/ucd/. The same
three digests appear inside that directory's UCD.zip.

Run from the repository root with RATTLE, RATTLE_CHECKOUT and a disk-backed
CASCABEL_SCRATCH set. Supply a populated directory for offline checks or
fetch the three official files as follows.

```sh
set -eu
export UNICODE_UCD_DIR=$(mktemp -d "$CASCABEL_SCRATCH/ucd.XXXXXXXX")
for name in NormalizationTest.txt CaseFolding.txt UnicodeData.txt; do
    curl -fsSL "https://www.unicode.org/Public/15.0.0/ucd/$name" -o "$UNICODE_UCD_DIR/$name"
done
bash unicode/check-with-rattle.sh
```

The script runs these steps in order:

1. Generates the tables and checks both pin files.
2. Checks that `lib.rs` names no Cascabel crate.
3. Builds the self-check with an unproved build.
4. Runs the fixed regression tests (`--tiny`).
5. Runs `tests/compare.py` and `tests/ucd.py`. Then builds and runs
   `tests/bridge.rs` (the agreement test of the helper copies against
   `unicode_bounds`, see PROOF-STATUS.md), and builds the self-check with the
   feature `unicode_bounds` (see Calling the proved helpers) and runs
   `--tiny`, `compare.py` and, with UNICODE_UCD_DIR, `ucd.py` on it. A
   bridge built against that linked adapter must refuse to run.
5c. Builds `tests/caseless.rs` against the same `lib.rs` and runs its fixed
    tests, `tests/caseless_cpython.py` (keys and predicates) and
    `tests/caseless_alloc.py` (see Caseless matching).
6. Runs the grapheme steps, when UNICODE_UCD_DIR also holds the three
   grapheme files. It runs `generate_grapheme.py` into the same output and
   checks its pin. It checks that `grapheme.rs` names no Cascabel crate. It
   builds `tests/grapheme.rs`, runs its fixed tests, checks
   `--unicode-version` (15.0.0) and `--profile` (`uax29-r41`) and runs
   `tests/grapheme_ucd.py`. Otherwise it prints which files are missing and
   skips these steps.
6d. Runs the word steps, when step 6 ran and UNICODE_UCD_DIR also holds
    WordBreakProperty.txt and WordBreakTest.txt: `generate_word.py` into the
    same output, its pin, the check that `word.rs` names no Cascabel crate,
    the build of `tests/word.rs` (against the word crate, and the grapheme
    crate, which only the test uses), its fixed tests, `--unicode-version`
    (15.0.0), `--profile` (`uax29-r41`) and `tests/word_ucd.py` (see Word
    boundaries). Otherwise it prints which files are missing.
6c. With UNICODE_UCD_DIR holding DerivedNormalizationProps.txt,
    UnicodeData.txt, CaseFolding.txt and NormalizationTest.txt, runs
    `tests/nfkc_casefold_refusals.py`, then `generate_nfkc_casefold.py` into
    the same output, checks its pin, builds `caseless_check` with the feature
    `nfkc_casefold`, runs its fixed tests, `tests/caseless_ucd.py` and
    `tests/caseless_alloc.py --identifier`. Otherwise it prints which files
    are missing.
6b. With every file of `versions/15.0.0/sources.sha256` but
    WordBreakProperty.txt (which only `--word` reads) in UNICODE_UCD_DIR, runs `generate_ucd.py 15.0.0 --grapheme` (with `--word`
    when step 6d ran) into a separate directory. Its output must be
    byte-identical to the output of steps 1, 6 and 6d (`tests/ucd_tables.py`:
    the two generators of this tree agree) and match the same pin files (the
    `tests/data*.sha256` pins, which are the evidence that the output is
    preserved against earlier trees). Then it runs
    `version_diff.py --cross-check 15.0.0` against the built `unicode_check` and
    `grapheme_check`, and `tests/ucd_tools.py` (see Tests of the tools): the
    refusals, the string model against NormalizationTest.txt and the report
    of `version_diff.py` (with the 18.0.0 files too, when present).
7. Runs `tests/alloc.py`: the peak RSS of each tested refusal (input limit,
   invalid UTF-8, output limits 0 and 65,536, and per normalizing transform
   the largest limit the early check refuses and an output refusal after the
   early check) must stay within 64 × `max_output_bytes` (0 for the early
   refusals) plus a 16 MiB margin above the floor, and each refusal after
   the early check must reach its computed scratch less the margin (see
   Bounded transforms).
8. Runs `tests/planted.py`, in which fifteen deliberate bugs must each fail
   `--tiny` (four of them in the table lookup `floor`), three bugs in the
   helper copies must each fail the bridge, one
   bug that loosens the early output check must fail `tests/alloc.py`, and
   fifteen grapheme bugs must each fail the grapheme `--tiny` when step 6
   ran, and twenty-one word bugs must each fail the word `--tiny` when step 6d
   ran. Twelve caseless bugs, and four identifier bugs when step 6c ran, must
   each fail `caseless_check --tiny`; one caseless allocation bug, and three
   identifier allocation bugs when step 6c ran, must fail
   `tests/caseless_alloc.py`; with DerivedNormalizationProps.txt, three
   `generate_nfkc_casefold.py` bugs must fail
   `tests/nfkc_casefold_refusals.py` (see Caseless matching, Tests). When step 6b ran, five bugs planted in a copy of `generate_ucd.py`
   must each be caught. Four must be caught by the byte equality with the
   CPython output: a range of UnicodeData.txt not expanded, whitespace
   without Bidi_Class B, simple instead of full case folding, and
   composition exclusions dropped together with their check. One must be
   caught by the generator's own derived-property check: composition
   exclusions dropped. Two bugs in the model of `version_diff.py` must each
   fail `--cross-check`. Twenty-four bugs in the tools must each fail their
   section of `tests/ucd_tools.py` (run with `--upgrade` when
   UNICODE_UPGRADE_UCD_DIR holds the 18.0.0 files): twelve in the refusals of
   `generate_ucd.py`, `generate_grapheme.py` and `generate_word.py` (three of
   them for `--word`, two for grapheme rule profiles: `--grapheme` for a
   version without a profile, and a profile whose GraphemeBreakTest.txt is
   not pinned counted as complete; two for the 18.0.0 word rule profile: a
   profile whose WordBreakTest.txt is not pinned counted as complete, and a
   manifest pin that differs from `generate_word.py`'s accepted; two remove the refusal to mix Unicode
   versions in one output directory, from `generate_grapheme.py` and from
   `generate_ucd.py`), one in its string model and eleven in the report of
   `version_diff.py` (three of them Indic_Conjunct_Break dropped from the
   model, the rules gap computed with the new profile, and
   `grapheme_rules.NEW` repurposed for the new profile's own result) (see
   Tests of the tools); two of the `--word` ones are reported as skipped
   when UNICODE_UCD_DIR lacks WordBreakProperty.txt, and the four that need
   the 18.0.0 profile are reported as skipped when UNICODE_UPGRADE_UCD_DIR
   lacks the 18.0.0 files (DerivedCoreProperties.txt included); the two word
   profile ones also need the 18.0.0 WordBreakProperty.txt and are reported
   as skipped without it. With
   UNICODE_UPGRADE_UCD_DIR set, one bug that keeps `UNICODE_VERSION` 15.0.0
   in the 18.0.0 output must be caught too.
9. Runs `demo/build.sh`.
10. With UNICODE_UPGRADE_UCD_DIR holding the 18.0.0 files, runs the
    demonstration upgrade (see Unicode versions): generation with
    `--grapheme`, its pins (`tables.sha256`, `tables-grapheme.sha256`), the
    build, `--tiny`, `--unicode-version`, `tests/ucd.py` for 18.0.0; the
    18.0.0 grapheme crate: the check that its `grapheme.rs` names no Cascabel
    crate, the build of `tests/grapheme.rs`, `--tiny`, `--unicode-version`
    (18.0.0), `--profile` (`uax29-r49`), `tests/grapheme_ucd.py ... 18.0.0`
    and `tests/planted.py --grapheme-profile`, in which twelve GB9c bugs must
    each fail the 18.0.0 grapheme `--tiny`; then `--cross-check` for 18.0.0
    against both builds and the 15.0.0 to 18.0.0 report, whose listing must
    match `versions/18.0.0/reports.sha256`. When only
    DerivedCoreProperties.txt is missing (only the 18.0.0 grapheme rule
    profile reads it), the transform part still runs (generation without
    `--grapheme`, `tables.sha256`, the build, `--tiny`, `--unicode-version`,
    `tests/ucd.py` and `--cross-check` of the transforms), and the grapheme
    crate, its planted bugs, the report and the 18.0.0 cases of
    `tests/ucd_tools.py` and `tests/planted.py` are reported as skipped,
    naming the file. When the grapheme crate ran and UNICODE_UPGRADE_UCD_DIR
    also holds WordBreakProperty.txt and WordBreakTest.txt, the 18.0.0 word
    crate too: generation with `--grapheme --word`, `tables-word.sha256`, the
    check that its `word.rs` names no Cascabel crate, the build of
    `tests/word.rs` against it and the 18.0.0 grapheme crate, `--tiny`,
    `--unicode-version` (18.0.0), `--profile` (`uax29-r49`),
    `tests/word_ucd.py ... 18.0.0` and `tests/planted.py --word-profile`
    (eight crate bugs and three `generate_word.py` bugs, each must fail the
    18.0.0 word `--tiny`). Without those two files the rest runs and the word
    crate is reported as skipped, naming them. Otherwise it prints which
    files are missing.

With UNICODE_UCD_DIR unset the script reports the independent check as
skipped. The Python comparison still runs. The independent fold check
uses statuses C and F for default full folding. Locale-specific Turkic
mappings and simple-only alternatives are excluded. The verified build of
`proved/` needs Bazel; see PROOF-STATUS.md.

## Qualification: lightweight, smoke, full, proof and strict

Five commands check this folder. The first is the one consumers use; the
other four are for qualifying a release and never skip anything silently.
All run from the repository root with RATTLE, RATTLE_CHECKOUT and a
disk-backed CASCABEL_SCRATCH set. Durations are from this host (12 threads,
load average about 2) and vary with load.

| Command | Requires | Guarantees | Time |
| --- | --- | --- | --- |
| `bash unicode/check-with-rattle.sh` (lightweight) | nothing beyond the compiler; `UNICODE_UCD_DIR` and `UNICODE_UPGRADE_UCD_DIR` optional | every step whose files are present; each step whose files are absent prints a line saying it was skipped and the run still exits 0 | about 4 min with no fixtures, about 17 min with both |
| `python3 -I unicode/qualify.py smoke` | both fixture directories (below) | generation of both versions, every table pin, the `UNICODE_VERSION` and rule profile each generated crate states, `--tiny` of `unicode_check`, `grapheme_check` and `word_check` of both versions with their reported version and profiles, `--tiny` of `caseless_check` with and without `nfkc_casefold` for 15.0.0 only (no caseless check of 18.0.0 is built anywhere), the neutral demo | under 1 min (15 s measured) |
| `python3 -I unicode/qualify.py full` | both fixture directories | `check-with-rattle.sh` in strict mode (every step, both versions, every planted control), then the qualification's own tests | about 19 min (1114 s measured) |
| `python3 -I unicode/qualify.py proof` | `BAZEL`, `BAZEL_OUTPUT_BASE`, `BAZEL_REPOSITORY_CACHE`, a Rattle checkout at the MODULE.bazel commit, no `.bazelrc.user` | the verified build of `//unicode/proved:unicode_bounds`, `VERIFY_STRICT=1 ./verify.sh` for it, and the false variants (`FALSE_VARIANTS`, 26: 21 since the GB9c and GB11 proofs, five more that edit `specs/Lib.antt`) each refused at the theorem, with exactly one error, at the function or lemma that refuses it | 44 s with a warm output base (all 26 variants); a cold one took about 170 s before |
| `python3 -I unicode/qualify.py strict` | all of the above and a clean tree | smoke, full and proof, all three required | about 19 min (1148 s measured) |
| `python3 -I unicode/qualify.py restore` | nothing | after a proof pass was killed outright: puts back every file its restore record names and removes the record (below) | under 1 s |

**Fixture directories.** `UNICODE_UCD_DIR` must hold every file of
`versions/15.0.0/sources.sha256` and `fixtures.sha256`, and
`UNICODE_UPGRADE_UCD_DIR` every file of `versions/18.0.0/sources.sha256` and
`fixtures.sha256`, each under its own name in a flat directory (see Unicode
versions for where each is published). Before anything runs, every pass that
needs them checks every file: present, its header naming no other Unicode
version (emoji-data.txt: no other emoji version), and its SHA-256 equal to
the pin. All problems are listed at once, for example:

```text
qualify: inputs refused before anything ran:
  UNICODE_UPGRADE_UCD_DIR (...) lacks DerivedCoreProperties.txt (listed in versions/18.0.0/sources.sha256)
  UNICODE_UPGRADE_UCD_DIR/GraphemeBreakTest.txt is the file of Unicode 15.0.0, but UNICODE_UPGRADE_UCD_DIR is selected as Unicode 18.0.0
```

The proof pass never creates a Bazel output base: `BAZEL_OUTPUT_BASE` must
name an existing one. Only the committed `.bazelrc` configures Bazel: the
pass refuses to start while the git-ignored `.bazelrc.user` exists (which
`.bazelrc` would import and `git status` does not show; with `build
--output_groups=code` in it, the build passed without checking the
theorem), and it starts Bazel with `--nosystem_rc --nohome_rc`. The
manifest records those startup options and the SHA-256 of `.bazelrc`.

It applies each false variant to `unicode/proved` in place, builds it and
restores the files it changed; it then builds the restored tree again and
requires `git status` to be what it was before. A variant edits one file or
several. Five of them edit `specs/Lib.antt`, so that the GB9c and GB11
theorems themselves, and not only the contracts of the functions in
`src/lib.rt`, must refuse a wrong rule:

- three change the transition in `src/lib.rt` and the spec step together,
  so every function contract still holds;
- two change only the declarative rule.

`qualify.py` refuses to run the pass unless each of the two proofs has at
least one variant of each kind. A variant counts as refused only
when the build exits non-zero, prints that the theorem of
`//unicode/proved:unicode_bounds` failed, reports exactly one error, and
that error is the expected one (for a function, "`NAME` has goals that its
tactic doesn't prove"; for a lemma, "the goal does not follow"; for a closed
witness of GB9c or GB11, the exact type mismatch that `REFUSAL_MESSAGES` in
`qualify.py` states, which shows the checker computed the rule on that
sequence and the claim did not fit) at the line
where the function or lemma that must refuse it is defined. One variant is
refused inside the induction step `run-step`, in its where-clause; for it
the error must be at the exact line that the variant's anchor text names
inside `run-step`. Do not edit
`unicode/proved` while it runs. It shuts the Bazel server down at the end.

**Interrupting a pass.** SIGTERM (what `timeout` and most job runners
send), SIGHUP and SIGINT stop the run cleanly: the false variant is put
back, the step running is stopped, the Bazel server is shut down, the work
directory is removed and `failed.json` is written; the exit status is 128
plus the signal number (143 for SIGTERM). Before each false variant is
written, the pass writes a restore record, `unicode-qualify-restore.json`,
to the git directory (`git rev-parse --git-path
unicode-qualify-restore.json`; beside `qualify.py` outside a git checkout).
It holds the original bytes of every file the variant changes, and it is
removed only once they are all back. `restore` checks every file first. If
any file holds neither its variant nor its original, it refuses and writes
nothing. If
the pass is killed outright (SIGKILL, power loss), the record remains, and
every pass of `qualify.py` and `check-with-rattle.sh` (both modes, exit 3)
refuse to start until you run:

```sh
python3 -I unicode/qualify.py restore
```

It puts back the file the record names if it still holds the false variant,
and removes the record. If the file changed since, it changes nothing and
says to restore the file by hand (`git diff`, `git checkout`) and remove the
record. After an outright kill the Bazel server may still run: shut it down
with `"$BAZEL" --nosystem_rc --nohome_rc --output_base="$BAZEL_OUTPUT_BASE"
shutdown`. The work directory named
`$CASCABEL_SCRATCH/qualify-work-TIME-PID` may also remain and can be
removed.

```sh
export UNICODE_UCD_DIR=...          # the official 15.0.0 files
export UNICODE_UPGRADE_UCD_DIR=...  # the official 18.0.0 files
export BAZEL=... BAZEL_OUTPUT_BASE=... BAZEL_REPOSITORY_CACHE=...
python3 -I unicode/qualify.py strict --out "$CASCABEL_SCRATCH/qualify-$(date -u +%Y%m%dT%H%M%SZ)"
```

**The run directory and the manifest.** `--out` names a directory that must
not exist (the default is a new `$CASCABEL_SCRATCH/qualify/PASS-TIME-PID`).
Each pass writes its log there (`smoke.log`, `full.log`, `proof.log`, and
the proof pass also the log of each false variant and of `verify.sh`).
Bulky build output goes to a separate directory under CASCABEL_SCRATCH that
is removed at the end (`--keep` keeps it).

The manifest is derived from the logs, not from a list of what should have
run. Every step prints `@@ section NAME` when it starts, and a pass prints
`@@ complete` when it finishes. A section passes only when all of these hold:

- it started;
- the pass exited 0 and printed its completion line after it;
- no line in it says it was skipped;
- it printed every result line that section must print;
- its counts reach every expectation qualify.py sets for it
  (`EXPECTATIONS`).

Its counts are read from those result lines. A line saying "skip",
"skips", "skipped" or "skipping" counts as a skip. The expectations are:

- exact values for counts fixed by a pinned input, such as the
  GraphemeBreakTest.txt lines (602 for 15.0.0, 853 for 18.0.0), the
  WordBreakTest.txt lines (1823, 1944), the NormalizationTest.txt lines and
  every scalar (1112064);
- floors for what may grow: planted controls per section (and the plant
  counts in a summary line must add up to the table lines that section
  printed), self-test cases, sampled strings;
- equalities such as crates proved = crates and false variants refused =
  false variants (at least 10).

Otherwise its status is `missing`, `failed`, `skipped`, `no-result` or
`short`. A planted control that is NOT CAUGHT also fails the pass. A
skipped step, or one that ran fewer cases than expected, therefore cannot
appear as passed. After every pass, HEAD and `git status --porcelain` are
read again; if either differs from the start, the run fails. If every required section of every required pass passed, the run
writes `manifest.json` and `manifest.json.sha256`, prints the SHA-256 and
exits 0. Otherwise it writes `failed.json` (the same form, with `"result":
"failed"` and the reasons), exits 1, and writes no `manifest.json`.

The manifest (`"format": "cascabel-unicode-qualification/1"`) records:

- the commit and `git status --porcelain` at the start, and again at the
  end of each pass (`tree_at_end`; they must be equal);
- every pinned input actually verified: version, file, pin file, SHA-256
  and the version its header states;
- per pass: status, seconds, log name and the log's SHA-256;
- per section of each pass: name, status and counts;
- the planted controls, per section, with caught and total, and the overall
  caught/total;
- the Unicode versions built, with the version each library reported and
  its grapheme and word rule profiles (taken from the binaries' output);
- the tools: Python and its `unicodedata` version, the Rattle commit and the
  commit MODULE.bazel pins, the compiler's SHA-256, Bazel (with the proof
  pass: its startup options and the SHA-256 of `.bazelrc`), git, bash and
  sha256sum.

A passed proof-only run builds no Unicode data, so its manifest lists no
versions built and no problem.

**Strict mode of `check-with-rattle.sh`.** `UNICODE_CHECK_STRICT=1` (what the
full pass sets) does three things. Before anything runs, it requires every
pinned file of both versions (`sources.sha256` and `fixtures.sha256`),
present and matching its digest, and exits 3 otherwise. It prints the
section and completion lines. And a step that would report itself skipped
stops the run with exit 3. The variable must be `1`, empty or unset: any
other value, `0` included, stops the script with exit 2 and a message.
Without the variable, the script's output and behaviour are as before,
except that in both modes it refuses with exit 3 while a restore record of
`qualify.py` exists (see Interrupting a pass).

**Tests of the qualification itself** (run by the full pass):

- `tests/qualify_fixed.py` has fixed cases, with no build: input refusals on
  constructed pin files; the generated-version and profile checks; the
  manifest derivation on constructed logs (missing, skipped, skipping,
  no-result, incomplete, non-zero exit, unknown section, NOT CAUGHT); the
  expectations (a count below its floor, unequal, absent, too few plant
  lines, plant counts not adding up) and that every expectation names a
  count its section can print; failed runs writing no `manifest.json`, and
  a passed proof-only run with no problem; the false-variant refusal check
  on constructed bazel logs (exit 0, no theorem line, a refusal at another
  function, another line or another lemma, two errors, and for an anchored
  variant another line of the item or an anchor outside it: each NOT
  REFUSED), every false variant applying to `proved/`, and the variants of
  the declarative rules being required; the restore of a false variant
  after a normal end, an exception, SIGTERM (the step `Log.run` started
  must not outlive it) and SIGHUP, and `repair_variant` after SIGKILL; the
  same for a variant of two files, and a refused repair of two files
  writing neither; a moved HEAD and a changed `git status`; a `.bazelrc.user`; and
  `check-with-rattle.sh` stopping before its first section in strict mode
  (an unset or empty directory, a missing source and fixture file, an
  altered source and fixture file), for `UNICODE_CHECK_STRICT=0`, and with
  a restore record in both modes.
- `tests/qualify_negative.py` runs the strict check end to end. It must
  fail, early and with no `manifest.json`, for: a missing 18.0.0 file
  (DerivedCoreProperties.txt); an unset `UNICODE_UPGRADE_UCD_DIR`; a missing
  word file in either version (WordBreakProperty.txt for 18.0.0,
  WordBreakTest.txt for 15.0.0); the 15.0.0 GraphemeBreakTest.txt in the
  18.0.0 directory; the two directories swapped; a committed copy of the
  repository with one uncommitted file (strict runs on a clean tree only);
  and two copies of the repository whose 18.0.0 `lib.rs` states
  `UNICODE_VERSION` 15.0.0. In the
  first copy, generate_grapheme.py's own guard refuses. The second rewrites
  `lib.rs` after every generator ran, so qualify.py's own check must refuse
  it.
- `tests/planted.py --qualify` holds 43 qualification bugs (18 before an
  earlier round's review fixes, 35 before the variants of the declarative
  rules). Each is caught by `tests/qualify_fixed.py` (40) or
  `tests/bench_refusal.py` (3).
- `tests/bench_refusal.py` is described under Measurements.

**Historical recorded runs.** Logs from earlier development runs are not
committed; reproduce current results with `python3 -I unicode/qualify.py strict`
and `bash unicode/check-with-rattle.sh`. An earlier `qualify.py strict` run
(manifest SHA-256
4ad8c577b32daa847ebac2f9873bf40cdbc4c3f936246aa6250826c5e3528a8b) exited 0 in
1148 s and recorded:

- 21 pinned inputs verified;
- smoke: 5 of 5 sections passed (15 s);
- full: 23 of 23 sections passed (1113 s);
- proof: 3 of 3 sections passed (20 s);
- planted controls: 142 of 142 caught (101 in step 8, 12 GB9c, 11 word
  profile and generator, 18 qualification);
- versions built: 15.0.0 with profiles uax29-r41 for both crates, and
  18.0.0 with uax29-r49 for both.

The tests then gained the dirty-tree case (8 end-to-end cases became 9).
The subsequent `qualify.py strict` run exited 0 in 1148 s, with the same
section, input and planted counts, 9 negative cases, and manifest SHA-256
014ddb0bec7f1f45e6d3216d29013f4e811aa1b46bacbfef96ca601a1380d725.

After review fixes, `qualify.py strict` exited 0 in 1205 s, with
manifest SHA-256
c56dda26d40fa244109693a45ba91d003ff84ca96d331e77a5f4588e93d6b2fe. It
recorded 21 pinned inputs; smoke 5 of 5 sections (16 s), full 23 of 23
(1166 s), proof 3 of 3 (23 s); 158 of 158 planted controls caught (the
qualification plants grew from 18 to 34); 266 qualify_fixed cases; and
HEAD and git status unchanged at the end of every pass. Plain
`check-with-rattle.sh` ran in 18m59s with both fixture variables set and in
4m11s with neither.

With the migration report, the full pass has 24 required sections (the new
one is `migration`, step 11). `qualify.py full` passed in 1175 s: 24 of 24
sections, 199 of 199 planted controls (7 in `migration`), 513
qualify_fixed cases, manifest SHA-256
7c51fa354f340f3a328dafd3ea4e4dd30f1c17402461a93be6c5f4f83f1e3c52. Its
`migration` section recorded keys 82, scalars 242, the changed keys per
function (nfc 4, nfd 4, nfkc 7, nfkd 7, casefold 2, default_caseless_key 2,
canonical_caseless_key 6, compatibility_caseless_key 9,
nfkc_then_casefold 9, is_other 17, is_python_whitespace 0,
decimal_digit_value 3, grapheme_boundaries 12, grapheme_count 12,
word_boundaries 20, segment_count 20, word_count 11), 0 separated and 64
newly colliding pairs over 9 key functions, 87 and 20 for the per-scalar
counts, 5574 fixed cases and 7 planted bugs. The proof pass was not run on
that snapshot, so it was not a strict run.

After the migration review fixes, `qualify.py full` passed in 1210 s: 24 of 24
sections, 208 of 208 planted controls (16 in `migration`), 546
qualify_fixed cases, manifest SHA-256
b1860d3d3929268b18fa0c0de8540c526e3708b149850bdba12feae8840a9952, with
every `migration` count at its exact expected value. Plain
`check-with-rattle.sh` ran to its last step in 19m14s with both fixture
variables set and in 3m40s with neither. (The current proof pass covers 2 `pub struct` / 60 `pub fn` / 2 internal
`#[total]` functions, 15 proof modules (10 declarative), 90 false variants,
and 3 live linked-build bypass controls totaling 24 plants — 6 lib, 10 grapheme,
8 word; see [PROOF-STATUS.md](PROOF-STATUS.md).)

## Measurements

`bench/` holds the benchmark sources (see `bench/README.md`). A baseline
`unicode/` folder is exported from the base commit, and both trees are
measured with the same script and corpus. The corpora are synthetic, with
seed 20261220:

- `ascii`, `latin` and `mixed`, 1 MiB each;
- `worst_fdfa`, U+FDFA repeated;
- `marks`, one base letter followed by about 524k combining marks.

```sh
export TMPDIR="$CASCABEL_SCRATCH/tmp"
mkdir -p "$TMPDIR" "$CASCABEL_SCRATCH/baseline"
git archive <base-commit> unicode | tar -x -C "$CASCABEL_SCRATCH/baseline"
bash unicode/bench/run.sh "$CASCABEL_SCRATCH/baseline/unicode" 3 5 2   # REPS RUNS ROUNDS
# run.sh prints "bench: writing DIR", a new directory for this run
python3 -I unicode/bench/summarize.py DIR DIR/summary.json
```

**Benchmark output is never replaced.** Each run of `run.sh` or
`run_short.sh` writes a new directory, `$CASCABEL_SCRATCH/unicode-measure-TIME-PID`
(`unicode-measure-short-TIME-PID`). It writes `UNICODE_BENCH_OUT` instead
when that is set, and refuses it if it exists. Every writer in `bench/`
refuses an existing output with exit 2 and changes nothing: `corpus.py`,
`short_corpus.py`, each `measure*.py` (its OUT_DIR), and `summarize.py` and
`compare_short.py` (their output file, checked before any work), and
`ab.py`, `ab_summary.py` and `cursor.py` (see Measured lookup change and
cursors).
`tests/bench_refusal.py` checks all fourteen writers and that a new corpus
directory is still written (a previous round lost an original measurement
file when a later run wrote over it). Its numbers below predate this rule.

The numbers below come from one such run against base commit 7dde8f5, made
after the output-limit check before the scratch was added. Each tree was
measured in 2 alternating rounds, giving n = 10 samples per row. The host load
average varied between about 2.6 and 20 during the run.

- Throughput is the median in MiB/s.
- Peak RSS is the median `ru_maxrss` of the whole process, in KiB.
- Throughput depends on load, so compare the medians with the min–max ranges
  recorded in the JSON.

The generated tables grew from 160,494 B at the baseline to 197,625 B now
(+37,131 B: nfd 28,854, nfd_values 7,869, digits 408). `bench.rs` uses only
the old API and builds against both trees:

| Binary | Baseline | Current | Delta |
| --- | --- | --- | --- |
| dev | 375,200 B | 412,152 B | +36,952 B |
| `-O3` | 395,776 B | 431,456 B | +35,680 B |

Old API, baseline → current, dev build:

| Corpus / function | MiB/s | Peak RSS KiB |
| --- | --- | --- |
| latin `nfkc` | 5.43 → 4.66 | 51,220 → 19,004 |
| latin `nfkc_then_casefold` | 4.47 → 3.92 | 51,476 → 19,260 |
| mixed `nfkc` | 8.39 → 7.46 | 43,924 → 13,372 |
| mixed `nfkc_then_casefold` | 6.63 → 5.66 | 33,300 → 14,652 |
| marks `nfkc` | 14.42 → 11.31 | 20,244 → 11,224 |
| marks `nfkc_then_casefold` | 10.55 → 8.65 | 19,476 → 28,220 |
| worst_fdfa `nfkc` | 1.30 → 1.28 | 209,776 → 118,326 |
| latin `casefold` | 24.05 → 24.36 | 11,084 → 11,148 |

- **Slower NFKC on non-ASCII text.** At `-O3` the old NFKC paths ran at
  0.81–0.95× the baseline on latin, mixed and marks (dev: 0.78–0.89×). For
  example, latin `nfkc` went from 5.49 to 4.46 MiB/s at `-O3`. worst_fdfa
  `nfkc` ran at 1.01× (dev 0.99×). The shared normalization engine is
  therefore slower than the old code on non-ASCII text.
- **Lower memory, with one exception.** The NFKC paths use less peak memory
  everywhere except marks `nfkc_then_casefold`. The cause of that rise is
  unexplained.
- **`casefold` is unchanged.** Its code did not change. It measured 1.01× in
  dev and 1.05× at `-O3`. (An earlier run measured 0.84–0.93× in dev, so
  differences of this size are within run-to-run noise.)
- **ASCII figures measure a copy.** On ASCII input, `nfkc`, `nfc` and the
  bounded NFC and NFKC modes take a copy-only fast path. Their median
  throughput of about 34,000–47,000 MiB/s does not measure normalization.

New API, current tree only, median MiB/s (dev / `-O3`):

| Function | latin | mixed | marks | worst_fdfa |
| --- | --- | --- | --- | --- |
| `nfc` | 4.42 / 4.54 | 8.31 / 8.70 | 10.94 / 10.98 | 12.45 / 12.10 |
| `bounded` Nfc | 4.36 / 4.49 | 8.23 / 8.67 | 10.93 / 10.91 | 12.40 / 11.92 |
| `bounded` Nfkc | 4.19 / 4.36 | 6.65 / 7.12 | 10.57 / 10.43 | 1.13 / 1.19 |
| `bounded` NfkcThenCasefold | 3.14 / 3.09 | 4.77 / 4.94 | 6.94 / 6.66 | 0.66 / 0.67 |
| `bounded_utf8` Nfkc | 4.24 / 4.43 | 6.69 / 7.09 | 10.64 / 10.34 | 1.13 / 1.21 |
| `bounded` Casefold | 11.27 / 10.97 | 19.52 / 18.93 | 19.26 / 17.49 | 32.40 / 27.28 |

The intermediate bound was checked empirically on worst_fdfa:

- The input is N = 1,048,575 bytes and decomposes to D = 6,291,450 = 6N
  scalars, so the documented scratch is 100,663,200 B (98,304 KiB).
- The check is: peak RSS ≤ `read` floor + scratch bound + output.
- It held in all four build × round cases:
  - `bounded` Nfkc peaked at 112,132–112,224 KiB, against limits of
    120,724–120,804 KiB. Its peak above the empty-input floor was
    100,968–101,108 KiB, above the exact 98,304 KiB scratch and below the
    scratch plus the 11,264 KiB output.
  - Refusing with `max_output_bytes = 0`, it peaked at 11,164–11,264 KiB,
    48–120 KiB above the empty-input floor: the refusal now comes before the
    scratch. (Before that check was added, the same refusal peaked at
    100,776–100,992 KiB.)
- RSS measures the whole process, so it shows only that the documented bound
  was not exceeded; it cannot measure the scratch size exactly.
- This is one input, not a proof.

### Short inputs

Personal names and form fields are short, so the MiB-scale throughput above
says little about one call. `bench/run_short.sh` measures per-call latency,
peak memory and old-API byte parity on short items, for the baseline and this
tree with the same scripts and corpus:

```sh
export TMPDIR="$CASCABEL_SCRATCH/tmp"
mkdir -p "$TMPDIR" "$CASCABEL_SCRATCH/baseline"
git archive <base-commit> unicode | tar -x -C "$CASCABEL_SCRATCH/baseline"
bash unicode/bench/run_short.sh "$CASCABEL_SCRATCH/baseline/unicode" 10 5 2 1,16   # REPS RUNS ROUNDS BATCHES
```

It writes `summary-short.json` in the new directory it prints (`bench: writing DIR`). The
numbers below come from one run against a fresh `git archive` of base commit
7dde8f5, 2 alternating rounds per tree, load average 1.3 to 10.2.

**Corpus.** `bench/short_corpus.py` writes four classes of 256 synthetic items
each (fixed seed, one item per line, 2 to 403 bytes; no real person):

| Class | Content | Items 1–32 / 33–128 / 129+ B | Input bytes median (max) |
| --- | --- | --- | --- |
| `ascii` | names, e-mail handles, street lines, phone-style digits | 87 / 96 / 73 | 59 (403) |
| `names` | precomposed names in Latin, Greek, Cyrillic, Arabic, Hebrew, Devanagari, Hangul, Han, Kana, Thai | 108 / 81 / 67 | 46.5 (402) |
| `marks` | names with combining marks: NFD Latin, stacked Vietnamese, out-of-order marks, Hebrew points, harakat, nukta, virama | 93 / 83 / 80 | 56 (394) |
| `mixed` | names and fields with compatibility forms, U+FDFA, emoji sequences, Hangul jamo and ASCII | 104 / 78 / 74 | 50 (396) |

**Timing.** Each sample is the time of BATCH consecutive calls on one item,
divided by BATCH, with `std::time::Instant` (`clock_gettime(CLOCK_MONOTONIC)`,
reported resolution 1 ns). Freeing the result is inside the timed region. A
run warms up with one call per item, then makes 10 passes over the 256 items:
2,560 samples per run, from which the benchmark computes nearest-rank p50 and
p95. Each tree had 10 runs (5 per round, each a fresh process); the tables give
the median of the 10 per-run percentiles. Per input-length band, each run has
670 to 1,080 samples, by class. The p95 of a class is set by its longest
items; the 1–32 byte band is closer to a name field.

What is not meaningful:

- An empty timed region (`timer`) costs a median 20 to 60 ns per sample at
  batch 1 (20 ns in dev; at `-O3`, 60 ns on `marks` in the baseline and 40 and
  60 ns on `mixed` in the baseline and the current tree), with p95 20 to
  70 ns, and 1 to 5 ns per call at batch 16. Batch-1 figures below about 100 ns are mostly that cost.
- On `ascii`, `nfkc`, `checked_nfkc`, `nfc` and the bounded Nfc/Nfkc modes take
  the ASCII fast path (a check and a copy): 40 ns at batch 1 is mostly the
  clock. At batch 16 they measured 21–27 ns (dev) and 12–16 ns (`-O3`) per
  call in both trees, `bounded_utf8` the highest.
- `casefold`, `is_other` and `is_python_whitespace` did not change, yet their
  p50 moved by −7 % to +15 % between the trees (for example `ascii` `casefold` p50 2,906 → 3,327 ns in dev but 3,391
  → 3,186 ns at `-O3`). Differences of that size are run-to-run noise.

Old API, dev build, batch 1: p50 / p95 per call in ns, baseline → current.

| Function | ascii | names | marks | mixed |
| --- | --- | --- | --- | --- |
| `nfkc` | 40 / 55 → 40 / 51 | 6,317 / 52,734 → 7,895 / 66,781 | 7,179 / 48,722 → 9,774 / 69,666 | 6,858 / 53,175 → 8,366 / 66,119 |
| `nfkc_then_casefold` | 3,001 / 18,445 → 3,116 / 19,236 | 7,729 / 64,536 → 9,393 / 79,800 | 8,816 / 59,838 → 11,312 / 79,670 | 8,732 / 67,186 → 10,726 / 85,260 |
| `casefold` | 2,906 / 18,189 → 3,327 / 20,845 | 1,588 / 12,990 → 1,533 / 12,724 | 1,914 / 12,679 → 2,149 / 14,447 | 1,643 / 12,374 → 1,683 / 12,514 |
| `checked_nfkc` | 85 / 160 → 40 / 60 | 6,462 / 53,901 → 7,589 / 64,251 | 7,104 / 48,141 → 9,698 / 68,759 | 7,093 / 54,808 → 8,902 / 69,662 |

`nfkc` on items of 1–32 bytes, dev, p50 / p95 ns: names 2,044 / 5,039 →
2,360 / 5,861; marks 1,933 / 4,479 → 2,545 / 5,946; mixed 1,728 / 5,030 →
2,104 / 5,996. On non-ASCII text the shared engine is slower per call: the
NFKC functions' p50 rose 17–37 % in dev and 4–32 % at `-O3` (p95: 19–43 % and
7–34 %), as in the throughput results.
`-O3` gave the same picture (names `nfkc` 6,267 / 52,528 → 8,121 / 70,117).
`is_other` and `is_python_whitespace` (one call per item over all its
scalars) stayed within the noise.

New API, current tree, dev build, batch 1, p50 / p95 ns. The bounded modes use
one fixed form limit, `max_input_bytes` 1,024 and `max_output_bytes` 4,096,
which every item fits:

| Function | ascii | names | marks | mixed |
| --- | --- | --- | --- | --- |
| `nfc` | 40 / 60 | 6,968 / 59,402 | 8,556 / 58,911 | 7,133 / 55,745 |
| `bounded` Nfc | 40 / 60 | 6,948 / 59,016 | 9,172 / 63,755 | 7,214 / 56,361 |
| `bounded` Nfkc | 40 / 60 | 7,279 / 62,493 | 8,391 / 58,876 | 8,476 / 67,061 |
| `bounded` NfkcThenCasefold | 5,686 / 35,853 | 9,719 / 83,356 | 11,567 / 80,166 | 11,557 / 91,888 |
| `bounded` Casefold | 5,531 / 35,111 | 2,765 / 23,865 | 3,707 / 25,673 | 3,166 / 24,651 |
| `bounded_utf8` Nfkc | 40 / 60 | 7,354 / 62,633 | 8,641 / 61,165 | 8,576 / 67,752 |

`bounded` costs about the same as the unbounded function, except Casefold and
NfkcThenCasefold, which fold twice (measure, then write): `bounded` Casefold
takes 1.7–1.9× `casefold` in dev and 1.8–2.1× at `-O3`.

**Scratch, input and output, per call.** Computed with the documented formula
(16 bytes per decomposed scalar; none for ASCII input or Casefold), D counted
by CPython: NFKC scratch median (mean, max) is 0 B on `ascii`, 496 B (1,091 B,
4,992 B) on `names`, 600 B (1,198 B, 4,720 B) on `marks` and 592 B (1,247 B,
5,744 B) on `mixed`; NFC scratch is at most 4,992 B. Inputs are at most 403
bytes, and NFKC outputs at most 512 bytes (`mixed`, from U+FDFA). The
scratch per call is not observable here: it is at most two pages and is freed
before the next call. `measurements-short.json` keeps the per-class input,
output and scratch statistics.

**Peak memory.** The benchmark's own peak resident set (`VmHWM`), median over
the 10 runs, dev build: reading the corpus alone 488 KiB (baseline 514–516
KiB); old-API modes at most 900 KiB (baseline 800 KiB; the largest single
runs 904 and 804 KiB); `nfkc` on non-ASCII 894–900 KiB (baseline 756–800
KiB). At `-O3`: reading 512–514 KiB (baseline 536–540 KiB); old-API modes at
most 928 KiB (baseline 824 KiB); `nfkc` on non-ASCII 860–928 KiB (baseline
776–824 KiB). The differences are whole-process (code and table
pages touched, heap), not per-call scratch. One exception: `nfc` and `bounded`
Nfc on `mixed` peak at about 2,940 KiB (dev) in every run. The rise appears
at item 203 of the 256, after the first 202; that item alone peaks at about
530 KiB, and the peak does not grow with more passes, so it is a heap growth
step, not a per-call cost (the cause is in Measured lookup change and
cursors: a 2 MiB huge page of the allocator). `ru_maxrss`
from `wait4` read 14,572–19,440 KiB over the runs of both trees, which is the
measuring Python's size at fork, not the benchmark.

**Byte parity.** Every old-API function (`nfkc`, `nfkc_then_casefold`,
`casefold`, `checked_nfkc` and `checked_nfkc_then_casefold` at the item
length and one byte under it, `is_other` and `is_python_whitespace` per
scalar) was dumped on every item: 2,304 records per class, 9,216 per dump.
`compare_short.py` compared 32 dumps (2 trees × 2 rounds × dev and `-O3` × 4
classes) with the baseline's, byte for byte: all identical. The dumps were
also checked against CPython (the transforms, and every one-byte-under call
refused), and every `bounded` and `bounded_utf8` output against the unbounded
function of the same name and `nfc` against CPython.

### Measured lookup change and cursors

The engine's slowdown on non-ASCII text (above) was profiled and reduced,
not removed everywhere. In the two runs below, on every non-ASCII corpus,
every measured row is faster than the engine at p50, and every `-O3` row is
faster than the old adapter (on `ascii` the copy-only paths tie, within
clock noise). In dev, against the old adapter, `nfkc` is still 3.5–7 %
slower at p50 on `marks`, CJK, fullwidth and mathematical alphanumeric text,
`nfkc_then_casefold` is 2–4.5 % slower on CJK and mathematical
alphanumerics, and `marks` `nfkc_then_casefold` and CJK `casefold` tie (see
Results and Script corpora). Commands, with the 15.0.0 files in `UNICODE_UCD_DIR` (and
the 18.0.0 files in `UNICODE_UPGRADE_UCD_DIR` for `cursor.py`); OUT is a new
directory, refused if it exists:

```sh
export TMPDIR="$CASCABEL_SCRATCH/tmp"
git archive <tree> unicode | tar -x -C "$CASCABEL_SCRATCH/trees/NAME"   # one per tree
python3 -I unicode/bench/ab.py OUT orig=$CASCABEL_SCRATCH/trees/orig/unicode \
    engine=$CASCABEL_SCRATCH/trees/engine/unicode cand=unicode \
    --rounds 12 --cpu 14 --max-load 3 --short-reps 10 --long-reps 3
python3 -I unicode/bench/ab_summary.py OUT --reference engine   # ratios to engine
python3 -I unicode/bench/cursor.py OUT2 --rounds 7 --cpu 14
```

`ab.py` builds every tree in dev and at `-O3`, dumps every function on every
corpus from every tree and build and requires equal SHA-256 per record
before timing anything. It also checks every build of every tree against
CPython for each of `nfc`, `nfd`, `nfkd`, `nfkc`, `casefold` and
`nfkc_then_casefold` that the build dumps (since b72cad3; before it, only
the first tree's first build was checked, so in the initial lookup A/B run,
whose first tree `orig` has no `nfc`,
`nfd` or `nfkd`, CPython checked 768 records per short corpus and 3 per long
corpus, all from `orig` dev, and the new functions of `engine` and `cand`
were only compared with each other). Then it runs the rounds with the tree
order rotating each round, pinned with `taskset`, recording the load average
before and after each round and flagging rounds above `--max-load`. Samples:
short corpora (the four classes of `short_corpus.py`, 256 items each) one
timed call per item, 10 passes per run, so 2,560 per run and 30,720 per row
over 12 rounds; long corpora (`latin`, `mixed`, `marks` and `worst_fdfa`,
1 MiB each, and since b72cad3 the script corpora `cjk`, `fullwidth` and
`math_alnum` of `corpus.py --scripts`) 3 calls per round, 36 per row. Each
row reports p50, p95, the spread of the per-round p50 and the median
`VmHWM` with its range. On a long corpus p95 is the 35th of 36 samples, the
second highest, so one round disturbed by another process on the host sets
it: in that lookup A/B run, round 7 gave `cand` dev
`latin` `nfkc` samples of 297.6, 286.6 and 130.7 ms against about 130 in
every other round, so its p95 is 286.6 ms against `orig`'s 214.1 ms
although its p50 is 0.65 of `orig`'s; that round's p50 (286.6) is also the
maximum of the per-round spread. Long-corpus p95 does not compare trees;
the p50 and the median of the paired per-round ratios do.

**Where NFKC time went.** An instrumented copy of the engine timed each
phase (dev, 1 MiB `latin`, 829,084 scalars): 269.8 ns per scalar against
216.0 for the original adapter. Counting the decomposed length took 52.4,
and nearly all of it was the second NFKD table lookup per scalar (51.2);
decomposing took 118.6 (about 52 of NFKD lookups and 51 of property
lookups), composing 99.4 (pair lookups), collecting 2.8; allocating and
copying the scratch cost under 1. Every lookup is a binary search over
fixed-width hex records, and each probe decoded its key from hex (about
4.5 ns a probe). The counting pass, which the exact scratch allocation and
the early refusal need, doubled the decomposition lookups: that was the
regression.

**Change kept: compare the ASCII keys.** `floor` now compares a probe's key
digits as one big-endian integer against the query encoded once into the
same lowercase-hex ASCII (one 8- or 16-byte load per probe), and returns at
once when the query is below the first key. Tables, records, results and the
public API are unchanged. In a microbenchmark of the lookups alone (dev,
mixed scalars) a property lookup went from 51 to 25 ns, an NFKD lookup from
62 to 29 and a pair lookup from 80 to 35–42. With it the counting pass is
20.7 ns per scalar in dev and 14.2 at `-O3`, so it was kept: removing it
would cost the exact allocation and the early refusal.

**Rejected.** Caching the property lookup across a run of identical scalars
was 5–11 % faster on `mixed` in dev but 2–9 % slower at `-O3` on `latin`,
`marks` and `names`; it was reverted. A single pass without the count was
not built.

**Results** (lookup A/B run, trees `orig` = the old
adapter at 35b9948, `engine` = a303d5c, `cand` = this change at f68e556; 12
rounds, none flagged, 1-minute load 1.09–2.55, median 2.00, on 32 CPUs).
Long corpora, p50 in ms per 1 MiB call, orig → engine → cand:

| Build | Corpus / function | p50 ms | cand / engine | cand / orig |
| --- | --- | --- | --- | --- |
| dev | latin `nfkc` | 199.4 → 254.3 → 130.3 | 0.51 | 0.65 |
| dev | mixed `nfkc` | 128.9 → 160.6 → 98.5 | 0.61 | 0.76 |
| dev | marks `nfkc` | 74.0 → 100.8 → 77.6 | 0.77 | 1.05 |
| dev | worst_fdfa `nfkc` | 926.4 → 965.2 → 669.0 | 0.69 | 0.72 |
| dev | marks `nfkc_then_casefold` | 102.0 → 131.1 → 100.4 | 0.77 | 0.98 |
| dev | latin `casefold` | 45.6 → 46.9 → 31.9 | 0.68 | 0.70 |
| `-O3` | latin `nfkc` | 184.0 → 237.8 → 85.5 | 0.36 | 0.46 |
| `-O3` | mixed `nfkc` | 118.9 → 148.1 → 61.6 | 0.42 | 0.52 |
| `-O3` | marks `nfkc` | 68.8 → 100.4 → 43.9 | 0.44 | 0.64 |
| `-O3` | worst_fdfa `nfkc` | 856.1 → 861.8 → 427.8 | 0.50 | 0.50 |
| `-O3` | mixed `casefold` | 27.1 → 27.1 → 16.1 | 0.59 | 0.59 |

The new API moved the same way against `engine`: at `-O3` on `latin`,
`nfc` 0.37, `nfd` 0.31, bounded Nfkc 0.36 and the bounded Nfkc refusal
(`max_output_bytes` = 0, which still counts D) 0.22; in dev 0.52, 0.50,
0.52 and 0.34. The smallest gain is dev on `marks` (`nfkc`, `nfc` and
bounded Nfkc 0.77): there the per-starter sort and the composition
of long mark runs dominate, and in dev `marks` `nfkc` is still 5 % slower
than the old adapter at p50 (paired per-round ratios 0.81–1.15, median
1.05). Dev `marks` `nfkc_then_casefold` (0.98 in the table) is a tie, not a
gain: its paired per-round ratios are 0.86–1.00, median 0.99. `casefold`, `is_other` and `decimal_digit_value` share the lookup and took
0.51–0.84 of `engine`'s p50 time (these did not change between `orig` and
`engine`).

Short corpora, p50 / p95 per call in µs, orig → engine → cand:

| Build | Class `nfkc` | p50 | p95 |
| --- | --- | --- | --- |
| dev | names | 7.06 → 8.60 → 4.77 | 58.97 → 73.76 → 40.92 |
| dev | marks | 8.24 → 10.10 → 5.55 | 57.04 → 71.79 → 38.62 |
| dev | mixed | 7.91 → 9.66 → 4.99 | 60.85 → 76.15 → 39.67 |
| `-O3` | names | 6.24 → 7.89 → 3.04 | 52.71 → 68.11 → 26.12 |
| `-O3` | marks | 7.41 → 9.65 → 3.49 | 51.08 → 68.21 → 24.45 |
| `-O3` | mixed | 6.94 → 8.89 → 3.20 | 53.93 → 69.35 → 25.16 |

On `ascii`, `nfkc` takes the copy-only fast path and did not change (30–100
ns, mostly the clock). `nfkc_then_casefold` on `ascii` went from 3.23 to
1.67 µs at `-O3` (it folds through the table). Every per-round p50 spread is
in `summary.txt`; the widest are dev `ascii` `nfkc` (0.04–0.12 µs, clock
noise).

**Script corpora.** The corpora above hardly contain CJK, fullwidth or
mathematical alphanumeric text (`mixed` has a few such words in its pool),
so a second run added three 1 MiB corpora of scalars drawn uniformly from
one block each (`corpus.py --scripts`: CJK Unified Ideographs, which do not
decompose; Halfwidth and Fullwidth Forms U+FF01..U+FF5E; Mathematical
Alphanumeric Symbols, with `<font>` decompositions). In the scripts A/B run
(the same three trees with `cand` at b72cad3,
the library of f68e556 plus the cursors), same command as above; 12
rounds, rounds 7–9 flagged (1-minute load above 3) and left out, 9 kept
(load 1.02–1.39), so 27 samples per long row. Every build of every tree was
checked against CPython (for example 1,536 records per short corpus for
`engine` and `cand`, 768 for `orig`; 6 and 3 per long corpus). p50 in ms
per 1 MiB call, orig → engine → cand, with cand / orig and its paired
per-round ratios (min/median/max):

| Build | Corpus / function | p50 ms | cand / engine | cand / orig | paired |
| --- | --- | --- | --- | --- | --- |
| dev | cjk `nfkc` | 71.3 → 92.9 → 75.7 | 0.81 | 1.06 | 1.03/1.06/1.10 |
| dev | fullwidth `nfkc` | 83.6 → 115.4 → 86.5 | 0.75 | 1.03 | 0.98/1.04/1.05 |
| dev | math_alnum `nfkc` | 70.5 → 97.6 → 75.3 | 0.77 | 1.07 | 1.04/1.07/1.09 |
| dev | cjk `nfkc_then_casefold` | 88.9 → 110.1 → 92.8 | 0.84 | 1.04 | 0.62/1.04/1.09 |
| dev | fullwidth `nfkc_then_casefold` | 104.0 → 136.2 → 101.2 | 0.74 | 0.97 | 0.92/0.97/1.00 |
| dev | math_alnum `nfkc_then_casefold` | 87.8 → 116.7 → 89.6 | 0.77 | 1.02 | 1.00/1.02/1.04 |
| dev | cjk `casefold` | 17.0 → 17.3 → 16.9 | 0.98 | 1.00 | 0.98/1.00/1.00 |
| `-O3` | cjk `nfkc` | 70.0 → 93.4 → 42.1 | 0.45 | 0.60 | 0.60/0.60/0.61 |
| `-O3` | fullwidth `nfkc` | 74.1 → 102.2 → 56.4 | 0.55 | 0.76 | 0.75/0.76/0.76 |
| `-O3` | math_alnum `nfkc` | 59.7 → 82.8 → 53.3 | 0.64 | 0.89 | 0.89/0.89/1.30 |
| `-O3` | math_alnum `nfkc_then_casefold` | 75.8 → 98.8 → 64.8 | 0.66 | 0.85 | 0.85/0.85/0.86 |

So in dev, NFKC on these scripts is still 3–7 % slower than the old
adapter, while at `-O3` every row is faster. In the same run dev `marks`
`nfkc` gave 1.048 (paired 1.03/1.05/1.06) and dev `latin` `nfkc` 0.650, as
in the first run. The engine is faster than the old adapter in dev only
where `latin`, `mixed` and `worst_fdfa` put it, not on every non-ASCII
text. CJK `casefold` in dev ties the old adapter here (0.996, paired
0.98/1.00/1.00) and is 0.98 of the engine. This run's other rows are in its
`summary.txt` and `summary-ref-engine.txt`.

**Memory.** Peak memory did not change with the lookup: cand / engine
`VmHWM` 0.99–1.01 on every row. Against the old adapter the engine still
peaks lower on long NFKC (dev latin 51,660 → 19,484 KiB, worst_fdfa 210,324
→ 118,444) and higher on `marks` `nfkc_then_casefold` (19,892 → 28,620) and
on short corpora (dev names `nfkc` 760 → 932 KiB, whole process). Binary
size: 471,192 → 471,368 B dev, 513,560 → 509,464 B at `-O3`.

**The NFC peak on short `mixed`** (about 2,900–3,030 KiB against about
930 for the other modes, in `engine` and `cand` alike) is a heap growth
step, not a cost per call, and it appears in every run at the same item.
The Rattle heap gives each block size (16 bytes apart up to 1,024) its own
64 KiB page, 32 pages to a 2 MiB segment. It maps its first two segments
of small pages 16 bytes short of 2 MiB, which declines a huge page, and the
third and later ones whole (`library/heap/src/local.rt`, `size_to_map`);
`/proc/self/smaps` then shows a new 2 MiB mapping marked for transparent
huge pages (VmFlags `hg`) holding one 2,048 KiB huge page. So the step
comes when the heap's current segments have no free page for a new size,
which depends on how many sizes are in use, not on one particular size: on
this corpus NFC reaches it at item 203 and NFKC never does. A program with
no Unicode code shows it:
keeping one `Vec<u8>` each of 16, 32, ... bytes, `VmHWM` jumps from 528 to
2,576 KiB at the 63rd size (1,008 bytes; at the 62nd when the sizes come
from its arguments), while one 944- or 1,040-byte allocation adds 12 KiB
and 2,000 live 944-byte allocations (one size) grow smoothly to 2,408 KiB
with no step. The 2,048 KiB is real resident memory of the process once
the segment is used, but it does not grow with the input; no change was
made.

**Cursors** (7 rounds per row, CPU 14, load
0.52–1.59). Visiting every boundary after offset 1 by calling
`next_grapheme_boundary(text, b + 1)` after each boundary `b` costs one
backward read per call; `grapheme_boundaries_from(text, 1)` reads back once.
Median µs, dev, 15.0.0 (outside the conjunct text, 18.0.0 rows are 0.96–1.09×
these and `-O3` rows 0.73–1.17× dev; all rows are in `cursor.txt`):

| Text | Boundaries | `next_grapheme_boundary` | `grapheme_boundaries_from` | `next_word_boundary` | `word_boundaries_from` |
| --- | --- | --- | --- | --- | --- |
| 1,000 regional indicators | 500 | 12,123 | 55.1 | 11,059 | 50.2 |
| 4,000 regional indicators | 2,000 | 193,367 | 219.8 | 175,410 | 202.3 |
| 16,000 regional indicators | 8,000 | 3,091,771 | 897.9 | 2,807,062 | 805.0 |
| 16,000 × U+1F44D U+0301 space | 32,000 | 2,728 | 1,698 | 5,049 | 1,600 |
| prose, 64,000 scalars | 64,008 / 23,114 | 1,754 | 872 | 1,660 | 857 |

On a regional indicator run each call reads the whole run back, so repeated
calls are quadratic (×16 time for ×4 length) and the cursor is linear (×4):
3,443× faster at 16,000 indicators. Elsewhere the backward read is short and
the cursor is 1.5–3.2× faster. On one long cluster or segment (16,000
U+0915 U+094D, one grapheme cluster under `uax29-r49` and one word segment
in both versions) there is a single boundary and both ways cost the same
(ratio 1.0); under `uax29-r41` the same text is 16,000 clusters and the
cursor is 1.5× faster. Every run also checked that all four ways visit the
iterator's boundaries.

The bounded API, its early refusal and documented scratch, the output
limits, the pinned tables and every output byte are unchanged: the run's
parity check compared every dump of every tree and build, and
`check-with-rattle.sh` re-runs the per-scalar and table checks. Four planted
lookup bugs (the first-key exit, the hex letters, the 16-byte load and the
byte-wise tail) must each fail `--tiny`.

## Unicode versions

The default is Unicode 15.0.0 and stays so: `generate.py` builds it from
CPython, exactly as above. Moving to another version is an explicit act with
its own command, inputs and pins. It never follows from the host's Python.

### Which version built this library

Every crate states the version of its tables:

```rust
pub const UNICODE_VERSION: &str = "15.0.0";   // in lib.rs, grapheme.rs and word.rs
```

Record it next to every persisted key, together with the transform. Adding the
constant changed no table, pin or output. `generate.py` refuses to run unless
`src/lib.rs` states CPython's `unidata_version`, `generate_grapheme.py`
unless `src/grapheme.rs` states 15.0.0, and `generate_word.py` unless
`src/word.rs` states 15.0.0. `generate_ucd.py` writes the version
it was asked for. The check binaries print it with `--unicode-version`, and
`check-with-rattle.sh` compares it with the expected version. The grapheme
crate also states the rule profile it implements, which is chosen with the
version (`GRAPHEME_RULE_PROFILE`, "uax29-r41" for 15.0.0 and "uax29-r49" for
18.0.0; `grapheme_check --profile`), and so does the word crate
(`WORD_RULE_PROFILE`, the same names; `word_check --profile`). The data version is not a library
release version: both are separate, and neither is derived from the other.

### Per-version capability

| Feature | 15.0.0 (default) | 18.0.0 (opt-in, `generate_ucd.py 18.0.0`) | any other version |
| --- | --- | --- | --- |
| Transforms, digits, `is_other`, `is_python_whitespace` (`lib.rs`) | yes (`generate.py` or `generate_ucd.py`) | yes; NormalizationTest.txt, CaseFolding.txt, UnicodeData.txt checks | refused: no manifest |
| Caseless matching D144 to D146 | yes, tested | copied into `lib.rs`, not tested for 18.0.0 | refused |
| Identifier caseless matching D147 (`generate_nfkc_casefold.py`) | yes | no generator for it | no |
| Grapheme clusters (`--grapheme`) | yes, profile `uax29-r41` | yes, profile `uax29-r49` (GB9c); all 853 test lines | refused: no rule profile |
| Word boundaries (`--word`) | yes, profile `uax29-r41` | yes, profile `uax29-r49` (the same rules, 18.0.0 data); all 1,944 test lines | refused: no word rule profile |
| Migration report (`migration_report.py`) | as the old version (15.0.0 to 18.0.0) | as the new version | refused: no complete build (no manifest or no rule profile) |

Only one data version is selected per build. Nothing substitutes one version
for another, fetches data at run time, or rewrites stored keys.

### Generating from the official files (`generate_ucd.py`)

```sh
python3 -I unicode/generate_ucd.py VERSION "$out" "$UCD_DIR" [--grapheme] [--word]
```

It builds every table from official Unicode Character Database files and
never imports `unicodedata`. `UCD_DIR` is a flat directory of the files named
in `versions/VERSION/sources.sha256`. Each must match its digest there. A
file whose first line names a version (`# CaseFolding-15.0.0.txt`) must name
VERSION. Without a manifest for VERSION it refuses. Every input, the
`--grapheme` and `--word` ones included, is checked before anything is written, so a
refused input leaves no output directory.

| Input | Used for |
| --- | --- |
| UnicodeData.txt | general category, combining class, bidirectional class, decomposition mappings, decimal digit values; `<…, First>` and `<…, Last>` lines are expanded to the whole range |
| CaseFolding.txt | default full case folding, statuses C and F |
| CompositionExclusions.txt | composition exclusions |
| DerivedNormalizationProps.txt | a check only: the Full_Composition_Exclusion derived from UAX #15 (exclusions, singletons, non-starter decompositions) must equal this file's |
| GraphemeBreakProperty.txt, emoji-data.txt | `--grapheme` only, and for `version_diff.py` |
| DerivedCoreProperties.txt | `--grapheme` for a profile with GB9c (18.0.0): Indic_Conjunct_Break only, and for `version_diff.py` (its report, and `--cross-check` with a grapheme binary) |

**DerivedCoreProperties.txt is a new 18.0.0 requirement.** It was added to
`versions/18.0.0/sources.sha256` with the 18.0.0 grapheme rule profile, so an
18.0.0 fixture directory prepared before that lacks it. Without it,
`generate_ucd.py 18.0.0` (no `--grapheme`) and the transform part of step 10
of `check-with-rattle.sh` still run; the 18.0.0 grapheme crate, its planted
bugs, the 15.0.0 to 18.0.0 report and the 18.0.0 cases of
`tests/ucd_tools.py` and `tests/planted.py` are skipped, and the script names
the missing file.
| WordBreakProperty.txt, emoji-data.txt | `--word` only (15.0.0's manifest lists WordBreakProperty.txt; `version_diff.py` neither reads it nor lists it among its inputs) |

`versions/VERSION/fixtures.sha256` pins the test-only files
(NormalizationTest.txt, GraphemeBreakTest.txt and WordBreakTest.txt), which
never feed generation. The official location of
each file is `https://www.unicode.org/Public/VERSION/ucd/` followed by its
name, except GraphemeBreakProperty.txt, GraphemeBreakTest.txt,
WordBreakProperty.txt and WordBreakTest.txt (under `auxiliary/`) and
emoji-data.txt (under `emoji/`). The 15.0.0 manifest lists
WordBreakProperty.txt, but only `--word` reads it, so step 6b of
`check-with-rattle.sh` (and the UCD plants) need every other file of the
manifest, not that one: a fixture directory without the word files still
runs step 6b (without `--word`). `tests/ucd_tools.py` then reports its four
`--word` cases that alter or remove WordBreakProperty.txt as skipped, and
`tests/planted.py` the two tool bugs only those cases catch. The same holds
for 18.0.0: its manifest lists WordBreakProperty.txt and WordBreakTest.txt,
but only `--word` and its test read them, so step 10 of
`check-with-rattle.sh` runs without them (the 18.0.0 word crate is then
reported as skipped, naming the files), and so do the other 18.0.0 cases of
`tests/ucd_tools.py` and `tests/planted.py` (which report the word profile
cases as skipped).

`is_python_whitespace` has an explicit definition from UCD data. A scalar is
Python whitespace exactly when its general category is Zs or its
bidirectional class (field 4 of UnicodeData.txt) is WS, B or S. This is the
condition on which CPython's `makeunicodedata.py` sets its space flag. CPython's
ASCII table marks the same ASCII scalars (U+0009..U+000D, U+001C..U+001F and
U+0020). For 15.0.0 the props table built from this definition is
byte-identical to the one built from `str.isspace` (below). Planted bug
`whitespace_without_bidi_b` shows the comparison catches a wrong definition.

For 15.0.0 the output is byte-for-byte that of `generate.py`, for all nine
tables (the eight transform tables and `grapheme.txt`) and for `lib.rs`,
`grapheme.rs` and `LICENSE-UNICODE`. `check-with-rattle.sh` checks this on
every run with the 15.0.0 sources (`tests/ucd_tables.py`, step 6b), and the
output also matches the existing pin files.

The generator runs the same assertions as `generate.py` and stops on the
first one a version's data breaks:

- no scalar decomposes to more than 6 scalars per UTF-8 byte;
- no composite decomposes to more than 4 scalars;
- composition never lengthens UTF-8;
- case folding never yields nothing;
- every Nd scalar has a decimal value, and only Nd scalars do;
- decimal digits come in runs of ten, starting at 0.

`version_diff.py` reports the measured values per version.

`--grapheme` writes `grapheme.txt` and `grapheme.rs` through
`generate_grapheme.py`, and only for a version with a grapheme rule profile
(see Grapheme clusters): 15.0.0 (`uax29-r41`, UAX #29 revision 41) and
18.0.0 (`uax29-r49`, revision 49, with GB9c and Indic_Conjunct_Break). The
profile must be complete: each input it reads pinned in
`versions/VERSION/sources.sha256` with the digest `generate_grapheme.py`
states, and its GraphemeBreakTest.txt pinned in `fixtures.sha256`. For any
other version, or an incomplete profile, the generator refuses before
anything is written:

```text
generate_ucd: refusing --grapheme for Unicode 15.0.1: no grapheme rule profile. src/grapheme.rs implements the grapheme cluster rules of Unicode 15.0.0, 18.0.0 only (UAX #29 revision 41, UAX #29 revision 49); no grapheme table is written.
generate_ucd: refusing --grapheme for Unicode 18.0.0: incomplete profile uax29-r49: DerivedCoreProperties.txt is not pinned in versions/18.0.0/sources.sha256
```

(The first is the message for the test-only "15.0.1" manifest of
`tests/ucd_tools.py`; the second for a copy whose manifest lacks the pin.
Both are checked there.)

`--word` writes `word.txt` and `word.rs` through `generate_word.py`, likewise
only for a version with a word rule profile (15.0.0 as `uax29-r41`, 18.0.0 as
`uax29-r49`; see Word boundaries, Word rule profiles), and only when the
profile is complete: WordBreakProperty.txt and emoji-data.txt pinned in the
version's `sources.sha256` with the digests the profile states, and
WordBreakTest.txt pinned in its `fixtures.sha256`. Any other version is
refused before an input is read, and an incomplete profile before anything
is written; no word table is written:

```text
generate_ucd: refusing --word for Unicode 17.0.0: no word rule profile. src/word.rs implements the default word boundary rules of Unicode 15.0.0, 18.0.0 only (UAX #29 revision 41, UAX #29 revision 49); no word table is written.
generate_ucd: refusing --word for Unicode 18.0.0: incomplete profile uax29-r49: WordBreakProperty.txt is not pinned in versions/18.0.0/sources.sha256
```

For 15.0.0 with `--word`, `tests/ucd_tables.py` also compares `word.txt` and
`word.rs` with the output of `generate_word.py` run directly. Both paths call
the same `generate_word.py`, so this checks the integration (pins equal to
the manifest, inputs checked first), not the table: the table is checked by
its pin and by `tests/word_ucd.py`.

### The demonstration upgrade: Unicode 18.0.0

18.0.0 is the newest version under https://www.unicode.org/Public/ on
2026-12-20. Its eight files were fetched from there, and their digests match
those inside its UCD.zip
(`7b3e555514060b92290d154f53655c5eb0fa62b16eb04c03434ff72d1a66a0d8`). It is
generated into its own directory, never over the default output. Its tables
are pinned in `versions/18.0.0/tables.sha256`. No generated table is
committed.

```sh
v=18.0.0
dir=$(mktemp -d "$CASCABEL_SCRATCH/ucd-$v.XXXXXXXX")
for path in UnicodeData.txt CaseFolding.txt CompositionExclusions.txt DerivedNormalizationProps.txt \
    NormalizationTest.txt auxiliary/GraphemeBreakProperty.txt auxiliary/GraphemeBreakTest.txt emoji/emoji-data.txt; do
    curl -fsSL "https://www.unicode.org/Public/$v/ucd/$path" -o "$dir/$(basename "$path")"
done
# For --grapheme also DerivedCoreProperties.txt, for --word also auxiliary/WordBreakProperty.txt and
# auxiliary/WordBreakTest.txt (see Grapheme clusters and Word boundaries); without them the two
# lines below report those files missing, and the rest of the demonstration still runs.
(cd "$dir" && sha256sum -c "$OLDPWD/unicode/versions/$v/sources.sha256" "$OLDPWD/unicode/versions/$v/fixtures.sha256")

next=$(mktemp -d "$CASCABEL_SCRATCH/unicode-$v.XXXXXXXX")
python3 -I unicode/generate_ucd.py "$v" "$next" "$dir"
(cd "$next" && sha256sum -c "$OLDPWD/unicode/versions/$v/tables.sha256")
```

Build it as any other output: `cascabel_unicode=$next/lib.rs,core,std`. With
`UNICODE_UPGRADE_UCD_DIR="$dir"` set, `check-with-rattle.sh` does all of this
(step 10). It also builds `tests/main.rs` against the 18.0.0 output, runs the
fixed tests and checks `--unicode-version`. It then runs `tests/ucd.py` with
the 18.0.0 files. With `--grapheme` it also writes the 18.0.0 grapheme
crate (profile `uax29-r49`), checks `grapheme.txt` against
`versions/18.0.0/tables-grapheme.sha256`, builds `tests/grapheme.rs` against
it and runs `--tiny`, `--unicode-version`, `--profile`,
`tests/grapheme_ucd.py ... 18.0.0` and the twelve GB9c planted bugs (see Grapheme
clusters). With `--word` too (when the directory also holds the two 18.0.0
word files) it writes the 18.0.0 word crate (profile `uax29-r49`), checks
`word.txt` against `versions/18.0.0/tables-word.sha256`, builds
`tests/word.rs` against it and the 18.0.0 grapheme crate, and runs `--tiny`,
`--unicode-version`, `--profile`, `tests/word_ucd.py ... 18.0.0` and the
word profile planted bugs (see Word boundaries). It printed (the long
word_ucd lines shortened with "..."):

```text
generate_ucd: Unicode 18.0.0: 2026 property runs, 961 composition pairs, 5982 NFKD and 2081 NFD mappings, 1606 folds, 77 digit runs (770 Nd)
generate_grapheme: Unicode 18.0.0, profile uax29-r49 (UAX #29 revision 49, GB9c): 2183 runs, 18138 listed scalars, 2830 Extended_Pictographic, Indic_Conjunct_Break Linker 23, Consonant 913, Extend 2254
generate_word: 2237 runs, 38516 listed scalars, 2830 Extended_Pictographic (Unicode 18.0.0, profile uax29-r49, UAX #29 revision 49)
grapheme tiny regression tests passed
grapheme crate of the upgrade: UNICODE_VERSION 18.0.0, rule profile uax29-r49
Unicode 18.0.0 rules reference (GB1 to GB999 with GB9c) agreed with all 853 test lines; the crate agreed with it on 40000 seeded strings (seed 20261220; 19 property combinations, 49 scalars; 257616 boundaries) and matched the 26 GB9c lines of fixtures/grapheme-gb9c-18.0.0.txt
planted: the unchanged 18.0.0 grapheme copy (profile uax29-r49) passed and all 12 planted GB9c bugs were caught by grapheme_check --tiny
word.txt: OK
word tiny regression tests passed
word crate of the upgrade: UNICODE_VERSION 18.0.0, word rule profile uax29-r49
Unicode 18.0.0 word files (profile uax29-r49) matched 1112064 scalar properties (2830 Extended_Pictographic; ...) and all 1944 WordBreakTest.txt lines (6588 boundaries, exact byte offsets and segment counts); the rules reference reproduced every line, and the crate equalled it on 30000 sampled strings (seed 20261220, pool of 113 scalars) and 35 fixed texts; word segments (36769 of 103479) matched the classification on every text
word boundaries inside a grapheme cluster: in 2258 of 31985 texts (1 of 1944 WordBreakTest.txt lines), ...
tests/fixtures/word-in-grapheme-18.0.0.txt: all 6 examples matched the official test lines they cite or the rules references, and both crates; ...
planted: the unchanged 18.0.0 word copy (profile uax29-r49) passed and all 8 planted word profile bugs were caught by word_check --tiny; the unchanged generators passed and all 3 planted generate_word.py bugs were caught by word_check --tiny on their 18.0.0 output
tiny regression tests passed
UNICODE_VERSION of the upgrade: 18.0.0
Unicode 18.0.0 files matched 1112064 scalar folds, 1112064 decimal digit values (770 Nd), 17154 Part 1 scalars and 1094910 NFC/NFKC-invariant scalars, and 100855 NFC, NFKC and folded NFKC triples
```

Every invariant above held for 18.0.0. The largest expansion is still U+FDFA
(18 scalars from 3 bytes), the largest composite decomposition is still 4
scalars, no scalar folds to nothing, and its 770 Nd scalars form 77 runs of
ten. Only NormalizationTest.txt is independent of generation. The CaseFolding.txt and
UnicodeData.txt checks parse the same files that `generate_ucd.py` reads,
with separate code, so for an upgrade they check the code and the table
format, not the data. 18.0.0's GraphemeBreakTest.txt is independent of
generation: the 18.0.0 grapheme crate passes all 853 of its lines, and
18.0.0's WordBreakTest.txt likewise: the 18.0.0 word crate passes all 1,944.

### Procedure for a new version

1. Fetch the version's eight files from https://www.unicode.org/Public/VERSION/ucd/
   and compare their digests with those inside that directory's UCD.zip.
   Write `versions/VERSION/sources.sha256` and `fixtures.sha256` in
   `sha256sum` format.
2. Run `generate_ucd.py VERSION` into a new directory. If an assertion
   fails, stop. Report it. Changing a bound or the code that relies on it is a
   separate, reviewed change, and never a relaxed check.
3. Build against that output. Run `--tiny`, `--unicode-version` and
   `tests/ucd.py BINARY DIR VERSION`, and `version_diff.py --cross-check`.
   Only then pin the eight tables in `versions/VERSION/tables.sha256`, and add
   the version to step 10 of `check-with-rattle.sh` if it is to stay checked.
4. Run `version_diff.py OLD DIR_OLD VERSION DIR_NEW --json FILE`, check its
   report against the stability policies as `tests/ucd_tools.py` does for
   18.0.0, have the listing reviewed, and pin it in
   `versions/VERSION/reports.sha256`. Publishing the listing with the new
   package version is a proposal awaiting the maintainer's decision (see
   SHED-RECIPE.md); nothing here publishes it.
5. Graphemes stay refused until that version has a rule profile: compare its
   exact UAX #29 revision with the last supported one (every rule and
   property definition, as under "Rule profiles"), implement any new rule in
   `src/grapheme.rs`, add the profile to `generate_grapheme.PROFILES` (with
   every input's digest) and to `GRAPHEME_RULES` in `generate_ucd.py`, pin its
   inputs and GraphemeBreakTest.txt in the version's manifests, add its
   reference data to `tests/grapheme_ucd.py` and its expected boundaries to
   `tests/grapheme.rs`, and pin its table. That is a separate change, admitted
   only with that version's GraphemeBreakTest.txt passing in full.
6. Words likewise stay refused until that version has a word rule profile:
   compare the word section of its exact UAX #29 revision with the last
   supported one (as under Word boundaries, Word rule profiles), implement any
   rule change in `src/word.rs`, add the profile to `generate_word.PROFILES`
   and `WORD_RULES`, pin WordBreakProperty.txt and WordBreakTest.txt in the
   version's manifests, add its reference data to `tests/word_ucd.py`, its
   expected values to `tests/word.rs` (`profiled`) and its
   word-in-grapheme fixture, and pin its table; admitted only with that
   version's WordBreakTest.txt passing in full.
7. Making a new version the default is a separate decision. It would replace
   the pin files in `tests/`, and `generate.py` would then no longer
   apply. Nothing here does that.

### What changes between versions (`version_diff.py`)

```sh
python3 -I unicode/version_diff.py 15.0.0 "$UNICODE_UCD_DIR" 18.0.0 "$dir" --json "$next/version-diff-15.0.0.json"
(cd "$next" && sha256sum -c "$OLDPWD/unicode/versions/18.0.0/reports.sha256")
python3 -I unicode/version_diff.py --cross-check 15.0.0 "$UNICODE_UCD_DIR" "$out/unicode_check" "$out/grapheme_check"
```

It works offline, from the pinned official files of both versions, and never
imports `unicodedata`. Its per-scalar model is `generate_ucd.py`'s. It
compares every scalar under `nfc`, `nfkc`, `casefold`,
`nfkc_then_casefold`, `is_other`, `is_python_whitespace`,
`decimal_digit_value`, the grapheme properties (Grapheme_Cluster_Break and
Extended_Pictographic) and `indic_conjunct_break` (Indic_Conjunct_Break, read
from DerivedCoreProperties.txt for a version whose profile has GB9c, None
otherwise). It sorts each difference into one class:

- newly assigned (unassigned in the old version);
- changed (assigned in both);
- unassigned in the new version;
- unassigned in both.

It also counts changes that would alter strings of old scalars beyond their
one-scalar results (combining classes, decomposition mappings, new or removed
composition pairs). With `--json` it writes every listed scalar with its old
and new result. It recommends nothing and rewrites nothing. `--cross-check`
compares the model with a built library on every scalar.
`check-with-rattle.sh` runs it for 15.0.0 (step 6b, with grapheme
properties) and 18.0.0 (step 10). Both matched on all 1,112,064 scalars.

From 15.0.0 to 18.0.0 it reported:

```text
version_diff: Unicode 15.0.0 -> 18.0.0: 23622 newly assigned scalars
  property                changed  newly_assigned  unassigned_in_new  unassigned_both
  nfc                           0               0                  0                0
  nfkc                          0             105                  0                0
  casefold                      0              76                  0                0
  nfkc_then_casefold            0             180                  0                0
  is_other                      0           23622                  0                0
  is_python_whitespace          0               0                  0                0
  decimal_digit_value           0              90                  0                0
  grapheme                    688             183                  0                0
  indic_conjunct_break       3019             171                  0                0
  strings of 15.0.0 scalars: 0 ccc changed, 0 decompositions changed, 0 new composition pairs of 15.0.0 scalars, 0 pairs removed or changed
  grapheme rules of src/grapheme.rs (UAX #29 revision 41, no GB9c): 0 of 602 15.0.0 test lines wrong; with 18.0.0 properties, 26 of 853 18.0.0 test lines wrong
  grapheme rule profile of 15.0.0: uax29-r41 (UAX #29 revision 41, no GB9c): 0 of 602 15.0.0 test lines wrong
  grapheme rule profile of 18.0.0: uax29-r49 (UAX #29 revision 49, GB9c): 0 of 853 18.0.0 test lines wrong
```

(The two `invariants` lines it prints after `strings of 15.0.0 scalars` are
left out here.) The first `grapheme rules` line is the line the report
printed before rule profiles existed, unchanged; the two profile lines are
new. Its listing (1,480,445 bytes, SHA-256 `516ea6fb…`) matched the pin in
`versions/18.0.0/reports.sha256` ("version-diff-15.0.0.json: OK").

The pin was moved from the reviewed run's value (1,300,261 bytes, SHA-256
`b68c4e82…`) when the 18.0.0 profile was added, and the change is additive:
a structural comparison of the two listings finds only added keys, none
removed and no value changed. The added keys are the `indic_conjunct_break`
property, DerivedCoreProperties.txt among the 18.0.0 inputs and
`grapheme_rules.profiles` (for each version its profile, annex, GB9c, lines
and 0 wrong). The keys that were there keep their meaning:
`grapheme_rules.rules` names the rules of OLD ("UAX #29 revision 41, no
GB9c"), `grapheme_rules["15.0.0"]` is `{lines: 602, wrong: 0}` (those rules
on the 15.0.0 file), and `grapheme_rules["18.0.0"]` is `{lines: 853, wrong:
26, wrong_lines: [...]}` (those rules with the 18.0.0 properties on the
18.0.0 file). `tests/ucd_tools.py` checks these keys and meanings. An
intermediate version of this round (listing SHA-256 `84eaf88a…`, never
admitted) reused `grapheme_rules["18.0.0"]["wrong"]` for the 18.0.0
profile's own result (0) and moved `rules` and `wrong_lines` to a new key;
that was undone. The new pin awaits review.

For text made only of scalars assigned in 15.0.0, no key of the four
transforms changes: the report has nothing but newly assigned scalars for
`nfc`, `nfkc`, `casefold` and `nfkc_then_casefold`, and no changed combining
class, decomposition or composition pair of a 15.0.0 scalar.
`tests/ucd_tools.py` requires exactly this of the 15.0.0 to 18.0.0 report. Every transform change is in a newly assigned scalar. The
grapheme properties are different: 688 scalars assigned in 15.0.0 change. Of
these, 660 lose Extended_Pictographic (for example U+2605 BLACK STAR), 26
change from SpacingMark to Extend, one from Extend to SpacingMark and one from
Prepend to Other. 3,019 scalars assigned in 15.0.0 gain an
Indic_Conjunct_Break value (which 15.0.0 does not define). The 15.0.0 rules
(profile `uax29-r41`) with the 18.0.0 properties would get 26 of 18.0.0's
853 test lines wrong: those are the lines that need GB9c, and are the lines of
`tests/fixtures/grapheme-gb9c-18.0.0.txt`. Each profile's rule model gets
none of its own version's lines wrong, so 18.0.0 graphemes are reported
supported, with the gap kept as the measure of what an old consumer would
see.

### Tests of the tools (`tests/ucd_tools.py`)

```sh
python3 -I unicode/tests/ucd_tools.py unicode "$UNICODE_UCD_DIR" "$CASCABEL_SCRATCH" [--upgrade "$dir"] [--only refusals|model|diff]
```

Fixed tests of `generate_ucd.py` and `version_diff.py`, run in step 6b. The
first argument is the `unicode/` directory under test (`planted.py` passes
its planted copies). It works in `$CASCABEL_SCRATCH/ucd_tools` and removes
it when it passes. Three sections:

- **refusals.** Each 15.0.0 source with one byte changed where no parser
  looks (a letter of a comment, or of a character name in UnicodeData.txt,
  so only the digest check can refuse it) must be refused by
  `generate_ucd.py --grapheme` and by `version_diff.py` with the
  "does not match its SHA-256" message, and the generator must leave no
  output directory. So must a missing emoji-data.txt, and the 15.0.0 files
  under a test-only manifest for "15.0.1" (the version-header check). For
  `--word`: WordBreakProperty.txt and emoji-data.txt each with one byte
  changed and a missing WordBreakProperty.txt must be refused by
  `generate_ucd.py --word`, the altered WordBreakProperty.txt by
  `generate_word.py` run on its own, and `--word` for a version with no word
  rule profile (17.0.0, and the test-only "15.0.1"; `generate_word.py` for
  17.0.0) must be refused before any input is read; none may leave an output
  directory. The four
  cases that alter or remove WordBreakProperty.txt or emoji-data.txt for
  `--word` run only when the directory holds WordBreakProperty.txt; without
  it they are reported as skipped. Two grapheme profile cases: `--grapheme`
  for the test-only "15.0.1" and `generate_grapheme.py` for 17.0.0 must be
  refused as having no rule profile. One Unicode data version per output
  directory: `generate_grapheme.py`, `generate_word.py`, `generate.py` and
  `generate_ucd.py` must each refuse to write into a directory whose
  `lib.rs` states no version, and change none of its files. With
  `--upgrade`, they must also refuse 18.0.0 output into a real 15.0.0
  grapheme crate (`generate_grapheme.py`, `generate_ucd.py` with and
  without `--grapheme`), 15.0.0 output into a real 18.0.0 grapheme crate
  (all four), and 18.0.0 output beside an `nfkc_cf.txt`; a second run of
  the same version into the same directory must be accepted. With `--upgrade`, a 15.0.0
  CaseFolding.txt among the 18.0.0 files must be refused too, and four more
  for the 18.0.0 profile: DerivedCoreProperties.txt with one byte changed or
  missing, and a copy whose manifests lack the DerivedCoreProperties.txt or
  GraphemeBreakTest.txt pin (an incomplete profile). With `--upgrade` and the
  18.0.0 WordBreakProperty.txt, six for the 18.0.0 word profile:
  WordBreakProperty.txt with one byte changed or missing (`generate_ucd.py
  --word`), the 15.0.0 WordBreakProperty.txt given to `generate_word.py
  18.0.0`, copies whose manifests lack the WordBreakProperty.txt or
  WordBreakTest.txt pin (an incomplete profile), and a copy whose
  `generate_word.py` pins another WordBreakProperty.txt than the manifest;
  and two more mixed-version runs, `generate_word.py 18.0.0` and
  `generate_ucd.py 18.0.0 --word` into a real 15.0.0 grapheme crate. Without
  that file these eight are reported as skipped.
- **model.** `Ucd.normalize`, the string model of `generate_ucd.py` that
  `version_diff.py` imports, against every line of NormalizationTest.txt
  (15.0.0; with `--upgrade` also 18.0.0), NFC and NFKC of all five columns.
  The tables' generation only calls it on pairs, and `version_diff.py` on
  single scalars, so without this its composition blocking is untested.
- **diff.** The report of `version_diff.py`. First a constructed case: two
  models of the 15.0.0 files, the second altered in memory (a code point
  assigned, one unassigned, a property of one unassigned in both, folds, a
  combining class, decomposition mappings, a decimal digit value, a
  Bidi_Class, composition pairs added, removed and retargeted). Each class
  of each property, the strings-of-old-scalars lists and the invariants must
  be exactly what the alterations imply. The altered data is test input and
  is never written anywhere. Then, with `--upgrade`, the real 15.0.0 to
  18.0.0 report: every entry must be in the class the two versions' general
  categories give, the newly assigned count must equal a recount, the
  stability guarantees below must hold, the 3,190 Indic_Conjunct_Break
  entries must be listed, both profiles must be reported supported with 0
  wrong lines (`grapheme_rules.profiles`), the keys the listing had before
  profiles existed must keep their meaning (`rules` is "UAX #29 revision 41,
  no GB9c", `15.0.0` is `{lines, wrong: 0}`, and `18.0.0` holds the gap:
  `wrong` and `wrong_lines` equal to the lines of
  `tests/fixtures/grapheme-gb9c-18.0.0.txt`), and the listing must match
  `versions/18.0.0/reports.sha256`.

It printed, with `--upgrade` (without it: 24 input refusals, 4 runs into a
directory whose lib.rs states no version, and neither 18.0.0 line; with an
`--upgrade` directory lacking the 18.0.0 word files: 29 and 12):

```text
ucd_tools: refusals: all 35 altered, missing or wrong-version inputs were refused with the expected message, and generate_ucd.py left no output directory
ucd_tools: refusals: all 14 runs into a directory holding output of another Unicode version (or a lib.rs stating none) were refused and changed no file; the same version was accepted again
ucd_tools: model: Ucd.normalize matched all 19074 lines of the Unicode 15.0.0 NormalizationTest.txt (NFC and NFKC of all five columns)
ucd_tools: model: Ucd.normalize matched all 20171 lines of the Unicode 18.0.0 NormalizationTest.txt (NFC and NFKC of all five columns)
ucd_tools: diff: the constructed 15.0.0 alteration gave the expected report (every class of 9 properties, strings_of_old_scalars and invariants)
ucd_tools: diff: the 15.0.0 -> 18.0.0 report put every entry in the class its categories give, counted 23622 newly assigned scalars, kept the stability guarantees, listed the 3190 scalars with an Indic_Conjunct_Break value, reported both grapheme profiles supported (0 wrong lines) and the 26 gap lines of the fixture, and its listing (1480445 bytes) matched its pin
```

Twenty-four planted bugs show that each section catches what it is for:
the digest check removed, the header check removed, the grapheme inputs
checked after writing, the word inputs checked after writing, `--word`
accepted for any version, `generate_word.py`'s digest check removed, a
grapheme profile accepted for any version, a profile accepted without
its GraphemeBreakTest.txt pin, and the refusal to mix Unicode versions in
one output directory removed from `generate_grapheme.py` and from
`generate_ucd.py`, a word profile accepted without its WordBreakTest.txt
pin, and a manifest pin that differs from `generate_word.py`'s accepted
(refusals); a mark of equal class not blocking in
`Ucd.normalize` (model); and, in the report, newly assigned and changed
swapped, casefold differences dropped, the combining-class,
decomposition, new-pair and removed-pair lists emptied, new pairs listed
whatever the assignment of their parts, the largest expansion measured
without the byte count, Indic_Conjunct_Break dropped from the model, and the
gap computed with the 18.0.0 rules instead of the 15.0.0 ones, and
`grapheme_rules.NEW` holding the 18.0.0 profile's own result instead of the
gap (diff). The profile accepted without its test pin, Indic_Conjunct_Break
dropped, the gap with the new rules and the repurposed key need
`--upgrade`; without the 18.0.0 files (DerivedCoreProperties.txt included)
`tests/planted.py` reports those four skipped; the two word profile bugs need
`--upgrade` and the 18.0.0 WordBreakProperty.txt. Before this test, the reviewers found the
equivalents of nine of them passing the whole check.

### What is and is not stable across versions

These come from the Unicode Character Encoding Stability Policies
(https://www.unicode.org/policies/stability_policy.html), cited by name. Only
what they state is relied on:

- **Normalization Stability** (strong form, Unicode 4.1 and later). For a
  string made only of characters assigned in both versions, toNFC and toNFKC
  give the same result. So `nfc` and `nfkc` keys of such text do not change.
  The policy itself notes that text containing characters unassigned in the
  older version may normalize differently later.
- **Case Folding Stability** (Unicode 5.2 and later). For a string made only of
  characters assigned in a version, toCasefold(toNFKC(S)) is the same under
  every later version. `nfkc_then_casefold` is exactly that operation (full
  case folding, statuses C and F, after NFKC; no removal of default
  ignorables, so the policy's separate toNFKC_Casefold statement does not
  apply). The policy formally covers only NFKC-normalized strings. `casefold`
  alone, on text that is not NFKC, has no stated guarantee. The 15.0.0 to
  18.0.0 report shows no change for assigned scalars, but that is a
  measurement, not a promise.
- **Property Value Stability**. The set of Nd characters equals the set with
  Numeric_Type=Decimal, and decimal digits occur only in contiguous runs of
  ten, ascending from 0. So the format of the digit table stays valid.
  New runs are added with new characters. Case folding never expands a string
  more than 3 times in code units, and canonical mappings never expand NFC
  more than 3 times. Neither bounds NFKD per UTF-8 byte, nor the number of
  scalars per composite. The constants 6 and 4 of the bounded API are
  therefore checked for each version by the generator, not guaranteed.
  General categories Cc and Co are immutable, but other general categories
  and bidirectional classes of assigned characters have no such guarantee. So
  `is_other` and `is_python_whitespace` may change for assigned scalars in a
  later version, even though they did not between 15.0.0 and 18.0.0.
- **No policy covers grapheme clusters.** Neither the Grapheme_Cluster_Break
  values, nor Extended_Pictographic, nor Indic_Conjunct_Break, nor the rules
  are covered (UAX #29 gained GB9c in 15.1.0 and changed its form in 18.0.0).
  Grapheme counts and boundaries of existing text can change with a version.

### Migration report (`migration_report.py`)

`version_diff.py` lists single scalars. `migration_report.py` shows what
happens to whole keys: for a committed set of synthetic keys, the exact
result of every function under each of two data versions, side by side, and
which keys stop or start comparing equal. It reports and decides nothing:
it names no identity rule, recommends no action, rewrites no key and
substitutes no version.

It needs one build per data version. `tests/migration_probe.rs` is a small
program built against the `lib.rs`, `grapheme.rs` and `word.rs` generated
for one version; it prints what each function of that build returns. The
two builds are separate programs, one data version each, and the library
stays single-version: the report runs both programs on the same strings and
compares what they print. (`$out` holds the 15.0.0 output of `generate.py`,
`generate_grapheme.py`, `generate_word.py` and `generate_nfkc_casefold.py`;
`$next` the output of `generate_ucd.py 18.0.0 --grapheme --word`; `L` is
`$RATTLE_CHECKOUT/library`.)

```sh
std=(--library-crates core,os,access,heap,global,alloc,std
    core="$L/core/src/lib.rt" os="$L/os/src/lib.rt,core" access="$L/access/src/lib.rt,core,os"
    heap="$L/heap/src/lib.rt,core,access,os" global="$L/global/src/lib.rt,core"
    alloc="$L/alloc/src/lib.rt,core,global" std="$L/std/src/lib.rt,core,access,alloc,global,heap,os")
probe() {  # DIR [FEATURE FLAGS...]
    local dir=$1; shift
    "$RATTLE" build --unproved --crate-name migration_probe --output "$dir/migration_probe" "$@" "${std[@]}" \
        "cascabel_unicode=$dir/lib.rs,core,std" "cascabel_unicode_grapheme=$dir/grapheme.rs,core,std" \
        "cascabel_unicode_word=$dir/word.rs,core,std" \
        "migration_probe=unicode/tests/migration_probe.rs,core,std,cascabel_unicode,cascabel_unicode_grapheme,cascabel_unicode_word"
}
probe "$out" --feature cascabel_unicode/nfkc_casefold --feature migration_probe/nfkc_casefold
probe "$next"
python3 -I unicode/migration_report.py 15.0.0 "$out/migration_probe" "$UNICODE_UCD_DIR" \
    18.0.0 "$next/migration_probe" "$UNICODE_UPGRADE_UCD_DIR" --json "$next/migration-15.0.0-18.0.0.json"
(cd "$next" && sha256sum -c "$OLDPWD/unicode/versions/18.0.0/migration.sha256")
```

`migration_probe --describe` prints the version each crate states, both
rule profiles and whether the identifier key is built. The report refuses,
writing nothing, when a probe's crates state another version or another
profile than the generators name for the version it was given, when both
versions are the same, when a version has no manifest or no grapheme and
word rule profile, when UnicodeData.txt of either directory does not match
its pin, when the fixture does not match its pin (or its file name is not
in the pin file), when the pin file is not one `SHA256  NAME` line per file,
when `--fixture-pin` is given without `--fixture`, and when the listing file
already exists.

**The fixture.** `tests/fixtures/migration-keys.txt` holds 82 invented
keys: names, identifiers and form-field strings. Each line gives an ID, a
kind, the code points in hexadecimal and a note written when the key was
chosen; the notes are not expected results. They cover Latin, Greek,
Cyrillic, Arabic, Hebrew, Han, Hangul, Thai, Devanagari, Bengali,
Malayalam, Myanmar and Khmer; NFC and NFD spellings; compatibility
characters (ligatures, fullwidth forms, a roman numeral); case variants
(sharp s, capital sharp s, final sigma, Turkic i, Cherokee); default
ignorables; digits of eleven scripts or styles; emoji sequences; Indic
conjuncts; and scalars newly assigned between 15.0.0 and 18.0.0 (Garay,
Todhri, Kirat Rai, new Latin letters, new combining marks, new digits, a
new emoji). Its SHA-256 is pinned in
`tests/fixtures/migration-keys.sha256`
(`289ea532095cfaeb5bcb0c0d445dc71cfdc16b6e25029171e2bc5ce401686299`); no
real data is in it.

**Your own keys.** `--fixture FILE` alone accepts only a file whose name
and SHA-256 are in the committed pin file, so in practice only the
committed fixture. For a fixture of your own keys (same line format), pin
it yourself and pass the pin file with `--fixture-pin`; the listing records
the given file's name and SHA-256:

```sh
printf '%s\n' '# my keys' 'k1 ; name ; 0041 030A ; A, combining ring' 'k2 ; name ; 00C5 ; A with ring' > my-keys.txt
sha256sum my-keys.txt > my-keys.sha256
python3 -I unicode/migration_report.py 15.0.0 "$out/migration_probe" "$UNICODE_UCD_DIR" \
    18.0.0 "$next/migration_probe" "$UNICODE_UPGRADE_UCD_DIR" --json my-report.json \
    --fixture my-keys.txt --fixture-pin my-keys.sha256
```

That run printed "2 synthetic keys (3 distinct scalars; fixture SHA-256
95757b0ea05c776e)" and "0 of 2 keys changed in at least one category", and
its listing names `my-keys.txt`. Only the committed fixture's listing is
pinned and its counts exact-checked; for your own keys the report is only
what the two builds print.

**The listing** (`--json`, sorted keys, ASCII) carries the Unicode licence:
its `licence` field holds the text of `LICENSE-UNICODE`, that file's
SHA-256 and a notice that the results are derived from the Unicode
Character Database, so the notice travels with the one file wherever it is
copied. Its `fixture` field names the given fixture file, its SHA-256, its
number of keys and of distinct scalars. It holds, for every key, its
code points and UTF-8 bytes, which of its scalars are newly assigned in the
new version (read from both versions' UnicodeData.txt), the categories in
which it changed, and per function the old and new result and two flags:

- `changed`: the whole-string results differ;
- `scalars_individually_unchanged`: every scalar of the key, run alone
  through both builds, gives the same result under both versions (the
  per-scalar view of `version_diff.py`).

The categories are kept apart:

| Category | Functions |
| --- | --- |
| `normalization` | `nfc`, `nfd`, `nfkc`, `nfkd` (text results as UTF-8 hex and code points) |
| `case_folding` | `casefold`, `default_caseless_key` (D144), `canonical_caseless_key` (D145), `compatibility_caseless_key` (D146), `identifier_caseless_key` (D147, compared only when both builds have it), `nfkc_then_casefold` |
| `classification` | `is_other`, `is_python_whitespace`, `decimal_digit_value` of each scalar, and the `UNICODE_VERSION` each build states |
| `segmentation` | `grapheme_boundaries` and `word_boundaries` (UTF-8 byte offsets), `grapheme_count`, `segment_count`, `word_count`, each under its version's rule profile; beside them the property values the rules read for each scalar (Grapheme_Cluster_Break, Indic_Conjunct_Break, Extended_Pictographic, Word_Break) |

`equality_classes` gives, for each key function (the normalization and case
folding functions), the classes of keys with equal results under each
version, the pairs that compared equal under the old version and no longer
do (`separated`), the pairs that newly compare equal (`newly_colliding`),
and the changed pairs in which every scalar of both keys has the same
result alone under both versions. Equality is computed on the two builds'
whole-string results, pair by pair; nothing is inferred from single
scalars. The identifier key is built for 15.0.0 only
(`generate_nfkc_casefold.py` has no 18.0.0 table), so the listing shows its
15.0.0 result with `"compared": false` and no equality change for it.
The 18.0.0 `canonical_caseless_key` and `compatibility_caseless_key` come
from code that no test checks against an 18.0.0 reference (see Per-version
capability); the report shows them as that build computes them.

From 15.0.0 to 18.0.0 it printed (step 11 of `check-with-rattle.sh`; the
equality line per function is left out here):

```text
migration_report: Unicode 15.0.0 -> 18.0.0: 82 synthetic keys (242 distinct scalars; fixture SHA-256 289ea532095cfaeb), 17 keys hold scalars newly assigned in 18.0.0
migration_report: normalization: keys whose result changed: nfc 4, nfd 4, nfkc 7, nfkd 7
migration_report: case_folding: keys whose result changed: casefold 2, default_caseless_key 2, canonical_caseless_key 6, compatibility_caseless_key 9, nfkc_then_casefold 9
migration_report: classification: keys whose result changed: is_other 17, is_python_whitespace 0, decimal_digit_value 3
migration_report: segmentation: keys whose result changed: grapheme_boundaries 12, grapheme_count 12, word_boundaries 20, segment_count 20, word_count 11
migration_report: classification: UNICODE_VERSION 15.0.0 -> 18.0.0
migration_report: equality classes in all: 0 separated pairs and 64 newly colliding pairs over 9 key functions
migration_report: identifier_caseless_key: built for 15.0.0 only, so not compared
migration_report: whole strings against single scalars: 87 key results changed although every scalar's own result is unchanged (normalization 12, case_folding 8, classification 0, segmentation 67), 20 key pairs changed equality although every scalar's own result is unchanged, and 7 key results are unchanged although a scalar's own result changed
migration_report: segmentation against the property values of single scalars: 0 keys changed segmentation with every scalar's properties unchanged, 9 kept their segmentation although a scalar's properties changed
migration_report: 28 of 82 keys changed in at least one category; the report decides nothing (no identity rule, no action, no rewritten key)
migration_report: wrote migration-15.0.0-18.0.0.json (514485 bytes, SHA-256 2077b9b4cf30e70e7905a192c91dff6385f87516987cbaa265a5e6515095ff9a)
```

The listing matched its pin in `versions/18.0.0/migration.sha256`
("migration-15.0.0-18.0.0.json: OK"). The pin is of the listing written
with the identifier key built for 15.0.0, as step 11 builds it; without it
the listing differs. A change to the report's code, format or fixture that
moves a byte must be reviewed and repinned. (The listing grew from 512,139
bytes, SHA-256 `f02418a1...`, when the `licence` field was added; nothing
else in it moved.) The pin is not the only check of the listing:
`tests/migration_fixed.py` recomputes every field and every printed line
(see Tests below).

**Why whole strings.** Some examples from the listing, all from whole
strings run through both builds:

- `name-todhri-decomposed`, U+105D2 U+0307 `a`: `nfc` is
  `f0909792cc8761` (U+105D2 U+0307 U+0061) under 15.0.0 and `f090978961`
  (U+105C9 U+0061) under 18.0.0, which added the composition. Each of its
  scalars alone has the same `nfc` under both versions. The key newly
  collides with `name-todhri-precomposed` under every compared key function
  that normalizes (all but `casefold` and `default_caseless_key`).
- `name-new-mark-after-acute`, `Ma` U+0301 U+1ADD `ra`: U+1ADD is new in
  18.0.0 with combining class 220, so `nfd` reorders it before U+0301 (class
  230): `4d61cc81e1ab9d7261` becomes `4d61e1ab9dcc817261`. U+1ADD alone,
  U+0301 alone and the letters alone are unchanged. The key newly collides
  with `name-new-mark-before-acute` under all nine compared key functions
  but `casefold` and `default_caseless_key` (which do not normalize).
- `name-devanagari-conjunct`: grapheme boundaries `[0, 6, 12, 18, 21]`
  under 15.0.0 and `[0, 12, 18, 21]` under 18.0.0 (GB9c joins KA VIRAMA
  SSA). A one-scalar string is always one cluster, so single scalars cannot
  show this.
- `form-number-vertical-comma`, `12` U+FE10 `345`: word boundaries
  `[0, 8]` under 15.0.0 and `[0, 2, 5, 8]` under 18.0.0 (U+FE10 is no longer
  MidNum). `form-emoji-star-zwj`, U+2605 U+200D U+2605: one grapheme
  cluster and no inner word boundary under 15.0.0, a boundary at 6 in both
  under 18.0.0 (U+2605 is no longer Extended_Pictographic).
- The reverse also occurs: `name-new-latin-capital` (U+A7DC `ara`) keeps
  `word_count` 1 although U+A7DC alone goes from 0 words (unassigned,
  Other) to 1 (ALetter); `name-devanagari-no-conjunct` keeps its grapheme
  boundaries although every scalar gains an Indic_Conjunct_Break value.

So neither per-scalar agreement nor a per-scalar change decides what
happens to a whole key. For these two versions, every key whose
segmentation changed also has a scalar whose segmentation properties
changed ("0 keys changed segmentation with every scalar's properties
unchanged"); that is an observation about this fixture and these versions,
not a guarantee. No pair in the fixture was separated (every equality
change is a new collision); that too is an observation about the fixture.
The stability policies (above) cover only text of scalars assigned in the
old version, and every change listed here involves a newly assigned scalar
or segmentation, which no policy covers.

**Tests.** `tests/migration_fixed.py` runs the report on the fixture and
checks it in four groups:

- logic: the report's comparison functions on small constructed outputs,
  with no Unicode data: the category of every function (a table written
  from this specification), the separated and newly colliding pairs of a
  constructed partition, and a whole-string change with every scalar
  unchanged (and the reverse) in a key, a category and an equality class;
  and the probe check on stub probes (small shell scripts) that state the
  right facts for a version but one: the version of each of the three
  crates, the grapheme rule profile, the word rule profile and the
  identifier key state are each refused alone, for both versions;
- report: every listed result against a fresh run of both probes parsed by
  the test itself, and, recomputed from those outputs (pairs compared one
  by one on whole strings) and compared with the listing: every changed
  flag, category list and per-scalar flag, the summary (both counts of
  every function), both versions' equality classes, the separated and
  newly colliding pairs, the four `whole_string_against_per_scalar` lists,
  the newly assigned and the unassigned scalars (from both UnicodeData.txt
  files), the fixture facts, each version's build facts, the top-level
  fields and the licence. Every line the tool prints is compared with a
  line written by the test from those recomputed values (these are the
  lines `qualify.py` records). The tool is also run on three keys written
  by the test with their own pin file (`--fixture-pin`). It also requires
  the fixture to show, under these versions, a normalization change and a
  segmentation change with every scalar unchanged, and an equality change
  with every scalar unchanged;
- reference: the `nfc`, `nfd`, `nfkc`, `nfkd`, `casefold` and
  `nfkc_then_casefold` results of both builds against `generate_ucd.py`'s
  string model. This is a clearly labelled reference, not an independent
  implementation: it is the generators' own model (`tests/ucd_tools.py`
  checks its NFC and NFKC against every NormalizationTest.txt line);
- refusals: an altered fixture, a fixture of one's own without its pin
  file, a pin file without a fixture, the probes swapped, one version
  twice, a version without a manifest (17.0.0), the two UCD directories
  swapped, and an existing listing.

`tests/planted.py --migration OLD_PROBE NEW_PROBE OUT` plants sixteen bugs
in a copy of the report, each of which `tests/migration_fixed.py` must
catch: casefold listed under normalization, a word boundary change listed
under classification, a key called changed only when a scalar's own result
changed (whole-string change derived from per-scalar results), equality
classes that keep a key's old result when every scalar agrees (string
equality derived from per-scalar agreement), separated and newly colliding
pairs swapped, the fixture digest unchecked, a probe's stated version
unchecked, the printed total of separated pairs taken from the newly
colliding ones, the printed count of changed keys counting only keys
changed in two categories, summary counts that count a key whose only
change is a scalar's own result, `whole_unchanged_scalar_changed` reversed,
`unassigned_in_new` read against the old version, the grapheme rule profile
unchecked, the word rule profile unchecked, the committed fixture's name
recorded for any fixture, and the licence dropped from the listing.

`check-with-rattle.sh` runs all of this as step 11 (section `migration`),
when the 15.0.0 word and identifier steps and the 18.0.0 word crate ran;
otherwise it reports the step skipped, naming what is missing. The full
and strict passes of `qualify.py` require the section and record its counts
in the manifest, each with its exact value for the pinned fixture: keys
(82), scalars (242), keys holding newly assigned scalars (17), the changed
keys of each of the seventeen compared functions, separated (0) and newly
colliding (64) pairs over 9 key functions, the per-scalar counts (87, 20
and 7), both segmentation against properties counts (0 and 9) and keys
changed in at least one category (28); and at least 6213 fixed test cases
and 16 planted bugs, all caught.

## Limitations

- **One default Unicode version.** The default is Unicode 15.0.0, generated
  with CPython 3.12 (`generate.py` checks the Unicode version and the
  implementation, not the Python version). Another version is generated only
  explicitly, from its official files, by `generate_ucd.py`. Of those, 18.0.0 is
  pinned and checked (see Unicode versions). It needs its own pins and a
  collision review of persisted keys. Grapheme segmentation exists for
  15.0.0 (rule profile `uax29-r41`) and 18.0.0 (`uax29-r49`), and so does
  word segmentation (word rule profiles of the same names).
- **No locale or identifier handling.** There is no locale tailoring (such as
  Turkic folding), no identifier or confusable check and no number parsing.
  Caseless matching is the untailored default of D144 to D147 only: no
  simple-only folding, collation, substring search or spoof detection.
- **Caseless matching: 15.0.0 tests only.** `generate_ucd.py` copies the
  caseless functions into other versions' `lib.rs` (they read only the
  existing tables), but the caseless tests run only against the 15.0.0
  build, and `generate_nfkc_casefold.py` builds the NFKC_CF table for 15.0.0
  only. D144 does not imply D145 (see Caseless matching). Bounded identifier
  refusals after the early check allocate the scratch.
- **Unproved adapter.** The Rust-dialect adapter, scanner, and cursor shell
  code are unproved (UTF-8 decoding via Rust's `str::chars().next()`,
  `state_at` backward scans, and table lookups `grapheme.txt`/`word.txt`
  remain unproved). Only the plain-Rattle helpers and composed cursors in
  `unicode/proved/` have a checked theorem (`//unicode/proved:unicode_bounds`,
  zero axioms, zero holes, zero unproved modules). `collect_grapheme_boundaries`
  and `collect_word_boundaries` take pre-decoded `(vals, lens)` tied to `bytes`
  via precondition. Default builds do not call `unicode_bounds` (they use
  standalone unproved copies compared by the bridge tests); opt-in
  `unicode_bounds` builds link 14 items in `lib.rs` (13 unconditionally, plus
  `in_inclusive_range` under `nfkc_casefold`; `lex_le_at` called transitively),
  17 items in `grapheme.rs` (including `GraphemeCursor`), and 18 items in
  `word.rs` (including `WordCursor`), while the calling `.rs` code remains
  unproved. No whole-adapter, whole-library, or end-to-end NFC, NFKC,
  grapheme, or word adapter proof is claimed (see Calling the proved helpers
  and [PROOF-STATUS.md](PROOF-STATUS.md)).
- **Bound rests on tests.** The allocation bound of `bounded` rests on the
  generator's assertions, on tests and on reading `src/lib.rs`, not on a
  proof. The unbounded functions
  have no output or scratch limit.
- **Speed rests on one host and the corpora measured.** With the ASCII-key
  lookup the engine is faster than the old adapter on every measured `-O3`
  NFKC row on non-ASCII text. In dev it is faster on `latin`, `mixed`,
  `worst_fdfa` and the non-ASCII short corpora, but `nfkc` is 3.5–7 %
  slower at p50 on `marks`, CJK, fullwidth and mathematical alphanumeric
  text, `nfkc_then_casefold` 2–4.5 % slower on CJK and mathematical
  alphanumerics, and `marks` `nfkc_then_casefold` ties; see Measured lookup
  change and cursors. Scripts not in those corpora were not measured. The
  figures come from one shared host at load 1–2.6; they are not a latency
  guarantee.
- **Graphemes: defaults only.** Grapheme segmentation follows the default
  rules of the chosen version only (15.0.0, profile uax29-r41, without GB9c;
  or 18.0.0 opt-in, profile uax29-r49, with GB9c): no tailoring, no legacy
  clusters, no sentence boundaries and no display width. The cursor's cost grows
  with the context it reads (see Grapheme clusters). The Rust-dialect rules
  engine, UTF-8 decoding via `str::chars().next()`, table lookup, and
  `state_at` backward scan are unproved. The helper primitives and composed
  cursor (`pair_joins`, `scalar_start`, `next_scalar_boundary`,
  `is_utf8_continuation`, `conjunct_*`, `pictographic_*`, `regional_*`,
  `grapheme_joins`, `GraphemeCursor`, and `grapheme_cursor_*`) have checked
  proofs in `unicode_bounds` and are linked under feature `unicode_bounds`;
  the standalone fallback copies are compared by `tests/grapheme_bridge.rs`
  (see [PROOF-STATUS.md](PROOF-STATUS.md)).

- **Migration report: synthetic keys and two versions.** `migration_report.py`
  is pinned and exact-checked on its committed synthetic fixture only, for
  15.0.0 and 18.0.0 (the versions with complete builds); a fixture of your
  own keys runs with your own pin file (`--fixture-pin`) and gets no
  expected values. What it shows is a property of the keys given, not of
  all text. The identifier key (D147) is built for 15.0.0 only
  and is not compared. Its reference check of the normalization and folding
  results is the generators' own model, not an independent implementation.
  It reads no persisted data and changes none.

- **Words: defaults only.** Word boundaries follow the default rules of the
  chosen version only (15.0.0, or 18.0.0 opt-in, whose rules are the same):
  no dictionary segmentation (Thai, Lao, Khmer, Myanmar,
  Chinese and Japanese get no useful words), no tailoring, no sentence or
  line breaking. "Word segment" is defined from Word_Break values alone, so
  ideographs and Hiragana are never words. A word boundary can fall inside a
  grapheme cluster, in both versions (in 18.0.0 also inside GB9c conjuncts of
  Myanmar and Khmer); cursor editing must use grapheme boundaries. Word_Break
  changes between versions are not in `version_diff.py`'s listing (see Word
  rule profiles for the counts). The cursor's cost grows with the context it reads. The
  Rust-dialect rules engine, UTF-8 decoding via `str::chars().next()`,
  `state_at` backward scan, and table lookup are unproved. The helper
  primitives and composed cursor (`is_utf8_continuation`, `scalar_start`,
  `next_scalar_boundary`, `word_is_ignorable`, `word_is_hard`,
  `word_advance_*`, `word_breaks_locally`, `word_needs_lookahead`,
  `word_breaks_context`, `WordCursor`, and `word_cursor_*`) have checked
  proofs in `unicode_bounds` and are linked under feature `unicode_bounds`;
  the standalone fallback copies are compared by `tests/word_bridge.rs` (see
  Word boundaries and [PROOF-STATUS.md](PROOF-STATUS.md)).

## Migrating persisted keys

Record the Unicode version (`UNICODE_VERSION`), transform order (or the
caseless relation, D144 to D147), whitespace rule and application policy
revision alongside the comparison key.
`version_diff.py` lists, for two versions, the scalars whose result changes
under each transform (see Unicode versions), and `migration_report.py` the
whole-string results and changed equality classes of a set of keys (see
Migration report); which keys to rebuild is the application's decision.
Per-scalar agreement does not show that a whole key is unchanged. Preserve original display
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
