// Paired (A/B) latency, peak memory and byte-parity benchmark for the Unicode adapter, driven by
// ab.py. The old-API modes build against every tree, including the original adapter; with the
// feature `new_api` (ab.py sets it for a tree whose library has `bounded`) the modes of the APIs
// added later are built too.
//
// Usage: unicode_ab MODE REPS SHAPE < input
//   SHAPE: `items` (one item per line, as short_corpus.py writes them) or `whole` (the whole
//   input is one item, for the MiB-scale corpora of corpus.py).
//   Every item is called once untimed, then REPS passes over all items; each call on each item is
//   one sample (integer nanoseconds, freeing the result included). Prints one summary line
//     MODE ITEMS REPS SAMPLES OUT P50_NS P95_NS MIN_NS MAX_NS HWM_KIB
//   then every sample on its own line. OUT is the sum of the output lengths of one pass. P50 and
//   P95 are nearest-rank percentiles. HWM_KIB is this process's own peak resident set (VmHWM),
//   read after the timing; 0 where /proc/self/status is missing. `read` times nothing.
//
// Usage: unicode_ab dump SHAPE < input > dump.bin
//   For every item i and every function f this build has, a record "i f LEN\n" LEN bytes "\n";
//   a refusal is written as its error name. Two dumps are byte-identical exactly when every
//   function gives the same bytes (and the same refusals) on every item.
use cascabel_unicode::{
    casefold, checked_nfkc, checked_nfkc_then_casefold, is_other, is_python_whitespace, nfkc, nfkc_then_casefold,
};
#[cfg(feature = "new_api")]
use cascabel_unicode::{
    bounded, bounded_caseless_key, bounded_utf8, canonical_caseless_key, compatibility_caseless_key,
    decimal_digit_value, nfc, nfd, nfkd, BoundedError, CaselessMatch, Limits, Transform,
};
use std::hint::black_box;
use std::io::{Read, Write};
use std::time::Instant;

fn old_call(mode: &str, item: &str) -> Option<usize> {
    Some(if mode == "timer" {
        0
    } else if mode == "nfkc" {
        nfkc(item).len()
    } else if mode == "nfkc_casefold" {
        nfkc_then_casefold(item).len()
    } else if mode == "casefold" {
        casefold(item).len()
    } else if mode == "checked_nfkc" {
        checked_nfkc(item, item.len()).unwrap().len()
    } else if mode == "is_other" {
        item.chars().filter(|&c| is_other(c)).count()
    } else {
        return None;
    })
}

// The limits of a successful bounded call: the input's length and no output limit.
#[cfg(feature = "new_api")]
fn exact(item: &str) -> Limits {
    Limits { max_input_bytes: item.len(), max_output_bytes: usize::MAX }
}

#[cfg(feature = "new_api")]
fn new_call(mode: &str, item: &str) -> Option<usize> {
    Some(if mode == "nfc" {
        nfc(item).len()
    } else if mode == "nfd" {
        nfd(item).len()
    } else if mode == "nfkd" {
        nfkd(item).len()
    } else if mode == "bounded_nfc" {
        bounded(Transform::Nfc, item, exact(item)).unwrap().len()
    } else if mode == "bounded_nfkc" {
        bounded(Transform::Nfkc, item, exact(item)).unwrap().len()
    } else if mode == "bounded_nfkc_casefold" {
        bounded(Transform::NfkcThenCasefold, item, exact(item)).unwrap().len()
    } else if mode == "bounded_utf8_nfkc" {
        bounded_utf8(Transform::Nfkc, item.as_bytes(), exact(item)).unwrap().len()
    } else if mode == "bounded_nfkc_refuse" {
        // Refused when D is counted, before the scratch exists (an empty item fits).
        let limits = Limits { max_input_bytes: item.len(), max_output_bytes: 0 };
        match bounded(Transform::Nfkc, item, limits) {
            Err(BoundedError::OutputTooLong) => 0,
            Ok(s) if s.is_empty() => 0,
            _ => panic!("expected a refusal"),
        }
    } else if mode == "canonical_key" {
        canonical_caseless_key(item).len()
    } else if mode == "compatibility_key" {
        compatibility_caseless_key(item).len()
    } else if mode == "decimal_digit" {
        item.chars().filter(|&c| decimal_digit_value(c).is_some()).count()
    } else {
        return None;
    })
}

#[cfg(not(feature = "new_api"))]
fn new_call(_mode: &str, _item: &str) -> Option<usize> {
    None
}

fn call(mode: &str, item: &str) -> usize {
    match old_call(mode, item) {
        Some(n) => n,
        None => new_call(mode, item).expect("unknown mode for this build"),
    }
}

fn record(out: &mut Vec<u8>, index: usize, name: &str, bytes: &[u8]) {
    out.extend_from_slice(format!("{} {} {}\n", index, name, bytes.len()).as_bytes());
    out.extend_from_slice(bytes);
    out.push(b'\n');
}

fn checked_bytes(result: Result<String, cascabel_unicode::InputTooLarge>) -> Vec<u8> {
    match result {
        Ok(s) => s.into_bytes(),
        Err(_) => b"InputTooLarge".to_vec(),
    }
}

fn flags(item: &str, f: fn(char) -> bool) -> Vec<u8> {
    item.chars().map(|c| if f(c) { b'1' } else { b'0' }).collect()
}

fn old_dump(out: &mut Vec<u8>, i: usize, item: &str) {
    record(out, i, "nfkc", nfkc(item).as_bytes());
    record(out, i, "nfkc_then_casefold", nfkc_then_casefold(item).as_bytes());
    record(out, i, "casefold", casefold(item).as_bytes());
    record(out, i, "checked_nfkc", &checked_bytes(checked_nfkc(item, item.len())));
    record(out, i, "checked_nfkc_then_casefold", &checked_bytes(checked_nfkc_then_casefold(item, item.len())));
    if !item.is_empty() {
        record(out, i, "checked_nfkc_under", &checked_bytes(checked_nfkc(item, item.len() - 1)));
    }
    record(out, i, "is_other", &flags(item, is_other));
    record(out, i, "is_python_whitespace", &flags(item, is_python_whitespace));
}

#[cfg(feature = "new_api")]
fn bounded_bytes(result: Result<String, BoundedError>) -> Vec<u8> {
    match result {
        Ok(s) => s.into_bytes(),
        Err(e) => format!("{:?}", e).into_bytes(),
    }
}

#[cfg(feature = "new_api")]
fn new_dump(out: &mut Vec<u8>, i: usize, item: &str) {
    record(out, i, "nfc", nfc(item).as_bytes());
    record(out, i, "nfd", nfd(item).as_bytes());
    record(out, i, "nfkd", nfkd(item).as_bytes());
    let digits: Vec<u8> = item.chars().map(|c| decimal_digit_value(c).map_or(b'-', |d| b'0' + d)).collect();
    record(out, i, "decimal_digit_value", &digits);
    record(out, i, "canonical_caseless_key", canonical_caseless_key(item).as_bytes());
    record(out, i, "compatibility_caseless_key", compatibility_caseless_key(item).as_bytes());
    let transforms = [
        ("nfc", Transform::Nfc),
        ("nfkc", Transform::Nfkc),
        ("nfkc_then_casefold", Transform::NfkcThenCasefold),
        ("casefold", Transform::Casefold),
    ];
    for (name, t) in transforms.iter() {
        let full = bounded(*t, item, exact(item));
        record(out, i, &format!("bounded_{}", name), &bounded_bytes(full.clone()));
        let len = full.map(|s| s.len()).unwrap_or(0);
        // The output limit at the output's length, one under it, at a quarter of it (refused
        // early, when the count D is above four times the limit, or later) and at zero.
        for (tag, max) in [("at", len), ("under", len.saturating_sub(1)), ("quarter", len / 4), ("zero", 0)] {
            let limits = Limits { max_input_bytes: item.len(), max_output_bytes: max };
            record(out, i, &format!("bounded_{}_{}", name, tag), &bounded_bytes(bounded(*t, item, limits)));
        }
        let short = Limits { max_input_bytes: item.len().saturating_sub(1), max_output_bytes: usize::MAX };
        record(out, i, &format!("bounded_{}_input_under", name), &bounded_bytes(bounded(*t, item, short)));
        record(out, i, &format!("bounded_utf8_{}", name), &bounded_bytes(bounded_utf8(*t, item.as_bytes(), exact(item))));
    }
    for (name, kind) in [("default", CaselessMatch::Default), ("canonical", CaselessMatch::Canonical),
                         ("compatibility", CaselessMatch::Compatibility)] {
        let full = bounded_caseless_key(kind, item, exact(item));
        let len = full.as_ref().map(|s| s.len()).unwrap_or(0);
        record(out, i, &format!("bounded_caseless_key_{}", name), &bounded_bytes(full));
        let under = Limits { max_input_bytes: item.len(), max_output_bytes: len.saturating_sub(1) };
        record(out, i, &format!("bounded_caseless_key_{}_under", name),
               &bounded_bytes(bounded_caseless_key(kind, item, under)));
    }
}

#[cfg(not(feature = "new_api"))]
fn new_dump(_out: &mut Vec<u8>, _i: usize, _item: &str) {}

// This process's own peak resident set (VmHWM in /proc/self/status, KiB), or 0 where that file
// is missing. It starts at zero at exec, so it does not include the process that started this one.
fn peak_kib() -> u64 {
    let status = std::fs::read_to_string("/proc/self/status").unwrap_or_default();
    for line in status.lines() {
        if let Some(rest) = line.strip_prefix("VmHWM:") {
            return rest.trim().trim_end_matches("kB").trim().parse().unwrap_or(0);
        }
    }
    0
}

fn percentile(sorted: &[u128], p: usize) -> u128 {
    // Nearest rank: the smallest sample with at least p% of the samples at or below it.
    let rank = (sorted.len() * p + 99) / 100;
    sorted[if rank == 0 { 0 } else { rank - 1 }]
}

fn main() {
    let args: Vec<String> = std::env::args().collect();
    let mode = args[1].clone();
    let mut input = String::new();
    std::io::stdin().read_to_string(&mut input).unwrap();
    let shape = if mode == "dump" { args[2].clone() } else { args[3].clone() };
    let items: Vec<&str> = if shape == "whole" {
        vec![input.as_str()]
    } else {
        input.split('\n').filter(|s| !s.is_empty()).collect()
    };
    if mode == "dump" {
        let mut out = Vec::new();
        for (i, item) in items.iter().enumerate() {
            old_dump(&mut out, i, item);
            new_dump(&mut out, i, item);
        }
        std::io::stdout().write_all(&out).unwrap();
        return;
    }
    let reps: usize = args[2].parse().unwrap();
    let mut out = 0usize;
    let mut samples: Vec<u128> = Vec::with_capacity(items.len() * reps + 1);
    if mode != "read" {
        for item in items.iter() {
            out += black_box(call(&mode, black_box(item)));
        }
        for _ in 0..reps {
            for item in items.iter() {
                let start = Instant::now();
                black_box(call(&mode, black_box(item)));
                samples.push(start.elapsed().as_nanos());
            }
        }
    } else {
        samples.push(0);
    }
    let raw = samples.clone();
    samples.sort_unstable();
    let mut text = format!("{} {} {} {} {} {} {} {} {} {}\n", mode, items.len(), reps,
                           if mode == "read" { 0 } else { samples.len() }, out, percentile(&samples, 50),
                           percentile(&samples, 95), samples[0], samples[samples.len() - 1], peak_kib());
    if mode != "read" {
        for ns in raw.iter() {
            text.push_str(&format!("{}\n", ns));
        }
    }
    std::io::stdout().write_all(text.as_bytes()).unwrap();
}
