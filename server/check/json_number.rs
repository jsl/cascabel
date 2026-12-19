//! Self-check for exact decimal numbers in the response JSON builder (`cascabel::Json`'s
//! `Number` variant, `Json::number`, `Json::decimal`), built by real Rattle
//! (server/check-json-number.sh). Public API only. Prints one line per failure and
//! `json_number_check: N checks, 0 failed`; exits 1 if anything failed.

use cascabel::json::{decode, encode, Number, Value};
use cascabel::{Json, Response};

struct Checks {
    run: u64,
    failed: u64,
}

impl Checks {
    fn truth(&mut self, name: &str, ok: bool) {
        self.run += 1;
        if !ok {
            self.failed += 1;
            println!("FAIL {}", name);
        }
    }

    fn text(&mut self, name: &str, got: &str, want: &str) {
        self.run += 1;
        if got != want {
            self.failed += 1;
            println!("FAIL {}: got {:?}, want {:?}", name, got, want);
        }
    }
}

fn written(json: &Json) -> String {
    json.to_json_string()
}

/// The decimal text accepted by `Json::decimal`, written back; "None" if refused.
fn decimal(text: &str) -> String {
    match Json::decimal(text) {
        Some(j) => written(&j),
        None => "None".to_string(),
    }
}

/// A small deterministic generator (xorshift).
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
}

/// The RFC 8259 number grammar, written independently of cascabel_json:
/// `-? (0 | [1-9][0-9]*) (\.[0-9]+)? ([eE][+-]?[0-9]+)?`.
fn rfc8259_number(t: &[u8]) -> bool {
    let mut i = 0;
    if i < t.len() && t[i] == b'-' {
        i += 1;
    }
    if i >= t.len() {
        return false;
    }
    if t[i] == b'0' {
        i += 1;
    } else if t[i] >= b'1' && t[i] <= b'9' {
        while i < t.len() && t[i].is_ascii_digit() {
            i += 1;
        }
    } else {
        return false;
    }
    if i < t.len() && t[i] == b'.' {
        i += 1;
        let start = i;
        while i < t.len() && t[i].is_ascii_digit() {
            i += 1;
        }
        if i == start {
            return false;
        }
    }
    if i < t.len() && (t[i] == b'e' || t[i] == b'E') {
        i += 1;
        if i < t.len() && (t[i] == b'+' || t[i] == b'-') {
            i += 1;
        }
        let start = i;
        while i < t.len() && t[i].is_ascii_digit() {
            i += 1;
        }
        if i == start {
            return false;
        }
    }
    i == t.len()
}

/// A plain decimal as `Json::decimal` takes it: RFC 8259 number text without an exponent,
/// at most 100 bytes. Written independently of `Json::decimal`.
fn plain_decimal(t: &[u8]) -> bool {
    t.len() <= 100 && !t.contains(&b'e') && !t.contains(&b'E') && rfc8259_number(t)
}

fn main() {
    let mut c = Checks { run: 0, failed: 0 };

    // The exact text is kept: the reason this exists.
    for t in ["24.0", "0.0", "0.10", "1.3334", "-3.50", "0", "-0", "-0.0", "123456789012345678901234567890.000000000000000000001"] {
        c.text(&format!("decimal keeps {}", t), &decimal(t), t);
    }
    // Exponent forms are RFC 8259 numbers but not plain decimals: Json::decimal refuses
    // them (a client reading doubles turns 1e400 into Infinity); Json::number takes them.
    for t in ["1e5", "1E+05", "2.50e-3", "-0e0", "0E-0", "1e00000", "1e400", "-1.5e-99999999999999999999"] {
        c.text(&format!("decimal refuses exponent {}", t), &decimal(t), "None");
        let n = Number::parse(t.as_bytes());
        c.truth(&format!("number takes exponent {}", t), matches!(&n, Some(_)));
        if let Some(n) = n {
            c.text(&format!("number writes {}", t), &written(&Json::number(n)), t);
        }
    }
    // The length bound: MAX_DECIMAL_LEN bytes in, one more refused, never truncated.
    c.truth("MAX_DECIMAL_LEN is 100", Json::MAX_DECIMAL_LEN == 100);
    let longest = format!("-{}", "9".repeat(99));
    c.text("decimal keeps 100 bytes", &decimal(&longest), &longest);
    let longest_frac = format!("0.{}", "1".repeat(98));
    c.text("decimal keeps 100 bytes with a fraction", &decimal(&longest_frac), &longest_frac);
    c.text("decimal refuses 101 digits", &decimal(&"9".repeat(101)), "None");
    c.text("decimal refuses 101 bytes with a fraction", &decimal(&format!("0.{}", "1".repeat(99))), "None");
    let huge = format!("-1{}.5", "0".repeat(2_000_000));
    c.text("decimal refuses 2,000,003 bytes", &decimal(&huge), "None");
    let huge_n = Number::parse(huge.as_bytes());
    c.truth("number still takes the long text", matches!(&huge_n, Some(_)));
    // A float loses it; the decimal does not.
    c.text("Float(24.0) loses the point", &written(&Json::Float(24.0)), "24");
    c.text("decimal 24.0 keeps it", &decimal("24.0"), "24.0");

    // Not RFC 8259 number text: refused, never coerced.
    for t in ["", "-", ".5", "5.", "01", "-01", "+1", "1e", "1e+", "1.e3", "0x10", "NaN", "Infinity", "-Infinity", " 1", "1 ", "1,5", "1_000", "١", "1.5.5", "--1", "1ee2", "\"1\"", "1\u{0}"] {
        c.text(&format!("decimal refuses {:?}", t), &decimal(t), "None");
    }

    // Json::number takes any Number, including the integer constructors.
    c.text("number from_i64", &written(&Json::number(Number::from_i64(i64::MIN))), "-9223372036854775808");
    c.text("number from_u64", &written(&Json::number(Number::from_u64(u64::MAX))), "18446744073709551615");
    let parsed = Number::parse(b"7.250").unwrap();
    c.text("number from parse", &written(&Json::number(parsed.clone())), "7.250");
    c.truth("variant is Number", matches!(Json::number(parsed), Json::Number(_)));

    // In a document: the builder, its cascabel_json value and the decoder agree.
    let doc = Json::object()
        .field("hours", Json::decimal("24.0").unwrap())
        .field("rate", Json::decimal("0.10").unwrap())
        .field("list", Json::Array(vec![Json::decimal("1.3334").unwrap(), Json::Int(-2), Json::Null]))
        .field("name", Json::str("a"));
    let bytes = doc.to_bytes();
    c.text("document", &String::from_utf8(bytes.clone()).unwrap(), "{\"hours\":24.0,\"rate\":0.10,\"list\":[1.3334,-2,null],\"name\":\"a\"}");
    c.truth("to_value encodes like write_to", encode(&doc.to_value()) == bytes);
    match decode(&bytes) {
        Ok(Value::Object(members)) => {
            let ok = members.len() == 4
                && matches!(&members[0].value, Value::Number(n) if n.text() == b"24.0")
                && matches!(&members[1].value, Value::Number(n) if n.text() == b"0.10");
            c.truth("decodes back to the same number text", ok);
        }
        _ => c.truth("decodes back", false),
    }
    let resp = Response::json(&doc);
    c.truth("Response::json body", resp.body == bytes);
    c.truth("Response::json_value body", Response::json_value(&doc.to_value()).body == bytes);
    c.text("debug shows the text", &format!("{:?}", Json::decimal("0.10").unwrap()), "Json(0.10)");

    // Generated: every short string over the number alphabet is accepted by Json::decimal
    // exactly when it is a plain decimal (independent grammar), and by Number::parse /
    // Json::number exactly when it is RFC 8259 number text; either way it is then written
    // unchanged and decoded as that same number.
    let alphabet: &[u8] = b"-+.eE019";
    let mut agree = 0u64;
    let mut stack: Vec<Vec<u8>> = vec![Vec::new()];
    while let Some(t) = stack.pop() {
        if t.len() < 6 {
            for ch in alphabet.iter() {
                let mut n = t.clone();
                n.push(*ch);
                stack.push(n);
            }
        }
        let text = String::from_utf8(t.clone()).unwrap();
        let want = plain_decimal(&t);
        let ok_decimal = match Json::decimal(&text) {
            Some(j) => {
                let out = j.to_bytes();
                want && out == t && matches!(decode(&out), Ok(Value::Number(ref n)) if n.text() == t.as_slice())
            }
            None => !want,
        };
        let want_number = rfc8259_number(&t);
        let ok_number = match Number::parse(&t) {
            Some(n) => {
                let out = Json::number(n).to_bytes();
                want_number && out == t && matches!(decode(&out), Ok(Value::Number(ref n)) if n.text() == t.as_slice())
            }
            None => !want_number,
        };
        let ok = ok_decimal && ok_number;
        if !ok {
            c.truth(&format!("grammar agrees on {:?}", text), false);
        } else {
            agree += 1;
        }
    }
    c.run += agree;

    // Random decimals with up to 40 digits each side (at most 82 bytes, under the bound):
    // written byte for byte.
    let mut r = Rng(20261219);
    for _ in 0..20000 {
        let mut t = String::new();
        if r.next() % 2 == 0 {
            t.push('-');
        }
        let whole = 1 + (r.next() % 40) as usize;
        let first = r.next() % 10;
        t.push_str(&first.to_string());
        if first != 0 {
            for _ in 1..whole {
                t.push_str(&(r.next() % 10).to_string());
            }
        }
        let frac = (r.next() % 41) as usize;
        if frac > 0 {
            t.push('.');
            for _ in 0..frac {
                t.push_str(&(r.next() % 10).to_string());
            }
        }
        c.text("random decimal written exactly", &decimal(&t), &t);
    }

    println!("json_number_check: {} checks, {} failed", c.run, c.failed);
    if c.failed > 0 {
        std::process::exit(1);
    }
}
