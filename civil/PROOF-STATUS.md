# cascabel_civil: proof status

Three crates. `cascabel_civil` (`civil/src/`, calendar, times, text) and `cascabel_civil_tz`
(`civil/tz/src/`, zones) are plain Rattle: every function is `#[total]` and the contracts below
are drafted in `civil/specs/` and `civil/tz/specs/`. Their answers are in `civil/proofs/` and
`civil/tz/proofs/` (6 files, 355 lines) with no axioms, no postulates, no holes, and
nothing marked unproved. `cascabel_civil_shell` (`civil/shell/`, the clock and the
declaration) is Rust dialect: tested, not proved.

## What the checker accepted

Run from a lane module that symlinks `civil/` (`$CASCABEL_SCRATCH/lanes/lib-civil/module`, with
the shared `MODULE.bazel`, `.bazelrc` and `.bazelversion`):

```
bazel run //civil:cascabel_civil.dev -- --threads 8
  cascabel_civil passes its trial, given --threads 8. Only a build checks the rest, and gives a verdict.
bazel run //civil/tz:cascabel_civil_tz.dev -- --threads 8
  cascabel_civil_tz passes its trial, given --threads 8. Only a build checks the rest, and gives a verdict.
bazel build //civil:cascabel_civil //civil/tz:cascabel_civil_tz
  INFO: Build completed successfully, 14 total actions        (exit 0, 2026-12-18)
civil/scripts/check-specs.sh      (the pure specs alone, with the standalone antt binary)
  3 module(s), 47 declaration(s) admitted, 0 not
```

`status.json` lists every proved item. The committed file is written by
`tools/agent/check civil --planted --write-status`; `check-with-rattle.sh` (through
`scripts/status.py`) writes one of another form, which lists the clauses.

| Function | Proved (checked by `bazel build`) |
|---|---|
| `day_number` (private), `Date::new` | Hinnant's algorithm from 0001-01-01 (day 0): `≡ specs.days_of y m d`, the count of days in the years and months before. `new` is `Ok` exactly for a real date in 0001..9999, and names the field that is wrong otherwise. |
| `civil_from_days`, `Date::ymd` | The inverse: the fields are a valid date and `days_of` of them is the day number. With `days_of_injective`, fields and day numbers are a bijection on 0..=3652058. |
| `Date` (ghost) | Every `Date` that exists is ≤ 9999-12-31. Only the crate constructs one. |
| `add_days`, `sub_days`, `days_since`, `weekday_index` | Exact arithmetic on the day number, `None` outside the range; the weekday is `days % 7` (0001-01-01 was a Monday). |
| `add_months`, `sub_months` | `≡ specs.months_later`: the target month by index `y*12+m-1`, the day clamped to its length; `None` exactly past 9999-12 or before 0001-01. |
| `iso_week` | The ISO year is the one whose week one (`specs.week_one`, the Monday of the week holding January 4) starts on or before the date and the next one's after it; the week is `(day - start)/7 + 1`, in 1..=53. |
| `Time`, `DateTime`, `Instant`, `Duration`, `Offset` | Each is one ℕ with a ghost range (a day of nanoseconds, the 0001..9999 range, under a day of offset). Every constructor is `Ok` exactly inside the range and names the field otherwise (second 60 is `LeapSecond`); arithmetic is exact or `None`/`OutOfRange`. |
| `format_*` | `≡ specs.date_text`, `time_text`, `datetime_text`, `stamp_text`: the exact bytes, zero-padded, the fraction written only when non-zero as nine digits. |
| `parse_*` | Complete: the canonical text of every value parses back to it (`complete` clauses), including `fraction` for 1 to 9 digits after `.`. |
| `date_round_trips`, `time_round_trips`, `datetime_round_trips`, `rfc3339_round_trips` | `≡ true` for every value: format then parse returns the value. |
| `table_period` (tz) | `≡ specs.table_period`: the period of the last transition at or before `t`, by a loop invariant (`tz/proofs/Invariants.antt`). |
| `rule_day` (tz) | A POSIX `Mm.w.d` day falls inside month `m` of that year and on weekday `d`. |
| `period_at`, `offset_at`, `from_local`, `resolve` (tz) | Total: every instant has exactly one period; local resolution never panics. `LocalResult::resolve` does what each `Disambiguation` says (six clauses). |

## Planted bugs: the build must refuse each

The bugs are `civil/planted.json` (11, in `src/`) and `civil/tz/planted.json` (3, in
`tz/src/`), as `{name, file, old, new}`. Re-run on 2026-12-19 from the repository root:
`tools/agent/check civil --planted --write-status` (11 of 11 refused by the verified build of
`//civil:cascabel_civil`) and `tools/agent/check civil/tz --planted --write-status` (3 of 3
refused by `//civil/tz:cascabel_civil_tz`); every step of both passed and they wrote
`status.json` and `tz/status.json`. The goals that refused each are the ones listed below.

Both ran again on 2026-12-31, on commit `033ba6b`, with the same proved items and refusals; today's
`status.json` is from that run, `tz/status.json` is still that of 2026-12-19. `status.json` now counts
the 150 checks that `civil_check` makes without the reference file. The old one said 0, most likely
because the tool did not yet read a line like `civil_check: 150 passed, 0 failed`.

`civil/scripts/mutate.py` (which reads the same two files) copies both proved crates into a second lane module
(`$CASCABEL_SCRATCH/lanes/lib-civil/broken`), applies one change, runs `bazel build`, and
restores. Last run 2026-12-18 (by `PROOF=1 check-with-rattle.sh`):

```
REFUSED  day_number is off by one (305 for 306)
REFUSED  civil_from_days starts a day late                     goal returns-clause-valid, line 140 
REFUSED  add_months lets the month after 9999-12 through       goal at_month_index-requires, line 327 
REFUSED  sub_months refuses zero months from January of year 1 
REFUSED  iso_week keeps the calendar year after week 52/53     goal returns-clause-week, line 381 
REFUSED  Date::new accepts day 0                               goal day_number-requires, line 179 
REFUSED  Time::new takes second 59 for a leap second           goal returns-then-second-eq59-clause-ok, line 106 
REFUSED  Offset::east accepts a whole day                      goal invariant_of-result, line 545 
REFUSED  is_digit takes ':' as a digit                         goal returns, line 27 
REFUSED  push_zone writes Z for +00:01                         goal returns-then-o-eq86460, line 296 
REFUSED  the offset parser swaps the minute digits             goal returns-then-minutes-gt59-clause-complete, line 273 
REFUSED  table lookup takes a transition one second early      goal returns, line 131 
REFUSED  rule_day keeps a fifth week that runs past the month  goal returns-clause-in_month, line 151 
REFUSED  Compatible takes the earlier reading across a gap     goal returns-clause-compatible, line 334 
mutants: 14 refused, 0 accepted
```

One more was tried and dropped: "the offset parser accepts `+24:00`" was accepted, rightly; it
is an equivalent mutant, since `Offset::east` refuses a whole day anyway, with the same error.

## Found while proving and testing

- **RFC 3339 tails like `.1234Z` were refused** (fixed). `tail_of` chose its fast paths by length
  alone, and `.1234Z` is as long as `+05:00` (and `.1234+05:00` as long as `.123456789Z`). The
  completeness proof covers only canonical spellings (no fraction, or nine digits), so it could
  not see this; the Python sweep did (488 of 451,274 lines). The fast paths now also check the
  first and last byte, and the proof still goes through.
- `Date::year/month/day` lacked range clauses that the zone rules need; added and proved.

## Tested, not proved

`tests/self_check.rs` (`civil_check`) runs 451,424 checks, 0 failed:

- Every day 0001-01-01..9999-12-31 (3,652,059): fields, `Date::new`, weekday succession, text and
  parse; every second of a day with five fractions as text.
- 451,274 lines from `tests/reference.py`, computed by Python's `datetime`, `calendar` and
  `zoneinfo` (an independent implementation over the host's compiled tzdata): 64,346 days with
  ISO weeks; 80,040 month additions and subtractions; 151,450 offset/DST/abbreviation lookups in 14
  zones (all transitions 1850..2150 ±1 s, and random instants 0001..9999); 95,438 local times
  around every transition and at random (7,599 ambiguous, 9,505 skipped), compared kind and both
  instants with `fold=0/1`; 30,000 RFC 3339 texts with random offsets and 0 to 9 fraction digits;
  30,000 canonical UTC texts. Three other seeds also pass.
- 57 texts refused or accepted with their exact error codes, and the 15 error codes distinct; the declaration, `describe()` and its JSON
  (decoded by `cascabel_json`).

What rests on these tests, not on proofs:

- **Parser soundness.** The parsers are proved complete, not sound: that they accept *only* the
  grammar (and give the value the text means for non-canonical spellings such as `t`, `z`, `-00:00`
  or 1 to 8 fraction digits) is tested.
- **The POSIX rule after the table** (`rule_period`): the period it gives is tested against zoneinfo
  up to 9999; only its day arithmetic (`rule_day`) is proved.
- **`from_local` finds every instant.** Each `Single` and `Ambiguous` instant is checked at run time
  to read as the local time; that there is no other one rests on offsets differing by under a day
  (both neighbours are taken a day away) and on the sweep.
- `cascabel_civil_shell` (Rust dialect).

## Size of the files

No hand-written file is above the ~1,000-line module guideline (largest: `src/time.rt`, 603
lines), so nothing was split. `tz/src/data.rt` (1,353 lines) is generated data with no contract
and nothing to review by hand (`tz/scripts/gen_zones.py` writes it; the generator is what a
person reviews); splitting it would mean changing the generator and regenerating, which on
this host could pick up a different tzdata than 2026f. It is left whole.

## Must not compile (broken/)

Each of `forge_date.rs`, `local_as_instant.rs`, `ignore_gap.rs`, `forge_zone.rs` carries
`// expect:`, `// errors: 1` and `// deps:` headers, so `tools/agent/check civil` builds it and
requires exactly one error with that text (4 of 4 refused, 2026-12-19).

## Trusted

- The Rattle compiler and checker, and AnTT.
- `tz/src/data.rt`, generated by `tz/scripts/gen_zones.py` from the host's IANA TZif files
  (tzdata 2026f; each file's SHA-256 is recorded in data.rt). The generator checks that the rule
  reproduces every dropped transition before it drops it.
- `std::time::SystemTime` in `cascabel_civil_shell::now`.

## Reproduce

```
cd $CASCABEL_SCRATCH/lanes/lib-civil/module    # MODULE.bazel etc. + symlink civil -> the worktree's civil/
bazel run //civil:cascabel_civil.dev -- --threads 8
bazel run //civil/tz:cascabel_civil_tz.dev -- --threads 8
bazel build //civil:cascabel_civil //civil/tz:cascabel_civil_tz
PROOF=1 LANE_MODULE=$PWD civil/check-with-rattle.sh   # unproved build, self-check, broken/, mutants, status.json
```
