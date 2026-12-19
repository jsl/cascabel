//! JSON. `Json` is the shell's small builder for responses (strings go through
//! `crate::pure::push_json_string`, whose contract equals the spec's escape).
//! Decoding is `cascabel_json`, the hardened plain-Rattle decoder in `json/`,
//! re-exported here (`Value`, `decode`, `Limits`, ...); `Cx::json` reads a
//! request body with it and `Response::json_value` writes a `Value` with its
//! iterative encoder. `Json::to_value` converts a builder value.
//!
//! An exact decimal (`24.0`, `0.10`) goes in as `Json::number` / `Json::decimal`:
//! a `Number` is RFC 8259 number text by construction (its field is private and
//! `Number::parse` is its only constructor from text), so the builder writes it
//! byte for byte and never through `f64`. See docs/json-numbers.md.

pub use cascabel_json::{decode, decode_with, dispose, encode, DuplicateKeys, ErrorKind, Limits, Member, Number};
/// A decoded JSON value (numbers kept as exact text).
pub type Value = cascabel_json::Json;
/// Why a decode failed: an `ErrorKind` and a byte offset.
pub type DecodeError = cascabel_json::Error;

#[derive(Clone)]
pub enum Json {
    Null,
    Bool(bool),
    Int(i64),
    UInt(u64),
    /// Non-finite floats are written as `null`, as JSON has no NaN.
    Float(f64),
    /// A number written as its exact text (`24.0`, `0.10`, `-1.5e3`), never through a
    /// float. Make one with `Json::decimal` (plain decimals only) or `Json::number` (any
    /// RFC 8259 number).
    Number(Number),
    Str(String),
    Array(Vec<Json>),
    /// Keys in the order given; duplicates are the caller's choice.
    Object(Vec<(String, Json)>),
}

impl Json {
    pub fn object() -> Json {
        Json::Object(Vec::new())
    }

    /// Adds a field to an object; on anything else it does nothing.
    pub fn field(mut self, key: &str, value: Json) -> Json {
        if let Json::Object(fields) = &mut self {
            fields.push((key.to_string(), value));
        }
        self
    }

    pub fn str(text: &str) -> Json {
        Json::Str(text.to_string())
    }

    /// A number written exactly as `n`'s text.
    pub fn number(n: Number) -> Json {
        Json::Number(n)
    }

    /// `text` written exactly as given, if it is a plain decimal: RFC 8259 number text with
    /// no exponent (`-? (0 | [1-9][0-9]*) (.[0-9]+)?`, such as `24.0`, `0.10`, `-3`) of at
    /// most `Json::MAX_DECIMAL_LEN` bytes. `None` for anything else: not a number (`.5`,
    /// `01`, `1.`, `+1`, `NaN`, ` 1`, empty), an exponent (`1e-7`, `-0e0`), or longer text.
    /// The bound keeps every accepted decimal below 10^100 in magnitude, so a client that
    /// reads numbers as IEEE doubles gets a finite value (RFC 8259 section 6). Never parsed
    /// into a float. Any other RFC 8259 number goes in through
    /// `Json::number(Number::parse(..)?)`.
    pub fn decimal(text: &str) -> Option<Json> {
        let bytes = text.as_bytes();
        if bytes.len() > Json::MAX_DECIMAL_LEN || bytes.iter().any(|b| *b == b'e' || *b == b'E') {
            return None;
        }
        match Number::parse(bytes) {
            Some(n) => Some(Json::Number(n)),
            None => None,
        }
    }

    /// The longest text `Json::decimal` accepts, in bytes.
    pub const MAX_DECIMAL_LEN: usize = 100;

    pub fn write_to(&self, out: &mut Vec<u8>) {
        match self {
            Json::Null => out.extend_from_slice(b"null"),
            Json::Bool(true) => out.extend_from_slice(b"true"),
            Json::Bool(false) => out.extend_from_slice(b"false"),
            Json::Int(n) => out.extend_from_slice(n.to_string().as_bytes()),
            Json::UInt(n) => out.extend_from_slice(n.to_string().as_bytes()),
            Json::Float(x) => {
                if x.is_finite() {
                    out.extend_from_slice(x.to_string().as_bytes());
                } else {
                    out.extend_from_slice(b"null");
                }
            }
            Json::Number(n) => out.extend_from_slice(n.text()),
            Json::Str(text) => crate::pure::push_json_string(out, text.as_bytes()),
            Json::Array(items) => {
                out.push(b'[');
                let mut first = true;
                for item in items.iter() {
                    if !first {
                        out.push(b',');
                    }
                    first = false;
                    item.write_to(out);
                }
                out.push(b']');
            }
            Json::Object(fields) => {
                out.push(b'{');
                let mut first = true;
                for (key, value) in fields.iter() {
                    if !first {
                        out.push(b',');
                    }
                    first = false;
                    crate::pure::push_json_string(out, key.as_bytes());
                    out.push(b':');
                    value.write_to(out);
                }
                out.push(b'}');
            }
        }
    }

    pub fn to_bytes(&self) -> Vec<u8> {
        let mut out = Vec::new();
        self.write_to(&mut out);
        out
    }

    pub fn to_json_string(&self) -> String {
        String::from_utf8_lossy(&self.to_bytes()).to_string()
    }

    /// The same value as a `cascabel_json` value, which `encode`s to the same
    /// bytes (`Number`s included, text unchanged) except for floats (written in Rust's shortest decimal form,
    /// non-finite as `null`). Recursive on depth, like `write_to`: for
    /// values built by the program, not for untrusted input.
    pub fn to_value(&self) -> Value {
        match self {
            Json::Null => Value::Null,
            Json::Bool(b) => Value::Bool(*b),
            Json::Int(n) => Value::Number(Number::from_i64(*n)),
            Json::UInt(n) => Value::Number(Number::from_u64(*n)),
            Json::Float(x) => {
                let parsed = if x.is_finite() { Number::parse(x.to_string().as_bytes()) } else { None };
                match parsed {
                    Some(n) => Value::Number(n),
                    None => Value::Null,
                }
            }
            Json::Number(n) => Value::Number(n.clone()),
            Json::Str(text) => Value::Str(text.as_bytes().to_vec()),
            Json::Array(items) => Value::Array(items.iter().map(|item| item.to_value()).collect()),
            Json::Object(fields) => Value::Object(
                fields.iter().map(|(key, value)| Member { key: key.as_bytes().to_vec(), value: value.to_value() }).collect(),
            ),
        }
    }
}

/// Shows the JSON text the value writes (`Number` has no `Debug` of its own).
impl core::fmt::Debug for Json {
    fn fmt(&self, f: &mut core::fmt::Formatter) -> core::fmt::Result {
        write!(f, "Json({})", self.to_json_string())
    }
}
