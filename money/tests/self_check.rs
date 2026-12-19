// Self-check for cascabel_money and cascabel_money_decl, built by real Rattle
// (money/check-with-rattle.sh). Prints one line per failure and a summary with the count of
// checks; exits 1 if anything failed.
//
//   money_check                    the counted checks
//   money_check --sweep N SEED     N random cases per operation, one per line, for
//                                  scripts/sweep.py to compare with Python's `decimal`

use cascabel_json::{decode, Json};
use cascabel_money::*;
use cascabel_money_decl::{
    json_number, money_json_number, AnyMoneyField, CurrencySet, MoneyDecl, MoneyField, Totals,
};
use db_schema::{FieldType, Value};

struct Checks {
    run: u64,
    failed: u64,
}

impl Checks {
    fn truth(&mut self, name: &str, ok: bool) {
        self.run += 1;
        if !ok {
            self.failed += 1;
            if self.failed <= 40 {
                println!("FAIL {}", name);
            }
        }
    }

    fn text(&mut self, name: &str, got: &str, want: &str) {
        self.run += 1;
        if got != want {
            self.failed += 1;
            if self.failed <= 40 {
                println!("FAIL {}: got {:?}, want {:?}", name, got, want);
            }
        }
    }
}

struct Rng(u64);

impl Rng {
    fn next(&mut self) -> u64 {
        let mut x = self.0;
        x ^= x << 13;
        x ^= x >> 7;
        x ^= x << 17;
        self.0 = x;
        x
    }
    fn below(&mut self, n: u64) -> u64 {
        self.next() % n
    }
}

const POW: [u64; 19] = [
    1, 10, 100, 1000, 10000, 100000, 1000000, 10000000, 100000000, 1000000000, 10000000000, 100000000000,
    1000000000000, 10000000000000, 100000000000000, 1000000000000000, 10000000000000000, 100000000000000000,
    1000000000000000000,
];

fn dec(text: &str) -> Decimal {
    match Decimal::parse(text.as_bytes()) {
        Ok(d) => d,
        Err(e) => panic!("bad literal {}: {}", text, e.code()),
    }
}

fn show(d: Decimal) -> String {
    String::from_utf8(d.format()).unwrap()
}

fn shown<T>(r: Result<T, Error>, f: impl Fn(T) -> String) -> String {
    match r {
        Ok(v) => f(v),
        Err(e) => e.code().to_string(),
    }
}

fn mtext<C: Currency>(m: Money<C>) -> String {
    String::from_utf8(m.format()).unwrap()
}

const MODES: [Rounding; 4] = [Rounding::HalfEven, Rounding::HalfUp, Rounding::Down, Rounding::Up];

/// A random decimal within the limits, biased toward ties, the limit and zero.
fn random_decimal(r: &mut Rng) -> Decimal {
    let scale = r.below(19) as u8;
    let kind = r.below(20);
    let mag: u128 = if kind == 0 {
        0
    } else if kind == 1 {
        MAX_COEFFICIENT
    } else {
        let digits = 1 + r.below(18) as usize;
        let mut m = (r.next() % POW[digits]) as u128;
        if kind < 5 {
            m = m - m % 10 + 5; // a tie at the last digit
            if m > MAX_COEFFICIENT {
                m = 5;
            }
        }
        m
    };
    Decimal::from_parts(r.below(2) == 0, mag, scale).ok().unwrap()
}

/// A decimal with few digits, so that products and quotients stay in range more often.
fn small_decimal(r: &mut Rng) -> Decimal {
    let scale = r.below(7) as u8;
    let digits = 1 + r.below(9) as usize;
    let mag = (r.next() % POW[digits]) as u128;
    Decimal::from_parts(r.below(2) == 0, mag, scale).ok().unwrap()
}

fn sweep(n: u64, seed: u64) {
    let mut r = Rng(seed | 1);
    for _ in 0..n {
        let a = random_decimal(&mut r);
        let b = random_decimal(&mut r);
        println!("add {} {} {}", show(a), show(b), shown(a.add(b), show));
        println!("sub {} {} {}", show(a), show(b), shown(a.sub(b), show));
        let t = r.below(19) as u8;
        let m = MODES[r.below(4) as usize];
        println!("rescale {} {} {} {}", show(a), t, m.name(), shown(a.rescale(t, m), show));
        let (x, y) = if r.below(2) == 0 { (small_decimal(&mut r), small_decimal(&mut r)) } else { (a, b) };
        let t = r.below(19) as u8;
        let m = MODES[r.below(4) as usize];
        println!("mul {} {} {} {} {}", show(x), show(y), t, m.name(), shown(x.mul(y, t, m), show));
        let t = r.below(19) as u8;
        let m = MODES[r.below(4) as usize];
        println!("div {} {} {} {} {}", show(x), show(y), t, m.name(), shown(x.div(y, t, m), show));
        println!("cmp {} {} {} {}", show(a), show(b), a.less_than(b), a.equals(b));
        // Parsing: the canonical text, a variant with leading zeros and trailing zeros,
        // and a random byte string over the grammar's alphabet.
        let variant = format!("{}{}", if a.is_negative() { "-" } else { "" }, {
            let body = show(a.negate().rescale(a.scale(), Rounding::Down).ok().unwrap());
            let body = body.trim_start_matches('-').to_string();
            format!("00{}{}", body, if a.scale() < 17 { "0" } else { "" })
        });
        println!("parse {} {}", variant, shown(Decimal::parse(variant.as_bytes()), show));
        let alphabet = b"-.0123456789e+ ";
        let len = r.below(8) as usize;
        let mut junk = String::new();
        for _ in 0..len {
            junk.push(alphabet[r.below(alphabet.len() as u64) as usize] as char);
        }
        if !junk.contains(' ') && !junk.is_empty() {
            println!("parse {} {}", junk, shown(Decimal::parse(junk.as_bytes()), show));
        }
        // Allocation of a USD amount.
        let total: Money<USD> = Money::from_minor((r.next() % 2000000000000) as i64 - 1000000000000).ok().unwrap();
        let k = 1 + r.below(7) as usize;
        let ratios: Vec<u32> = (0..k).map(|_| { let top = if r.below(3) == 0 { 4 } else { 1000 }; r.below(top) as u32 }).collect();
        let rs: Vec<String> = ratios.iter().map(|x| x.to_string()).collect();
        println!(
            "alloc {} {} {}",
            mtext(total),
            rs.join(","),
            shown(total.allocate(&ratios), |ps| ps.iter().map(|p| mtext(*p)).collect::<Vec<_>>().join(","))
        );
        // A tax line.
        let pct = Percent::new(Decimal::from_parts(false, r.below(3000) as u128, r.below(3) as u8).ok().unwrap()).ok().unwrap();
        let m = MODES[r.below(4) as usize];
        println!(
            "tax {} {} {} {}",
            mtext(total),
            show(pct.value()),
            m.name(),
            shown(TaxLine::compute(total, pct, m), |l| format!("{},{}", mtext(l.tax()), mtext(l.gross())))
        );
    }
}

fn atext(m: AnyMoney) -> String {
    format!("{} {}", String::from_utf8(m.currency().code().to_vec()).unwrap(), String::from_utf8(m.format()).unwrap())
}

fn info(code: &str) -> CurrencyInfo {
    currency(code.as_bytes()).ok().unwrap()
}

fn any(code: &str, text: &str) -> AnyMoney {
    AnyMoney::parse(info(code), text.as_bytes()).ok().unwrap()
}

/// One marker's typed/run-time seam: to_any keeps sign, minor units and currency; from_any
/// gives the amount back for its own currency and refuses every other table currency.
fn seam<C: Currency>(c: &mut Checks, r: &mut Rng) {
    for _ in 0..2000 {
        let n = (r.next() % 2000000000000000000) as i64 - 999999999999999999;
        let m: Money<C> = Money::from_minor(n).ok().unwrap();
        let a = m.to_any();
        c.truth("to_any keeps the amount", a.minor_units() == n && a.currency().same(C::info()));
        c.truth("to_any keeps the text", a.format() == m.format());
        match Money::<C>::from_any(a) {
            Ok(b) => c.truth("from_any gives it back", b.equals(m)),
            Err(_) => c.truth("from_any gives it back", false),
        }
        let other = currency_at(r.below(CURRENCY_COUNT as u64) as usize).unwrap();
        if !other.same(C::info()) {
            let wrong = AnyMoney::from_minor(other, n).ok().unwrap();
            c.truth("from_any refuses another currency", matches!(Money::<C>::from_any(wrong), Err(Error::CurrencyMismatch)));
        }
    }
}

/// Money whose currency is data: AnyMoney, its typed seams, CurrencySet, AnyMoneyField, Totals.
fn any_currency(c: &mut Checks, r: &mut Rng) {
    // ---- Exponents come from the currency
    c.text("any usd pads", &atext(any("USD", "12.5")), "USD 12.50");
    c.text("any jpy", &atext(any("JPY", "1200")), "JPY 1200");
    c.text("any kwd", &atext(any("KWD", "1.5")), "KWD 1.500");
    c.text("any clf", &atext(any("CLF", "-0.0001")), "CLF -0.0001");
    c.text("any jpy inexact", &shown(AnyMoney::parse(info("JPY"), b"1200.5"), atext), "money.inexact");
    c.text("any usd inexact", &shown(AnyMoney::parse(info("USD"), b"0.001"), atext), "money.inexact");
    c.text("any usd zeros exact", &shown(AnyMoney::parse(info("USD"), b"0.100"), atext), "USD 0.10");
    c.text("any syntax", &shown(AnyMoney::parse(info("USD"), b"1,00"), atext), "money.syntax");
    c.truth("any from_minor limit", AnyMoney::from_minor(info("EUR"), -999999999999999999).is_ok()
        && matches!(AnyMoney::from_minor(info("EUR"), 1000000000000000000), Err(Error::Overflow))
        && matches!(AnyMoney::from_minor(info("EUR"), i64::MIN), Err(Error::Overflow)));
    c.text("any from_decimal rounds", &atext(AnyMoney::from_decimal(info("JPY"), dec("2.5"), Rounding::HalfEven).ok().unwrap()), "JPY 2");
    c.text("any times", &atext(any("USD", "150").times(dec("7.25"), Rounding::HalfEven).ok().unwrap()), "USD 1087.50");
    c.text("any times rounds", &atext(any("KWD", "1.001").times(dec("0.5"), Rounding::HalfUp).ok().unwrap()), "KWD 0.501");
    c.truth("any zero", AnyMoney::zero(info("GBP")).is_zero() && !AnyMoney::zero(info("GBP")).is_negative());
    c.text("any negate zero", &atext(AnyMoney::zero(info("GBP")).negate()), "GBP 0.00");

    // ---- Same currency: exact; mixed currencies: always refused
    c.text("any add", &shown(any("EUR", "12.50").add(any("EUR", "-20")), atext), "EUR -7.50");
    c.text("any sub", &shown(any("EUR", "1").sub(any("EUR", "1")), atext), "EUR 0.00");
    c.truth("any sub zero not negative", !any("EUR", "1").sub(any("EUR", "1")).ok().unwrap().is_negative());
    c.text("any mixed add", &shown(any("EUR", "1").add(any("USD", "1")), atext), "money.currency_mismatch");
    c.text("any mixed zero add", &shown(AnyMoney::zero(info("EUR")).add(AnyMoney::zero(info("USD"))), atext), "money.currency_mismatch");
    c.text("any mixed sub", &shown(any("EUR", "1").sub(any("GBP", "1")), atext), "money.currency_mismatch");
    c.text("any mixed equals", &shown(any("EUR", "0").equals(any("USD", "0")), |b: bool| b.to_string()), "money.currency_mismatch");
    c.text("any mixed less", &shown(any("EUR", "0").less_than(any("USD", "1")), |b: bool| b.to_string()), "money.currency_mismatch");
    c.text("any equals", &shown(any("EUR", "1.5").equals(any("EUR", "1.50")), |b: bool| b.to_string()), "true");
    c.text("any less", &shown(any("EUR", "-3").less_than(any("EUR", "-2.99")), |b: bool| b.to_string()), "true");
    c.text("any add overflow", &shown(any("USD", "9999999999999999.99").add(any("USD", "0.01")), atext), "money.overflow");
    for _ in 0..100000 {
        let ca = currency_at(r.below(CURRENCY_COUNT as u64) as usize).unwrap();
        let cb = if r.below(2) == 0 { ca } else { currency_at(r.below(CURRENCY_COUNT as u64) as usize).unwrap() };
        let x = (r.next() % 2000000000000000000) as i64 - 999999999999999999;
        let y = (r.next() % 2000000000000000000) as i64 - 999999999999999999;
        let a = AnyMoney::from_minor(ca, x).ok().unwrap();
        let b = AnyMoney::from_minor(cb, y).ok().unwrap();
        c.truth("minor_round_trip", minor_round_trip(ca, x));
        c.truth("text_round_trip", text_round_trip(a));
        c.truth("any minor units", a.minor_units() == x && a.currency().same(ca));
        let back = AnyMoney::parse(ca, &a.format()).ok().unwrap();
        c.truth("any text round trip", back.minor_units() == x && back.currency().same(ca));
        let sum = x as i128 + y as i128;
        match a.add(b) {
            Ok(s) => c.truth("same currency adds exactly", ca.same(cb) && s.minor_units() as i128 == sum && s.currency().same(ca)),
            Err(Error::CurrencyMismatch) => c.truth("mismatch only for different currencies", !ca.same(cb)),
            Err(Error::Overflow) => c.truth("overflow only past the limit", ca.same(cb) && sum.abs() > 999999999999999999),
            Err(_) => c.truth("add refuses only as stated", false),
        }
        match a.sub(b) {
            Ok(s) => c.truth("same currency subtracts exactly", ca.same(cb) && s.minor_units() as i128 == x as i128 - y as i128),
            Err(Error::CurrencyMismatch) => c.truth("sub mismatch only for different currencies", !ca.same(cb)),
            Err(Error::Overflow) => c.truth("sub overflow only past the limit", ca.same(cb) && (x as i128 - y as i128).abs() > 999999999999999999),
            Err(_) => c.truth("sub refuses only as stated", false),
        }
        match a.less_than(b) {
            Ok(l) => c.truth("less_than by value", ca.same(cb) && l == (x < y)),
            Err(e) => c.truth("less_than refuses only a mismatch", !ca.same(cb) && e.code() == "money.currency_mismatch"),
        }
    }

    // ---- The typed seam, for every marker
    seam::<USD>(c, r); seam::<EUR>(c, r); seam::<GBP>(c, r); seam::<JPY>(c, r); seam::<CHF>(c, r); seam::<CAD>(c, r);
    seam::<AUD>(c, r); seam::<MXN>(c, r); seam::<BRL>(c, r); seam::<KWD>(c, r); seam::<CLF>(c, r);

    // ---- A declared currency set
    let set = CurrencySet::new().with::<USD>().with::<EUR>().with::<GBP>().with_info(info("JPY"));
    c.truth("set members", set.members().len() == 4 && set.contains(info("JPY")) && !set.contains(info("CHF")));
    c.text("set parse", &shown(set.parse(b"EUR"), |x: CurrencyInfo| x.number().to_string()), "978");
    c.text("set parse undeclared", &shown(set.parse(b"CHF"), |x: CurrencyInfo| x.number().to_string()), "money.currency_not_declared");
    c.text("set parse unknown", &shown(set.parse(b"XYZ"), |x: CurrencyInfo| x.number().to_string()), "money.unknown_currency");
    c.text("set parse lowercase", &shown(set.parse(b"eur"), |x: CurrencyInfo| x.number().to_string()), "money.unknown_currency");
    c.truth("empty set", CurrencySet::new().is_empty() && CurrencySet::new().members().is_empty());

    // ---- A field whose currency is a sibling column
    let rate = AnyMoneyField::of("project.hourly_rate", "currency", set);
    let adjust = AnyMoneyField::of("invoice.adjustment", "currency", set).allow_negative().stored_as_text();
    let decl = MoneyDecl::new().field(MoneyField::of::<USD>("invoice.total")).any_field(rate).any_field(adjust);
    c.truth("any declaration checks", decl.check().is_empty());
    let table = decl.describe();
    c.truth("any review row", table.contains("| project.hourly_rate | one of USD, EUR, GBP, JPY (column currency) | USD 10^-2, EUR 10^-2, GBP 10^-2, JPY 10^-0 | non-negative | integer minor units | half_even |"));
    let js = String::from_utf8(decl.describe_json()).unwrap();
    c.truth("any json field", js.contains("\"any_currency_fields\":[{\"name\":\"project.hourly_rate\",\"currency_column\":\"currency\",\"currencies\":[\"USD\",\"EUR\",\"GBP\",\"JPY\"],\"sign\":\"non_negative\",\"storage\":\"minor_units\",\"rounding\":\"half_even\"}"));
    c.truth("any json decodes", decode(js.as_bytes()).is_ok());
    let bad = MoneyDecl::new()
        .field(MoneyField::of::<USD>("project.rate"))
        .any_field(AnyMoneyField::of("project.rate", "currency", set))
        .any_field(AnyMoneyField::of("project.fee", "currency", CurrencySet::new()))
        .any_field(AnyMoneyField::of("project.cost", "Currency", set))
        .any_field(AnyMoneyField::of("project.price", "price", set))
        .any_field(AnyMoneyField::of("Price", "currency", set))
        .any_field(AnyMoneyField::of("project.tax", "rate", set))
        .any_field(AnyMoneyField::of("project.discount", "currency", CurrencySet::new().with::<USD>()));
    let codes: Vec<&str> = bad.check().iter().map(|i| i.code()).collect();
    c.text("any declaration issues", &codes.join(" "),
        "money.decl.duplicate_field money.decl.empty_currency_set money.decl.currency_sets_differ money.decl.bad_currency_column \
money.decl.bad_currency_column money.decl.bad_name money.decl.bad_currency_column money.decl.currency_sets_differ");
    let shared = MoneyDecl::new()
        .any_field(AnyMoneyField::of("invoice.total", "currency", set))
        .any_field(AnyMoneyField::of("invoice.tax", "currency", set))
        .any_field(AnyMoneyField::of("payment.amount", "currency", CurrencySet::new().with::<USD>()));
    c.truth("shared currency column", shared.check().is_empty());
    c.text("any stored code is not trimmed", rate.from_values(&Value::Text(" EUR".to_string()), &Value::Int(1)).err().unwrap().code(), "money.unknown_currency");
    let found = decl.find_any("project.hourly_rate").unwrap();
    c.truth("any columns", found.column().name == "hourly_rate" && matches!(found.column().ty, FieldType::Int { min: 0, max: 999999999999999999 })
        && found.currency_column().name == "currency" && matches!(found.currency_column().ty, FieldType::Text { min_len: 3, max_len: 3 }));
    c.text("any form", &shown(rate.parse_input(" EUR ", " 150.5 ").map_err(|e| e.error), atext), "EUR 150.50");
    c.text("any form yen", &shown(rate.parse_input("JPY", "1500").map_err(|e| e.error), atext), "JPY 1500");
    c.text("any form yen inexact", rate.parse_input("JPY", "1500.5").err().unwrap().code(), "money.inexact");
    c.text("any form undeclared", rate.parse_input("CHF", "1").err().unwrap().code(), "money.currency_not_declared");
    c.text("any form unknown", rate.parse_input("ABC", "1").err().unwrap().code(), "money.unknown_currency");
    c.text("any form negative", rate.parse_input("USD", "-1").err().unwrap().code(), "money.negative");
    c.truth("any form error names the field", rate.parse_input("USD", "-1").err().unwrap().field == "project.hourly_rate");
    let eur = any("EUR", "150.50");
    match rate.to_values(eur) {
        Ok((Value::Text(code), Value::Int(n))) => c.truth("any stored", code == "EUR" && n == 15050),
        _ => c.truth("any stored", false),
    }
    c.text("any read back", &shown(rate.from_values(&Value::Text("EUR".to_string()), &Value::Int(15050)).map_err(|e| e.error), atext), "EUR 150.50");
    c.text("any read back yen", &shown(rate.from_values(&Value::Text("JPY".to_string()), &Value::Int(15050)).map_err(|e| e.error), atext), "JPY 15050");
    c.text("any stored undeclared", rate.from_values(&Value::Text("CHF".to_string()), &Value::Int(1)).err().unwrap().code(), "money.currency_not_declared");
    c.text("any stored negative", rate.from_values(&Value::Text("USD".to_string()), &Value::Int(-1)).err().unwrap().code(), "money.negative");
    c.text("any stored not text", rate.from_values(&Value::Int(840), &Value::Int(1)).err().unwrap().code(), "money.unknown_currency");
    c.text("any stored wrong kind", rate.from_values(&Value::Text("USD".to_string()), &Value::Text("1".to_string())).err().unwrap().code(), "money.syntax");
    c.text("any write undeclared", rate.to_values(any("CHF", "1")).err().unwrap().code(), "money.currency_not_declared");
    match adjust.to_values(any("JPY", "-35")) {
        Ok((Value::Text(code), Value::Text(t))) => c.truth("any text storage", code == "JPY" && t == "-35"),
        _ => c.truth("any text storage", false),
    }
    c.text("any text read back", &shown(adjust.from_values(&Value::Text("GBP".to_string()), &Value::Text("-3.50".to_string())).map_err(|e| e.error), atext), "GBP -3.50");
    // JSON seam
    let j = rate.to_json(eur).ok().unwrap();
    c.text("any to_json", &String::from_utf8(cascabel_json::encode(&j)).unwrap(), "{\"currency\":\"EUR\",\"amount\":\"150.50\"}");
    c.text("any from_json", &shown(rate.from_json(&j).map_err(|e| e.error), atext), "EUR 150.50");
    for (input, want) in [
        ("{\"currency\":\"JPY\",\"amount\":\"1500\"}", "JPY 1500"),
        ("{\"amount\":\"1.5\",\"currency\":\"GBP\"}", "GBP 1.50"),
        ("{\"currency\":\"EUR\",\"amount\":1.5}", "money.syntax"),
        ("{\"currency\":\"EUR\"}", "money.syntax"),
        ("{\"currency\":\"EUR\",\"amount\":\"1\",\"x\":\"1\"}", "money.syntax"),
        ("{\"currency\":\"EUR\",\"currency\":\"USD\",\"amount\":\"1\"}", "money.syntax"),
        ("[\"EUR\",\"1\"]", "money.syntax"),
        ("{\"currency\":\"CHF\",\"amount\":\"1\"}", "money.currency_not_declared"),
        ("{\"currency\":\"EUR\",\"amount\":\"1.001\"}", "money.inexact"),
        ("{\"currency\":\"EUR\",\"amount\":\"-1\"}", "money.negative"),
    ] {
        let mut limits = cascabel_json::Limits::new();
        limits.duplicate_keys = cascabel_json::DuplicateKeys::KeepAll;
        let parsed = match cascabel_json::decode_with(input.as_bytes(), limits) {
            Ok(j) => shown(rate.from_json(&j).map_err(|e| e.error), atext),
            Err(_) => "json refused".to_string(),
        };
        c.text(&format!("any from_json {}", input), &parsed, want);
    }

    // ---- Totals: one exact sum per currency
    let mut totals = Totals::new();
    for (code, text) in [("USD", "10.25"), ("EUR", "3"), ("USD", "-0.25"), ("JPY", "500"), ("EUR", "0.5")] {
        c.truth("totals add", totals.add(any(code, text)).is_ok());
    }
    c.truth("totals add typed", totals.add_typed(Money::<GBP>::parse(b"1.01").ok().unwrap()).is_ok());
    let all: Vec<String> = totals.sums().iter().map(|m| atext(*m)).collect();
    c.text("totals", &all.join(", "), "USD 10.00, EUR 3.50, JPY 500, GBP 1.01");
    c.text("totals get", &atext(totals.get(info("EUR"))), "EUR 3.50");
    c.text("totals get none", &atext(totals.get(info("CHF"))), "CHF 0.00");
    c.text("totals typed", &mtext(totals.get_typed::<USD>()), "10.00");
    c.truth("totals overflow", totals.add(any("USD", "9999999999999999.99")).is_err());
    c.text("totals unchanged after overflow", &atext(totals.get(info("USD"))), "USD 10.00");
}

fn main() {
    let args: Vec<String> = std::env::args().collect();
    if args.len() == 4 && args[1] == "--sweep" {
        sweep(args[2].parse().unwrap(), args[3].parse().unwrap());
        return;
    }
    let mut c = Checks { run: 0, failed: 0 };

    // ---- Error codes: stable, distinct, namespaced
    let errors = [
        Error::Overflow, Error::ScaleTooLarge, Error::DivideByZero, Error::Syntax, Error::Inexact, Error::NoRatios,
        Error::RateNotPositive, Error::Negative, Error::UnknownCurrency, Error::CurrencyMismatch, Error::TooManyParts,
        Error::CurrencyNotDeclared,
    ];
    for (i, e) in errors.iter().enumerate() {
        c.truth("code is namespaced", e.code().starts_with("money."));
        for f in &errors[..i] {
            c.truth("codes are distinct", f.code() != e.code());
        }
    }
    c.text("overflow code", Error::Overflow.code(), "money.overflow");

    // ---- Rounding: Python's decimal, quantize to whole units
    let table: [(&str, [&str; 4]); 12] = [
        ("2.5", ["2", "3", "2", "3"]),
        ("3.5", ["4", "4", "3", "4"]),
        ("-2.5", ["-2", "-3", "-2", "-3"]),
        ("2.4", ["2", "2", "2", "3"]),
        ("2.6", ["3", "3", "2", "3"]),
        ("-2.6", ["-3", "-3", "-2", "-3"]),
        ("0.5", ["0", "1", "0", "1"]),
        ("-0.5", ["0", "-1", "0", "-1"]),
        ("2.0", ["2", "2", "2", "2"]),
        ("0.0001", ["0", "0", "0", "1"]),
        ("2.50000001", ["3", "3", "2", "3"]),
        ("99999999999999999.5", ["100000000000000000", "100000000000000000", "99999999999999999", "100000000000000000"]),
    ];
    for (input, want) in table.iter() {
        for (i, m) in MODES.iter().enumerate() {
            let got = shown(dec(input).rescale(0, *m), show);
            c.text(&format!("round {} {}", input, m.name()), &got, want[i]);
        }
    }
    c.text("rescale up", &show(dec("1.5").rescale(4, Rounding::Down).ok().unwrap()), "1.5000");
    c.text("rescale overflow", &shown(dec("999999999999999999").rescale(1, Rounding::Down), show), "money.overflow");
    c.text("rescale past 18", &shown(dec("1").rescale(19, Rounding::Down), show), "money.scale_too_large");

    // ---- Text
    for (input, want) in [
        ("0", "0"), ("-0", "0"), ("007.50", "7.50"), ("-0.000", "0.000"), ("12", "12"), ("-12.345", "-12.345"),
        ("999999999999999999", "999999999999999999"), ("0.000000000000000001", "0.000000000000000001"),
        ("1000000000000000000", "money.overflow"), ("0.0000000000000000001", "money.scale_too_large"), ("0.1234567890123456789", "money.overflow"),
        ("", "money.syntax"), ("-", "money.syntax"), (".5", "money.syntax"), ("5.", "money.syntax"),
        ("1e3", "money.syntax"), ("+1", "money.syntax"), (" 1", "money.syntax"), ("1 ", "money.syntax"),
        ("1.2.3", "money.syntax"), ("--1", "money.syntax"), ("1,000", "money.syntax"), ("-.5", "money.syntax"),
    ] {
        c.text(&format!("parse {:?}", input), &shown(Decimal::parse(input.as_bytes()), show), want);
    }
    let mut r = Rng(0x9e3779b97f4a7c15);
    for _ in 0..100000 {
        let d = random_decimal(&mut r);
        let back = Decimal::parse(&d.format()).ok().unwrap();
        c.truth("format round-trips", back.is_negative() == d.is_negative() && back.magnitude() == d.magnitude() && back.scale() == d.scale());
        c.truth("canonical_round_trip", canonical_round_trip(d));
    }

    // ---- Arithmetic and comparison
    c.text("add scales", &show(dec("1.25").add(dec("-0.5")).ok().unwrap()), "0.75");
    c.text("add to zero", &show(dec("-1.5").add(dec("1.50")).ok().unwrap()), "0.00");
    c.text("add overflow", &shown(dec("999999999999999999").add(dec("1")), show), "money.overflow");
    c.text("sub", &show(dec("1").sub(dec("2.5")).ok().unwrap()), "-1.5");
    c.text("mul exact", &show(dec("1.5").mul_exact(dec("-2.25")).ok().unwrap()), "-3.375");
    c.text("mul rounds once", &show(dec("19.99").mul(dec("0.21"), 2, Rounding::HalfEven).ok().unwrap()), "4.20");
    c.text("div", &show(dec("1").div(dec("3"), 6, Rounding::HalfEven).ok().unwrap()), "0.333333");
    c.text("div up", &show(dec("2").div(dec("3"), 2, Rounding::Up).ok().unwrap()), "0.67");
    c.text("div by zero", &shown(dec("1").div(dec("0.00"), 2, Rounding::Up), show), "money.divide_by_zero");
    c.text("div overflow", &shown(dec("999999999999999999").div(dec("0.000000000000000001"), 0, Rounding::Up), show), "money.overflow");
    c.truth("equal across scales", dec("1.50").equals(dec("1.5")));
    c.truth("zero equals negative zero", dec("-0.00").equals(dec("0")));
    c.truth("less across scales", dec("1.49").less_than(dec("1.5")));
    c.truth("negative less", dec("-3").less_than(dec("-2.999")));
    c.truth("not less than itself", !dec("2").less_than(dec("2.0")));
    c.truth("coefficient", dec("-12.34").coefficient() == -1234);
    c.truth("from_i128 limit", Decimal::from_i128(-999999999999999999, 3).is_ok() && Decimal::from_i128(1000000000000000000, 0).is_err());

    // ---- Currencies
    c.truth("table size", currency_at(CURRENCY_COUNT - 1).is_some() && currency_at(CURRENCY_COUNT).is_none());
    for i in 0..CURRENCY_COUNT {
        let a = currency_at(i).unwrap();
        c.truth("exponent at most 4", a.exponent() <= 4);
        let found = currency(&a.code()).ok().unwrap();
        c.truth("lookup by code", found.same(a) && found.exponent() == a.exponent());
        for j in 0..i {
            let b = currency_at(j).unwrap();
            c.truth("codes and numbers distinct", !a.same(b) && a.code() != b.code());
        }
    }
    c.text("unknown currency", &shown(currency(b"XYZ"), |x: CurrencyInfo| x.number().to_string()), "money.unknown_currency");
    let markers = [
        (USD::info(), "USD", 2), (EUR::info(), "EUR", 2), (GBP::info(), "GBP", 2), (JPY::info(), "JPY", 0),
        (CHF::info(), "CHF", 2), (CAD::info(), "CAD", 2), (AUD::info(), "AUD", 2), (MXN::info(), "MXN", 2),
        (BRL::info(), "BRL", 2), (KWD::info(), "KWD", 3), (CLF::info(), "CLF", 4),
    ];
    for (info, code, exponent) in markers.iter() {
        c.truth(&format!("marker {}", code), &info.code() == code.as_bytes() && info.exponent() == *exponent);
    }

    // ---- Money
    let m: Money<USD> = Money::parse(b"12.5").ok().unwrap();
    c.text("money parse pads", &mtext(m), "12.50");
    c.text("money 12.500 is exact", &shown(Money::<USD>::parse(b"12.500"), mtext), "12.50");
    c.text("money inexact", &shown(Money::<USD>::parse(b"12.505"), mtext), "money.inexact");
    c.text("yen", &shown(Money::<JPY>::parse(b"1200"), mtext), "1200");
    c.text("yen inexact", &shown(Money::<JPY>::parse(b"1200.5"), mtext), "money.inexact");
    c.text("dinar", &shown(Money::<KWD>::parse(b"1.5"), mtext), "1.500");
    c.truth("minor units", Money::<USD>::from_minor(-1999).ok().unwrap().minor_units() == -1999);
    c.truth("minor limit", Money::<USD>::from_minor(999999999999999999).is_ok() && Money::<USD>::from_minor(-1000000000000000000).is_err());
    c.text("money add", &mtext(m.add(Money::parse(b"-20").ok().unwrap()).ok().unwrap()), "-7.50");
    c.text("money sub", &mtext(m.sub(m).ok().unwrap()), "0.00");
    c.truth("money sub zero not negative", !m.sub(m).ok().unwrap().is_negative());
    c.text("from_decimal rounds", &mtext(Money::<USD>::from_decimal(dec("2.675"), Rounding::HalfEven).ok().unwrap()), "2.68");
    c.text("times", &mtext(m.times(dec("1.075"), Rounding::Down).ok().unwrap()), "13.43");
    c.text("percent", &mtext(m.percent(Percent::parse(b"7.25").ok().unwrap(), Rounding::HalfUp).ok().unwrap()), "0.91");
    c.text("convert to yen", &mtext(m.convert(Rate::<USD, JPY>::parse(b"151.37").ok().unwrap(), Rounding::HalfEven).ok().unwrap()), "1892");
    c.text("rate positive", &shown(Rate::<USD, EUR>::parse(b"0"), |x: Rate<USD, EUR>| show(x.value())), "money.rate_not_positive");
    c.text("rate negative", &shown(Rate::<USD, EUR>::parse(b"-1.1"), |x: Rate<USD, EUR>| show(x.value())), "money.rate_not_positive");
    c.text("percent scale", &shown(Percent::parse(b"0.12345678901234567"), |x: Percent| show(x.value())), "money.scale_too_large");

    // ---- Allocation: conservation and fairness
    let five: Money<USD> = Money::parse(b"0.05").ok().unwrap();
    let parts = five.allocate(&[3, 7]).ok().unwrap();
    c.text("0.05 by 3:7", &format!("{} {}", mtext(parts[0]), mtext(parts[1])), "0.01 0.04");
    c.text("no ratios", &shown(five.allocate(&[]), |_| String::new()), "money.no_ratios");
    c.text("zero ratios", &shown(five.allocate(&[0, 0]), |_| String::new()), "money.no_ratios");
    let many = vec![1u32; MAX_PARTS + 1];
    c.text("too many parts", &shown(five.allocate(&many), |_| String::new()), "money.too_many_parts");
    for _ in 0..20000 {
        let total = (r.next() % 2000000000000000000) as i64 - 1000000000000000000;
        let k = 1 + r.below(12) as usize;
        let ratios: Vec<u32> = (0..k).map(|_| if r.below(4) == 0 { 0 } else { r.next() as u32 % 100000 }).collect();
        let whole: u128 = ratios.iter().map(|&x| x as u128).sum();
        let t: Money<USD> = Money::from_minor(total).ok().unwrap();
        match t.allocate(&ratios) {
            Ok(ps) => {
                c.truth("one part per ratio", ps.len() == k);
                let sum: i128 = ps.iter().map(|p| p.minor_units() as i128).sum();
                c.truth("parts add up to the whole", sum == total as i128);
                for (p, &w) in ps.iter().zip(ratios.iter()) {
                    // |part − total·w/whole| < 1 unit, i.e. |part·whole − total·w| < whole
                    let diff = p.minor_units() as i128 * whole as i128 - total as i128 * w as i128;
                    c.truth("each part within one unit of its share", diff.abs() < whole as i128);
                    c.truth("parts carry the sign", p.is_zero() || p.is_negative() == (total < 0));
                }
            }
            Err(e) => c.truth("only all-zero ratios refused", whole == 0 && e.code() == "money.no_ratios"),
        }
    }

    // ---- Tax lines: one rounding, gross = net + tax
    let line = TaxLine::compute(Money::<USD>::parse(b"19.99").ok().unwrap(), Percent::parse(b"21").ok().unwrap(), Rounding::HalfEven).ok().unwrap();
    c.text("tax", &format!("{} {}", mtext(line.tax()), mtext(line.gross())), "4.20 24.19");
    for _ in 0..20000 {
        let net: Money<EUR> = Money::from_minor((r.next() % 100000000) as i64 - 50000000).ok().unwrap();
        let p = Percent::new(Decimal::from_parts(false, r.below(10000) as u128, r.below(3) as u8).ok().unwrap()).ok().unwrap();
        let l = TaxLine::compute(net, p, MODES[r.below(4) as usize]).ok().unwrap();
        c.truth("gross = net + tax", l.gross().minor_units() == l.net().minor_units() + l.tax().minor_units());
    }

    // ---- The declaration, its review table and JSON, and the db and form seams
    let decl = MoneyDecl::new()
        .field(MoneyField::of::<USD>("invoice.total"))
        .field(MoneyField::of::<USD>("invoice.adjustment").allow_negative().stored_as_text())
        .field(MoneyField::of::<JPY>("order.amount").rounding(Rounding::Down))
        .tax("vat", Percent::parse(b"21").ok().unwrap(), Rounding::HalfEven)
        .conversion::<USD, EUR>(Rounding::HalfUp);
    c.truth("declaration checks", decl.check().is_empty());
    let table = decl.describe();
    c.truth("review row", table.contains("| invoice.total | USD (840) | 10^-2 | non-negative | integer minor units | half_even |"));
    c.truth("review row, changed defaults", table.contains("| invoice.adjustment | USD (840) | 10^-2 | any sign | decimal text | half_even |"));
    c.truth("review tax row", table.contains("| vat | 21% | half_even |"));
    c.truth("review conversion row", table.contains("| USD -> EUR | half_up |"));
    let json = decl.describe_json();
    match decode(&json) {
        Ok(Json::Object(top)) => c.truth("json shape", top.len() == 1 && top[0].key == b"money"),
        _ => c.truth("json decodes", false),
    }
    let js = String::from_utf8(json).unwrap();
    c.truth("json field", js.contains("{\"name\":\"invoice.total\",\"currency\":\"USD\",\"number\":840,\"exponent\":2,\"sign\":\"non_negative\",\"storage\":\"minor_units\",\"rounding\":\"half_even\"}"));
    let bad = MoneyDecl::new()
        .field(MoneyField::of::<USD>("invoice.total"))
        .field(MoneyField::of::<USD>("invoice.total"))
        .field(MoneyField::of::<USD>("Total"))
        .tax("vat", Percent::parse(b"5").ok().unwrap(), Rounding::Up)
        .tax("vat", Percent::parse(b"6").ok().unwrap(), Rounding::Up);
    let codes: Vec<&str> = bad.check().iter().map(|i| i.code()).collect();
    c.text("declaration issues", &codes.join(" "), "money.decl.duplicate_field money.decl.bad_name money.decl.duplicate_tax");
    let total = decl.find("invoice.total").unwrap();
    let col = total.column();
    c.truth("column", col.name == "total" && !col.nullable && matches!(col.ty, FieldType::Int { min: 0, max: 999999999999999999 }));
    let adj = decl.find("invoice.adjustment").unwrap();
    c.truth("text column", matches!(adj.column().ty, FieldType::Text { min_len: 1, max_len: 21 }));
    let amount: Money<USD> = total.parse_input(" 1234.50 ").ok().unwrap();
    c.truth("form input", amount.minor_units() == 123450);
    c.truth("stored as minor units", matches!(total.to_value(amount), Ok(Value::Int(123450))));
    c.truth("read back", total.from_value::<USD>(&Value::Int(123450)).ok().unwrap().equals(amount));
    c.text("stored negative refused", total.from_value::<USD>(&Value::Int(-1)).err().unwrap().code(), "money.negative");
    c.text("wrong currency refused", total.parse_input::<EUR>("1").err().unwrap().code(), "money.currency_mismatch");
    c.text("form inexact", total.parse_input::<USD>("1.001").err().unwrap().code(), "money.inexact");
    c.text("form syntax", total.parse_input::<USD>("1,00").err().unwrap().code(), "money.syntax");
    let minus: Money<USD> = Money::parse(b"-3.5").ok().unwrap();
    match adj.to_value(minus) {
        Ok(Value::Text(t)) => c.text("text storage", &t, "-3.50"),
        _ => c.truth("text storage", false),
    }
    c.truth("text read back", adj.from_value::<USD>(&Value::Text("-3.50".to_string())).ok().unwrap().equals(minus));

    // JSON number bridge: the decimal's own text, never through a float.
    for (text, want) in [("24.0", "24.0"), ("0.10", "0.10"), ("-3.50", "-3.50"), ("007", "7"), ("-0.00", "0.00"), ("0", "0"), ("999999999999999999", "999999999999999999"), ("0.000000000000000001", "0.000000000000000001")] {
        let got = match json_number(dec(text)) {
            Some(n) => String::from_utf8(n.text().to_vec()).unwrap(),
            None => "None".to_string(),
        };
        c.text(&format!("json_number {}", text), &got, want);
    }
    let usd: Money<USD> = Money::parse(b"12.5").ok().unwrap();
    match money_json_number(usd) {
        Some(n) => c.text("money_json_number USD", &String::from_utf8(n.text().to_vec()).unwrap(), "12.50"),
        None => c.truth("money_json_number USD", false),
    }
    let mut jr = Rng(20261219);
    for i in 0..20000u64 {
        let d = if i % 2 == 0 { random_decimal(&mut jr) } else { small_decimal(&mut jr) };
        let formatted = d.format();
        let ok = match json_number(d) {
            Some(n) => n.text() == formatted.as_slice() && matches!(decode(n.text()), Ok(Json::Number(_))),
            None => false,
        };
        c.truth("json_number is the format text and decodes as a JSON number", ok);
    }

    any_currency(&mut c, &mut r);

    println!("money_check: {} checks, {} failed", c.run, c.failed);
    if c.failed > 0 {
        std::process::exit(1);
    }
}
