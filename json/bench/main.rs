// Throughput benchmark for cascabel_json, in Rattle's Rust dialect (also plain Rust, so the
// rustc proxy builds the same file). Not part of the crate.
//
//   bench            decode + dispose, and encode, of a ~1 MB document, best of several runs
//   bench rejected   decode 1 000 000 malformed nested inputs (every one fails with frames
//                    open), to watch memory: a leak on the error path shows as growing RSS

use cascabel_json::{decode_with, dispose, encode, Limits};
use std::time::Instant;

fn document() -> Vec<u8> {
    // An array of objects that mix every kind of value, up to just under 1 MiB.
    let mut out: Vec<u8> = Vec::new();
    out.push(b'[');
    let mut i: u64 = 0;
    while out.len() < 1_000_000 {
        if i > 0 {
            out.push(b',');
        }
        let item = format!(
            "{{\"id\":{},\"name\":\"user \\u00e9{} \\\"q\\\"\",\"score\":-{}.25e3,\"tags\":[\"a\",\"b\",null,true,false],\"nested\":{{\"k\":[{},[{}]]}}}}",
            i, i, i % 977, i * 3, i % 13
        );
        out.extend_from_slice(item.as_bytes());
        i += 1;
    }
    out.push(b']');
    out
}

fn bench() {
    let input = document();
    let limits = Limits::new().with_max_input(4 * 1024 * 1024);
    let mut best_decode = u128::MAX;
    let mut best_encode = u128::MAX;
    let mut encoded_len = 0;
    let mut run = 0;
    while run < 20 {
        let start = Instant::now();
        let value = match decode_with(&input, limits) {
            Ok(v) => v,
            Err(e) => panic!("benchmark document refused: {} at {}", e.kind.name(), e.offset),
        };
        let decoded = start.elapsed().as_micros();
        let start = Instant::now();
        let text = encode(&value);
        let encoded = start.elapsed().as_micros();
        encoded_len = text.len();
        dispose(value);
        if decoded < best_decode {
            best_decode = decoded;
        }
        if encoded < best_encode {
            best_encode = encoded;
        }
        run += 1;
    }
    let mb = input.len() as f64 / 1_000_000.0;
    println!("document: {} bytes, re-encoded {} bytes", input.len(), encoded_len);
    println!("decode+dispose: best {} us = {:.1} MB/s", best_decode, mb / (best_decode as f64 / 1e6));
    println!("encode:         best {} us = {:.1} MB/s", best_encode, mb / (best_encode as f64 / 1e6));
}

fn rejected() {
    let input: &[u8] = b"[{\"a\":[{\"b\":[1,2,{\"c\":\"xyz\",\"d\":[[[[[[[[[\"long string value\",}";
    let limits = Limits::new();
    let mut failures: u64 = 0;
    let start = Instant::now();
    let mut n = 0;
    while n < 1_000_000 {
        match decode_with(input, limits) {
            Ok(v) => dispose(v),
            Err(_) => failures += 1,
        }
        n += 1;
    }
    println!("rejected: {} of 1000000 failed as expected, {} ms", failures, start.elapsed().as_millis());
}

fn main() {
    let args: Vec<String> = std::env::args().collect();
    if args.len() > 1 && args[1] == "rejected" {
        rejected();
    } else {
        bench();
    }
}
