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
