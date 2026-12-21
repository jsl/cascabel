// Benchmark for the APIs added after the baseline (nfc, bounded, bounded_utf8). measure.py
// builds it only when the library has them. Prints the same line as bench.rs:
//   MODE BYTES_IN REPS OUTPUT_BYTES NANOS
// Usage: unicode_bench_new MODE REPS < corpus.txt
//   MODE: read | nfc | bounded_nfc | bounded_nfkc | bounded_nfkc_casefold | bounded_casefold
//         | bounded_utf8_nfkc | bounded_nfkc_refuse
// The bounded modes pass max_input_bytes = the input length (the exact limit) and
// max_output_bytes = usize::MAX, so they measure the cost of the bounded path when it succeeds.
// `bounded_nfkc_refuse` passes max_output_bytes = 0: every non-empty input is refused when its
// decomposed scalars are counted, before the scratch or the output is allocated, so its peak RSS
// should stay at the floor.
use cascabel_unicode::{bounded, bounded_utf8, nfc, BoundedError, Limits, Transform};
use std::io::Read;
use std::time::Instant;

fn main() {
    let args: Vec<String> = std::env::args().collect();
    let mode = args[1].clone();
    let reps: usize = args[2].parse().unwrap();
    let mut text = String::new();
    std::io::stdin().read_to_string(&mut text).unwrap();
    let exact = Limits {
        max_input_bytes: text.len(),
        max_output_bytes: usize::MAX,
    };
    let start = Instant::now();
    let mut out = 0usize;
    for _ in 0..reps {
        out += if mode == "read" {
            text.len()
        } else if mode == "nfc" {
            nfc(&text).len()
        } else if mode == "bounded_nfc" {
            bounded(Transform::Nfc, &text, exact).unwrap().len()
        } else if mode == "bounded_nfkc" {
            bounded(Transform::Nfkc, &text, exact).unwrap().len()
        } else if mode == "bounded_nfkc_casefold" {
            bounded(Transform::NfkcThenCasefold, &text, exact).unwrap().len()
        } else if mode == "bounded_casefold" {
            bounded(Transform::Casefold, &text, exact).unwrap().len()
        } else if mode == "bounded_utf8_nfkc" {
            bounded_utf8(Transform::Nfkc, text.as_bytes(), exact).unwrap().len()
        } else if mode == "bounded_nfkc_refuse" {
            let refused = Limits {
                max_input_bytes: text.len(),
                max_output_bytes: 0,
            };
            match bounded(Transform::Nfkc, &text, refused) {
                Err(BoundedError::OutputTooLong) => 0,
                Ok(s) => s.len(),
                Err(_) => panic!("unexpected refusal"),
            }
        } else {
            panic!("unknown mode")
        };
    }
    let nanos = start.elapsed().as_nanos();
    println!("{} {} {} {} {}", mode, text.len(), reps, out, nanos);
}
