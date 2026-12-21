// Throughput benchmark for the Unicode adapter. Uses only APIs present at the baseline, so the
// same file measures the old and the new library. Prints one line:
//   MODE BYTES_IN REPS OUTPUT_BYTES NANOS
// Usage: unicode_bench MODE REPS < corpus.txt
//   MODE: read | nfkc | nfkc_casefold | casefold
// `read` only reads the input: its peak RSS is the floor that the other modes add to.
use cascabel_unicode::{casefold, nfkc, nfkc_then_casefold};
use std::io::Read;
use std::time::Instant;

fn main() {
    let args: Vec<String> = std::env::args().collect();
    let mode = args[1].clone();
    let reps: usize = args[2].parse().unwrap();
    let mut text = String::new();
    std::io::stdin().read_to_string(&mut text).unwrap();
    let start = Instant::now();
    let mut out = 0usize;
    for _ in 0..reps {
        out += if mode == "read" {
            text.len()
        } else if mode == "nfkc" {
            nfkc(&text).len()
        } else if mode == "nfkc_casefold" {
            nfkc_then_casefold(&text).len()
        } else if mode == "casefold" {
            casefold(&text).len()
        } else {
            panic!("unknown mode")
        };
    }
    let nanos = start.elapsed().as_nanos();
    println!("{} {} {} {} {}", mode, text.len(), reps, out, nanos);
}
