//! cascabel_crypto_shell: the review side of cascabel_crypto (Rust dialect).
//!
//! `describe_json` renders an app's key declarations as JSON with cascabel_json's encoder, for
//! tooling; `describe` gives the Markdown table and the JSON together. Names and settings only,
//! never a key. `review` adds the check: it returns the first problem with its stable code.

use cascabel_crypto::{check, describe_markdown, KeyRow, Source};
use cascabel_json::{dispose, encode, Json, Member};

fn text(s: &str) -> Json {
    Json::Str(s.as_bytes().to_vec())
}

fn member(key: &str, value: Json) -> Member {
    Member { key: key.as_bytes().to_vec(), value }
}

/// `{"keys":[{"name":..,"purpose":..,"algorithm":..,"source":{"setting":..}|"fresh","key_form":..}]}`.
pub fn describe_json(rows: &[KeyRow]) -> Vec<u8> {
    let mut items: Vec<Json> = Vec::new();
    for r in rows {
        let source = match r.source {
            Source::Setting(s) => Json::Object(vec![member("setting", text(s))]),
            Source::Fresh => text("fresh"),
        };
        items.push(Json::Object(vec![
            member("name", text(r.name)),
            member("purpose", text(r.purpose.name())),
            member("algorithm", text(r.purpose.algorithm())),
            member("source", source),
            member("key_form", text(r.purpose.key_form())),
        ]));
    }
    let doc = Json::Object(vec![member("keys", Json::Array(items))]);
    let out = encode(&doc);
    dispose(doc);
    out
}

/// The Markdown table and the JSON, for a `--review` page.
pub fn describe(rows: &[KeyRow]) -> (String, String) {
    let md = String::from_utf8(describe_markdown(rows)).unwrap_or_default();
    let json = String::from_utf8(describe_json(rows)).unwrap_or_default();
    (md, json)
}

/// `Ok` with the table, or the first problem as `code: name` (e.g.
/// `crypto.duplicate_declaration: session cookie`), for start-up and for CI.
pub fn review(rows: &[KeyRow]) -> Result<String, String> {
    match check(rows) {
        Ok(()) => Ok(describe(rows).0),
        Err((e, name)) => Err(format!("{}: {}", e.code(), name)),
    }
}
