// Self-check of the optional word boundary crate (src/word.rs) and stream producer for
// tests/word_ucd.py.
//
//   word_check --tiny   only the small fixed regression tests, then exit
//   word_check --unicode-version
//                       after the fixed tests, print UNICODE_VERSION
//   word_check --profile
//                       after the fixed tests, print WORD_RULE_PROFILE
//   word_check --ucd    after the fixed tests: one byte per scalar (property code, plus 32 when
//                       Extended_Pictographic), then for each NUL-separated string on standard
//                       input its boundaries, one byte per segment (1 for a word segment), its
//                       segment count and its word count
//   word_check --ucd-framed
//                       the same, but each string on standard input follows its UTF-8 length as
//                       4 bytes (big-endian), so a string may hold U+0000 (the 18.0.0
//                       WordBreakTest.txt has such lines)
//
// The same tests run against a crate of either word rule profile. Expected values are those of
// UAX #29 revision 41 (Unicode 15.0.0, profile "uax29-r41") and revision 49 (Unicode 18.0.0,
// profile "uax29-r49"), worked out from the rules, which are the same in both revisions, and the
// property files of each version; where the two versions' data differ, a test states both
// (`profiled`). tests/word_ucd.py checks the same texts against its rules reference, which
// reproduces every line of the version's WordBreakTest.txt. tests/planted.py checks that the
// fixed tests fail when a rule or the table is broken. The grapheme crate (of the same version) is
// used only to show where the two kinds of boundary differ: neither crate reads the other.
use cascabel_unicode_grapheme::{grapheme_boundaries, grapheme_count, is_grapheme_boundary, GRAPHEME_RULE_PROFILE};
use cascabel_unicode_word::{
    bounded_word_boundaries_utf8, bounded_word_counts, bounded_word_counts_utf8, bounded_word_segments_utf8,
    is_extended_pictographic, is_word_boundary, is_word_segment, next_word_boundary, word_boundaries_from, segment_count, word_boundaries,
    word_break, word_count, word_counts, word_segments, words, WordBreak, WordCounts, WordError, WordLimits,
    UNICODE_VERSION, WORD_RULE_PROFILE,
};
use std::io::{Read, Write};
use std::time::{Duration, Instant};

const ORDER: [WordBreak; 19] = [
    WordBreak::Other,
    WordBreak::CR,
    WordBreak::LF,
    WordBreak::Newline,
    WordBreak::Extend,
    WordBreak::ZWJ,
    WordBreak::RegionalIndicator,
    WordBreak::Format,
    WordBreak::Katakana,
    WordBreak::HebrewLetter,
    WordBreak::ALetter,
    WordBreak::SingleQuote,
    WordBreak::DoubleQuote,
    WordBreak::MidNumLet,
    WordBreak::MidLetter,
    WordBreak::MidNum,
    WordBreak::Numeric,
    WordBreak::ExtendNumLet,
    WordBreak::WSegSpace,
];

// One scalar of each property, in the order above, none Extended_Pictographic.
const SAMPLES: [char; 19] = [
    '\u{4e2d}', '\r', '\n', '\u{2028}', '\u{301}', '\u{200d}', '\u{1f1e6}', '\u{ad}', '\u{30ab}', '\u{5d0}', 'a', '\'',
    '"', '.', ':', ',', '1', '_', ' ',
];

fn code(ch: char) -> u8 {
    let p = word_break(ch);
    let mut code = 0;
    while ORDER[code] != p {
        code += 1;
    }
    code as u8
}

// The profile of the crate under test: true for "uax29-r49" (Unicode 18.0.0 data), false for
// "uax29-r41" (15.0.0). Any other profile stops the test: its expected values are not written
// here. The grapheme crate the test is built with must be of the same Unicode version.
fn r49() -> bool {
    let r49 = if WORD_RULE_PROFILE == "uax29-r41" {
        assert_eq!(UNICODE_VERSION, "15.0.0");
        false
    } else {
        assert_eq!(WORD_RULE_PROFILE, "uax29-r49");
        assert_eq!(UNICODE_VERSION, "18.0.0");
        true
    };
    assert_eq!(GRAPHEME_RULE_PROFILE, WORD_RULE_PROFILE);
    r49
}

// The boundaries of `text` are `r49` under profile "uax29-r49" and `r41` under "uax29-r41".
fn profiled(text: &str, r49_want: &[usize], r41_want: &[usize]) {
    if r49() {
        check(text, r49_want);
    } else {
        check(text, r41_want);
    }
}

fn limit(max_input_bytes: usize) -> WordLimits {
    WordLimits { max_input_bytes }
}

// Every way of reading the boundaries agrees with the iterator, and the bounded entry points
// accept at the exact limit and refuse one byte under it. Offsets are swept exhaustively for
// texts up to 4 KiB.
fn consistent(text: &str) -> Vec<usize> {
    let found: Vec<usize> = word_boundaries(text).collect();
    assert_eq!(found[0], 0);
    assert_eq!(*found.last().unwrap(), text.len());
    for pair in found.windows(2) {
        assert!(pair[0] < pair[1]);
    }
    let count = found.len() - 1;
    assert_eq!(segment_count(text), count);
    let segments: Vec<&str> = word_segments(text).collect();
    assert_eq!(segments.len(), count);
    assert_eq!(segments.concat(), text);
    let expected_words: Vec<&str> = segments.iter().copied().filter(|s| is_word_segment(s)).collect();
    let found_words: Vec<&str> = words(text).collect();
    assert_eq!(found_words, expected_words);
    assert_eq!(word_count(text), expected_words.len());
    let counts = WordCounts { utf8_bytes: text.len(), scalars: text.chars().count(), segments: count,
                              words: expected_words.len() };
    assert_eq!(word_counts(text), counts);
    assert_eq!(bounded_word_counts(text, limit(text.len())), Ok(counts));
    assert_eq!(bounded_word_counts_utf8(text.as_bytes(), limit(text.len())), Ok(counts));
    let via_bytes: Vec<usize> = bounded_word_boundaries_utf8(text.as_bytes(), limit(text.len())).unwrap().collect();
    assert_eq!(via_bytes, found);
    let via_segments: Vec<&str> = bounded_word_segments_utf8(text.as_bytes(), limit(text.len())).unwrap().collect();
    assert_eq!(via_segments, segments);
    if !text.is_empty() {
        assert_eq!(bounded_word_counts(text, limit(text.len() - 1)), Err(WordError::InputTooLong));
        assert_eq!(bounded_word_counts_utf8(text.as_bytes(), limit(text.len() - 1)), Err(WordError::InputTooLong));
        assert!(bounded_word_boundaries_utf8(text.as_bytes(), limit(text.len() - 1)).is_err());
        assert!(bounded_word_segments_utf8(text.as_bytes(), limit(text.len() - 1)).is_err());
    }
    if text.len() <= 4096 {
        let mut next = 0;
        for offset in 0..=text.len() + 1 {
            while next < found.len() && found[next] < offset {
                next += 1;
            }
            let want = if offset > text.len() { None } else { Some(found[next]) };
            assert_eq!(next_word_boundary(text, offset), want);
            // The forward cursor from this offset yields the iterator's boundaries from here on.
            let from: Vec<usize> = word_boundaries_from(text, offset).collect();
            if offset > text.len() {
                assert!(from.is_empty());
            } else {
                assert_eq!(&from[..], &found[next..]);
            }
            let on = next < found.len() && found[next] == offset;
            assert_eq!(is_word_boundary(text, offset), on);
        }
    }
    if text.len() <= 256 {
        // The cursor steps as calling the existing function once per boundary does.
        for offset in 0..=text.len() {
            let mut stepped = Vec::new();
            let mut at = next_word_boundary(text, offset);
            while let Some(b) = at {
                stepped.push(b);
                at = if b == text.len() { None } else { next_word_boundary(text, b + 1) };
            }
            let from: Vec<usize> = word_boundaries_from(text, offset).collect();
            assert_eq!(from, stepped);
            // A clone taken part of the way continues as the original does.
            let mut cursor = word_boundaries_from(text, offset);
            cursor.next();
            let saved = cursor.clone();
            assert_eq!(saved.collect::<Vec<usize>>(), cursor.collect::<Vec<usize>>());
        }
    }
    found
}

// The long runs below (100,000 scalars) take a linear implementation well under a second; one
// whose cost is quadratic in the length of a run takes minutes. Called between steps, this fails
// once `start` is more than 30 seconds old, so such a regression fails here instead of hanging.
fn within_budget(start: Instant) {
    assert!(start.elapsed() < Duration::from_secs(30), "over the time budget: is the cost quadratic in the run?");
}

// The boundaries of the iterator over `text` are 0, then every `step` bytes up to the end, read
// with a time budget between boundaries.
fn evenly_spaced(text: &str, step: usize) {
    let start = Instant::now();
    let mut want = 0;
    for (i, offset) in word_boundaries(text).enumerate() {
        assert_eq!(offset, want);
        want += step;
        if i % 1024 == 0 {
            within_budget(start);
        }
    }
    assert_eq!(want, text.len() + step);
    within_budget(start);
}

// `is_word_boundary` at every byte offset of `text` is true exactly at the offsets of `want`,
// read with a time budget.
fn boundary_at_every_offset(text: &str, want: &[usize]) {
    let start = Instant::now();
    for offset in 0..=text.len() {
        assert_eq!(is_word_boundary(text, offset), want.contains(&offset));
        if offset % 1024 == 0 {
            within_budget(start);
        }
    }
    within_budget(start);
}

fn check(text: &str, want: &[usize]) {
    let found = consistent(text);
    if found != want {
        eprintln!("word boundaries of {:?}", text);
    }
    assert_eq!(found, want);
}

// The segments of `text` and which of them are words.
fn segments(text: &str, want: &[(&str, bool)]) {
    consistent(text);
    let found: Vec<(&str, bool)> = word_segments(text).map(|s| (s, is_word_segment(s))).collect();
    assert_eq!(found, want);
}

fn counts(text: &str, utf8_bytes: usize, scalars: usize, segments: usize, words: usize) {
    assert_eq!(word_counts(text), WordCounts { utf8_bytes, scalars, segments, words });
}

// Both `_utf8` entry points refuse `bytes` as invalid UTF-8 at `valid_up_to` with the limit at
// its length, and as too long with the limit one byte under it (the limit is checked first).
fn refuses_utf8(bytes: &[u8], valid_up_to: usize) {
    let invalid = WordError::InvalidUtf8 { valid_up_to };
    assert_eq!(bounded_word_counts_utf8(bytes, limit(bytes.len())), Err(invalid));
    assert_eq!(bounded_word_boundaries_utf8(bytes, limit(bytes.len())).err(), Some(invalid));
    assert_eq!(bounded_word_segments_utf8(bytes, limit(bytes.len())).err(), Some(invalid));
    assert_eq!(bounded_word_counts_utf8(bytes, limit(bytes.len() - 1)), Err(WordError::InputTooLong));
    assert_eq!(bounded_word_boundaries_utf8(bytes, limit(bytes.len() - 1)).err(), Some(WordError::InputTooLong));
}

// What differs between the two profiles: only the data (the rules of revisions 41 and 49 are the
// same). The values below are those of WordBreakProperty.txt and emoji-data.txt of each version;
// USAGE.md, "Word rule profiles", lists every scalar assigned in 15.0.0 whose value changed.
fn profile_data() {
    let r49 = r49();
    // Format excludes Grapheme_Cluster_Break=Prepend in revision 49: the Prepend scalars that were
    // Format are Numeric (Line_Break Numeric) or, U+070F, ALetter.
    for ch in ['\u{600}', '\u{601}', '\u{602}', '\u{603}', '\u{604}', '\u{605}', '\u{6dd}', '\u{890}', '\u{891}',
               '\u{8e2}', '\u{110bd}', '\u{110cd}'] {
        assert_eq!(word_break(ch), if r49 { WordBreak::Numeric } else { WordBreak::Format });
    }
    assert_eq!(word_break('\u{70f}'), if r49 { WordBreak::ALetter } else { WordBreak::Format });
    assert_eq!(word_break('\u{b8}'), if r49 { WordBreak::ALetter } else { WordBreak::Other }); // CEDILLA
    assert_eq!(word_break('\u{19da}'), if r49 { WordBreak::Numeric } else { WordBreak::Other });
    for ch in ['\u{fe10}', '\u{fe14}'] {
        assert_eq!(word_break(ch), if r49 { WordBreak::Other } else { WordBreak::MidNum });
    }
    // Still Format, and still MidNum, in both.
    assert_eq!(word_break('\u{ad}'), WordBreak::Format);
    assert_eq!(word_break('\u{200e}'), WordBreak::Format);
    assert_eq!(word_break('\u{fe50}'), WordBreak::MidNum);
    // Extended_Pictographic is narrower in 18.0.0 (707 scalars fewer, 660 of them assigned in
    // 15.0.0), which moves WB3c.
    for ch in ['\u{2701}', '\u{2610}', '\u{1f000}', '\u{1fa00}'] {
        assert_eq!(is_extended_pictographic(ch), !r49);
    }
    for ch in ['\u{2764}', '\u{1f469}', '\u{1f4bb}', '\u{a9}'] {
        assert!(is_extended_pictographic(ch));
    }
    profiled("\u{600}a", &[0, 3], &[0, 2, 3]);
    profiled("\u{70f}a", &[0, 3], &[0, 2, 3]);
    profiled("\u{890}\u{661}", &[0, 5], &[0, 3, 5]);
    profiled("\u{110bd}1", &[0, 5], &[0, 4, 5]);
    // WordBreakTest.txt 18.0.0 line 1831 (the end of it): U+06DD is Numeric, so WB8 joins it.
    profiled(" \u{6dd}\u{661}", &[0, 1, 5], &[0, 3, 5]);
    profiled("a\u{b8}b", &[0, 4], &[0, 1, 3, 4]);
    profiled("1\u{fe10}2", &[0, 1, 4, 5], &[0, 5]);
    profiled("1\u{fe14}2", &[0, 1, 4, 5], &[0, 5]);
    profiled("\u{19da}\u{19da}", &[0, 6], &[0, 3, 6]);
    // WordBreakTest.txt 18.0.0 lines 1853 and 1854: U+2701 is no longer Extended_Pictographic.
    profiled("\u{2701}\u{200d}\u{2701}", &[0, 6, 9], &[0, 9]);
    profiled("a\u{200d}\u{2701}", &[0, 4, 7], &[0, 7]);
    profiled("a\u{200d}\u{2610}", &[0, 4, 7], &[0, 7]);
    // Unchanged emoji sequences.
    check("\u{1f469}\u{200d}\u{1f4bb}", &[0, 11]);
    check("\u{2764}\u{fe0f}\u{200d}\u{1f525}", &[0, 13]);
}

// Indic conjuncts: the word rules (the same in both profiles) do not read Indic_Conjunct_Break.
// Viramas and other linkers are Extend for words (WB4), so a conjunct of ALetter consonants is
// inside one word whether or not GB9c joins it into one grapheme cluster; consonants that are
// Other for words (Myanmar, Khmer: Line_Break Complex_Context) each start a segment, even inside
// a GB9c cluster (tests/fixtures/word-in-grapheme-18.0.0.txt).
fn conjuncts() {
    check("\u{915}\u{94d}\u{937}", &[0, 9]); // Devanagari KA VIRAMA SSA
    check("\u{915}\u{94d}\u{937}\u{93f}", &[0, 12]);
    check("\u{915}\u{94d}\u{200d}\u{937}", &[0, 12]); // with ZWJ
    check("\u{915}\u{94d}\u{200c}\u{937}", &[0, 12]); // with ZWNJ, Extend for words
    check("\u{d15}\u{d4d}\u{d30}", &[0, 9]); // Malayalam
    check("\u{995}\u{9cd}\u{9b7} \u{915}\u{94d}\u{937}", &[0, 9, 10, 19]);
    check("\u{1000}\u{1039}\u{1001}", &[0, 6, 9]); // Myanmar
    check("\u{1780}\u{17d2}\u{1781}", &[0, 6, 9]); // Khmer
    segments("\u{915}\u{94d}\u{937} \u{1000}\u{1039}\u{1001}",
             &[("\u{915}\u{94d}\u{937}", true), (" ", false), ("\u{1000}\u{1039}", false), ("\u{1001}", false)]);
    // A long run of linkers and nuktas after a consonant stays in the word (WB4), read once.
    let mut run = String::from("\u{915}");
    for _ in 0..50000 {
        run.push('\u{94d}');
        run.push('\u{93c}');
    }
    run.push('\u{937}');
    evenly_spaced(&run, run.len());
    boundary_at_every_offset(&run, &[0, run.len()]);
    // A long Format run at the start of text: WB4 does not attach it there, so the first Format is
    // a segment of its own and the rest attach to it.
    let mut format = String::new();
    for _ in 0..100000 {
        format.push('\u{ad}');
    }
    format.push('a');
    let n = format.len();
    let start = Instant::now();
    let found: Vec<usize> = word_boundaries(&format).collect();
    within_budget(start);
    assert_eq!(found, [0, n - 1, n]);
    boundary_at_every_offset(&format, &[0, n - 1, n]);
    assert_eq!(next_word_boundary(&format, 1), Some(n - 1));
    counts(&format, n, 100001, 2, 1);
}

// Word boundaries that are also grapheme cluster boundaries: positions a caret may take when
// moving by words. The word and grapheme results themselves are unchanged.
fn caret_word_stops(text: &str) -> impl Iterator<Item = usize> + '_ {
    word_boundaries(text).filter(move |&b| is_grapheme_boundary(text, b))
}

// The forward cursor from fixed offsets: inside a Regional_Indicator run (the parity before the
// offset is read once and carried), inside a scalar, at the end and past it.
fn cursor_fixed() {
    let flags = "\u{1f1e6}\u{1f1e8}\u{1f1e6}\u{1f1e8}\u{1f1e6}";
    assert_eq!(word_boundaries_from(flags, 0).collect::<Vec<usize>>(), vec![0, 8, 16, 20]);
    assert_eq!(word_boundaries_from(flags, 4).collect::<Vec<usize>>(), vec![8, 16, 20]);
    assert_eq!(word_boundaries_from(flags, 9).collect::<Vec<usize>>(), vec![16, 20]);
    assert_eq!(word_boundaries_from(flags, 12).collect::<Vec<usize>>(), vec![16, 20]);
    assert_eq!(word_boundaries_from(flags, 20).collect::<Vec<usize>>(), vec![20]);
    assert_eq!(word_boundaries_from(flags, 21).next(), None);
    assert_eq!(word_boundaries_from("", 0).collect::<Vec<usize>>(), vec![0]);
    assert_eq!(word_boundaries_from("", 1).next(), None);
    // Inside a word the cursor carries the letters read once (WB5).
    assert_eq!(word_boundaries_from("ab cd", 1).collect::<Vec<usize>>(), vec![2, 3, 5]);
}

fn tiny() {
    cursor_fixed();
    // Properties of fixed scalars.
    for (i, ch) in SAMPLES.iter().enumerate() {
        assert_eq!(word_break(*ch), ORDER[i]);
        assert!(!is_extended_pictographic(*ch));
    }
    assert_eq!(word_break('\u{1f469}'), WordBreak::Other);
    assert!(is_extended_pictographic('\u{1f469}'));
    assert_eq!(word_break('\u{1f3fd}'), WordBreak::Extend);
    assert_eq!(word_break('\u{fe0f}'), WordBreak::Extend);
    assert_eq!(word_break('\u{903}'), WordBreak::Extend); // a SpacingMark is Extend for words
    assert_eq!(word_break('\u{200b}'), WordBreak::Other); // ZERO WIDTH SPACE is not Format
    assert_eq!(word_break('\t'), WordBreak::Other); // a tab is not WSegSpace
    assert_eq!(word_break('\u{a0}'), WordBreak::Other); // NO-BREAK SPACE is Glue, not WSegSpace
    assert_eq!(word_break('\u{3042}'), WordBreak::Other); // Hiragana
    assert_eq!(word_break('\u{e01}'), WordBreak::Other); // Thai
    assert_eq!(word_break('\u{ac00}'), WordBreak::ALetter); // Hangul
    assert_eq!(word_break('\u{ff10}'), WordBreak::Numeric);
    assert_eq!(word_break('\u{2019}'), WordBreak::MidNumLet);
    assert_eq!(word_break('\u{5f4}'), WordBreak::MidLetter);
    assert_eq!(word_break('\u{202f}'), WordBreak::ExtendNumLet);
    assert_eq!(word_break('\u{24c2}'), WordBreak::ALetter);
    assert!(is_extended_pictographic('\u{24c2}'));
    // Every ASCII scalar (src/word.rs answers these without the table), as WordBreakProperty.txt
    // 15.0.0 lists them (lines 21, 27, 48, 54, 60, 666, 667, 1326, 1340, 1341, 1359, 1371, 1441
    // and 1459); every other ASCII scalar is Other, and none is Extended_Pictographic (emoji-data.txt
    // lists # and the digits as Emoji, not Extended_Pictographic).
    for cp in 0u8..0x80 {
        let want = match cp {
            b'"' => WordBreak::DoubleQuote,
            b'\'' => WordBreak::SingleQuote,
            0x0d => WordBreak::CR,
            0x0a => WordBreak::LF,
            0x0b | 0x0c => WordBreak::Newline,
            b'A'..=b'Z' | b'a'..=b'z' => WordBreak::ALetter,
            b':' => WordBreak::MidLetter,
            b',' | b';' => WordBreak::MidNum,
            b'.' => WordBreak::MidNumLet,
            b'0'..=b'9' => WordBreak::Numeric,
            b'_' => WordBreak::ExtendNumLet,
            b' ' => WordBreak::WSegSpace,
            _ => WordBreak::Other,
        };
        assert_eq!(word_break(cp as char), want);
        assert!(!is_extended_pictographic(cp as char));
    }
    assert_eq!(word_break('\u{7f}'), WordBreak::Other); // DELETE: a control, not Format
    assert_eq!(word_break('\u{c}'), WordBreak::Newline); // FORM FEED

    // WB1, WB2: empty input has the one boundary 0 and no segment.
    check("", &[0]);
    assert_eq!(word_segments("").count(), 0);
    assert_eq!(words("").count(), 0);
    counts("", 0, 0, 0, 0);
    assert_eq!(next_word_boundary("", 0), Some(0));
    assert_eq!(next_word_boundary("", 1), None);
    assert!(is_word_boundary("", 0));
    assert!(!is_word_boundary("", 1));

    // The annex's example (Figures 1 and 2): words and the segments between them.
    let quick = "The quick (\u{201c}brown\u{201d}) fox can\u{2019}t jump 32.3 feet, right?";
    check(quick, &[0, 3, 4, 9, 10, 11, 14, 19, 22, 23, 24, 27, 28, 35, 36, 40, 41, 45, 46, 50, 51, 52, 57, 58]);
    let found: Vec<&str> = words(quick).collect();
    assert_eq!(found, ["The", "quick", "brown", "fox", "can\u{2019}t", "jump", "32.3", "feet", "right"]);
    counts(quick, 58, 52, 23, 9);

    // WB3 to WB3b: CR LF is one segment; line ends stand alone.
    check("a\r\nb", &[0, 1, 3, 4]);
    check("\n\r", &[0, 1, 2]);
    check("\r\n\r\n", &[0, 2, 4]);
    check("a\u{2028}b", &[0, 1, 4, 5]);
    check("a\u{b}\u{c}\u{85}b", &[0, 1, 2, 3, 5, 6]);
    // After Newline, WB3a breaks before an Extend, which stands alone (WB4 does not attach it).
    check("a\u{2028}\u{301}b", &[0, 1, 4, 6, 7]);
    check("a\u{c}\u{301}b", &[0, 1, 2, 4, 5]);
    segments("\r\n", &[("\r\n", false)]);

    // WB3d: horizontal whitespace stays together; WB3d sees the scalars as written.
    check("a  b", &[0, 1, 3, 4]);
    check("a \u{3000}\u{2003}b", &[0, 1, 8, 9]);
    check("  \u{301} ", &[0, 4, 5]);
    check(" \u{301} ", &[0, 3, 4]);
    check("a\t b", &[0, 1, 2, 3, 4]);

    // WB4: Extend, Format and ZWJ join what precedes them, except after sot and line ends,
    // where they stand alone.
    check("a\u{301}\u{301}b", &[0, 6]);
    check("\u{301}a", &[0, 2, 3]);
    check("\u{301}\u{301}a", &[0, 4, 5]);
    check("\n\u{301}a", &[0, 1, 3, 4]);
    check("\r\n\u{200d}a", &[0, 2, 5, 6]);
    segments("\u{301}a", &[("\u{301}", false), ("a", true)]);
    // Format characters inside a word (the annex: no break in <ALetter><LRM><ALetter> or
    // <ALetter><LRM>, a break before the letter in <LRM><ALetter>).
    check("a\u{ad}b", &[0, 4]);
    check("a\u{200e}b", &[0, 5]);
    check("a\u{200e}", &[0, 4]);
    check("\u{200e}a", &[0, 3, 4]);
    check("\u{ad}a", &[0, 2, 3]);
    check("1\u{2060}2", &[0, 5]);
    check("a\u{200b}b", &[0, 1, 4, 5]); // ZERO WIDTH SPACE is Other
    // A long Extend run is part of the word.
    let mut run = String::from("a");
    for _ in 0..100000 {
        run.push('\u{301}');
    }
    run.push('b');
    evenly_spaced(&run, 200002);
    check(&run, &[0, 200002]);
    counts(&run, 200002, 100002, 1, 1);
    assert_eq!(next_word_boundary(&run, 1), Some(200002));
    assert_eq!(next_word_boundary(&run, 150001), Some(200002));
    assert!(!is_word_boundary(&run, 199999));
    assert!(!is_word_boundary(&run, 200001));
    // Inside the run, WB4 answers from the scalar before the offset and the scalar at it, so
    // asking at every offset reads the run about once, not once per offset.
    boundary_at_every_offset(&run, &[0, 200002]);
    // The same for a long Format run after a letter (U+00AD SOFT HYPHEN), with the iterator too.
    let mut soft = String::from("a");
    for _ in 0..100000 {
        soft.push('\u{ad}');
    }
    soft.push('b');
    evenly_spaced(&soft, 200002);
    boundary_at_every_offset(&soft, &[0, 200002]);
    check(&soft, &[0, 200002]);
    counts(&soft, 200002, 100002, 1, 1);
    assert_eq!(next_word_boundary(&soft, 100001), Some(200002));

    // WB5 to WB7: letters across MidLetter, MidNumLet and Single_Quote, but only between letters.
    check("can't", &[0, 5]);
    check("can\u{2019}t", &[0, 7]);
    check("'tis", &[0, 1, 4]);
    check("dogs'", &[0, 4, 5]);
    check("e.g.", &[0, 3, 4]);
    check("example.com", &[0, 11]);
    check("AIK:are", &[0, 7]);
    check("a.b", &[0, 3]);
    check("a.", &[0, 1, 2]);
    check("a..b", &[0, 1, 2, 3, 4]);
    check("a.1", &[0, 1, 2, 3]);
    check("a,b", &[0, 1, 2, 3]);
    check("a-b", &[0, 1, 2, 3]);
    check("l\u{b7}l", &[0, 4]);
    // The one-item lookahead of WB6 reads across Extend, Format and ZWJ after the MidLetter.
    check("a.\u{301}b", &[0, 5]);
    check("a.\u{301}", &[0, 1, 4]);
    check("a.\u{301} b", &[0, 1, 4, 5, 6]);
    check("a\u{301}.\u{ad}\u{200d}b", &[0, 10]);
    let mut gap = String::from("a.");
    for _ in 0..100000 {
        gap.push('\u{301}');
    }
    let mut joined = gap.clone();
    joined.push('b');
    check(&joined, &[0, 200003]);
    gap.push(' ');
    check(&gap, &[0, 1, 200002, 200003]);
    assert_eq!(next_word_boundary(&joined, 1), Some(200003));
    assert!(!is_word_boundary(&joined, 1));
    assert!(is_word_boundary(&gap, 1));

    // WB7a to WB7c: Hebrew letters with quotation marks.
    check("\u{5e6}\u{5d4}\u{5f4}\u{5dc}", &[0, 8]); // with HEBREW PUNCTUATION GERSHAYIM
    check("\u{5e6}\u{5d4}\"\u{5dc}", &[0, 7]); // with QUOTATION MARK, WB7b and WB7c
    check("\u{5d0}\"", &[0, 2, 3]);
    check("\"\u{5d0}", &[0, 1, 3]);
    check("\u{5d2}'", &[0, 3]); // WB7a
    check("a'", &[0, 1, 2]);
    check("a\"b", &[0, 1, 2, 3]);
    check("\u{5d0}\"\u{301}\u{5d1}", &[0, 7]);
    // WB7b and WB7c need a Hebrew letter on both sides of the Double_Quote, not any letter.
    check("\u{5d0}\"a", &[0, 2, 3, 4]);
    check("a\"\u{5d0}", &[0, 1, 2, 4]);
    segments("\u{5d0}\" \u{5d1}", &[("\u{5d0}", true), ("\"", false), (" ", false), ("\u{5d1}", true)]);

    // WB8 to WB12: numbers with separators, and digits next to letters.
    check("3.14", &[0, 4]);
    check("1,234.56", &[0, 8]);
    check("1;5", &[0, 3]);
    check("1:5", &[0, 1, 2, 3]);
    check("1,,2", &[0, 1, 2, 3, 4]);
    check("1.", &[0, 1, 2]);
    check(",5", &[0, 1, 2]);
    check("1.\u{301}5", &[0, 5]);
    check("3a", &[0, 2]);
    check("A3", &[0, 2]);
    check("abc123def", &[0, 9]);
    check("x86_64", &[0, 6]);
    check("IPv6", &[0, 4]);
    check("\u{661}\u{66c}\u{662}", &[0, 6]);
    check("\u{ff11}\u{ff12}", &[0, 6]);
    check("1.5.a", &[0, 3, 4, 5]);

    // WB13: Katakana joins; Hiragana (Other) does not.
    check("\u{30ab}\u{30bf}\u{30ab}\u{30ca}", &[0, 12]);
    check("\u{3072}\u{3089}\u{304c}\u{306a}", &[0, 3, 6, 9, 12]);
    check("\u{30ab}\u{30bf}\u{30ab}\u{30ca}\u{3072}\u{3089}\u{304c}\u{306a}", &[0, 12, 15, 18, 21, 24]);
    check("\u{30fc}\u{30ab}", &[0, 6]);

    // WB13a, WB13b: ExtendNumLet joins letters, digits, Katakana and itself.
    check("foo_bar", &[0, 7]);
    check("__init__", &[0, 8]);
    check("_a", &[0, 2]);
    check("a_", &[0, 2]);
    check("1_", &[0, 2]);
    check("\u{30ab}_\u{30ab}", &[0, 7]);
    check("a\u{202f}b", &[0, 5]);
    check("a\u{203f}b", &[0, 5]);
    segments("foo_bar __init__ _", &[("foo_bar", true), (" ", false), ("__init__", true), (" ", false), ("_", false)]);

    // WB3c: ZWJ before Extended_Pictographic; emoji sequences are one segment, not words.
    check("\u{1f469}\u{200d}\u{1f4bb}", &[0, 11]);
    check("\u{1f468}\u{200d}\u{1f469}\u{200d}\u{1f467}", &[0, 18]);
    check("\u{200d}\u{1f4bb}", &[0, 7]);
    check("a\u{200d}\u{1f4bb}", &[0, 8]);
    check("\u{1f44d}\u{1f3fd}", &[0, 8]);
    check("\u{2764}\u{fe0f}", &[0, 6]);
    check("\u{1f469}\u{1f4bb}", &[0, 4, 8]);
    check("\u{1f469}\u{200d}a", &[0, 7, 8]);
    check("1\u{fe0f}\u{20e3}", &[0, 7]);
    segments("\u{1f469}\u{200d}\u{1f4bb} ok", &[("\u{1f469}\u{200d}\u{1f4bb}", false), (" ", false), ("ok", true)]);
    segments("a\u{200d}\u{1f4bb}", &[("a\u{200d}\u{1f4bb}", true)]);
    segments("1\u{fe0f}\u{20e3}", &[("1\u{fe0f}\u{20e3}", true)]);

    // WB15, WB16: regional indicators pair from the left, across Extend, Format and ZWJ (WB4),
    // including odd runs.
    let (u, s, d, e) = ("\u{1f1fa}", "\u{1f1f8}", "\u{1f1e9}", "\u{1f1ea}");
    check(&[u, s].concat(), &[0, 8]);
    check(&[u, s, d].concat(), &[0, 8, 12]);
    check(&[u, s, d, e].concat(), &[0, 8, 16]);
    check(&[u, s, d, e, u].concat(), &[0, 8, 16, 20]);
    check(&["a", u, s, d].concat(), &[0, 1, 9, 13]);
    check(&[u, "\u{301}", s].concat(), &[0, 10]);
    check(&[u, "\u{200d}", s].concat(), &[0, 11]);
    check(&[u, s, "\u{301}", d].concat(), &[0, 10, 14]);
    check(&[u, "\u{301}", s, d, e].concat(), &[0, 10, 18]);
    check(&[u, "\n", s, d].concat(), &[0, 4, 5, 13]);
    let mut flags = String::new();
    for _ in 0..1001 {
        flags.push_str(u);
    }
    counts(&flags, 4004, 1001, 501, 0);
    assert_eq!(next_word_boundary(&flags, 4000), Some(4000));
    assert_eq!(next_word_boundary(&flags, 3996), Some(4000));
    assert_eq!(next_word_boundary(&flags, 3992), Some(3992));
    assert!(!is_word_boundary(&flags, 3996));
    assert!(is_word_boundary(&flags, 4000));
    // The pairing counts only consecutive Regional_Indicator items: another item ends the run.
    check(&[u, "\u{4e2d}", s, d].concat(), &[0, 4, 7, 15]);
    check(&["\u{4e2d}", s, d].concat(), &[0, 3, 11]);
    check(&[u, "\u{4e2d}\u{4e2d}", s, d].concat(), &[0, 4, 7, 10, 18]);
    check(&[u, "a", s, d, e].concat(), &[0, 4, 5, 13, 17]);
    // Runs of 100,000 Regional_Indicator, alone and each followed by an Extend, are read once by
    // the iterator: a boundary after every pair.
    let mut flags = String::new();
    let mut marked = String::new();
    for _ in 0..100000 {
        flags.push_str(u);
        marked.push_str(u);
        marked.push('\u{301}');
    }
    for (text, pair, scalars) in [(&flags, 8, 100000), (&marked, 12, 200000)] {
        evenly_spaced(text, pair);
        counts(text, text.len(), scalars, 50000, 0);
        let half = text.len() / 2;
        assert!(is_word_boundary(text, half));
        assert!(!is_word_boundary(text, half + pair / 2));
        assert_eq!(next_word_boundary(text, half + 4), Some(half + pair));
        assert_eq!(next_word_boundary(text, text.len() - 4), Some(text.len()));
    }

    // Scripts written without spaces: the default rules do not find words there. Ideographs,
    // Hiragana and Thai, Lao and Khmer letters are Other: each is a segment (with its marks).
    segments("\u{4e2d}\u{6587}\u{5b57}", &[("\u{4e2d}", false), ("\u{6587}", false), ("\u{5b57}", false)]);
    segments("\u{65e5}\u{672c}\u{8a9e}\u{306e}\u{30c6}\u{30ad}\u{30b9}\u{30c8}",
             &[("\u{65e5}", false), ("\u{672c}", false), ("\u{8a9e}", false), ("\u{306e}", false),
               ("\u{30c6}\u{30ad}\u{30b9}\u{30c8}", true)]);
    check("\u{e20}\u{e32}\u{e29}\u{e32}\u{e44}\u{e17}\u{e22}", &[0, 3, 6, 9, 12, 15, 18, 21]);
    check("\u{e9e}\u{eb2}\u{eaa}\u{eb2}\u{ea5}\u{eb2}\u{ea7}", &[0, 3, 6, 9, 12, 15, 18, 21]);
    check("\u{1797}\u{17b6}\u{179f}\u{17b6}\u{1781}\u{17d2}\u{1798}\u{17c2}\u{179a}", &[0, 6, 12, 18, 24, 27]);
    counts("\u{e20}\u{e32}\u{e29}\u{e32}\u{e44}\u{e17}\u{e22}", 21, 7, 7, 0);
    // Hangul syllables are ALetter: text without spaces stays one segment.
    segments("\u{b098}\u{b294} Chicago\u{c5d0} \u{c0b0}\u{b2e4}.",
             &[("\u{b098}\u{b294}", true), (" ", false), ("Chicago\u{c5d0}", true), (" ", false),
               ("\u{c0b0}\u{b2e4}", true), (".", false)]);

    // Word classification: from Word_Break values only.
    assert!(is_word_segment("a"));
    assert!(is_word_segment("\u{5d0}"));
    assert!(is_word_segment("7"));
    assert!(is_word_segment("\u{30ab}"));
    assert!(is_word_segment("\u{24c2}\u{fe0f}"));
    // Symbols and emoji that hold a scalar of a word value are words: digit keycaps, enclosed
    // Latin letters and squared Katakana. Other keycaps and symbols are not.
    segments("1\u{fe0f}\u{20e3}#\u{fe0f}\u{20e3}", &[("1\u{fe0f}\u{20e3}", true), ("#\u{fe0f}\u{20e3}", false)]);
    assert!(is_word_segment("\u{1f170}\u{fe0f}"));
    assert!(is_word_segment("\u{3300}"));
    assert!(!is_word_segment("\u{1f16a}"));
    assert!(!is_word_segment("\u{2764}\u{fe0f}"));
    assert!(!is_word_segment("_"));
    assert!(!is_word_segment(" "));
    assert!(!is_word_segment("\u{301}"));
    assert!(!is_word_segment("\u{4e2d}"));
    assert!(!is_word_segment("\u{1f1fa}\u{1f1f8}"));
    assert!(!is_word_segment(""));

    // Counts are four different numbers, and segments are not grapheme clusters.
    let mixed = "Jose\u{301} \u{1f469}\u{200d}\u{1f4bb}, \u{1f1fa}\u{1f1f8}\r\n3.5";
    counts(mixed, 33, 18, 8, 2);
    assert_eq!(grapheme_count(mixed), 13);
    // A word boundary is not always a grapheme cluster boundary under the default rules (the
    // examples of tests/fixtures/word-in-grapheme-VERSION.txt): Prepend scalars that are Format
    // (15.0.0 only) or ALetter for words, Thai and Lao SpacingMark scalars that are Other for
    // words, and (18.0.0, GB9c) conjuncts of consonants that are Other for words.
    // The first is the text of WordBreakTest.txt line 1725 and GraphemeBreakTest.txt line 613 of
    // 15.0.0 (lines 1848 and 837 of 18.0.0): WB16 counts regional indicators across ZWJ (WB4),
    // GB12 and GB13 do not.
    let official = ["a", u, "\u{200d}", s, d, "b"].concat();
    check(&official, &[0, 1, 12, 16, 17]);
    assert!(!is_grapheme_boundary(&official, 12));
    let mut inside = vec![("\u{d4e} ", 3), ("\u{e01}\u{e33}", 3), ("\u{e81}\u{eb3}", 3)];
    if r49() {
        inside.push(("\u{1000}\u{1039}\u{1001}", 6));
        inside.push(("\u{1780}\u{17d2}\u{1781}", 6));
    } else {
        inside.push(("\u{600}a", 2));
        inside.push(("\u{70f}a", 2));
    }
    for (text, offset) in inside {
        assert!(is_word_boundary(text, offset));
        assert!(!is_grapheme_boundary(text, offset));
        assert_eq!(grapheme_count(text), 1);
        assert_eq!(segment_count(text), 2);
    }
    // Neither crate changes the other: the word boundaries are those of the default word rules
    // whatever the clusters are, and a cursor that must stay on cluster boundaries moves by
    // grapheme boundaries, not word boundaries (USAGE.md, "Word boundaries and grapheme clusters").
    let myanmar = "\u{1000}\u{1039}\u{1001}";
    check(myanmar, &[0, 6, 9]);
    let clusters: Vec<usize> = grapheme_boundaries(myanmar).collect();
    assert_eq!(clusters, if r49() { vec![0, 9] } else { vec![0, 6, 9] });
    // Word boundaries that a caret may use: those that are also grapheme boundaries (the example
    // of USAGE.md, compiled here).
    let cursor: Vec<usize> = caret_word_stops(myanmar).collect();
    assert_eq!(cursor, clusters);
    let stops: Vec<usize> = caret_word_stops(&official).collect();
    assert_eq!(stops, [0, 1, 16, 17]);
    // And the other way: grapheme boundaries inside a segment.
    assert_eq!(segment_count(&[u, "\u{301}", s].concat()), 1);
    assert_eq!(grapheme_count(&[u, "\u{301}", s].concat()), 2);
    // Regional Indicator + Format: WB4 skips Format (U+00AD) so RI pairs across it;
    // grapheme treats Format as Control and breaks around it.
    let ri_fmt = [u, "\u{ad}", s].concat();
    check(&ri_fmt, &[0, 10]);
    assert_eq!(grapheme_boundaries(&ri_fmt).collect::<Vec<usize>>(), vec![0, 4, 6, 10]);
    // Emoji ZWJ vs WB3c: after Other (U+4E2D), WB3c still joins ZWJ × ExtPict (1 word segment),
    // while GB11 requires a preceding ExtPict (2 grapheme clusters).
    let non_extpict_zwj_emoji = "\u{4e2d}\u{200d}\u{1f4bb}";
    check(non_extpict_zwj_emoji, &[0, 10]);
    assert_eq!(grapheme_boundaries(non_extpict_zwj_emoji).collect::<Vec<usize>>(), vec![0, 6, 10]);
    // Both agree on ExtPict ZWJ ExtPict (1 segment, 1 grapheme, 0 words).
    let extpict_zwj_emoji = "\u{1f469}\u{200d}\u{1f4bb}";
    check(extpict_zwj_emoji, &[0, 11]);
    assert_eq!(grapheme_boundaries(extpict_zwj_emoji).collect::<Vec<usize>>(), vec![0, 11]);
    assert_eq!(word_count(extpict_zwj_emoji), 0);

    // Bounded entry points: the input limit first, then UTF-8, with no partial result.
    let whole = "x\u{1f642}y".as_bytes();
    for cut in 2..5 {
        assert_eq!(bounded_word_counts_utf8(&whole[..cut], limit(6)), Err(WordError::InvalidUtf8 { valid_up_to: 1 }));
        assert!(bounded_word_boundaries_utf8(&whole[..cut], limit(6)).is_err());
    }
    assert_eq!(bounded_word_counts_utf8(&[0xff, 0xff], limit(1)), Err(WordError::InputTooLong));
    assert_eq!(bounded_word_counts_utf8(&[0xff, 0xff], limit(2)), Err(WordError::InvalidUtf8 { valid_up_to: 0 }));
    match bounded_word_boundaries_utf8(&[0x61, 0x62, 0xff], limit(3)) {
        Err(WordError::InvalidUtf8 { valid_up_to }) => assert_eq!(valid_up_to, 2),
        _ => panic!("invalid UTF-8 accepted"),
    }
    // The kinds of invalid UTF-8: truncation, overlong form, surrogate and beyond U+10FFFF.
    refuses_utf8(&[0xf0, 0x9f, 0x99], 0);
    refuses_utf8(&[0xc0, 0x80], 0);
    refuses_utf8(&[0xe0, 0x80, 0xaf], 0);
    refuses_utf8(&[0xed, 0xa0, 0x80], 0);
    refuses_utf8(&[0xf4, 0x90, 0x80, 0x80], 0);
    refuses_utf8(&[0xff], 0);
    for bad in [&[0xc0u8, 0x80][..], &[0xed, 0xa0, 0x80], &[0xf4, 0x90, 0x80, 0x80], &[0xf0, 0x9f, 0x99], &[0x80]] {
        let mut bytes = "can\u{2019}t".as_bytes().to_vec();
        bytes.extend_from_slice(bad);
        bytes.extend_from_slice(b" ok");
        refuses_utf8(&bytes, 7);
    }
    assert_eq!(bounded_word_counts("ab", limit(1)), Err(WordError::InputTooLong));
    assert_eq!(bounded_word_counts("", limit(0)), Ok(WordCounts { utf8_bytes: 0, scalars: 0, segments: 0, words: 0 }));

    profile_data();
    conjuncts();

    // Offsets inside a scalar and past the end.
    assert_eq!(next_word_boundary("\u{e9}t\u{e9} x", 1), Some(5));
    assert_eq!(next_word_boundary("\u{e9}t\u{e9} x", 8), None);
    assert!(!is_word_boundary("\u{e9}", 1));
    assert!(!is_word_boundary("\u{e9}", 3));
}

fn main() {
    tiny();
    let mode = std::env::args().nth(1).unwrap_or_default();
    if mode == "--tiny" {
        println!("word tiny regression tests passed");
        return;
    }
    if mode == "--unicode-version" {
        println!("{}", UNICODE_VERSION);
        return;
    }
    if mode == "--profile" {
        println!("{}", WORD_RULE_PROFILE);
        return;
    }
    if mode != "--ucd" && mode != "--ucd-framed" {
        panic!("usage: word_check --tiny | --unicode-version | --profile | --ucd | --ucd-framed");
    }
    let mut out = Vec::new();
    for cp in 0..=0x10ffff {
        if let Some(ch) = char::from_u32(cp) {
            out.push(code(ch) + if is_extended_pictographic(ch) { 32 } else { 0 });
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
        for offset in &found {
            out.extend_from_slice(&(*offset as u32).to_be_bytes());
        }
        for segment in word_segments(text) {
            out.push(is_word_segment(segment) as u8);
        }
        out.extend_from_slice(&(segment_count(text) as u32).to_be_bytes());
        out.extend_from_slice(&(word_count(text) as u32).to_be_bytes());
    }
    std::io::stdout().write_all(&out).unwrap();
}
