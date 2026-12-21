// Benchmark for the optional grapheme crate (src/grapheme.rs). Prints the same line as bench.rs:
//   MODE BYTES_IN REPS OUTPUT NANOS
// where OUTPUT is the sum over the repetitions of the mode's result (a count, not bytes).
// Usage: grapheme_bench MODE REPS < corpus.txt
//   MODE: read | scalars | count | boundaries | clusters | lengths | bounded_utf8 | next_every_64
// `read` only reads the input: its peak RSS is the floor. `next_every_64` calls
// next_grapheme_boundary at every 64th byte offset (a cursor started mid-text) and sums them.
use cascabel_unicode_grapheme::{
    bounded_text_lengths_utf8, grapheme_boundaries, grapheme_count, graphemes, next_grapheme_boundary, text_lengths,
    GraphemeLimits,
};
use std::io::Read;
use std::time::Instant;

fn main() {
    let args: Vec<String> = std::env::args().collect();
    let mode = args[1].clone();
    let reps: usize = args[2].parse().unwrap();
    let mut text = String::new();
    std::io::stdin().read_to_string(&mut text).unwrap();
    let limits = GraphemeLimits { max_input_bytes: text.len() };
    let start = Instant::now();
    let mut out = 0usize;
    for _ in 0..reps {
        out += if mode == "read" {
            text.len()
        } else if mode == "scalars" {
            text.chars().count()
        } else if mode == "count" {
            grapheme_count(&text)
        } else if mode == "boundaries" {
            grapheme_boundaries(&text).count() - 1
        } else if mode == "clusters" {
            graphemes(&text).count()
        } else if mode == "lengths" {
            text_lengths(&text).graphemes
        } else if mode == "bounded_utf8" {
            bounded_text_lengths_utf8(text.as_bytes(), limits).unwrap().graphemes
        } else if mode == "next_every_64" {
            let mut sum = 0usize;
            let mut offset = 0;
            while offset <= text.len() {
                sum = sum.wrapping_add(next_grapheme_boundary(&text, offset).unwrap());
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
