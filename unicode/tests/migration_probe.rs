// Output producer for migration_report.py: one build of this program reads one Unicode data
// version (the lib.rs, grapheme.rs and word.rs generated for it) and prints, for each input
// string, what every reported function of that build returns. It decides nothing and compares
// nothing; migration_report.py runs two separately built copies (one per data version) and
// compares their output.
//
//   migration_probe --describe
//       one line per fact, "name value": unicode_version of lib.rs, grapheme_unicode_version,
//       grapheme_rule_profile, word_unicode_version, word_rule_profile, and identifier_key
//       ("built" with the feature nfkc_casefold, else "absent")
//   migration_probe --stream
//       standard input: strings, each after its UTF-8 length as 4 bytes (big-endian). For each
//       string, FIELDS records in this order, each a 4-byte big-endian length and its bytes:
//         nfc, nfd, nfkc, nfkd, casefold, nfkc_then_casefold, default_caseless_key,
//         canonical_caseless_key, compatibility_caseless_key, identifier_caseless_key (only when
//         built with nfkc_casefold), then per scalar, one byte each: is_other (0 or 1),
//         is_python_whitespace (0 or 1), decimal_digit_value (0 to 9, 255 for none); then, as
//         ASCII text: the grapheme boundaries (comma-separated byte offsets), grapheme_count, the
//         word boundaries, segment_count, word_count, and per scalar the property values the
//         segmentation reads (Grapheme_Cluster_Break, Extended_Pictographic of the grapheme
//         crate, Indic_Conjunct_Break, Word_Break; comma-separated, "name:name:0|1:name" per
//         scalar).
//
// Build (L is $RATTLE_CHECKOUT/library, DIR a generated directory of one version):
//   "$RATTLE" build --unproved --crate-name migration_probe --output "$DIR/migration_probe" \
//       --library-crates core,os,access,heap,global,alloc,std core=... std=... \
//       "cascabel_unicode=$DIR/lib.rs,core,std" "cascabel_unicode_grapheme=$DIR/grapheme.rs,core,std" \
//       "cascabel_unicode_word=$DIR/word.rs,core,std" \
//       "migration_probe=unicode/tests/migration_probe.rs,core,std,cascabel_unicode,cascabel_unicode_grapheme,cascabel_unicode_word"
// and, for the identifier key, also --feature cascabel_unicode/nfkc_casefold
// --feature migration_probe/nfkc_casefold with the tables of generate_nfkc_casefold.py.
use cascabel_unicode::{
    canonical_caseless_key, casefold, compatibility_caseless_key, decimal_digit_value, default_caseless_key,
    is_other, is_python_whitespace, nfc, nfd, nfkc, nfkc_then_casefold, nfkd, UNICODE_VERSION,
};
#[cfg(feature = "nfkc_casefold")]
use cascabel_unicode::identifier_caseless_key;
use cascabel_unicode_grapheme::{
    grapheme_boundaries, grapheme_cluster_break, grapheme_count, indic_conjunct_break, is_extended_pictographic,
    GRAPHEME_RULE_PROFILE, UNICODE_VERSION as GRAPHEME_UNICODE_VERSION,
};
use cascabel_unicode_word::{
    segment_count, word_boundaries, word_break, word_count, UNICODE_VERSION as WORD_UNICODE_VERSION,
    WORD_RULE_PROFILE,
};
use std::io::{Read, Write};

fn field(out: &mut Vec<u8>, bytes: &[u8]) {
    out.extend_from_slice(&(bytes.len() as u32).to_be_bytes());
    out.extend_from_slice(bytes);
}

fn offsets<I: Iterator<Item = usize>>(boundaries: I) -> String {
    let mut text = String::new();
    for (i, offset) in boundaries.enumerate() {
        if i > 0 {
            text.push(',');
        }
        text.push_str(&offset.to_string());
    }
    text
}

#[cfg(feature = "nfkc_casefold")]
fn identifier(out: &mut Vec<u8>, text: &str) {
    field(out, identifier_caseless_key(text).as_bytes());
}

#[cfg(not(feature = "nfkc_casefold"))]
fn identifier(_out: &mut Vec<u8>, _text: &str) {}

fn emit(out: &mut Vec<u8>, text: &str) {
    for value in [nfc(text), nfd(text), nfkc(text), nfkd(text), casefold(text), nfkc_then_casefold(text),
                  default_caseless_key(text), canonical_caseless_key(text), compatibility_caseless_key(text)] {
        field(out, value.as_bytes());
    }
    identifier(out, text);
    let mut classes = Vec::new();
    for ch in text.chars() {
        classes.push(is_other(ch) as u8);
        classes.push(is_python_whitespace(ch) as u8);
        classes.push(decimal_digit_value(ch).unwrap_or(255));
    }
    field(out, &classes);
    field(out, offsets(grapheme_boundaries(text)).as_bytes());
    field(out, grapheme_count(text).to_string().as_bytes());
    field(out, offsets(word_boundaries(text)).as_bytes());
    field(out, segment_count(text).to_string().as_bytes());
    field(out, word_count(text).to_string().as_bytes());
    let mut properties = String::new();
    for (i, ch) in text.chars().enumerate() {
        if i > 0 {
            properties.push(',');
        }
        properties.push_str(&format!(
            "{:?}:{:?}:{}:{:?}",
            grapheme_cluster_break(ch),
            indic_conjunct_break(ch),
            is_extended_pictographic(ch) as u8,
            word_break(ch)
        ));
    }
    field(out, properties.as_bytes());
}

fn main() {
    let mode = std::env::args().nth(1).unwrap_or_default();
    if mode == "--describe" {
        println!("unicode_version {}", UNICODE_VERSION);
        println!("grapheme_unicode_version {}", GRAPHEME_UNICODE_VERSION);
        println!("grapheme_rule_profile {}", GRAPHEME_RULE_PROFILE);
        println!("word_unicode_version {}", WORD_UNICODE_VERSION);
        println!("word_rule_profile {}", WORD_RULE_PROFILE);
        println!("identifier_key {}", if cfg!(feature = "nfkc_casefold") { "built" } else { "absent" });
        return;
    }
    if mode != "--stream" {
        panic!("usage: migration_probe --describe | --stream");
    }
    let mut input = Vec::new();
    std::io::stdin().read_to_end(&mut input).unwrap();
    let mut out = Vec::new();
    let mut at = 0;
    while at < input.len() {
        let n = u32::from_be_bytes([input[at], input[at + 1], input[at + 2], input[at + 3]]) as usize;
        let text = std::str::from_utf8(&input[at + 4..at + 4 + n]).unwrap();
        emit(&mut out, text);
        at += 4 + n;
    }
    std::io::stdout().write_all(&out).unwrap();
}
