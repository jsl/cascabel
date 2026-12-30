# cascabel_money: usage for an agent building an app

Exact decimals and money. No floats anywhere. Crates: `cascabel_money` (plain Rattle,
proved) and `cascabel_money_decl` (the declaration, its review table and the db and form
seams; Rust dialect, tested).

## What you declare

One `MoneyDecl`: each money field as `MoneyField::of::<USD>("entity.field")`, each tax as
`.tax(name, Percent, Rounding)`, each currency pair you convert as `.conversion::<From, To>(Rounding)`.
Defaults are the safe ones: non-negative, stored as integer minor units, half-even. Every
change (`.allow_negative()`, `.stored_as_text()`, `.rounding(..)`) shows in `describe()`.
Call `decl.check()` at start-up and refuse to start on any issue.

When a field's currency is **data** (a client's or account's currency in a column) rather
than a type, declare the closed set it may hold and the sibling column that holds it:
`AnyMoneyField::of("project.hourly_rate", "currency", CurrencySet::new().with::<USD>().with::<EUR>())`,
added with `.any_field(..)`. Its values are `AnyMoney` (see "Currencies as data" below).

## Complete example (examples/invoice.rs, built and run by check-with-rattle.sh)

```rust
// The USAGE.md example, built and run by check-with-rattle.sh (which also checks that
// USAGE.md quotes this file exactly). An invoice line in dollars with 21% VAT, split three
// ways, converted to euros, stored and read back.
use cascabel_money::{Decimal, Money, Percent, Rate, Rounding, TaxLine, EUR, USD};
use cascabel_money_decl::{MoneyDecl, MoneyField};

fn text<C: cascabel_money::Currency>(m: Money<C>) -> String {
    String::from_utf8(m.format()).unwrap()
}

fn main() {
    // 1. The declaration: what a reviewer reads.
    let vat = Percent::parse(b"21").ok().unwrap();
    let decl = MoneyDecl::new()
        .field(MoneyField::of::<USD>("invoice.net"))
        .field(MoneyField::of::<USD>("invoice.refund").allow_negative())
        .field(MoneyField::of::<EUR>("invoice.net_eur").rounding(Rounding::HalfUp))
        .tax("vat", vat, Rounding::HalfEven)
        .conversion::<USD, EUR>(Rounding::HalfUp);
    assert!(decl.check().is_empty());
    print!("{}", decl.describe());

    // 2. A form submits "19.99"; the field reads it exactly.
    let net_field = decl.find("invoice.net").unwrap();
    let net: Money<USD> = net_field.parse_input("19.99").ok().unwrap();

    // 3. Tax is rounded once, per line; gross = net + tax exactly.
    let tax = decl.find_tax("vat").unwrap();
    let line = TaxLine::compute(net, tax.rate(), tax.rounding()).ok().unwrap();
    println!("net {} tax {} gross {}", text(line.net()), text(line.tax()), text(line.gross()));

    // 4. Split the gross three ways: the parts always add up to the whole.
    let parts = line.gross().allocate(&[1, 1, 1]).ok().unwrap();
    let shown: Vec<String> = parts.iter().map(|p| text(*p)).collect();
    println!("split {}", shown.join(" + "));

    // 5. Conversion only through a Rate<USD, EUR>.
    let rate: Rate<USD, EUR> = Rate::parse(b"0.9214").ok().unwrap();
    let eur = line.gross().convert(rate, Rounding::HalfUp).ok().unwrap();
    println!("in EUR {}", text(eur));

    // 6. Storage: an integer column of minor units, read back exactly.
    let stored = net_field.to_value(net).ok().unwrap();
    let back: Money<USD> = net_field.from_value(&stored).ok().unwrap();
    assert!(back.equals(net));

    // 7. Refusals carry stable codes.
    let refused = net_field.parse_input::<USD>("19.999").err().unwrap();
    println!("19.999 -> {}", refused.code());
    let negative = net_field.parse_input::<USD>("-1.00").err().unwrap();
    println!("-1.00 -> {}", negative.code());
    let d = Decimal::parse(b"1e3").err().unwrap();
    println!("1e3 -> {}", d.code());
}
```

It prints the review table, `net 19.99 tax 4.20 gross 24.19`, `split 8.06 + 8.06 + 8.07`, `in EUR 22.29`.

## Currencies as data (examples/billing.rs, built and run by check-with-rattle.sh)

`Money<C>` is right when the code knows the currency. When a row says which currency it is,
use `AnyMoney`: minor units tagged with a run-time `CurrencyInfo` (only the crate's ISO 4217
table makes one). Its rules are `Money<C>`'s, checked by value:

- `a.add(b)`, `a.sub(b)`, `a.equals(b)`, `a.less_than(b)` return `Err(CurrencyMismatch)` when the
  currencies differ, whatever the amounts; for the same currency they are exact (proved).
- `AnyMoney::parse(currency, text)` reads at that currency's minor unit (`JPY` 0, `USD` 2,
  `KWD` 3, `CLF` 4) and refuses extra digits (`money.inexact`); `format()` prints at it.
- `money.to_any()` tags a `Money<C>` with `C`; `Money::<C>::from_any(a)` gives it back exactly,
  or `Err(CurrencyMismatch)` if `a` is not in `C`. That is how a row's amount re-enters the
  typed world (for `convert`, `TaxLine`, a typed field).
- `CurrencySet` is the declared closed set; `set.parse(b"EUR")` gives the `CurrencyInfo` or
  `money.unknown_currency` / `money.currency_not_declared`.
- `AnyMoneyField` is the seam: `currency_column()` (TEXT of 3 bytes) and `column()` (minor
  units, as `MoneyField`), `to_values` / `from_values` (both columns, checked against the set
  each way), `parse_input(currency, amount)` (forms), `to_json` / `from_json`
  (`{"currency":"EUR","amount":"12.50"}`; the amount is a string, never a JSON number).
- `Totals` sums mixed currencies, one exact sum per currency (`get(info)`, `get_typed::<C>()`).

```rust
// The second USAGE.md example, built and run by check-with-rattle.sh: currencies as data.
// Each client bills in its own currency, held in a column and declared as a closed set; the
// billable amounts of several projects are summed per currency, and one sum re-enters the
// typed world as Money<EUR>.
use cascabel_money::{AnyMoney, Decimal, Money, Rounding, EUR, GBP, USD};
use cascabel_money_decl::{AnyMoneyField, CurrencySet, MoneyDecl, Totals};
use db_schema::Value;

fn text(m: AnyMoney) -> String {
    let code = String::from_utf8(m.currency().code().to_vec()).unwrap();
    format!("{} {}", String::from_utf8(m.format()).unwrap(), code)
}

fn main() {
    // 1. The declaration: the rate's currency is the client's `currency` column, one of three.
    let billed_in = CurrencySet::new().with::<USD>().with::<EUR>().with::<GBP>();
    let decl = MoneyDecl::new().any_field(AnyMoneyField::of("project.hourly_rate", "currency", billed_in));
    assert!(decl.check().is_empty());
    print!("{}", decl.describe());
    let rate_field = decl.find_any("project.hourly_rate").unwrap();

    // 2. Rows as the database returns them: (currency column, rate column in minor units, hours).
    let rows = [("USD", 15000, "12.5"), ("EUR", 9500, "40"), ("USD", 12000, "3.25"), ("GBP", 11000, "8")];
    let mut totals = Totals::new();
    for (code, minor, hours) in rows.iter() {
        let rate = rate_field.from_values(&Value::Text(code.to_string()), &Value::Int(*minor)).ok().unwrap();
        let billable = rate.times(Decimal::parse(hours.as_bytes()).ok().unwrap(), Rounding::HalfEven).ok().unwrap();
        totals.add(billable).ok().unwrap();
    }
    let sums: Vec<String> = totals.sums().iter().map(|m| text(*m)).collect();
    println!("billable {}", sums.join(", "));

    // 3. Mixing currencies is a value-level refusal, not a silent sum.
    let usd = totals.sums()[0];
    let eur = totals.sums()[1];
    println!("USD + EUR -> {}", usd.add(eur).err().unwrap().code());

    // 4. Back to the typed world: exact, or refused if the currency is not EUR.
    let typed: Money<EUR> = Money::from_any(eur).ok().unwrap();
    println!("typed {} EUR", String::from_utf8(typed.format()).unwrap());
    println!("as EUR from USD -> {}", Money::<EUR>::from_any(usd).err().unwrap().code());

    // 5. Forms and JSON check the currency against the declared set.
    let chf = rate_field.parse_input("CHF", "100").err().unwrap();
    println!("CHF -> {}", chf.code());
    let inexact = rate_field.parse_input("USD", "100.001").err().unwrap();
    println!("USD 100.001 -> {}", inexact.code());
    let json = rate_field.to_json(eur).ok().unwrap();
    println!("json {}", String::from_utf8(cascabel_json::encode(&json)).unwrap());
}
```

It prints the review table, `billable 2265.00 USD, 3800.00 EUR, 880.00 GBP`,
`USD + EUR -> money.currency_mismatch`, `typed 3800.00 EUR` and the refusals.

## The types

| Type | What holding one means |
|---|---|
| `Decimal` | (−1)^neg · mag / 10^scale, mag < 10^18, scale ≤ 18; zero is never negative |
| `Money<C>` | minor units of currency `C` (a marker: `USD`, `EUR`, `GBP`, `JPY`, `CHF`, `CAD`, `AUD`, `MXN`, `BRL`, `KWD`, `CLF`); fits an i64 |
| `Rounding` | `HalfEven`, `HalfUp`, `Down` (toward zero), `Up` (away from zero), as Python's `decimal` |
| `Percent` | a percentage such as 21 or 7.25 (at most 16 decimals) |
| `Rate<From, To>` | a positive conversion rate naming both currencies |
| `TaxLine<C>` | `net`, `tax` (rounded once), `gross = net + tax` exactly |
| `CurrencyInfo` | an ISO 4217 entry from the crate's table (43 currencies, `currency(b"USD")`) |
| `AnyMoney` | minor units of a currency held as a value (`CurrencyInfo`); fits an i64; zero is never negative |
| `CurrencySet` (decl) | a declared closed set of table currencies |
| `AnyMoneyField` (decl) | an amount column plus the sibling column holding its currency, one of a `CurrencySet` |
| `Totals` (decl) | one exact `AnyMoney` sum per currency |

## What the compiler refuses (money/broken/, checked by the script)

| You write | Error |
|---|---|
| `usd.add(eur)` | expected `Money<USD>`, found `Money<EUR>` |
| `usd.convert::<EUR>(rate_eur_to_usd, m)` | expected `Rate<USD, EUR>`, found `Rate<EUR, USD>` |
| `Decimal { neg, mag, scale }` | `Decimal` has no visible field `neg` |
| `net.percent(rate)` (no mode) | this call takes 2 arguments, but has 1 |
| `impl Currency for Points` | a supertrait ... needs an impl of `Sealed` |
| `AnyMoney { neg, minor, currency }` | `AnyMoney` has no visible field `neg` |
| `usd.add(row_amount)` (an `AnyMoney`) | expected `Money<USD>`, found `AnyMoney` |
| `row_amount.add(eur)` (a `Money<EUR>`) | expected `AnyMoney`, found `Money<EUR>` |

## Refusals at run time: `Error::code()`

`money.overflow` (more than 18 digits), `money.scale_too_large`, `money.divide_by_zero`,
`money.syntax` (not `-?[0-9]+(\.[0-9]+)?`), `money.inexact` (digits below the minor unit),
`money.no_ratios`, `money.too_many_parts` (over 65,536), `money.rate_not_positive`,
`money.negative`, `money.unknown_currency`, `money.currency_mismatch`,
`money.currency_not_declared` (a table currency outside the field's `CurrencySet`). A form or
a stored value gets a `FieldError { field, error }` with the same codes. Declaration issues:
`money.decl.bad_name`, `money.decl.duplicate_field`, `money.decl.duplicate_tax`,
`money.decl.empty_currency_set`, `money.decl.bad_currency_column` (not an identifier, or another
money column of the entity), `money.decl.currency_sets_differ` (two fields sharing a currency
column with different sets).

## Proved, tested, trusted

| Claim | Status |
|---|---|
| No overflow, no out-of-bounds index, every function ends, no panic | proved (verified build, no axioms) |
| add, sub, mul, div, rescale give the exact or once-rounded value of their spec | proved |
| Each rounding mode is the rounding it is named for | proved (specs/Facts.antt) |
| Comparison is by value, whatever the scales | proved |
| `parse(format(d)) = d` | proved (`canonical_round_trip`, specs/RoundTrip.antt) |
| Allocation parts add up to the whole | proved (`allocate_minor`, `Money::allocate`) |
| Each allocated part is less than one minor unit away from its exact share | proved (`allocate_minor`, `Money::allocate`; by which build: PROOF-STATUS.md) |
| Every part of `Money::allocate` that is not zero carries the amount's sign, and a zero part is not negative | proved (by which build: PROOF-STATUS.md) |
| Tax line: gross = net + tax | proved |
| `AnyMoney`: same-currency add/sub exact; different currencies always `CurrencyMismatch` (add, sub, equals, less_than) | proved |
| `AnyMoney`: minor-unit round trip and text round trip at the currency's exponent | proved (`minor_round_trip`, `text_round_trip`) |
| `to_any` / `from_any` keep sign and minor units; `from_any` refuses only `CurrencyMismatch` | proved |
| `from_any`'s currency check: `Ok` only when the amount's currency equals the one checked against, every other currency refused | proved (private `retag`); that `from_any` checks against `C::info()` is tested |
| `Money::<C>::from_any(m.to_any())` always succeeds | tested (not provable here: see PROOF-STATUS.md, Open) |
| `CurrencySet`, `AnyMoneyField` (columns, rows, forms, JSON), `Totals` | tested |
| Results equal Python's `decimal` | tested: randomized sweep, 0 mismatches |
| describe(), the db column and the form parsing | tested |
| The currency table matches ISO 4217 | trusted (transcribed) |

## Do not

- Do not use `f64` for money, or convert through one. Parse text with `Money::parse`.
- Do not store `format()` text and parse it as a float elsewhere; store minor units.
- Do not round more than once: compute on `Decimal`, round once into `Money<C>`.
- Do not split an amount by dividing; use `allocate`, which conserves the total.
- Do not catch `money.inexact` and retry with rounding unless the product says so.
