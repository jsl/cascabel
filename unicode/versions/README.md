# Unicode versions

One directory per Unicode version that `generate_ucd.py` can build. Each file
is in `sha256sum` format, with flat file names:

- `sources.sha256`: the official files that generation reads (the
  `--grapheme` and `--word` ones included; WordBreakProperty.txt, read only
  by `--word`, is listed for both versions; DerivedCoreProperties.txt, read
  only for 18.0.0's grapheme rule profile, for 18.0.0 only);
- `fixtures.sha256`: test-only files that never feed generation
  (NormalizationTest.txt, GraphemeBreakTest.txt and WordBreakTest.txt);
- `tables.sha256`: the generated transform tables of a non-default version,
  `tables-grapheme.sha256` its `grapheme.txt` (written only with
  `--grapheme`, for a version with a grapheme rule profile) and
  `tables-word.sha256` its `word.txt` (written only with `--word`, for a
  version with a word rule profile). For 15.0.0, the default, the pins stay
  in `../tests/data.sha256`, `data-extra.sha256`, `data-grapheme.sha256` and
  `data-word.sha256`.
- `reports.sha256`: the `version_diff.py` listing from the previous
  version to this one (`version-diff-15.0.0.json` for 18.0.0), as `--json`
  writes it. It was checked against an independent recomputation in review;
  the check script and `tests/ucd_tools.py` require it unchanged, so a change
  to the report's code or format that moves a byte must be reviewed and
  repinned, never silently accepted. It was repinned once, when the 18.0.0
  grapheme rule profile was added, with additions only: the listing gained the
  `indic_conjunct_break` property, DerivedCoreProperties.txt among the 18.0.0
  inputs, and `grapheme_rules.profiles` (each version's profile checked
  against its own test file). No key was removed and no value changed; the
  keys `grapheme_rules.rules`, `grapheme_rules.OLD` and `grapheme_rules.NEW`
  keep their meaning (OLD's rules, on OLD's file and with NEW's properties on
  NEW's file). Adding the 18.0.0 word files to `sources.sha256` and
  `fixtures.sha256` did not change it: the listing names only the inputs its
  model reads.

Every file comes from `https://www.unicode.org/Public/VERSION/ucd/`
(DerivedCoreProperties.txt at its top level).
GraphemeBreakProperty.txt, GraphemeBreakTest.txt, WordBreakProperty.txt and
WordBreakTest.txt are under `auxiliary/` and emoji-data.txt under `emoji/`. See USAGE.md, "Unicode versions".
