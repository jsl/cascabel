// Short-input latency and peak memory of the caseless matching functions, with the same input,
// timing and output as bench_short_new.rs (summary line, then the raw per-call samples).
//
// Usage: unicode_bench_short_caseless MODE REPS BATCH < items.txt
//   MODE: read | timer | nfkc_casefold (the existing nfkc_then_casefold, for comparison)
//         | default_key | canonical_key | compatibility_key | bounded_canonical_key
//         | bounded_compatibility_key | default_match_self | canonical_match_self
//         | compatibility_match_self | canonical_match_next | compatibility_match_next
//         and, built with the feature nfkc_casefold (this crate's and the library's),
//         identifier_key | identifier_match_self
//   *_key modes return the key's length; *_match_self match each item with a separate copy of
//   itself (equal keys: the whole work); *_match_next match each item with the next item (mostly
//   unequal, so the scalar-count test usually decides without building keys). The bounded modes
//   use the FORM limits of bench_short_new.rs; a refusal stops the benchmark.
use cascabel_unicode::{
    bounded_caseless_key, canonical_caseless_key, canonical_caseless_match, compatibility_caseless_key,
    compatibility_caseless_match, default_caseless_key, default_caseless_match, nfkc_then_casefold, CaselessMatch,
    Limits,
};
#[cfg(feature = "nfkc_casefold")]
use cascabel_unicode::{identifier_caseless_key, identifier_caseless_match};
use std::hint::black_box;
use std::io::{Read, Write};
use std::time::Instant;

const FORM: Limits = Limits {
    max_input_bytes: 1024,
    max_output_bytes: 4096,
};

#[cfg(feature = "nfkc_casefold")]
fn identifier(mode: &str, item: &str, copy: &str) -> usize {
    if mode == "identifier_key" {
        identifier_caseless_key(item).len()
    } else if mode == "identifier_match_self" {
        identifier_caseless_match(item, copy) as usize
    } else {
        panic!("unknown mode")
    }
}

#[cfg(not(feature = "nfkc_casefold"))]
fn identifier(_mode: &str, _item: &str, _copy: &str) -> usize {
    panic!("unknown mode (identifier modes need the feature nfkc_casefold)")
}

fn call(mode: &str, item: &str, copy: &str, next: &str) -> usize {
    if mode == "timer" {
        0
    } else if mode == "nfkc_casefold" {
        nfkc_then_casefold(item).len()
    } else if mode == "default_key" {
        default_caseless_key(item).len()
    } else if mode == "canonical_key" {
        canonical_caseless_key(item).len()
    } else if mode == "compatibility_key" {
        compatibility_caseless_key(item).len()
    } else if mode == "bounded_canonical_key" {
        bounded_caseless_key(CaselessMatch::Canonical, item, FORM).unwrap().len()
    } else if mode == "bounded_compatibility_key" {
        bounded_caseless_key(CaselessMatch::Compatibility, item, FORM).unwrap().len()
    } else if mode == "default_match_self" {
        default_caseless_match(item, copy) as usize
    } else if mode == "canonical_match_self" {
        canonical_caseless_match(item, copy) as usize
    } else if mode == "compatibility_match_self" {
        compatibility_caseless_match(item, copy) as usize
    } else if mode == "canonical_match_next" {
        canonical_caseless_match(item, next) as usize
    } else if mode == "compatibility_match_next" {
        compatibility_caseless_match(item, next) as usize
    } else {
        identifier(mode, item, copy)
    }
}

// This process's own peak resident set (VmHWM in /proc/self/status, KiB), or 0 if unavailable.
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
    let reps: usize = args[2].parse().unwrap();
    let batch: usize = args[3].parse().unwrap();
    let mut input = String::new();
    std::io::stdin().read_to_string(&mut input).unwrap();
    let items: Vec<&str> = input.split('\n').filter(|s| !s.is_empty()).collect();
    let copies: Vec<String> = items.iter().map(|s| s.to_string()).collect();
    let mut out = 0usize;
    let mut samples: Vec<u128> = Vec::with_capacity(items.len() * reps);
    if mode != "read" {
        for (i, item) in items.iter().enumerate() {
            out += black_box(call(&mode, black_box(item), &copies[i], items[(i + 1) % items.len()]));
        }
        for _ in 0..reps {
            for (i, item) in items.iter().enumerate() {
                let next = items[(i + 1) % items.len()];
                let start = Instant::now();
                for _ in 0..batch {
                    black_box(call(&mode, black_box(item), &copies[i], next));
                }
                samples.push(start.elapsed().as_nanos() / batch as u128);
            }
        }
    } else {
        samples.push(0);
    }
    let raw = samples.clone();
    samples.sort_unstable();
    let mut text = format!("{} {} {} {} {} {} {} {} {} {} {}\n", mode, items.len(), reps, batch,
                           if mode == "read" { 0 } else { samples.len() }, out, percentile(&samples, 50),
                           percentile(&samples, 95), samples[0], samples[samples.len() - 1], peak_kib());
    if mode != "read" {
        for ns in raw.iter() {
            text.push_str(&format!("{}\n", ns));
        }
    }
    std::io::stdout().write_all(text.as_bytes()).unwrap();
}
