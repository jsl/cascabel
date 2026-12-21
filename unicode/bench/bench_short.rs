// Short-input latency benchmark and parity dump for the Unicode adapter. Uses only APIs present
// at the baseline, so the same file measures the old and the new library.
//
// Input (stdin): one corpus item per line ('\n' separated, no item contains '\n'), as written by
// short_corpus.py.
//
// Usage: unicode_bench_short MODE REPS BATCH < items.txt
//   MODE: read | timer | nfkc | nfkc_casefold | casefold | checked_nfkc | checked_nfkc_casefold
//         | is_other | is_python_whitespace
//   Prints one summary line, then (except for `read`) every sample on its own line, in the
//   order taken (pass by pass, item by item, so sample k belongs to item k mod ITEMS):
//     MODE ITEMS REPS BATCH SAMPLES OUT P50_NS P95_NS MIN_NS MAX_NS HWM_KIB
//   Every item is called once untimed (warm-up), then REPS passes over all items. In each pass,
//   each item gives one sample: the time of BATCH consecutive calls on that item, divided by
//   BATCH (integer nanoseconds). SAMPLES = ITEMS x REPS. P50 and P95 are nearest-rank
//   percentiles of all samples. A timed call includes freeing its result. OUT is the sum of the
//   output byte lengths of one pass (for is_other and is_python_whitespace: the number of
//   scalars with the property). `read` times nothing (its peak RSS is the floor); `timer` times
//   an empty region, which is the clock's own cost per sample. HWM_KIB is this process's own
//   peak resident set (VmHWM), read after the timing; 0 where /proc/self/status is missing.
//   is_other and is_python_whitespace are per-scalar functions; one call here applies them to
//   every scalar of the item.
//
// Usage: unicode_bench_short dump < items.txt > dump.bin
//   Writes, for every item i and every old-API function f, a record
//     "i f LEN\n" LEN bytes "\n"
//   with f in nfkc, nfkc_then_casefold, casefold, checked_nfkc (limit = item length, then one
//   byte under it), checked_nfkc_then_casefold (the same two limits), is_other and
//   is_python_whitespace (one '0' or '1' per scalar). A refusal is written as the bytes "Err".
//   Two dumps are byte-identical exactly when every function gives the same bytes on every item.
use cascabel_unicode::{
    casefold, checked_nfkc, checked_nfkc_then_casefold, is_other, is_python_whitespace, nfkc, nfkc_then_casefold,
};
use std::hint::black_box;
use std::io::{Read, Write};
use std::time::Instant;

fn call(mode: &str, item: &str) -> usize {
    if mode == "timer" {
        0
    } else if mode == "nfkc" {
        nfkc(item).len()
    } else if mode == "nfkc_casefold" {
        nfkc_then_casefold(item).len()
    } else if mode == "casefold" {
        casefold(item).len()
    } else if mode == "checked_nfkc" {
        checked_nfkc(item, item.len()).unwrap().len()
    } else if mode == "checked_nfkc_casefold" {
        checked_nfkc_then_casefold(item, item.len()).unwrap().len()
    } else if mode == "is_other" {
        item.chars().filter(|&c| is_other(c)).count()
    } else if mode == "is_python_whitespace" {
        item.chars().filter(|&c| is_python_whitespace(c)).count()
    } else {
        panic!("unknown mode")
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
        Err(_) => b"Err".to_vec(),
    }
}

fn dump(items: &[&str]) {
    let mut out = Vec::new();
    for (i, item) in items.iter().enumerate() {
        record(&mut out, i, "nfkc", nfkc(item).as_bytes());
        record(&mut out, i, "nfkc_then_casefold", nfkc_then_casefold(item).as_bytes());
        record(&mut out, i, "casefold", casefold(item).as_bytes());
        record(&mut out, i, "checked_nfkc", &checked_bytes(checked_nfkc(item, item.len())));
        record(&mut out, i, "checked_nfkc_then_casefold", &checked_bytes(checked_nfkc_then_casefold(item, item.len())));
        if !item.is_empty() {
            record(&mut out, i, "checked_nfkc_under", &checked_bytes(checked_nfkc(item, item.len() - 1)));
            record(&mut out, i, "checked_nfkc_then_casefold_under",
                   &checked_bytes(checked_nfkc_then_casefold(item, item.len() - 1)));
        }
        let other: Vec<u8> = item.chars().map(|c| if is_other(c) { b'1' } else { b'0' }).collect();
        record(&mut out, i, "is_other", &other);
        let space: Vec<u8> = item.chars().map(|c| if is_python_whitespace(c) { b'1' } else { b'0' }).collect();
        record(&mut out, i, "is_python_whitespace", &space);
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
