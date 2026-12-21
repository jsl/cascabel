// Cost of stepping through every boundary after an offset: calling next_grapheme_boundary /
// next_word_boundary once per boundary against the forward cursors grapheme_boundaries_from /
// word_boundaries_from, on texts whose context the backward read must cross. Driven by cursor.py.
//
// Usage: unicode_cursor KIND SIZE ROUNDS
//   KIND: flags (SIZE Regional_Indicator), emoji (SIZE times U+1F44D U+0301 U+0020), prose (Latin
//         words up to SIZE scalars), conjunct (SIZE times U+0915 U+094D: one cluster under profile
//         uax29-r49, where GB9c joins each U+0915 to the linker before it, and SIZE clusters under
//         uax29-r41)
//   Starts at byte offset 1 (inside the first scalar). In each of ROUNDS rounds, the four ways
//   (grapheme next, grapheme cursor, word next, word cursor) run once each, in an order that
//   rotates by round; each must visit the same boundaries as the iterator from offset 1.
//   Prints one line per way: KIND SIZE BYTES WAY BOUNDARIES MEDIAN_NS MIN_NS MAX_NS ROUNDS.
use cascabel_unicode_grapheme::{grapheme_boundaries, grapheme_boundaries_from, next_grapheme_boundary};
use cascabel_unicode_word::{next_word_boundary, word_boundaries, word_boundaries_from};
use std::hint::black_box;
use std::time::Instant;

fn text(kind: &str, size: usize) -> String {
    if kind == "flags" {
        "\u{1f1e6}".repeat(size)
    } else if kind == "emoji" {
        "\u{1f44d}\u{301} ".repeat(size)
    } else if kind == "conjunct" {
        "\u{915}\u{94d}".repeat(size)
    } else if kind == "prose" {
        let words = ["caf\u{e9} ", "na\u{ef}ve ", "Stra\u{df}e ", "and ", "the ", "\u{c5}ngstr\u{f6}m, "];
        let mut out = String::new();
        let mut i = 0;
        while out.chars().count() < size {
            out.push_str(words[i % words.len()]);
            i += 1;
        }
        out
    } else {
        panic!("unknown kind")
    }
}

fn grapheme_next(text: &str) -> Vec<usize> {
    let mut out = Vec::new();
    let mut at = next_grapheme_boundary(text, 1);
    while let Some(b) = at {
        out.push(b);
        at = if b == text.len() { None } else { next_grapheme_boundary(text, b + 1) };
    }
    out
}

fn word_next(text: &str) -> Vec<usize> {
    let mut out = Vec::new();
    let mut at = next_word_boundary(text, 1);
    while let Some(b) = at {
        out.push(b);
        at = if b == text.len() { None } else { next_word_boundary(text, b + 1) };
    }
    out
}

fn run(way: usize, text: &str) -> Vec<usize> {
    match way {
        0 => grapheme_next(text),
        1 => grapheme_boundaries_from(text, 1).collect(),
        2 => word_next(text),
        _ => word_boundaries_from(text, 1).collect(),
    }
}

const WAYS: [&str; 4] = ["grapheme_next", "grapheme_cursor", "word_next", "word_cursor"];

fn main() {
    let args: Vec<String> = std::env::args().collect();
    let kind = args[1].clone();
    let size: usize = args[2].parse().unwrap();
    let rounds: usize = args[3].parse().unwrap();
    let t = text(&kind, size);
    let want_g: Vec<usize> = grapheme_boundaries(&t).filter(|&b| b >= 1).collect();
    let want_w: Vec<usize> = word_boundaries(&t).filter(|&b| b >= 1).collect();
    let mut samples: Vec<Vec<u128>> = vec![Vec::new(); 4];
    for round in 0..rounds {
        for k in 0..4 {
            let way = (k + round) % 4;
            let start = Instant::now();
            let found = black_box(run(way, black_box(&t)));
            samples[way].push(start.elapsed().as_nanos());
            assert_eq!(found, if way < 2 { want_g.clone() } else { want_w.clone() });
        }
    }
    for way in 0..4 {
        let mut s = samples[way].clone();
        s.sort_unstable();
        let count = if way < 2 { want_g.len() } else { want_w.len() };
        println!("{} {} {} {} {} {} {} {} {}", kind, size, t.len(), WAYS[way], count, s[s.len() / 2], s[0],
                 s[s.len() - 1], rounds);
    }
}
