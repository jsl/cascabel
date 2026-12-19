# cascabel (server): exact decimal numbers in JSON responses

Scope: this file covers one building block of the server crate, the response JSON
builder's exact-number variant. The rest of the server is described in
[README.md](README.md) and [docs/](../docs/).

## When to use it

A response needs a number spelled exactly: hours as `24.0`, a rate as `0.10`, an amount as
`2.40`. `Json::Float(f64)` cannot do that (it writes Rust's shortest form, `24`, and a
decimal such as `0.1` is not exact in binary). Use:

| You have | Write | Result |
|---|---|---|
| decimal text (from storage, a form, a computation) | `Json::decimal(text)` | `Some(Json)` if `text` is a plain decimal (`-? (0 \| [1-9][0-9]*) (.[0-9]+)?`) of at most `Json::MAX_DECIMAL_LEN` (100) bytes, else `None` |
| any other RFC 8259 number text (an exponent such as `1.5e3`, longer text) | `Json::number(Number::parse(text.as_bytes())?)` | `Some` for exactly the RFC 8259 number grammar; read section 6 of RFC 8259 first, as clients that read doubles turn `1e400` into Infinity |
| a `cascabel_json::Number` (also `cascabel::json::Number`) | `Json::number(n)` | always a `Json` |
| a `cascabel_money::Decimal` | `Json::number(json_number(d)?)` (`cascabel_money_decl::json_number`) | the decimal's canonical text (`0.10`, `-3.50`) |
| a `Money<C>` | `Json::number(money_json_number(m)?)` | the amount at its currency's scale (`2.40` USD, `5` JPY) |

The text is written byte for byte; it never passes through `f64`. `Json::decimal` refuses
`.5`, `5.`, `01`, `+1`, `NaN`, `Infinity`, surrounding spaces, the empty string, exponent
forms (`1e5`, `-0e0`) and text longer than 100 bytes (so whatever it accepts is below
10^100 in magnitude and finite for a client that reads doubles): decide
what such text means before it reaches a response (the example answers a 500). The
`Number` is also kept by `Json::to_value`, so `Response::json` and `Response::json_value`
write the same bytes.

`json_number` and `money_json_number` return `Option` only because the money crate's
decimal grammar and the JSON number grammar are separate definitions. The canonical
decimal text has been a JSON number on every tested input (the money self-check tries
20,000 random decimals across every scale and sign), but that is not proved.

## Example (compiled and run by `server/check-json-number.sh`)

Output, `examples/json_number.out`:

```text
{"hours":24.0,"rate":0.10,"total":2.40}
error 500 (internal=true)
```

```rust
// A handler that answers hours and a rate as exact decimals: `24.0` stays `24.0`, `0.10`
// stays `0.10`. Built and run by server/check-json-number.sh; its output must equal
// examples/json_number.out, and USAGE.md quotes this file.
use cascabel::{Cx, Error, Json, Response};
use cascabel_money::{Decimal, Money, USD};
use cascabel_money_decl::{json_number, money_json_number};

struct Entry {
    hours: String, // decimal text as stored, e.g. "24.0"
    rate: Decimal,
    total: Money<USD>,
}

fn entry_json(entry: &Entry) -> Result<Json, Error> {
    // Text from storage: refused unless it is RFC 8259 number text.
    let hours = match Json::decimal(&entry.hours) {
        Some(hours) => hours,
        None => return Err(Error::internal("stored hours are not a decimal")),
    };
    // Decimals and money: their canonical text, never a float.
    let rate = match json_number(entry.rate) {
        Some(n) => Json::number(n),
        None => return Err(Error::internal("rate")),
    };
    let total = match money_json_number(entry.total) {
        Some(n) => Json::number(n),
        None => return Err(Error::internal("total")),
    };
    Ok(Json::object().field("hours", hours).field("rate", rate).field("total", total))
}

fn show(_cx: &Cx, entry: &Entry) -> Result<Response, Error> {
    Ok(Response::json(&entry_json(entry)?))
}

fn main() {
    let entry = Entry {
        hours: "24.0".to_string(),
        rate: Decimal::parse(b"0.10").ok().unwrap(),
        total: Money::parse(b"2.4").ok().unwrap(),
    };
    let _handler: fn(&Cx, &Entry) -> Result<Response, Error> = show;
    match entry_json(&entry) {
        Ok(json) => println!("{}", json.to_json_string()),
        Err(e) => println!("error {} (internal={})", e.status(), e.is_internal()),
    }
    let bad = Entry { hours: "24.".to_string(), rate: Decimal::zero(), total: Money::zero() };
    match entry_json(&bad) {
        Ok(json) => println!("{}", json.to_json_string()),
        Err(e) => println!("error {} (internal={})", e.status(), e.is_internal()),
    }
}
```

## What you cannot do (each is in `broken/` and refused by the compiler)

- Build a `Number` from arbitrary text: its field is private (`broken/forge_number.rs`).
- Put `Json::decimal`'s answer into a document without handling `None`
  (`broken/unchecked_decimal.rs`).
- Feed an `f64` to `Json::number` (`broken/float_as_number.rs`).

## Checking

```sh
OUT=$CASCABEL_SCRATCH/<you>/json-number server/check-json-number.sh
```

What is proved, tested and drafted: [PROOF-STATUS.md](PROOF-STATUS.md).
