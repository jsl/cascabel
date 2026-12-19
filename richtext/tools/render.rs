//! `richtext_render FILE [html|plain|events]`: renders each document of FILE (documents are
//! separated by the bytes 0x01 0x02 0x03) with `Policy::document()` at the hard limits, and
//! prints the results separated the same way. Used by scripts/differential.py and
//! scripts/fuzz.py; not part of the crate.

use cascabel_richtext::{plain_text, to_html, Policy, HARD_MAX_INPUT, HARD_MAX_NODES, MAX_DEPTH};

const SEP: &[u8] = &[1, 2, 3];

fn split(data: &[u8]) -> Vec<&[u8]> {
    let mut out = Vec::new();
    let mut start = 0;
    let mut i = 0;
    while i + 3 <= data.len() {
        if &data[i..i + 3] == SEP {
            out.push(&data[start..i]);
            i += 3;
            start = i;
        } else {
            i += 1;
        }
    }
    out.push(&data[start..]);
    out
}

fn main() {
    let path = match std::env::args().nth(1) {
        Some(p) => p,
        None => {
            println!("usage: richtext_render FILE [html|plain|comment]");
            std::process::exit(2);
        }
    };
    let mode = std::env::args().nth(2).unwrap_or_else(|| String::from("html"));
    let data = std::fs::read(&path).unwrap_or_default();
    let policy = if mode == "comment" {
        Policy::comment()
    } else {
        Policy::document().with_limits(HARD_MAX_INPUT, HARD_MAX_NODES, MAX_DEPTH).ok().unwrap()
    };
    let mut out: Vec<u8> = Vec::new();
    let mut first = true;
    for doc in split(&data) {
        if !first {
            out.extend_from_slice(SEP);
        }
        first = false;
        if mode == "plain" {
            match plain_text(&policy, doc) {
                Ok(t) => out.extend_from_slice(&t),
                Err(e) => out.extend_from_slice(e.code().as_bytes()),
            }
        } else {
            match to_html(&policy, doc) {
                Ok(h) => out.extend_from_slice(h.as_bytes()),
                Err(e) => out.extend_from_slice(e.code().as_bytes()),
            }
        }
    }
    let text = String::from_utf8_lossy(&out);
    print!("{}", text);
}
