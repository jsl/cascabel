// Short-input latency benchmark and dump for the APIs added after the baseline (nfc, bounded,
// bounded_utf8). measure_short.py builds it only when the library exports `bounded`. Input,
// timing and output (summary line, then the raw samples) are the same as bench_short.rs:
//
// Usage: unicode_bench_short_new MODE REPS BATCH < items.txt
//   MODE: read | timer | nfc | bounded_nfc | bounded_nfkc | bounded_nfkc_casefold | bounded_casefold
//         | bounded_utf8_nfkc
//   The bounded modes use one fixed form-field limit for every item, FORM below; every corpus
//   item fits it, and a refusal stops the benchmark.
//
// Usage: unicode_bench_short_new dump < items.txt > dump.bin
//   Records as in bench_short.rs, for nfc and for bounded (FORM limits) with each Transform and
//   bounded_utf8 with Nfkc. measure_short.py checks each bounded record against the unbounded
//   function of the same name and nfc against CPython.
use cascabel_unicode::{bounded, bounded_utf8, nfc, Limits, Transform};
use std::hint::black_box;
use std::io::{Read, Write};
use std::time::Instant;

const FORM: Limits = Limits {
    max_input_bytes: 1024,
    max_output_bytes: 4096,
};

fn call(mode: &str, item: &str) -> usize {
    if mode == "timer" {
        0
    } else if mode == "nfc" {
        nfc(item).len()
    } else if mode == "bounded_nfc" {
        bounded(Transform::Nfc, item, FORM).unwrap().len()
    } else if mode == "bounded_nfkc" {
        bounded(Transform::Nfkc, item, FORM).unwrap().len()
    } else if mode == "bounded_nfkc_casefold" {
        bounded(Transform::NfkcThenCasefold, item, FORM).unwrap().len()
    } else if mode == "bounded_casefold" {
        bounded(Transform::Casefold, item, FORM).unwrap().len()
    } else if mode == "bounded_utf8_nfkc" {
        bounded_utf8(Transform::Nfkc, item.as_bytes(), FORM).unwrap().len()
    } else {
        panic!("unknown mode")
    }
}

fn record(out: &mut Vec<u8>, index: usize, name: &str, bytes: &[u8]) {
    out.extend_from_slice(format!("{} {} {}\n", index, name, bytes.len()).as_bytes());
    out.extend_from_slice(bytes);
    out.push(b'\n');
}

fn dump(items: &[&str]) {
    let mut out = Vec::new();
    for (i, item) in items.iter().enumerate() {
        record(&mut out, i, "nfc", nfc(item).as_bytes());
        record(&mut out, i, "bounded_nfc", bounded(Transform::Nfc, item, FORM).unwrap().as_bytes());
        record(&mut out, i, "bounded_nfkc", bounded(Transform::Nfkc, item, FORM).unwrap().as_bytes());
        record(&mut out, i, "bounded_nfkc_then_casefold",
               bounded(Transform::NfkcThenCasefold, item, FORM).unwrap().as_bytes());
        record(&mut out, i, "bounded_casefold", bounded(Transform::Casefold, item, FORM).unwrap().as_bytes());
        record(&mut out, i, "bounded_utf8_nfkc", bounded_utf8(Transform::Nfkc, item.as_bytes(), FORM).unwrap().as_bytes());
    }
    std::io::stdout().write_all(&out).unwrap();
}

// This process's own peak resident set (VmHWM in /proc/self/status, KiB), or 0 where that file
// is missing. Unlike the ru_maxrss a parent reads, it starts at zero at exec, so it does not
// include the peak of the process that started this one.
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
    let items: Vec<&str> = input.split('\n').filter(|s| !s.is_empty()).collect();
    if mode == "dump" {
        dump(&items);
        return;
    }
    let reps: usize = args[2].parse().unwrap();
    let batch: usize = args[3].parse().unwrap();
    let mut out = 0usize;
    let mut samples: Vec<u128> = Vec::with_capacity(items.len() * reps);
    if mode != "read" {
        for item in items.iter() {
            out += black_box(call(&mode, black_box(item)));
        }
        for _ in 0..reps {
            for item in items.iter() {
                let start = Instant::now();
                for _ in 0..batch {
                    black_box(call(&mode, black_box(item)));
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
