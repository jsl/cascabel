// Benchmark for the optional word boundary crate (src/word.rs). Prints the same line as bench.rs:
//   MODE BYTES_IN REPS OUTPUT NANOS
// where OUTPUT is the sum over the repetitions of the mode's result (a count, not bytes).
// Usage: word_bench MODE REPS < corpus.txt
//   MODE: read | boundaries | segments | words | word_count | counts | bounded_utf8 | next_every_64
// `read` only reads the input: its peak RSS is the floor. `segments` and `next_every_64` sum
// counts of segments and offsets; the others count segments (boundaries) or word segments.
// `next_every_64` calls next_word_boundary at every 64th byte offset (a cursor started mid-text).
use cascabel_unicode_word::{
    bounded_word_counts_utf8, next_word_boundary, word_boundaries, word_count, word_counts, word_segments, words,
    WordLimits,
};
use std::io::Read;
use std::time::Instant;

fn main() {
    let args: Vec<String> = std::env::args().collect();
    let mode = args[1].clone();
    let reps: usize = args[2].parse().unwrap();
    let mut text = String::new();
    std::io::stdin().read_to_string(&mut text).unwrap();
    let limits = WordLimits { max_input_bytes: text.len() };
    let start = Instant::now();
    let mut out = 0usize;
    for _ in 0..reps {
        out += if mode == "read" {
            text.len()
        } else if mode == "boundaries" {
            word_boundaries(&text).count() - 1
        } else if mode == "segments" {
            word_segments(&text).count()
        } else if mode == "words" {
            words(&text).count()
        } else if mode == "word_count" {
            word_count(&text)
        } else if mode == "counts" {
            word_counts(&text).words
        } else if mode == "bounded_utf8" {
            bounded_word_counts_utf8(text.as_bytes(), limits).unwrap().words
        } else if mode == "next_every_64" {
            let mut sum = 0usize;
            let mut offset = 0;
            while offset <= text.len() {
                sum = sum.wrapping_add(next_word_boundary(&text, offset).unwrap());
                offset += 64;
            }
            sum
        } else {
            panic!("unknown mode")
        };
    }
    let nanos = start.elapsed().as_nanos();
    println!("{} {} {} {} {}", mode, text.len(), reps, out, nanos);
}
