# Exact numbers in JSON responses, and the road to one JSON type

## What exists now

The repository has three JSON types:

| Type | Where | Role | Numbers |
|---|---|---|---|
| `cascabel_json::Json` (re-exported as `cascabel::json::Value`) | `json/src/lib.rt`, plain Rattle, proved | decode requests, encode iteratively | `Number`: exact RFC 8259 text, valid by a private field and a ghost invariant |
| `cascabel::Json` | `server/src/json.rs`, Rust dialect | the builder handlers write responses with | `Int(i64)`, `UInt(u64)`, `Float(f64)`, and now `Number(Number)` |
| `db_schema::JsonValue` | `db/schema/src/json.rt` | one flat object per row (changesets, forms) | `Int(i64)` only, by design |

Until this change the builder could only write a non-integer through `f64`, so `24.0` came
out as `24` and a decimal such as `0.10` could not be written exactly (GAP-5 in
[self-test-gaps.md](self-test-gaps.md)).

## The additive step (this change)

- `cascabel::Json::Number(cascabel_json::Number)`: the builder holds the decoder's own
  number type, so the builder and the decoder share one definition of "valid number text"
  instead of adding a third.
- `Json::number(Number)` and `Json::decimal(&str) -> Option<Json>`: the only ways in are a
  `Number` (already valid, any RFC 8259 number) or, through `decimal`, a plain decimal:
  text `Number::parse` accepts that has no exponent and is at most 100 bytes long, so it
  stays finite for clients that read doubles (RFC 8259 section 6).
- `Json::write_to` copies the text; `Json::to_value` moves it into `Value::Number`
  unchanged, so `Response::json` and `Response::json_value` agree byte for byte.
- `cascabel_money_decl::json_number(Decimal)` and `money_json_number(Money<C>)`: the money
  crate's canonical text as a `Number` (money_decl already depended on `cascabel_json`, so
  no new dependency between crates).
- `cascabel::Json`'s `Debug` is now written by hand (it shows the JSON text), because
  `Number` has no `Debug` and plain Rattle crates derive none.

## How it fits the consolidation (HANDOFF §5 item 8)

The consolidation should make `cascabel_json::Json` the one value type and turn the
builder into a thin constructor API over it (`object().field(..)`, `str`, `number`,
`decimal`, `int`), so that responses are written by the proved iterative encoder. This
step moves toward that and does not need undoing:

1. The new variant already *is* the target representation (`Number`), so after the
   consolidation `Json::number` / `Json::decimal` keep their signatures and meaning.
2. `Int`, `UInt` map to `Number::from_i64` / `from_u64` today (`to_value`); only `Float`
   has no exact counterpart. The consolidation should keep floats out of the value type and
   offer an explicit, lossy `Number::from_f64_shortest` (or nothing): `Json::Float` is the
   one constructor that would change meaning.
3. The builder's `Object(Vec<(String, Json)>)` versus `Value::Object(Vec<Member>)` (byte
   keys) and the builder's recursive `write_to` versus the iterative `encode` are the
   remaining differences; neither involves numbers.
4. `db_schema::JsonValue` stays separate on purpose: its flat, integer-only shape is part of
   the row codec's contract (no fractions, no nesting), not an accident to unify away. A
   bridge `JsonValue -> cascabel_json::Json` is enough.
