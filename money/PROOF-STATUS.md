# cascabel_money: proof status

Checked on 2026-12-18 with the Rattle checkout at `$RATTLE_CHECKOUT/..` (read-only) and Bazel
`bazel`. The lane module is `$CASCABEL_SCRATCH/lanes/lib-money/module`:
the `MODULE.bazel`, `.bazelrc` and `.bazelversion` of the authz lane module (module name
`money_lane`), `user.bazelrc` with `build --local_resources=memory=6144`, and a symlink `money`
into this repo. `money/check-with-rattle.sh` runs everything below.

Re-checked on 2026-12-19 after the currencies-as-data work (below), from the repository root:
`tools/agent/check money --planted --write-status` passed every step (unproved build,
self-check, 9 of 9 `broken/` demos, verified build of `//money:cascabel_money` with 116 of 116
items proved, 24 of 24 planted bugs refused, contract tools) and wrote the `status.json` of that day.

Checked again on 2026-12-31, on commit `9a12870`, which has the allocation contracts of 2026-12-25
(below): the same command passed every step (unproved build, self-check with 1,327,283 checks and 0
failed, 9 of 9 `broken/` demos, verified build of `//money:cascabel_money` with 116 of 116 items
proved, 26 of 26 planted bugs refused, contract tools with no change against `CONTRACTS.lock`) and
wrote the `status.json` that is here now. Bazel's disk cache was on in that run, and every step of
the verified build came from it. `bazel build //money:cascabel_money` was therefore run once more
without that cache: it passed, and all 62 steps ran (the other 8 of its 70 actions are internal to
Bazel), in Bazel's `processwrapper-sandbox`, which is weaker than its `linux-sandbox`.

`check-with-rattle.sh` writes its own status.json into `$OUT` (into `money/` only with
`WRITE_STATUS=1`), so running it leaves the checkout clean.

## Allocation: fairness and signs, added 2026-12-25

`allocate_minor` gained the clauses `exact`, `fair` and `nothing`, and `Money::allocate` gained
`exact`, `signs` and `fair`; no clause was removed or changed and no body was touched. The old
clauses were also met by an allocation that gives `[total, 0, 0]`, and by a `Money::allocate`
that drops the sign.

What was run on these sources on 2026-12-25: `cargo-rattle prove` of rattle-foundation's Linux package
0.1.0-preview.2, on a `Rattle.json` package of `src/`, `specs/` and `proofs/`. It proved the whole
crate and refused the two new entries of `planted.json`. `tools/agent/check money --fast` with the
compiler of that package and the library of the pinned checkout: build, self-check (1,327,283
checks, 0 failed) and 9 of 9 `broken/` demos passed; its contract step passed only with the
candidate `CONTRACTS.lock` that `tools/contracts/lock.py` wrote for them, which a person had to
review. That file is now the committed `CONTRACTS.lock`.

`bazel build //money:cascabel_money` and `tools/agent/check money --planted` were not run on these
sources then. Both passed on 2026-12-31 (above), so the new clauses are `checked` in the table below.

## Layout

The crate root `src/lib.rt` keeps the limits, `Error`, `Rounding`, `pow10`, `round_div` and
every type that contracts cite as `types.NAME` (`Decimal`, `Money`, `Percent`, `TaxLine`,
`Rate`) with its checked constructor (`make`, `money`), so no contract's text changed. The
operations are in modules, re-exported so callers still write `cascabel_money::NAME`:

| File | What |
|---|---|
| `src/lib.rt` | limits, errors, rounding, the cited types and their constructors |
| `src/decimal.rt` | `Decimal` arithmetic (add, sub, mul, div, rescale, compare) |
| `src/text.rt` | `Decimal::format`, `Decimal::parse`, `canonical_round_trip` |
| `src/currency.rt` | `CurrencyInfo`, the ISO 4217 table, the `Currency` markers |
| `src/allocate.rt` | `allocate_minor` |
| `src/amount.rt` | `Money<C>` operations |
| `src/tax.rt` | `Percent`, `TaxLine`, `Rate` operations |
| `src/tagged.rt` | `AnyMoney` operations (currency as data), `Money::to_any` / `Money::from_any`, the round trips |

Goal names carry the module (`text-push_fixed`, `amount-impl-Money-C-allocate`), so
`proofs/Invariants.antt` and `proofs/Answers.antt` name them so; the invariants themselves are
unchanged. At the split, `python3 tools/contracts/lock.py money` gave the same hash for every
contract as before it (99 items, 26 spec definitions, 7 constants/types); only the item keys gained
a module prefix (`decimal::Decimal::add`). `CONTRACTS.lock` now has 122 items, 29 spec definitions
and 8 types.

## Currencies as data (GAP-18), added 2026-12-19

`AnyMoney` (crate root: the type, its ghost invariant and the checked constructor
`any_money`; operations in `src/tagged.rt`) is an amount whose currency is a run-time
`CurrencyInfo`. `Error` gained `CurrencyNotDeclared` (`money.currency_not_declared`). No
existing contract changed: the typed API (`Money<C>`, `Rate<From, To>`, ...) is as before.
Verified build of this state: `bazel build //money:cascabel_money` in a lane module
(`$CASCABEL_SCRATCH/gaps/money-currency/module`, the same `.bazelrc` and `MODULE.bazel`
as the lane module above, `money` a symlink to this worktree) **passed** on 2026-12-19
(`INFO: Build completed successfully, 51 total actions`); `bazel aquery` of its
`RattleTheorem` action shows no `--axiom` and no `--unproved-module`.


`bazel build //money:cascabel_money` **passes** (`INFO: Build completed successfully`). No
module is `unproved`, and the theorem command has no `--axiom` (read by the check script from
`bazel aquery`). No `?` holes, no `⊥` placeholders, no `trust` lemmas. Every function of
`src/*.rt` is `#[total]` (110), so each one ends; each has no overflow, out-of-bounds access or
panic in any input its `requires` allows.

Status key:
- **checked**: in the theorem that `bazel build //money:cascabel_money` accepted.
- **tested**: covered by the self-check (`money_check`, 1,327,283 checks) or the sweep against
  Python's `decimal` (483,581 cases, 0 mismatches; not run again on 2026-12-31), not proved.
- **trusted**: neither.
- **open**: not stated, or not proved.

## Contracts

| Claim | Where | Status |
|---|---|---|
| Decimal invariant: mag ≤ 10^18−1, scale ≤ 18, zero never negative | `Decimal` ghost `ok` | checked |
| `pow10 k ≡ 10^k`; `round_div n d mode ≡ specs.round mode n d` | lib.rt | checked |
| Each mode is its definition: Down = ⌊n/d⌋, Up = ⌈n/d⌉, HalfUp ties away from zero, HalfEven ties to even | specs/Facts.antt (`round-down`, `round-up`, `round-half-up`, `round-half-even`) | checked |
| `add`, `sub`: exact value (sign and magnitude via `specs.add_mag/add_neg/sub_mag/sub_neg`), `Overflow` only when the magnitude passes 10^18−1 | `Decimal::add`, `Decimal::sub` | checked |
| `sum_mag`/`sum_neg` are signed addition on ℤ | specs/Facts.antt `sum-signed` | checked |
| `mul_exact`; `mul(other, scale, mode)` = product rounded once to `scale`; refusals named | `Decimal::mul*` | checked |
| `div(other, scale, mode)` = quotient rounded once to `scale`; `DivideByZero` iff the divisor is zero | `Decimal::div` | checked |
| `rescale` rounds once by `mode`; `ScaleTooLarge`/`Overflow` cases named | `Decimal::rescale` | checked |
| `equals`, `less_than` compare by value whatever the scales | `specs.same_value`, `specs.less` | checked |
| `format` prints `specs.format` (canonical text) | `Decimal::format` | checked |
| `parse` accepts exactly `-?[0-9]+(\.[0-9]+)?` (`specs.well_formed`), reads the digits and the scale, and refuses only with Syntax / Overflow / ScaleTooLarge as stated (`limits`) | `Decimal::parse` | checked |
| Round trip: `format`'s text is well formed and reads back as the same sign, magnitude, scale | specs/RoundTrip.antt `format-reads-back`; `Decimal::format` `reads_back`; `canonical_round_trip` ensures `true` | checked |
| `allocate_minor` conserves: `sum parts ≡ total`, one part per ratio, `NoRatios` only when the ratios sum to 0 | allocate.rt | checked |
| Each part of `allocate_minor` is the difference of two running floors (`specs.shares`), so which part gets the odd unit is fixed too | allocate.rt `exact` | checked |
| Each part is less than one unit away from its exact share (`specs.within_one`); a ratio of 0 gets 0 | allocate.rt `fair`, `nothing`; specs/Facts.antt `shares-fair`, `shares-zero` | checked |
| `Money::allocate` conserves `self.minor` | amount.rt | checked |
| `Money::allocate`: the same parts as `allocate_minor` (`exact`, `fair`); a part that is not zero has self's sign, a zero part is not negative (`signs`) | amount.rt | checked |
| Money invariant: minor ≤ 10^18−1 (fits i64), zero never negative, exponent ≤ 4 | `Money` ghost `ok` | checked |
| `Money::add/sub/negate/equals/less_than` exact | amount.rt | checked |
| `Money::times/percent/convert/from_decimal` = exact product rounded once to the minor unit | amount.rt | checked |
| `Money::from_decimal_exact` and `Money::parse` exact (minor·10^scale = digits·10^exponent) | amount.rt | checked |
| `TaxLine::compute`: tax rounded once (per line); `gross = net + tax` exactly | tax.rt | checked |
| `Percent`/`Rate` constructors keep the value; `Rate` refuses ≤ 0 | tax.rt | checked |
| `from_i64`, `from_i128`, `coefficient`, `minor_units` agree with the signed integer | decimal.rt, amount.rt | checked |
| Every result equals Python's `decimal` (prec 400) on add, sub, mul, div, rescale, compare, parse, allocate, tax | scripts/sweep.py | tested |
| `Error::code`, `Rounding::name` strings stable | tests/self_check.rs | tested |
| AnyMoney invariant: minor ≤ 10^18−1 (fits i64), zero never negative; its exponent is its `CurrencyInfo`'s (≤ 4) | `AnyMoney` ghost `ok`, `any_money` | checked |
| Same-currency `AnyMoney::add`/`sub` exact (`specs.sum_mag`/`sum_neg`), result in `self`'s currency, and `Ok` only when both currencies have the same ISO number | tagged.rt `add`, `sub` (ensures) | checked |
| Mixed currencies always refused: different ISO numbers → `Err(CurrencyMismatch)`, whatever the amounts | tagged.rt `add`, `sub`, `equals`, `less_than` (`ensures mixed`) | checked |
| `add` refuses only as stated: `CurrencyMismatch` iff the numbers differ, else `Overflow` only when the exact sum passes 10^18−1 | tagged.rt `add` (`ensures refused`) | checked |
| `equals`/`less_than` by value for one currency | tagged.rt | checked |
| `AnyMoney::from_minor` / `minor_units` agree with the signed integer; refuses only `Overflow` past 10^18−1 | tagged.rt | checked |
| Minor-unit round trip: `from_minor(c, n)` then `minor_units()` is `n`, same currency, for every `|n| ≤ 10^18−1` | `minor_round_trip` ensures `true` | checked |
| Text round trip: the canonical text read back at the currency's minor unit is the same amount | `text_round_trip` ensures `true` | checked |
| `AnyMoney::parse`/`from_decimal_exact` exact at the currency's exponent (minor·10^scale = digits·10^exponent); `from_decimal_exact` refuses only `Inexact` (digits below the minor unit) or `Overflow` | tagged.rt | checked |
| `AnyMoney::from_decimal`/`times` = exact value rounded once to the currency's minor unit | tagged.rt | checked |
| `AnyMoney::format` prints `specs.format` at the currency's exponent | tagged.rt | checked |
| `Money::to_any` keeps sign and minor units; `Money::from_any` keeps sign and minor units when it succeeds, and refuses only with `CurrencyMismatch` | tagged.rt | checked |
| `Money::<C>::from_any(m.to_any())` succeeds (so the typed round trip is the identity) | self-check, every marker, 2,000 amounts each | tested (rests on `C::info()` giving the same entry each call, which no contract can state: see Open) |
| The currency check behind `from_any`: `retag(expected, a)` returns `Ok` only when `a`'s ISO number equals `expected`'s, and refuses every other currency with `CurrencyMismatch` (`ensures mixed`) | tagged.rt `retag` (private; `from_any` is `retag(C::info(), a)`) | checked |
| `from_any` passes `C::info()` to `retag` (so `Ok` means `a`'s currency is `C`), and `to_any` tags `C::info()` | self-check (`from_any` refuses every other table currency) | tested (a contract cannot name `C::info()`'s result: see Open) |
| `CurrencySet`, `AnyMoneyField` (schema columns, `to_values`/`from_values`, forms, JSON), `Totals`, the new `describe`/`describe_json`/`check` rows | decl/src/lib.rs (Rust dialect) | tested |
| `currency_at`/`currency`/the 43-entry table matches ISO 4217 | currency.rt | trusted (transcribed; exponent ≤ 4 checked) |
| `Money<C>.exponent` is `C`'s exponent | constructors read `C::info()` | tested (no contract ties a type to its table row) |
| `cascabel_money_decl` (describe, JSON, db column, form parsing) | decl/src/lib.rs (Rust dialect) | tested |

## Planted bugs (planted.json)

The bugs are `planted.json` (`{name, file, old, new}`), read by both
`tools/agent/check money --planted` and `scripts/mutate.py`. Each is applied to a copy of the
crate and built with `bazel build` of `cascabel_money`. All 26 are **refused**
(2026-12-31). The 24 entries of 2026-12-19 were all refused then too, and each compiles and runs in
an unproved build:

half-even sends every tie up; half-up sends ties down; add keeps the wrong sign; allocate floors
each share alone; less_than reverses two negatives; format drops the last fraction digit; mul
truncates whatever mode; div gives the wrong sign; the grammar accepts "5."; a tax line's gross
adds the net twice; Money::add subtracts the wrong way round; coefficient drops the sign;
Money::times truncates whatever mode; parse lets the magnitude pass 10^18.

Added for `AnyMoney` (10; each also fails the self-check in an unproved build): add skips the
currency check; add subtracts the wrong way round; equals ignores the currency; less_than
ignores the currency; from_minor loses the sign; format uses two decimals for every currency;
from_decimal_exact drops digits below the minor unit; from_any skips the currency check (would
tag JPY minor units as USD: refused as `tagged-retag has goals that its tactic doesn't prove`);
from_any drops the sign; to_any loses a minor unit.

Added for allocation on 2026-12-25 (2): allocate gives the whole amount to the first part;
Money::allocate drops the sign of every part. Both compile in an unproved build. They were refused
by `cargo-rattle prove` (preview 2) on 2026-12-25 and by the Bazel build on 2026-12-31.

## Must not compile (broken/)

Each refused with exactly one error, the one its `// expect:` header names (read by
`tools/agent/check`): `add_currencies.rs`, `wrong_way_rate.rs`,
`forge_decimal.rs`, `unnamed_rounding.rs`, `store_wrong_currency.rs`, `own_currency.rs`,
and for `AnyMoney`: `forge_any_money.rs` (no field access: the invariant cannot be forged),
`any_as_typed.rs` (an `AnyMoney` is not a `Money<USD>`), `mix_any_and_typed.rs` (a `Money<EUR>`
must be tagged with `to_any` before `AnyMoney` arithmetic).

## Open

- `Money::<C>::from_any(m.to_any())` always succeeding is tested, not proved: both sides call
  `C::info()`, and the theorem treats each call's result as unrelated (a trait method carries
  no contract here). A `typed_round_trip` with `ensures { result ≡ true }` was tried and its
  `Err` branch stays open, so it was removed rather than weakened. What is proved: `to_any`
  and `from_any` each keep sign and minor units, so whenever the round trip succeeds it is the
  identity, and that `Ok` from the currency check (`retag`) implies the currencies are equal.
  The only unproved link is that `from_any` hands `retag` `C::info()` rather than another
  currency (one line, tested).
- "Mixed currencies are always refused" is proved for `AnyMoney` `add`, `sub`, `equals`,
  `less_than` and for `retag`; for `Money::<C>::from_any` it is proved given that `C::info()`
  is `C`'s currency (see above).
- The declared currency set (`CurrencySet`) and the field seams are Rust dialect (tested): the
  set's membership is checked at every seam, not carried by `AnyMoney`'s type.

- `Money<C>` carries its exponent as a field; no contract proves it equals `C::info().exponent()`
  (a trait method can't carry a contract in its declaration here). Tested.
- `allocate_minor` states one thing about its errors: it answers `NoRatios` only when the ratios sum
  to 0 (`refused`). It does not state that it does so whenever they sum to 0, nor when it answers
  another error. `Money::allocate` states nothing about its errors: its clauses speak of `Ok` only.
  The self-check covers no ratios, all-zero ratios and too many parts.
- `Percent::parse`, `Rate::parse`: no contract beyond `Decimal::parse`'s and the constructors'.
- `//money/decl:cascabel_money_decl` under Bazel: its build checks `//json:cascabel_json`, whose
  theorem (`decode`, `decode_with`) fails in this lane; the decl crate is built unproved by the
  check script instead. Not a money problem.
- The split (Layout) brought the largest file from 1,282 lines to 308 (`src/lib.rt`).
