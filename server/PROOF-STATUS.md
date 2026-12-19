# cascabel (server): proof status of exact JSON numbers

Scope: this file covers only the exact-number additions to the response JSON builder
(GAP-5): `Json::Number`, `Json::number`, `Json::decimal`, and the money bridge
`cascabel_money_decl::json_number` / `money_json_number`. The server crate as a whole is
summarised in [docs/libraries.md](../docs/libraries.md) and [docs/guarantees.md](../docs/guarantees.md).

| Guarantee | Label | Evidence |
|---|---|---|
| A `Json::Number` holds RFC 8259 number text | **enforced by types**, backed by a **proof** in `cascabel_json` | `Number`'s field is private (`broken/forge_number.rs` refused); `Number`'s ghost invariant `number_ok text ≡ true` and `Number::parse`'s `ensures` are proved in the verified build of `//json:cascabel_json` (not changed here) |
| `Json::decimal(t)` is `Some` exactly when `t` is a plain decimal (RFC 8259 number text with no exponent) of at most 100 bytes | **tested** (the RFC 8259 part follows from `Number::parse`'s proved contract; the exponent and length conditions are shell code) | `json_number_check`: every string of length ≤ 6 over `-+.eE019` compared with an independent plain-decimal grammar (299,593 strings); listed refusals (`.5`, `5.`, `01`, `+1`, `NaN`, spaces, `1e5`, `-0e0`, `1e00000`, `1e400`, ...); 100 bytes accepted, 101 bytes and a 2,000,003-byte decimal refused |
| `Number::parse(t)` (the way into `Json::number` for exponent forms) is `Some` exactly when `t` is RFC 8259 number text | **proved** against `cascabel_json`'s spec `number_ok` (crate not changed here); agreement of that spec with RFC 8259 is **tested** | the same 299,593 strings compared with an independent RFC 8259 grammar; each accepted one written unchanged by `Json::number` and decoded back |
| The builder writes a `Number`'s text byte for byte, never through `f64` | **tested** | `json_number_check`: fixed cases (`24.0`, `0.10`, `-0.0`, 51-digit decimals; `1E+05`, `2.50e-3` through `Json::number`) and 20,000 random decimals of up to 40+40 digits |
| `to_value` keeps the text, so `Response::json` and `Response::json_value` agree | **tested** | `json_number_check` ("to_value encodes like write_to", both response bodies) |
| The written document decodes back to the same number text | **tested** | `json_number_check` (decode of the built document) |
| An `Option` from `Json::decimal` cannot be put into a document unhandled; an `f64` cannot be given to `Json::number` | **enforced by types** | `broken/unchecked_decimal.rs`, `broken/float_as_number.rs` refused |
| `json_number(d)` is `Some(text = d.format())` for every `Decimal` tried | **tested**, not proved | `money_check`: 8 fixed cases and 20,000 random decimals (every scale 0..18, both signs, zero, the maximum); each also decodes as a JSON number |
| The new code has no undefined behaviour (Rust-dialect safety) | **proved** | `./verify.sh //server:cascabel //money/decl:cascabel_money_decl` at 07bc625 (the stricter `Json::decimal`): both `proved`, no axioms, no unproved modules |
| The self-check catches the obvious mistakes | **tested** | `planted.json`: nine planted bugs (drop the text, round through f64, skip validation, trim before validating, `to_value` to null, write as a string, accept exponents, skip the length bound, bound off by one), each caught by `json_number_check` |

Not claimed:

- No functional contract is proved for `Json::write_to`, `Json::decimal` or the money
  bridge: the server crate and `cascabel_money_decl` are Rust-dialect shells, proved safe
  only. The functional claims above are tested.
- That `Decimal::format`'s grammar is a subset of RFC 8259 numbers is not proved (it would
  need a lemma linking `money`'s `specs.well_formed` to `json`'s `number_ok`); that is why
  the bridge returns `Option`.

Commands (run 2026-12-19):

```sh
OUT=$CASCABEL_SCRATCH/gaps/json-decimal/server server/check-json-number.sh
OUT=$CASCABEL_SCRATCH/gaps/json-decimal/money PROVE=0 SWEEP_N=2000 money/check-with-rattle.sh
flock $CASCABEL_SCRATCH/gaps/bazel.lock env RATTLE_CHECKOUT=$RATTLE_CHECKOUT \
    LOGS=$CASCABEL_SCRATCH/gaps/json-decimal/fix/verify ./verify.sh //server:cascabel //money/decl:cascabel_money_decl
```

### Duplex JSON routes (2026-12-19)

The incremental peer, typed admission and reactor integration have behavioral
tests only. Run the server self-check and `python3 -B server/scripts/duplex.py
/path/to/server_check` for the codec, deadline, routing, isolation, capacity
and shutdown cases. These tests do not prove callback behavior, fairness,
memory bounds or application authorization. No proof exclusions changed.

The opt-in duplex worker pool has behavioral evidence only. The same
loopback suite checks blocked admission, concurrent command dispatch,
bounded capacity, cancellation of queued work, late replies, timeout
and reactor shutdown. It does not establish scheduling guarantees or
interrupt running application callbacks.

The per-peer notification queue is tested behaviorally only. The duplex
suite exercises private routing, interleaving with pending commands, size
and capacity limits, handle retirement and close behavior. It does not prove
application-level authorization, delivery, latency or scheduling fairness.

The duplex loopback suite exercises ordered checks before first-message
admission and optional handling of bounded binary and malformed JSON
messages after admission. The checks are behavioral. They establish no
proof of application policy, authorization or resource use under load.
