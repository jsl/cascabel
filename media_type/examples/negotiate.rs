//! Small runnable example for `shed_media_type`: request `Content-Type` validation and
//! response `Accept` negotiation, including how a future router integrates without moving
//! route-level RPC or form policy into this library.

use shed_media_type::{select_header, Choice, ContentType, MediaType, Selection};

fn must_media_type(raw: &str) -> MediaType {
    match MediaType::parse(raw.as_bytes()) {
        Ok(mt) => mt,
        Err(e) => {
            println!("invalid media type {}: {}", raw, e.code());
            std::process::exit(1);
        }
    }
}

fn describe_selection(label: &str, accept: Option<&[u8]>, offers: &[MediaType], names: &[&str]) {
    match select_header(accept, offers) {
        Ok(Selection::Selected(Choice { index, quality })) => {
            println!("{}: selected {} (index {}, q={}/1000)", label, names[index], index, quality.thousandths());
        }
        Ok(Selection::NotAcceptable) => println!("{}: 406 Not Acceptable", label),
        Ok(Selection::NoOffers) => println!("{}: no offers", label),
        Err(e) => println!("{}: 400 Bad Request ({})", label, e.code()),
    }
}

fn main() {
    // 1. Request Content-Type parsing (distinct from Accept).
    for raw in [
        "application/json; charset=utf-8",
        "application/x-www-form-urlencoded; charset=utf-8",
        "multipart/form-data; boundary=\"---cascabel-form\"",
        "Application/Vnd.Cascabel.Record; charset=binary",
        "application/json; version=2",
    ] {
        match ContentType::parse(raw.as_bytes()) {
            Ok(ct) => {
                let t = String::from_utf8_lossy(ct.type_name());
                let s = String::from_utf8_lossy(ct.subtype());
                println!("Content-Type `{}` -> {}/{}", raw, t, s);
            }
            Err(e) => println!("Content-Type `{}` -> rejected ({})", raw, e.code()),
        }
    }

    // 2. Response Accept negotiation over ordered server offers.
    let names = ["text/html", "application/json", "application/vnd.cascabel.record"];
    let offers = vec![
        must_media_type(names[0]),
        must_media_type(names[1]),
        must_media_type(names[2]),
    ];

    describe_selection("absent Accept", None, offers.as_slice(), &names);
    describe_selection("empty Accept", Some(b""), offers.as_slice(), &names);
    describe_selection(
        "browser Accept",
        Some(b"text/html,application/xhtml+xml,application/xml;q=0.9,*/*;q=0.8"),
        offers.as_slice(),
        &names,
    );
    describe_selection(
        "exclude json despite */*",
        Some(b"application/json;q=0, */*;q=1"),
        &offers[1..2],
        &names[1..2],
    );
    describe_selection(
        "binary RPC client",
        Some(b"application/vnd.cascabel.record, application/json;q=0.5"),
        offers.as_slice(),
        &names,
    );
    describe_selection(
        "unsupported Accept parameter",
        Some(b"text/html; level=1"),
        offers.as_slice(),
        &names,
    );
}
