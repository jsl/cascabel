// Self-check of the optional grapheme crate (src/grapheme.rs) and stream producer for
// tests/grapheme_ucd.py.
//
//   grapheme_check --tiny   only the small fixed regression tests, then exit
//   grapheme_check --unicode-version
//                           after the fixed tests, print UNICODE_VERSION
//   grapheme_check --profile
//                           after the fixed tests, print GRAPHEME_RULE_PROFILE
//   grapheme_check --ucd    after the fixed tests: one byte per scalar (property code, plus 16
//                           when Extended_Pictographic, plus 32 times the Indic_Conjunct_Break
//                           code: 1 Linker, 2 Consonant, 3 Extend), then for each NUL-separated
//                           string on standard input its boundaries and cluster count
//   grapheme_check --ucd-framed
//                           the same, but each string on standard input is preceded by its
//                           UTF-8 length (4 bytes, big-endian), so strings may hold U+0000
//
// The crate under test is built for one rule profile. Expected values in the fixed tests are
// those of UAX #29 revision 41 (profile "uax29-r41", Unicode 15.0.0) and, where revision 49
// (profile "uax29-r49", Unicode 18.0.0) differs, of revision 49: each such case states both
// (`profiled`), and the cases that only one version's data supports run only under that profile.
// The full check against GraphemeBreakTest.txt and the property files is tests/grapheme_ucd.py.
// tests/planted.py checks that the fixed tests fail when a rule or the table is broken.
use cascabel_unicode_grapheme::{
    bounded_grapheme_boundaries_utf8, bounded_text_lengths, bounded_text_lengths_utf8, grapheme_boundaries,
    grapheme_cluster_break, grapheme_count, graphemes, indic_conjunct_break, is_extended_pictographic,
    is_grapheme_boundary, next_grapheme_boundary, grapheme_boundaries_from, previous_scalar_boundary, text_lengths, GraphemeClusterBreak,
    GraphemeError, GraphemeLimits, IndicConjunctBreak, TextLengths, GRAPHEME_RULE_PROFILE, UNICODE_VERSION,
};
use std::io::{Read, Write};
use std::time::{Duration, Instant};

const ORDER: [GraphemeClusterBreak; 14] = [
    GraphemeClusterBreak::Other,
    GraphemeClusterBreak::CR,
    GraphemeClusterBreak::LF,
    GraphemeClusterBreak::Control,
    GraphemeClusterBreak::Extend,
    GraphemeClusterBreak::ZWJ,
    GraphemeClusterBreak::RegionalIndicator,
    GraphemeClusterBreak::Prepend,
    GraphemeClusterBreak::SpacingMark,
    GraphemeClusterBreak::L,
    GraphemeClusterBreak::V,
    GraphemeClusterBreak::T,
    GraphemeClusterBreak::LV,
    GraphemeClusterBreak::LVT,
];

// One scalar of each property, in the order above, none Extended_Pictographic.
const SAMPLES: [char; 14] = [
    'a', '\r', '\n', '\u{1}', '\u{300}', '\u{200d}', '\u{1f1e6}', '\u{600}', '\u{903}', '\u{1100}', '\u{1160}',
    '\u{11a8}', '\u{ac00}', '\u{ac01}',
];

fn code(ch: char) -> u8 {
    let p = grapheme_cluster_break(ch);
    let mut code = 0;
    while ORDER[code] != p {
        code += 1;
    }
    code as u8
}

fn conjunct_code(ch: char) -> u8 {
    match indic_conjunct_break(ch) {
        IndicConjunctBreak::None => 0,
        IndicConjunctBreak::Linker => 1,
        IndicConjunctBreak::Consonant => 2,
        IndicConjunctBreak::Extend => 3,
    }
}

// The profile of the crate under test: true for "uax29-r49" (GB9c), false for "uax29-r41".
// Any other profile stops the test: its expected values are not written here.
fn gb9c() -> bool {
    if GRAPHEME_RULE_PROFILE == "uax29-r41" {
        assert_eq!(UNICODE_VERSION, "15.0.0");
        return false;
    }
    assert_eq!(GRAPHEME_RULE_PROFILE, "uax29-r49");
    assert_eq!(UNICODE_VERSION, "18.0.0");
    true
}

// The boundaries of `text` are `r49` under profile "uax29-r49" and `r41` under "uax29-r41".
fn profiled(text: &str, r49: &[usize], r41: &[usize]) {
    if gb9c() {
        check(text, r49);
    } else {
        check(text, r41);
    }
}

fn limit(max_input_bytes: usize) -> GraphemeLimits {
    GraphemeLimits { max_input_bytes }
}

fn boundaries(text: &str) -> Vec<usize> {
    grapheme_boundaries(text).collect()
}

// Every way of reading the boundaries agrees with the iterator, and the bounded entry points
// accept at the exact limit and refuse one byte under it. Offsets are swept exhaustively for
// texts up to 4 KiB.
fn consistent(text: &str) -> Vec<usize> {
    let found = boundaries(text);
    assert_eq!(found[0], 0);
    assert_eq!(*found.last().unwrap(), text.len());
    for pair in found.windows(2) {
        assert!(pair[0] < pair[1]);
    }
    let count = found.len() - 1;
    assert_eq!(grapheme_count(text), count);
    let clusters: Vec<&str> = graphemes(text).collect();
    assert_eq!(clusters.len(), count);
    assert_eq!(clusters.concat(), text);
    let lengths = TextLengths { utf8_bytes: text.len(), scalars: text.chars().count(), graphemes: count };
    assert_eq!(text_lengths(text), lengths);
    assert_eq!(bounded_text_lengths(text, limit(text.len())), Ok(lengths));
    assert_eq!(bounded_text_lengths_utf8(text.as_bytes(), limit(text.len())), Ok(lengths));
    let via_bytes: Vec<usize> = bounded_grapheme_boundaries_utf8(text.as_bytes(), limit(text.len())).unwrap().collect();
    assert_eq!(via_bytes, found);
    if !text.is_empty() {
        assert_eq!(bounded_text_lengths(text, limit(text.len() - 1)), Err(GraphemeError::InputTooLong));
        assert_eq!(bounded_text_lengths_utf8(text.as_bytes(), limit(text.len() - 1)), Err(GraphemeError::InputTooLong));
        assert!(bounded_grapheme_boundaries_utf8(text.as_bytes(), limit(text.len() - 1)).is_err());
    }
    if text.len() <= 4096 {
        let mut next = 0;
        for offset in 0..=text.len() + 1 {
            while next < found.len() && found[next] < offset {
                next += 1;
            }
            let want = if offset > text.len() { None } else { Some(found[next]) };
            assert_eq!(next_grapheme_boundary(text, offset), want);
            // The forward cursor from this offset yields the iterator's boundaries from here on.
            let from: Vec<usize> = grapheme_boundaries_from(text, offset).collect();
            if offset > text.len() {
                assert!(from.is_empty());
            } else {
                assert_eq!(&from[..], &found[next..]);
            }
            let on = next < found.len() && found[next] == offset;
            assert_eq!(is_grapheme_boundary(text, offset), on);
            let scalar = offset <= text.len() && text.is_char_boundary(offset);
            if offset > 0 && scalar {
                let proved = unicode_bounds::scalar_start(text.as_bytes(), offset);
                assert_eq!(previous_scalar_boundary(text, offset), Some(proved));
                assert!(proved < offset && offset - proved <= 4);
            } else {
                assert_eq!(previous_scalar_boundary(text, offset), None);
            }
        }
    }
    if text.len() <= 256 {
        // The cursor steps as calling the existing function once per boundary does.
        for offset in 0..=text.len() {
            let mut stepped = Vec::new();
            let mut at = next_grapheme_boundary(text, offset);
            while let Some(b) = at {
                stepped.push(b);
                at = if b == text.len() { None } else { next_grapheme_boundary(text, b + 1) };
            }
            let from: Vec<usize> = grapheme_boundaries_from(text, offset).collect();
            assert_eq!(from, stepped);
            // A clone taken part of the way continues as the original does.
            let mut cursor = grapheme_boundaries_from(text, offset);
            cursor.next();
            let saved = cursor.clone();
            assert_eq!(saved.collect::<Vec<usize>>(), cursor.collect::<Vec<usize>>());
        }
    }
    found
}

fn check(text: &str, want: &[usize]) {
    assert_eq!(consistent(text), want);
}

// Both `_utf8` entry points refuse `bytes` as invalid UTF-8 at `valid_up_to` with the limit at
// its length, and as too long with the limit one byte under it (the limit is checked first).
fn refuses_utf8(bytes: &[u8], valid_up_to: usize) {
    let invalid = GraphemeError::InvalidUtf8 { valid_up_to };
    assert_eq!(bounded_text_lengths_utf8(bytes, limit(bytes.len())), Err(invalid));
    assert_eq!(bounded_grapheme_boundaries_utf8(bytes, limit(bytes.len())).err(), Some(invalid));
    assert_eq!(bounded_text_lengths_utf8(bytes, limit(bytes.len() - 1)), Err(GraphemeError::InputTooLong));
    assert_eq!(bounded_grapheme_boundaries_utf8(bytes, limit(bytes.len() - 1)).err(), Some(GraphemeError::InputTooLong));
}

fn lengths(text: &str, utf8_bytes: usize, scalars: usize, graphemes: usize) {
    assert_eq!(text_lengths(text), TextLengths { utf8_bytes, scalars, graphemes });
    assert_eq!(text.len(), utf8_bytes);
    assert_eq!(text.chars().count(), scalars);
    assert_eq!(grapheme_count(text), graphemes);
}

// Rule GB9c (UAX #29 revision 49): \p{InCB=Linker} \p{InCB=Extend}* × \p{InCB=Consonant}. Each
// case states its boundaries under both profiles; under "uax29-r41" (no GB9c) a linker (a GB9
// Extend, or Other for U+1CF5 and U+11A3A) never joins the scalar after it. The properties
// quoted are those of the 18.0.0 files (DerivedCoreProperties.txt, GraphemeBreakProperty.txt),
// which this function checks first under "uax29-r49".
fn conjuncts() {
    let r49 = gb9c();
    let linker = if r49 { IndicConjunctBreak::Linker } else { IndicConjunctBreak::None };
    let consonant = if r49 { IndicConjunctBreak::Consonant } else { IndicConjunctBreak::None };
    let extend = if r49 { IndicConjunctBreak::Extend } else { IndicConjunctBreak::None };
    for ch in ['\u{94d}', '\u{9cd}', '\u{d4d}', '\u{17d2}', '\u{1039}', '\u{1b44}', '\u{a9c0}', '\u{1cf5}', '\u{11a3a}'] {
        assert_eq!(indic_conjunct_break(ch), linker);
    }
    for ch in ['\u{915}', '\u{937}', '\u{930}', '\u{995}', '\u{9b7}', '\u{d15}', '\u{d30}', '\u{1780}', '\u{179a}',
               '\u{1000}', '\u{1001}', '\u{1b13}', '\u{1b0b}', '\u{a98f}', '\u{11a0b}'] {
        assert_eq!(indic_conjunct_break(ch), consonant);
    }
    for ch in ['\u{93c}', '\u{200d}', '\u{301}', '\u{bcd}', '\u{a4d}', '\u{103a}'] {
        assert_eq!(indic_conjunct_break(ch), extend);
    }
    // Not part of a conjunct in either version: ZWNJ, a spacing vowel sign, an independent vowel,
    // Tamil and Gurmukhi letters, Latin, emoji, controls.
    for ch in ['\u{200c}', '\u{93f}', '\u{905}', '\u{b95}', '\u{bb7}', '\u{a15}', 'a', '\u{1f469}', '\n', '\u{600}'] {
        assert_eq!(indic_conjunct_break(ch), IndicConjunctBreak::None);
    }
    assert_eq!(grapheme_cluster_break('\u{94d}'), GraphemeClusterBreak::Extend);
    assert_eq!(grapheme_cluster_break('\u{1cf5}'), GraphemeClusterBreak::Other);
    assert_eq!(grapheme_cluster_break('\u{915}'), GraphemeClusterBreak::Other);

    // Devanagari: KA VIRAMA SSA (and kshi with VOWEL SIGN I) is one cluster under GB9c.
    profiled("\u{915}\u{94d}\u{937}\u{93f}", &[0, 12], &[0, 6, 12]);
    // Consonant chains: KA VIRAMA SSA VIRAMA RA, and a doubled virama (the last linker counts).
    profiled("\u{915}\u{94d}\u{937}\u{94d}\u{930}", &[0, 15], &[0, 6, 12, 15]);
    profiled("\u{915}\u{94d}\u{94d}\u{937}", &[0, 12], &[0, 9, 12]);
    // InCB=Extend between the linker and the consonant: ZWJ, NUKTA, COMBINING ACUTE ACCENT.
    profiled("\u{915}\u{94d}\u{200d}\u{937}", &[0, 12], &[0, 9, 12]);
    profiled("\u{915}\u{94d}\u{93c}\u{937}", &[0, 12], &[0, 9, 12]);
    profiled("\u{915}\u{94d}\u{93c}\u{200d}\u{301}\u{937}", &[0, 17], &[0, 14, 17]);
    // InCB=Extend before the linker does not matter.
    profiled("\u{915}\u{93c}\u{94d}\u{937}", &[0, 12], &[0, 9, 12]);
    // Revision 49 needs no consonant before the linker: a virama at the start, after Latin, after
    // an emoji, after Prepend.
    profiled("\u{94d}\u{915}", &[0, 6], &[0, 3, 6]);
    profiled("a\u{94d}\u{915}", &[0, 7], &[0, 4, 7]);
    profiled("\u{1f469}\u{94d}\u{915}", &[0, 10], &[0, 7, 10]);
    profiled("\u{600}\u{94d}\u{915}", &[0, 8], &[0, 5, 8]);
    // Other scripts: Bengali, Malayalam, Khmer (COENG), Myanmar, Balinese, Javanese.
    profiled("\u{995}\u{9cd}\u{9b7}", &[0, 9], &[0, 6, 9]);
    profiled("\u{d15}\u{d4d}\u{d30}", &[0, 9], &[0, 6, 9]);
    profiled("\u{1780}\u{17d2}\u{179a}", &[0, 9], &[0, 6, 9]);
    profiled("\u{1000}\u{1039}\u{1001}", &[0, 9], &[0, 6, 9]);
    profiled("\u{1b13}\u{1b44}\u{1b0b}", &[0, 9], &[0, 6, 9]);
    profiled("\u{a98f}\u{a9c0}\u{a98f}", &[0, 9], &[0, 6, 9]);
    // A linker that is Grapheme_Cluster_Break Other: the scalar before it still breaks (GB999),
    // the consonant after it joins.
    profiled("\u{915}\u{1cf5}\u{915}", &[0, 3, 9], &[0, 3, 6, 9]);
    // U+11A3A is Prepend in 15.0.0, so it joins under GB9b there; in 18.0.0 it is Other, a linker.
    profiled("\u{11a3a}\u{11a0b}", &[0, 8], &[0, 8]);
    profiled("a\u{11a3a}\u{11a0b}", &[0, 1, 9], &[0, 1, 9]);

    // Sequences that must not join under either profile.
    // ZWNJ is InCB=None: it ends the InCB=Extend run.
    check("\u{915}\u{94d}\u{200c}\u{937}", &[0, 9, 12]);
    // No linker: a consonant after a consonant, after a spacing vowel sign, after an extender.
    check("\u{915}\u{937}", &[0, 3, 6]);
    check("\u{915}\u{93f}\u{937}", &[0, 6, 9]);
    check("\u{915}\u{93c}\u{937}", &[0, 6, 9]);
    // A SpacingMark (InCB=None) after the linker joins it (GB9a) but ends the run.
    check("\u{915}\u{94d}\u{93f}\u{937}", &[0, 9, 12]);
    // ...also when an InCB=Extend follows the SpacingMark: a random-access read back from the
    // consonant stops at the SpacingMark.
    check("\u{915}\u{94d}\u{93f}\u{93c}\u{937}", &[0, 12, 15]);
    // The scalar after the linker is not InCB=Consonant: an independent vowel, a Tamil letter, an
    // emoji, a regional indicator, a Hangul jamo.
    check("\u{915}\u{94d}\u{905}", &[0, 6, 9]);
    check("\u{915}\u{94d}\u{b95}", &[0, 6, 9]);
    check("\u{915}\u{94d}\u{1f469}", &[0, 6, 10]);
    check("\u{94d}\u{1f1fa}", &[0, 3, 7]);
    check("\u{94d}\u{1100}", &[0, 3, 6]);
    // Viramas that are InCB=Extend, not Linker: Tamil, Gurmukhi, Myanmar ASAT; and a Tamil virama
    // between Devanagari consonants.
    check("\u{b95}\u{bcd}\u{bb7}", &[0, 6, 9]);
    check("\u{a15}\u{a4d}\u{a15}", &[0, 6, 9]);
    check("\u{1000}\u{103a}\u{1001}", &[0, 6, 9]);
    check("\u{915}\u{bcd}\u{937}", &[0, 6, 9]);
    // GB4 and GB5 come first: a control between the linker and the consonant.
    check("\u{915}\u{94d}\n\u{937}", &[0, 6, 7, 10]);
    check("\u{915}\u{94d}\r\n\u{937}", &[0, 6, 8, 11]);
    // GB9c and GB11 together: ZWJ after a virama joins a consonant (GB9c) but not an emoji (GB11
    // needs Extended_Pictographic before the Extend* ZWJ); after an emoji it is GB11.
    check("\u{915}\u{94d}\u{200d}\u{1f469}", &[0, 9, 13]);
    check("\u{1f469}\u{94d}\u{200d}\u{1f469}", &[0, 14]);
    // Where the conjunct ends: the consonant that GB9c joins is not a linker, so the consonant
    // after it breaks (KA VIRAMA SSA | KA), also in a chain (SSA VIRAMA RA | KA).
    profiled("\u{915}\u{94d}\u{937}\u{915}", &[0, 9, 12], &[0, 6, 9, 12]);
    profiled("\u{915}\u{94d}\u{937}\u{94d}\u{930}\u{915}", &[0, 15, 18], &[0, 6, 12, 15, 18]);
    // A linker after a linker is not a consonant: U+1CF5 (Grapheme_Cluster_Break Other) and
    // U+11A3A (Other in 18.0.0, Prepend in 15.0.0) keep the break before them (GB999). The first
    // is line 177 of the 18.0.0 GraphemeBreakTest.txt.
    check("\u{94d}\u{1cf5}", &[0, 3, 6]);
    check("\u{915}\u{94d}\u{1cf5}", &[0, 6, 9]);
    check("\u{915}\u{94d}\u{11a3a}", &[0, 6, 10]);
    check("\u{915}\u{94d}\u{11a3a}\u{11a0b}", &[0, 6, 14]);
    // Line 865 of the 18.0.0 GraphemeBreakTest.txt (Balinese): each conjunct ends at the next
    // consonant that follows no linker.
    profiled("\u{1b12}\u{1b01}\u{1b32}\u{1b44}\u{1b2f}\u{1b32}\u{1b44}\u{1b22}\u{1b44}\u{1b2c}\u{1b32}\u{1b44}\u{1b22}\u{1b38}",
             &[0, 6, 15, 30, 42], &[0, 6, 12, 15, 21, 27, 30, 36, 42]);

    // Long conjunct chains: (KA VIRAMA)^n KA is one cluster under GB9c, n + 1 clusters without.
    // Every byte offset of a 3,603-byte chain is checked against the iterator by `check`.
    let mut chain = String::new();
    let mut r41 = vec![0];
    for _ in 0..600 {
        chain.push_str("\u{915}\u{94d}");
        r41.push(chain.len());
    }
    chain.push('\u{915}');
    r41.push(chain.len());
    profiled(&chain, &[0, chain.len()], &r41);
    let mut long = String::new();
    for _ in 0..20000 {
        long.push_str("\u{915}\u{94d}");
    }
    long.push('\u{937}');
    let clusters = if r49 { 1 } else { 20001 };
    lengths(&long, 120003, 40001, clusters);
    assert_eq!(next_grapheme_boundary(&long, 60000), Some(if r49 { 120003 } else { 60000 }));
    assert_eq!(next_grapheme_boundary(&long, 60001), Some(if r49 { 120003 } else { 60006 }));
    assert_eq!(is_grapheme_boundary(&long, 120000), !r49);
    assert_eq!(is_grapheme_boundary(&long, 119997), false);
    // A long InCB=Extend run between the linker and the consonant: a random-access read at the
    // consonant reads back over the whole run (100,000 NUKTA, 300,000 bytes) to the linker.
    let mut run = String::from("\u{915}\u{94d}");
    for _ in 0..100000 {
        run.push('\u{93c}');
    }
    let at = run.len();
    run.push('\u{937}');
    assert_eq!(is_grapheme_boundary(&run, at), !r49);
    assert_eq!(next_grapheme_boundary(&run, at), Some(if r49 { run.len() } else { at }));
    assert_eq!(next_grapheme_boundary(&run, 7), Some(if r49 { run.len() } else { at }));
    assert_eq!(grapheme_count(&run), if r49 { 1 } else { 2 });
    // The same run with ZWNJ before the consonant, and with no linker at all: never joined.
    let mut broken = run[..at].to_string();
    broken.push('\u{200c}');
    let ssa = broken.len();
    broken.push('\u{937}');
    assert!(is_grapheme_boundary(&broken, ssa));
    assert_eq!(grapheme_count(&broken), 2);
    let mut unlinked = String::from("\u{915}");
    for _ in 0..100000 {
        unlinked.push('\u{93c}');
    }
    let end = unlinked.len();
    unlinked.push('\u{937}');
    assert!(is_grapheme_boundary(&unlinked, end));
    assert_eq!(next_grapheme_boundary(&unlinked, 4), Some(end));
    assert_eq!(grapheme_count(&unlinked), 2);
    // A short chain mixing every case, checked at every offset (including inside scalars).
    profiled("\u{94d}\u{915}\u{93c}\u{94d}\u{200d}\u{937}\u{94d}\u{200c}\u{930}\u{94d}\u{93f}\u{915}",
             &[0, 24, 33, 36], &[0, 3, 15, 24, 33, 36]);
}

// The forward cursor from fixed offsets: inside a Regional_Indicator run (the parity before the
// offset is read once and carried), inside a scalar, at the end and past it.
fn cursor_fixed() {
    let flags = "\u{1f1e6}\u{1f1e8}\u{1f1e6}\u{1f1e8}\u{1f1e6}";
    assert_eq!(grapheme_boundaries_from(flags, 0).collect::<Vec<usize>>(), vec![0, 8, 16, 20]);
    assert_eq!(grapheme_boundaries_from(flags, 4).collect::<Vec<usize>>(), vec![8, 16, 20]);
    assert_eq!(grapheme_boundaries_from(flags, 9).collect::<Vec<usize>>(), vec![16, 20]);
    assert_eq!(grapheme_boundaries_from(flags, 12).collect::<Vec<usize>>(), vec![16, 20]);
    assert_eq!(grapheme_boundaries_from(flags, 20).collect::<Vec<usize>>(), vec![20]);
    assert_eq!(grapheme_boundaries_from(flags, 21).next(), None);
    assert_eq!(grapheme_boundaries_from("", 0).collect::<Vec<usize>>(), vec![0]);
    assert_eq!(grapheme_boundaries_from("", 1).next(), None);
    // After a ZWJ that follows an emoji, the cursor carries the GB11 context read once.
    let zwj = "\u{1f469}\u{200d}\u{1f4bb}x";
    assert_eq!(grapheme_boundaries_from(zwj, 7).collect::<Vec<usize>>(), vec![11, 12]);
    // Stepping through 100,000 Regional_Indicator from an odd offset is linear: a cursor that read
    // the run back at every step would take minutes; this fails once 30 seconds have passed.
    let long = "\u{1f1e6}".repeat(100_000);
    let start = Instant::now();
    let mut want = 8;
    for (i, b) in grapheme_boundaries_from(&long, 4).enumerate() {
        assert_eq!(b, want.min(long.len()));
        want += 8;
        if i % 1024 == 0 {
            assert!(start.elapsed() < Duration::from_secs(30), "over the time budget: is the cursor quadratic?");
        }
    }
    assert_eq!(want, long.len() + 8);
}

fn tiny() {
    cursor_fixed();
    // Properties of fixed scalars.
    for (i, ch) in SAMPLES.iter().enumerate() {
        assert_eq!(grapheme_cluster_break(*ch), ORDER[i]);
        assert!(!is_extended_pictographic(*ch));
    }
    for ch in ['\u{a9}', '\u{2764}', '\u{1f469}', '\u{1f4bb}', '\u{1f44d}', '\u{1fffd}'] {
        assert!(is_extended_pictographic(ch));
        assert_eq!(grapheme_cluster_break(ch), GraphemeClusterBreak::Other);
    }
    assert_eq!(grapheme_cluster_break('\u{1f3fd}'), GraphemeClusterBreak::Extend);
    assert_eq!(grapheme_cluster_break('\u{fe0f}'), GraphemeClusterBreak::Extend);
    assert_eq!(grapheme_cluster_break('\u{20e3}'), GraphemeClusterBreak::Extend);
    assert_eq!(grapheme_cluster_break('\u{94d}'), GraphemeClusterBreak::Extend);
    assert!(!is_extended_pictographic('1'));
    assert!(!is_extended_pictographic('\u{1f1fa}'));

    // The pairwise rules GB3 to GB9b of the engine agree with the proved unicode_bounds::pair_joins
    // on every pair of properties (two-scalar strings; GB12 joins a pair of Regional_Indicator).
    for p in 0..14 {
        for c in 0..14 {
            let mut text = String::new();
            text.push(SAMPLES[p]);
            text.push(SAMPLES[c]);
            let joined = unicode_bounds::pair_joins(p as u8, c as u8) || (p == 6 && c == 6);
            assert_eq!(is_grapheme_boundary(&text, SAMPLES[p].len_utf8()), !joined);
            assert_eq!(grapheme_count(&text), if joined { 1 } else { 2 });
        }
    }

    // Empty input.
    check("", &[0]);
    assert_eq!(graphemes("").count(), 0);
    lengths("", 0, 0, 0);
    assert_eq!(bounded_text_lengths("", limit(0)), Ok(TextLengths { utf8_bytes: 0, scalars: 0, graphemes: 0 }));
    assert_eq!(next_grapheme_boundary("", 0), Some(0));
    assert_eq!(next_grapheme_boundary("", 1), None);

    // GB3 to GB5: CR LF is one cluster; other controls stand alone, even before Extend.
    check("\r\n", &[0, 2]);
    check("\n\r", &[0, 1, 2]);
    check("a\r\nb", &[0, 1, 3, 4]);
    check("\r\r\n\n", &[0, 1, 3, 4]);
    check("a\u{1}b", &[0, 1, 2, 3]);
    check("\u{0}\u{301}", &[0, 1, 3]);
    check("\r\u{301}", &[0, 1, 3]);
    check("a\u{7f}\u{85}", &[0, 1, 2, 4]);

    // GB9: combining marks join their base; precomposed and decomposed accents give the same
    // number of clusters but different numbers of scalars and bytes.
    check("e\u{301}", &[0, 3]);
    check("\u{e9}", &[0, 2]);
    lengths("\u{e9}", 2, 1, 1);
    lengths("e\u{301}", 3, 2, 1);
    lengths("Jos\u{e9}", 5, 4, 4);
    lengths("Jose\u{301}", 6, 5, 4);
    lengths("Nguy\u{1ec5}n", 8, 6, 6);
    lengths("Nguye\u{302}\u{303}n", 10, 8, 6);
    lengths("Dvor\u{30c}a\u{301}k", 10, 8, 6);
    check("\u{301}a", &[0, 2, 3]);
    check("a\u{301}\u{323}b", &[0, 5, 6]);
    // A long combining run is one cluster.
    let mut run = String::from("a");
    for _ in 0..100000 {
        run.push('\u{301}');
    }
    run.push('b');
    check(&run, &[0, 200001, 200002]);
    lengths(&run, 200002, 100002, 2);
    assert_eq!(next_grapheme_boundary(&run, 1), Some(200001));
    assert_eq!(next_grapheme_boundary(&run, 150000), Some(200001));
    assert_eq!(next_grapheme_boundary(&run, 150001), Some(200001));
    assert!(!is_grapheme_boundary(&run, 199999));
    assert!(is_grapheme_boundary(&run, 200001));

    // GB6 to GB8: Hangul jamo and syllables.
    check("\u{1100}\u{1100}\u{1161}\u{11a8}", &[0, 12]);
    check("\u{ac00}\u{11a8}", &[0, 6]);
    check("\u{ac00}\u{1161}", &[0, 6]);
    check("\u{ac01}\u{11a8}", &[0, 6]);
    check("\u{ac01}\u{1161}", &[0, 3, 6]);
    check("\u{1161}\u{1100}", &[0, 3, 6]);
    check("\u{11a8}\u{1100}", &[0, 3, 6]);
    check("\u{1100}\u{ac00}\u{ac00}", &[0, 6, 9]);
    check("\u{ae40}\u{bbfc}\u{c900}", &[0, 3, 6, 9]);
    lengths("\u{1100}\u{1175}\u{11b7}", 9, 3, 1);
    lengths("\u{ae40}", 3, 1, 1);

    // GB9a SpacingMark and GB9b Prepend.
    check("\u{915}\u{93f}", &[0, 6]);
    check("\u{600}1", &[0, 3]);
    check("\u{600}\u{600}a", &[0, 5]);
    check("\u{600}\n", &[0, 2, 3]);
    check("\u{600}", &[0, 2]);
    // Unicode 15.0.0 has no rule GB9c: a virama does not join the next consonant. Revision 49's
    // GB9c joins them (see conjuncts below).
    profiled("\u{915}\u{94d}\u{937}", &[0, 9], &[0, 6, 9]);

    // GB12, GB13: regional indicators pair from the left, including odd runs.
    let (u, s, d, e) = ("\u{1f1fa}", "\u{1f1f8}", "\u{1f1e9}", "\u{1f1ea}");
    check(&[u, s].concat(), &[0, 8]);
    check(&[u, s, d].concat(), &[0, 8, 12]);
    check(&[u, s, d, e].concat(), &[0, 8, 16]);
    check(&[u, s, d, e, u].concat(), &[0, 8, 16, 20]);
    check(&["a", u, s, d].concat(), &[0, 1, 9, 13]);
    check(&[u, "\u{301}", s].concat(), &[0, 6, 10]);
    check(&[u, "\u{200d}", s].concat(), &[0, 7, 11]);
    // The backward count stops at Extend: only s d pair, e stands alone.
    check(&[u, "\u{301}", s, d, e].concat(), &[0, 6, 14, 18]);
    check(&[u, s, "\u{301}", d, e, u].concat(), &[0, 10, 18, 22]);
    lengths(&[d, e].concat(), 8, 2, 1);
    let mut flags = String::new();
    for _ in 0..1001 {
        flags.push_str(u);
    }
    lengths(&flags, 4004, 1001, 501);
    assert_eq!(next_grapheme_boundary(&flags, 4000), Some(4000));
    assert_eq!(next_grapheme_boundary(&flags, 3996), Some(4000));
    assert_eq!(next_grapheme_boundary(&flags, 3992), Some(3992));

    // GB9 and GB11: emoji modifiers, variation selectors, keycaps and ZWJ sequences.
    check("\u{1f469}\u{200d}\u{1f4bb}", &[0, 11]);
    check("\u{1f468}\u{200d}\u{1f469}\u{200d}\u{1f467}", &[0, 18]);
    check("\u{1f44d}\u{1f3fd}", &[0, 8]);
    check("\u{2764}\u{fe0f}", &[0, 6]);
    check("1\u{fe0f}\u{20e3}", &[0, 7]);
    check("\u{1f469}\u{1f3fd}\u{200d}\u{1f4bb}", &[0, 15]);
    check("\u{1f469}\u{301}\u{301}\u{200d}\u{1f4bb}", &[0, 15]);
    check("\u{1f469}\u{1f4bb}", &[0, 4, 8]);
    check("\u{200d}\u{1f4bb}", &[0, 3, 7]);
    check("a\u{200d}\u{1f4bb}", &[0, 4, 8]);
    check("\u{1f469}\u{200d}\u{200d}\u{1f4bb}", &[0, 10, 14]);
    check("\u{1f469}\u{200d}a", &[0, 7, 8]);
    // GB11 needs Extended_Pictographic before the Extend* run: Extend after a letter does not
    // start it.
    check("a\u{301}\u{200d}\u{1f4bb}", &[0, 6, 10]);
    check("\u{915}\u{94d}\u{200d}\u{1f4bb}", &[0, 9, 13]);
    // Only Extend lies between the emoji and the ZWJ in GB11: a SpacingMark ends the run
    // (the backward read stops there too).
    check("\u{1f469}\u{903}\u{301}\u{200d}\u{1f4bb}", &[0, 12, 16]);
    check("\u{1f469}\u{903}\u{200d}\u{1f4bb}", &[0, 10, 14]);
    lengths("\u{1f469}\u{200d}\u{1f4bb}", 11, 3, 1);
    lengths("\u{1f44d}\u{1f3fd}", 8, 2, 1);
    lengths("1\u{fe0f}\u{20e3}", 7, 3, 1);
    // ZWJ between non-emoji joins only what precedes it (GB9).
    check("a\u{200d}b", &[0, 4, 5]);
    check("\u{915}\u{200d}\u{937}", &[0, 6, 9]);

    // Mixed text: the three lengths differ.
    let mixed = "Jose\u{301} \u{1f469}\u{200d}\u{1f4bb} \u{1f1fa}\u{1f1f8}\r\n";
    lengths(mixed, 29, 14, 9);

    // Bounded entry points: the input limit first, then UTF-8, with no partial result.
    let whole = "x\u{1f642}y".as_bytes();
    for cut in 2..5 {
        assert_eq!(bounded_text_lengths_utf8(&whole[..cut], limit(6)), Err(GraphemeError::InvalidUtf8 { valid_up_to: 1 }));
        assert!(bounded_grapheme_boundaries_utf8(&whole[..cut], limit(6)).is_err());
    }
    assert_eq!(bounded_text_lengths_utf8(&[0xff, 0xff], limit(1)), Err(GraphemeError::InputTooLong));
    assert_eq!(bounded_text_lengths_utf8(&[0xff, 0xff], limit(2)), Err(GraphemeError::InvalidUtf8 { valid_up_to: 0 }));
    assert_eq!(bounded_text_lengths_utf8(&[0x61, 0xcc, 0x81, 0xcc], limit(4)), Err(GraphemeError::InvalidUtf8 { valid_up_to: 3 }));
    assert_eq!(bounded_text_lengths_utf8(&[0xed, 0xa0, 0x80], limit(3)), Err(GraphemeError::InvalidUtf8 { valid_up_to: 0 }));
    match bounded_grapheme_boundaries_utf8(&[0x61, 0x62, 0xff], limit(3)) {
        Err(GraphemeError::InvalidUtf8 { valid_up_to }) => assert_eq!(valid_up_to, 2),
        _ => panic!("invalid UTF-8 accepted"),
    }
    // The four kinds of invalid UTF-8: truncation, overlong form, surrogate and beyond U+10FFFF.
    refuses_utf8(&[0xf0, 0x9f, 0x99], 0);
    refuses_utf8(&[0xc0, 0x80], 0);
    refuses_utf8(&[0xc1, 0xbf], 0);
    refuses_utf8(&[0xe0, 0x80, 0xaf], 0);
    refuses_utf8(&[0xf0, 0x80, 0x80, 0x80], 0);
    refuses_utf8(&[0xed, 0xa0, 0x80], 0);
    refuses_utf8(&[0xed, 0xbf, 0xbf], 0);
    refuses_utf8(&[0xf4, 0x90, 0x80, 0x80], 0);
    refuses_utf8(&[0xf5, 0x80, 0x80, 0x80], 0);
    refuses_utf8(&[0xff], 0);
    // The same after valid multi-byte text ("é🙂", 6 bytes) and with valid text after them.
    for bad in [&[0xc0u8, 0x80][..], &[0xe0, 0x80, 0xaf], &[0xf0, 0x80, 0x80, 0x80], &[0xed, 0xa0, 0x80],
                &[0xf4, 0x90, 0x80, 0x80], &[0xf5, 0x80, 0x80, 0x80], &[0xf0, 0x9f, 0x99], &[0x80]] {
        let mut bytes = "\u{e9}\u{1f642}".as_bytes().to_vec();
        bytes.extend_from_slice(bad);
        bytes.extend_from_slice("x\u{301}".as_bytes());
        refuses_utf8(&bytes, 6);
    }
    // Scalars at the edges of each encoding length and next to the surrogates are accepted.
    for text in ["\u{d7ff}", "\u{e000}", "\u{10ffff}", "\u{80}", "\u{800}", "\u{10000}"] {
        assert_eq!(bounded_text_lengths_utf8(text.as_bytes(), limit(text.len())), Ok(text_lengths(text)));
    }
    assert_eq!(
        bounded_text_lengths_utf8("e\u{301}".as_bytes(), limit(3)),
        Ok(TextLengths { utf8_bytes: 3, scalars: 2, graphemes: 1 })
    );

    conjuncts();

    // Offsets inside a scalar and past the end.
    assert_eq!(next_grapheme_boundary("e\u{301}x", 2), Some(3));
    assert_eq!(next_grapheme_boundary("e\u{301}x", 5), None);
    assert!(!is_grapheme_boundary("\u{e9}", 1));
    assert!(!is_grapheme_boundary("\u{e9}", 3));
    assert_eq!(previous_scalar_boundary("\u{1f642}", 4), Some(0));
    assert_eq!(previous_scalar_boundary("\u{1f642}", 2), None);
    assert_eq!(previous_scalar_boundary("\u{1f642}", 0), None);
}

fn main() {
    tiny();
    let mode = std::env::args().nth(1).unwrap_or_default();
    if mode == "--tiny" {
        println!("grapheme tiny regression tests passed");
        return;
    }
    if mode == "--unicode-version" {
        println!("{}", UNICODE_VERSION);
        return;
    }
    if mode == "--profile" {
        println!("{}", GRAPHEME_RULE_PROFILE);
        return;
    }
    if mode != "--ucd" && mode != "--ucd-framed" {
        panic!("usage: grapheme_check --tiny | --unicode-version | --profile | --ucd | --ucd-framed");
    }
    // The proved byte check agrees with the engine's view of scalar starts on every byte.
    for b in 0..=255u8 {
        assert_eq!(unicode_bounds::is_utf8_continuation(b), b >= 128 && b < 192);
    }
    let mut out = Vec::new();
    for cp in 0..=0x10ffff {
        if let Some(ch) = char::from_u32(cp) {
            out.push(code(ch) + if is_extended_pictographic(ch) { 16 } else { 0 } + 32 * conjunct_code(ch));
        }
    }
    let mut input = Vec::new();
    std::io::stdin().read_to_end(&mut input).unwrap();
    let mut texts: Vec<&str> = Vec::new();
    if mode == "--ucd" {
        texts = std::str::from_utf8(&input).unwrap().split('\0').collect();
    } else {
        let mut at = 0;
        while at < input.len() {
            let n = u32::from_be_bytes([input[at], input[at + 1], input[at + 2], input[at + 3]]) as usize;
            texts.push(std::str::from_utf8(&input[at + 4..at + 4 + n]).unwrap());
            at += 4 + n;
        }
    }
    for text in texts {
        let found = consistent(text);
        out.extend_from_slice(&(found.len() as u32).to_be_bytes());
        for offset in found {
            out.extend_from_slice(&(offset as u32).to_be_bytes());
        }
        out.extend_from_slice(&(grapheme_count(text) as u32).to_be_bytes());
    }
    std::io::stdout().write_all(&out).unwrap();
}
