# Media Type Verification

`shed_media_type` (`//media_type:shed_media_type`) is a pure Rattle library depending only on
`@rattle//library/std`, with zero package axioms and zero unproved modules.

## Proved Contracts (`src/lib.rt` against `specs/Lib.antt` and `proofs/Lib.antt`)

| Claim | Where | Status |
|---|---|---|
| `Quality` invariant: `thousandths <= 1000`; `Quality::new` refuses `> 1000` and preserves `<= 1000` | `Quality`, `Quality::new`, `zero`, `one`, `thousandths`, `is_acceptable` | proved |
| `parse_qvalue` exact RFC 9110 § 12.4.2 equivalence against `specs.qvalue_of` (and `<= 1000`) | `parse_qvalue` | proved |
| `is_ows`, `is_tchar`, `to_ascii_lower`, `is_star`, `bytes_equal`, `Specificity::rank` exact spec equivalence | `src/lib.rt` | proved |
| `MediaType` ghost invariant: non-empty lowercase `tchar` tokens `<= 127` bytes, neither `"*"`; `InputTooLong` when `> 4096` | `MediaType`, `copy_lower_token`, `MediaType::parse` | proved |
| `MediaRange` ghost invariant: structural validity (`Any` / `TypeWildcard` / `Exact`) + `Quality <= 1000`; `matches ≡ specs.range_matches` | `MediaRange`, `MediaRange::matches` | proved |
| `Accept` ghost invariant: `length ranges <= 64`; `len`, `is_empty`, `InputTooLong` when `> 4096` | `Accept`, `Accept::parse` | proved |
| `Accept::score_offer` & `Accept::effective_quality` match `specs.effective_quality` / `specs.effective_spec` (specificity precedence and `q=0` exclusion at winning specificity as defined in `specs/Lib.antt`) | `Accept::score_offer`, `Accept::effective_quality` | proved |
| Exclusion corollaries on `specs.effective_quality` (both header orders, for all `o : MediaType`): exact `q=0` beats `*/*;q=1`, `type/*;q=0` beats `*/*;q=1`, and exact `q=0` beats `type/*;q=1` | `proofs/Lib.antt`: `exact_zero_beats_any_{first,second}`, `type_wildcard_zero_beats_any_{first,second}`, `exact_zero_beats_type_wildcard_{first,second}` | proved |
| `Accept::select`: `> 64` offers returns `TooManyOffers`, empty offers returns `NoOffers`, `NoOffers` only when `offers` is empty (`no_offers_only_when_empty`), selected `index < offers.len()`, `1 <= quality <= 1000`, `effective_quality(ranges, offers[index]) == quality` (never chooses an excluded representation), no offer has higher effective quality (`optimal_quality`), `NotAcceptable` implies every offer has effective quality `0` (`not_acceptable_sound`) | `Accept::select` | proved |
| `select_header`: `> 64` offers returns `TooManyOffers`, selected `index < offers.len()`, `1 <= quality <= 1000`, absent `Accept` (`None`) selects `index 0` at `q=1000` for `1..=64` offers (`absent_default`) and `NoOffers` for `0` offers (`empty_offers_absent`), `NoOffers` only when `offers` is empty (`no_offers_only_when_empty`), `Some(raw)` with `length raw.now > 4096` and `<= 64` offers returns `InputTooLong` (`too_long`) | `select_header` | proved |
| Every public and helper function (including `find_comma_outside_quotes` and `scan_param_name_end`) is `#[total]` (terminates; no overflow, out-of-bounds index or panic) | `src/lib.rt` | proved |

**Proved vs mirrored vs corollaries:** `Accept::score_offer` and `Accept::effective_quality`
are proved equal to the executable specification functions `specs.effective_quality` and
`specs.effective_spec` in `specs/Lib.antt` (which mirror the single-pass fold over matching
specificity and `q=0` exclusion). The pairwise precedence/exclusion laws are proved separately
as six order-independent corollaries in `proofs/Lib.antt` (`exact_zero_beats_any_first`,
`exact_zero_beats_any_second`, `type_wildcard_zero_beats_any_first`,
`type_wildcard_zero_beats_any_second`, `exact_zero_beats_type_wildcard_first`,
`exact_zero_beats_type_wildcard_second`).

The verified build reports **56 of 56 proved**, using only `default_tactic`, four small
inductive list/byte lemmas, those six exclusion corollaries, `bytes_equal-returns` (list
extensionality via `same_elements`), and the loop invariants/measures in `proofs/Invariants.antt`.
Zero package axioms, zero holes, zero unproved modules.

## Tested (Not Full Parser Completeness Proofs)

| Claim | Where | Status |
|---|---|---|
| Exact `ContentType::parse`, `Accept::parse`, `MediaType::parse`, and `parse_qvalue` grammar acceptance/rejection (quote-aware comma scanning, bare `accept-ext`, quoted-strings & `quoted-pair`, OWS, unsupported/duplicate params, empty comma elements, wildcard-adjacent tokens, exact boundaries, and RFC 2046 § 5.1.1 70/71-byte & trailing-space boundary distinctions) | `tests/self_check.rs` (152 checks), `scripts/oracle.py` | tested |
| Independent RFC 9110 Python table oracle on curated `SELECT`/`CT`/`MT`/`Q` vectors + 500 seeded random negotiation cases (including `; Q=0`) | `scripts/oracle.py` (649 cases) | tested |
| Runnable end-to-end example (`ContentType` + `Accept` negotiation, output lines asserted in `check-with-rattle.sh`) | `examples/negotiate.rs` | tested |
| Private fields on `Quality`, `MediaType`, and `Accept` cannot be forged from outside the crate | `broken/forge_*.rs` (3 of 3 refused) | tested |
| 10 planted bugs refused by the verified Bazel build | `planted.json` (10 of 10 refused) | tested |

## Not Covered / Candidate Status

- `MediaType::parse`, `ContentType::parse`, and `Accept::parse` are proved `#[total]`,
  memory-safe, and invariant-preserving (`MediaType`, `MediaRange`, `Quality`, `MAX_RANGES`,
  `MAX_HEADER_BYTES`), but full grammar completeness of the comma/semicolon/quoted-string parser
  is tested against the independent Python oracle rather than proved against a declarative ABNF
  spec (reflected in 2 expected `bounds-only-ensures` contract-lint warnings on
  `MediaType::parse` and `Accept::parse`).
- `Accept::select` proves quality optimality, in-range index, positive effective quality,
  `NoOffers` iff empty offers, and `NotAcceptable` soundness; tie-breaking on equal quality
  (`specificity DESC, index ASC`) is tested against the independent oracle rather than stated
  as a separate postcondition clause.
- `ContentType::parse` implements generic HTTP parameter parsing (`MAX_PARAM_VALUE_BYTES = 256`,
  token or ASCII-safe quoted-string) and does **not** enforce RFC 2046 § 5.1.1 multipart
  delimiter rules (1–70 characters, restricted `bcharsnospace`/`bchars` alphabet, no final
  space); multipart consumers must validate those rules separately.
- `CONTRACTS.lock` is intentionally absent (`Shed.toml` has `status = "candidate-unreviewed"`).
  A reviewer must inspect the contracts before adopting a lock or adding `media_type` to root
  manifests.

## How to Check

```sh
TMPDIR="$CASCABEL_SCRATCH/tmp" \
CASCABEL_AGENT_OUT="$CASCABEL_SCRATCH/agent" \
RATTLE_CHECKOUT="$RATTLE_CHECKOUT" \
BAZEL="$BAZEL" \
media_type/check-with-rattle.sh
```
