# Behavioral checks only

Run `unicode/check-with-rattle.sh` with RATTLE, RATTLE_CHECKOUT and
CASCABEL_SCRATCH set. The optional crate uses the Rust dialect and the
unproved build. It has no checked theorem or reviewed contract lock.

The differential suite compares classification, NFKC and NFKC followed
by full case folding against CPython for every Unicode scalar, then checks
17,338 sequences including canonical decompositions, every decomposed
Hangul syllable, mixed-script strings and reordered combining marks.

That differential test shares CPython data with the generator. The independent
fixture test instead reads the pinned Unicode 15.0.0 NormalizationTest.txt
and CaseFolding.txt files. It checks all five inputs of each of 19,074 rows
against column four for NFKC, then applies the fixture's default full fold to
column four and checks the combined transform. It separately checks raw
case folding on all 1,112,064 scalars, including identity mappings outside
the 1,530 common and full entries. It rejects missing or altered data when
UNICODE_UCD_DIR is supplied. See USAGE.md for reproduction.

These cases do not prove all sequences, locale-specific behavior, formally
verified bounds or readiness for release. The property comparison still
relies on CPython. No reviewed locks or baselines are modified.
