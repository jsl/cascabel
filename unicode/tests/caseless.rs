// Self-check and stream producer for the caseless matching functions (D144 to D147) and the
// decomposition forms (NFD, NFKD).
//
//   caseless_check --tiny     only the small fixed regression tests, then exit
//   caseless_check --stream   after the fixed tests: per scalar, then per NUL-separated string of
//                             standard input, the outputs nfd, nfkd, the keys of D144, D145, D146
//                             and (built with the feature nfkc_casefold) D147, each as a 4-byte
//                             big-endian length and the UTF-8 bytes; for tests/caseless_ucd.py and
//                             tests/caseless_cpython.py
//   caseless_check --pairs    after the fixed tests: for each two consecutive NUL-separated
//                             strings of standard input, one byte with bit k set when the match
//                             of D144 + k holds (bit 3 only with nfkc_casefold)
//   caseless_check --alloc CASE N
//                             one bounded call on generated input, for tests/caseless_alloc.py;
//                             prints this process's peak RSS (VmHWM, KiB; 0 if unavailable)
//
// In --stream and --pairs every string and pair also goes through the bounded functions, which
// must agree with the unbounded ones (see check_bounded and check_pair). Build with
// `--feature cascabel_unicode/nfkc_casefold --feature caseless_check/nfkc_casefold` (and the
// tables of generate_nfkc_casefold.py) to test D147 too.
use cascabel_unicode::{
    bounded_caseless_key, bounded_caseless_key_utf8, bounded_caseless_match, bounded_caseless_match_utf8, casefold,
    canonical_caseless_key, canonical_caseless_match, compatibility_caseless_key, compatibility_caseless_match,
    default_caseless_key, default_caseless_match, nfc, nfd, nfkc_then_casefold, nfkd, BoundedError, CaselessMatch,
    CaselessMatchError, Limits, Operand,
};
#[cfg(feature = "nfkc_casefold")]
use cascabel_unicode::{
    bounded_identifier_caseless_key, bounded_identifier_caseless_key_utf8, bounded_identifier_caseless_match,
    bounded_identifier_caseless_match_utf8, identifier_caseless_key, identifier_caseless_match,
};
use std::io::{Read, Write};

const KINDS: [CaselessMatch; 3] = [CaselessMatch::Default, CaselessMatch::Canonical, CaselessMatch::Compatibility];

fn limits(max_input_bytes: usize, max_output_bytes: usize) -> Limits {
    Limits { max_input_bytes, max_output_bytes }
}

fn key(kind: CaselessMatch, text: &str) -> String {
    match kind {
        CaselessMatch::Default => default_caseless_key(text),
        CaselessMatch::Canonical => canonical_caseless_key(text),
        CaselessMatch::Compatibility => compatibility_caseless_key(text),
    }
}

fn matches(kind: CaselessMatch, first: &str, second: &str) -> bool {
    match kind {
        CaselessMatch::Default => default_caseless_match(first, second),
        CaselessMatch::Canonical => canonical_caseless_match(first, second),
        CaselessMatch::Compatibility => compatibility_caseless_match(first, second),
    }
}

fn error(operand: Operand, error: BoundedError) -> Result<bool, CaselessMatchError> {
    Err(CaselessMatchError { operand, error })
}

// Each bounded key equals the unbounded key at exact limits, and is refused one byte under either
// limit with the right error and no output; a match of the text with itself holds, bounded or not,
// and refuses the operand whose key does not fit.
fn check_bounded(text: &str) {
    for kind in KINDS {
        let want = key(kind, text);
        let exact = limits(text.len(), want.len());
        assert_eq!(bounded_caseless_key(kind, text, exact), Ok(want.clone()));
        assert_eq!(bounded_caseless_key_utf8(kind, text.as_bytes(), exact), Ok(want.clone()));
        assert!(matches(kind, text, text));
        assert_eq!(bounded_caseless_match(kind, text, text, exact), Ok(true));
        assert_eq!(bounded_caseless_match_utf8(kind, text.as_bytes(), text.as_bytes(), exact), Ok(true));
        if !want.is_empty() {
            let under = limits(text.len(), want.len() - 1);
            assert_eq!(bounded_caseless_key(kind, text, under), Err(BoundedError::OutputTooLong));
            assert_eq!(bounded_caseless_match(kind, text, "", under), error(Operand::First, BoundedError::OutputTooLong));
            assert_eq!(bounded_caseless_match(kind, "", text, under), error(Operand::Second, BoundedError::OutputTooLong));
        }
        if !text.is_empty() {
            let under = limits(text.len() - 1, usize::MAX);
            assert_eq!(bounded_caseless_key(kind, text, under), Err(BoundedError::InputTooLong));
            assert_eq!(bounded_caseless_match(kind, "", text, under), error(Operand::Second, BoundedError::InputTooLong));
        }
    }
    #[cfg(feature = "nfkc_casefold")]
    {
        let want = identifier_caseless_key(text);
        let exact = limits(text.len(), want.len());
        assert_eq!(bounded_identifier_caseless_key(text, exact), Ok(want.clone()));
        assert_eq!(bounded_identifier_caseless_key_utf8(text.as_bytes(), exact), Ok(want.clone()));
        assert!(identifier_caseless_match(text, text));
        assert_eq!(bounded_identifier_caseless_match(text, text, exact), Ok(true));
        assert_eq!(bounded_identifier_caseless_match_utf8(text.as_bytes(), text.as_bytes(), exact), Ok(true));
        if !want.is_empty() {
            let under = limits(text.len(), want.len() - 1);
            assert_eq!(bounded_identifier_caseless_key(text, under), Err(BoundedError::OutputTooLong));
            assert_eq!(bounded_identifier_caseless_match(text, "", under), error(Operand::First, BoundedError::OutputTooLong));
        }
        if !text.is_empty() {
            let under = limits(text.len() - 1, usize::MAX);
            assert_eq!(bounded_identifier_caseless_key(text, under), Err(BoundedError::InputTooLong));
        }
    }
}

// The matches of one pair as bits (D144 = bit 0 ... D147 = bit 3). Each predicate must agree with
// the equality of the keys, be symmetric, and agree with its bounded forms at generous limits.
fn check_pair(first: &str, second: &str) -> u8 {
    let wide = limits(first.len().max(second.len()), usize::MAX);
    let mut bits = 0;
    for (k, kind) in KINDS.iter().enumerate() {
        let result = matches(*kind, first, second);
        assert_eq!(result, key(*kind, first) == key(*kind, second));
        assert_eq!(matches(*kind, second, first), result);
        assert_eq!(bounded_caseless_match(*kind, first, second, wide), Ok(result));
        assert_eq!(bounded_caseless_match_utf8(*kind, first.as_bytes(), second.as_bytes(), wide), Ok(result));
        bits |= (result as u8) << k;
    }
    #[cfg(feature = "nfkc_casefold")]
    {
        let result = identifier_caseless_match(first, second);
        assert_eq!(result, identifier_caseless_key(first) == identifier_caseless_key(second));
        assert_eq!(identifier_caseless_match(second, first), result);
        assert_eq!(bounded_identifier_caseless_match(first, second, wide), Ok(result));
        assert_eq!(bounded_identifier_caseless_match_utf8(first.as_bytes(), second.as_bytes(), wide), Ok(result));
        bits |= (result as u8) << 3;
    }
    bits
}

// Keys of hard cases: (X, D144, D145, D146, D147). Expected values are those of Unicode 15.0.0,
// computed by tests/caseless_reference.py from the official files; tests/caseless_ucd.py checks
// these strings against it again.
const KEYS: [(&str, &str, &str, &str, &str); 28] = [
    // Sharp s and capital sharp s fold to "ss" (full folding, status F).
    ("\u{df}", "ss", "ss", "ss", "ss"),
    ("\u{1e9e}", "ss", "ss", "ss", "ss"),
    // Final sigma folds to sigma.
    ("\u{3a3}\u{391}\u{3a3}", "\u{3c3}\u{3b1}\u{3c3}", "\u{3c3}\u{3b1}\u{3c3}", "\u{3c3}\u{3b1}\u{3c3}", "\u{3c3}\u{3b1}\u{3c3}"),
    ("\u{3c3}\u{3b1}\u{3c2}", "\u{3c3}\u{3b1}\u{3c3}", "\u{3c3}\u{3b1}\u{3c3}", "\u{3c3}\u{3b1}\u{3c3}", "\u{3c3}\u{3b1}\u{3c3}"),
    // Ypogegrammeni: U+0345 (class 240) folds to iota (a starter).
    ("\u{1fb3}", "\u{3b1}\u{3b9}", "\u{3b1}\u{3b9}", "\u{3b1}\u{3b9}", "\u{3b1}\u{3b9}"),
    ("\u{345}", "\u{3b9}", "\u{3b9}", "\u{3b9}", "\u{3b9}"),
    // NFD first puts U+0301 (230) before U+0345 (240); folding then makes U+0345 a starter.
    ("a\u{345}\u{301}", "a\u{3b9}\u{301}", "a\u{301}\u{3b9}", "a\u{301}\u{3b9}", "\u{e1}\u{3b9}"),
    // Turkic i characters under the untailored default.
    ("\u{130}", "i\u{307}", "i\u{307}", "i\u{307}", "i\u{307}"),
    ("\u{131}", "\u{131}", "\u{131}", "\u{131}", "\u{131}"),
    // Ligature.
    ("\u{fb03}", "ffi", "ffi", "ffi", "ffi"),
    // Cherokee folds to the uppercase letters.
    ("\u{13f0}", "\u{13f0}", "\u{13f0}", "\u{13f0}", "\u{13f0}"),
    ("\u{13f8}", "\u{13f0}", "\u{13f0}", "\u{13f0}", "\u{13f0}"),
    ("\u{ab70}", "\u{13a0}", "\u{13a0}", "\u{13a0}", "\u{13a0}"),
    // Deseret and Adlam (supplementary planes).
    ("\u{10400}", "\u{10428}", "\u{10428}", "\u{10428}", "\u{10428}"),
    ("\u{1e900}", "\u{1e922}", "\u{1e922}", "\u{1e922}", "\u{1e922}"),
    // Hangul: decomposed by D145 and D146, composed by D147.
    ("\u{ac01}", "\u{ac01}", "\u{1100}\u{1161}\u{11a8}", "\u{1100}\u{1161}\u{11a8}", "\u{ac01}"),
    // Fullwidth and compatibility forms: only D146 and D147 apply compatibility mappings.
    ("\u{ff21}", "\u{ff41}", "\u{ff41}", "a", "a"),
    ("\u{3392}", "\u{3392}", "\u{3392}", "mhz", "mhz"),
    ("\u{c5}", "\u{e5}", "a\u{30a}", "a\u{30a}", "\u{e5}"),
    ("\u{212b}", "\u{e5}", "a\u{30a}", "a\u{30a}", "\u{e5}"),
    ("\u{1f0}", "j\u{30c}", "j\u{30c}", "j\u{30c}", "\u{1f0}"),
    ("\u{390}", "\u{3b9}\u{308}\u{301}", "\u{3b9}\u{308}\u{301}", "\u{3b9}\u{308}\u{301}", "\u{390}"),
    // Default ignorable: removed only by D147.
    ("a\u{ad}b", "a\u{ad}b", "a\u{ad}b", "a\u{ad}b", "ab"),
    ("\u{212a}", "k", "k", "k", "k"),
    ("\u{17f}", "s", "s", "s", "s"),
    ("\u{1ff7}", "\u{3c9}\u{342}\u{3b9}", "\u{3c9}\u{342}\u{3b9}", "\u{3c9}\u{342}\u{3b9}", "\u{1ff6}\u{3b9}"),
    // The first folding of D146 matters: U+0345 (inside U+1F80) folds to the starter U+03B9 before
    // NFKD turns U+FF9E into U+3099 (class 8), which therefore stays after the iota. Without that
    // first folding U+3099 would move before U+0313 and U+0345.
    ("\u{1f80}\u{ff9e}", "\u{1f00}\u{3b9}\u{ff9e}", "\u{3b1}\u{313}\u{3b9}\u{ff9e}", "\u{3b1}\u{313}\u{3b9}\u{3099}", "\u{1f00}\u{3b9}\u{3099}"),
    // U+037A is U+0020 U+0345 under NFKD and U+0020 U+03B9 under NFKC_Casefold: U+1ACB (class 230)
    // stays before the iota in the D146 key and after it in the D147 key.
    ("\u{37a}\u{1acb}", "\u{37a}\u{1acb}", "\u{37a}\u{1acb}", " \u{1acb}\u{3b9}", " \u{3b9}\u{1acb}"),
];

// (X, Y, D144, D145, D146, D147, nfkc_then_casefold(X) == nfkc_then_casefold(Y)), from the same
// reference. The rows from "\u{345}\u{313}" on are where the relations disagree with each other
// or with the Python-compatible key (found by search over the official data).
const PAIRS: [(&str, &str, bool, bool, bool, bool, bool); 36] = [
    ("\u{df}", "ss", true, true, true, true, true),
    ("\u{1e9e}", "ss", true, true, true, true, true),
    ("\u{1e9e}", "\u{df}", true, true, true, true, true),
    ("\u{3a3}\u{391}\u{3a3}", "\u{3c3}\u{3b1}\u{3c2}", true, true, true, true, true),
    ("\u{c5}", "A\u{30a}", false, true, true, true, true),
    ("\u{212b}", "\u{e5}", true, true, true, true, true),
    ("\u{fb01}", "fi", true, true, true, true, true),
    ("\u{ff21}", "a", false, false, true, true, true),
    ("\u{3392}", "MHz", false, false, true, true, true),
    ("\u{130}", "i", false, false, false, false, false),
    ("\u{130}", "i\u{307}", true, true, true, true, true),
    ("\u{131}", "i", false, false, false, false, false),
    ("I", "\u{131}", false, false, false, false, false),
    ("\u{ac01}", "\u{1100}\u{1161}\u{11a8}", false, true, true, true, true),
    ("a\u{ad}b", "ab", false, false, false, true, false),
    ("a\u{200b}b", "AB", false, false, false, true, false),
    ("K", "\u{212a}", true, true, true, true, true),
    ("\u{13f0}", "\u{13f8}", true, true, true, true, true),
    ("\u{ab70}", "\u{13a0}", true, true, true, true, true),
    ("\u{10400}", "\u{10428}", true, true, true, true, true),
    ("\u{1e900}", "\u{1e922}", true, true, true, true, true),
    // D144 holds but D145 does not: folding before NFD keeps U+0345 where NFD would move it.
    ("\u{345}\u{313}", "\u{3b9}\u{313}", true, false, false, false, false),
    ("a\u{345}\u{301}", "a\u{3b9}\u{301}", true, false, false, false, false),
    // Canonical caseless match, but Python's key differs: folding after NFKC leaves the result
    // unnormalized (U+03CB U+0301 against U+03C5 U+0308 U+0301; "s" U+015B against "ss" U+0301).
    ("\u{3ab}\u{301}", "\u{3b0}", false, true, true, true, false),
    ("S\u{15a}", "\u{1e9e}\u{301}", false, true, true, true, false),
    // Python's keys are equal but D145, D146 and D147 do not match.
    ("\u{3a9}\u{1fd6}", "\u{1ffc}\u{342}", true, false, false, false, true),
    ("\u{1f0}", "J\u{30c}", true, true, true, true, true),
    ("\u{fb03}", "FFI", true, true, true, true, true),
    ("\u{1fb3}", "\u{391}\u{399}", true, true, true, true, true),
    ("\u{2460}", "1", false, false, true, true, true),
    ("\u{bd}", "1\u{2044}2", false, false, true, true, true),
    // D146's first folding: see KEYS. The second pair matches only without it.
    ("\u{1f80}\u{ff9e}", "\u{3b1}\u{313}\u{3b9}\u{3099}", false, false, true, true, true),
    ("\u{1f80}\u{ff9e}", "\u{1f80}\u{3099}", false, false, false, false, true),
    // D146 does not imply D147 (see KEYS).
    ("\u{37a}\u{1acb}", " \u{1acb}\u{345}", false, false, true, false, true),
    // Two ASCII strings take the ASCII fast path of each predicate: case differs, then a letter.
    ("Hello", "hELLO", true, true, true, true, true),
    ("abc", "abd", false, false, false, false, false),
];

fn tiny() {
    // NFD and NFKD: decomposition and canonical ordering, never composition.
    assert_eq!(nfd("\u{c5}"), "A\u{30a}");
    assert_eq!(nfd("\u{212b}"), "A\u{30a}");
    assert_eq!(nfd("\u{ac01}"), "\u{1100}\u{1161}\u{11a8}");
    assert_eq!(nfd("\u{ac00}"), "\u{1100}\u{1161}");
    assert_eq!(nfd("a\u{301}\u{323}"), "a\u{323}\u{301}");
    assert_eq!(nfd("\u{fb01}"), "\u{fb01}");
    assert_eq!(nfd("\u{1e9b}\u{323}"), "\u{17f}\u{323}\u{307}");
    assert_eq!(nfkd("\u{1e9b}\u{323}"), "s\u{323}\u{307}");
    assert_eq!(nfkd("\u{fb01}"), "fi");
    assert_eq!(nfkd("\u{2460}"), "1");
    assert_eq!(nfkd("\u{3392}"), "MHz");
    assert_eq!(nfd("ABC"), "ABC");
    assert_eq!(nfkd(""), "");
    assert_eq!(nfc(&nfd("Nguy\u{1ec5}n")), "Nguy\u{1ec5}n");

    for (text, d144, d145, d146, _d147) in KEYS {
        assert_eq!(default_caseless_key(text), d144);
        assert_eq!(canonical_caseless_key(text), d145);
        assert_eq!(compatibility_caseless_key(text), d146);
        #[cfg(feature = "nfkc_casefold")]
        assert_eq!(identifier_caseless_key(text), _d147);
        check_bounded(text);
    }
    for (first, second, d144, d145, d146, _d147, python) in PAIRS {
        let bits = check_pair(first, second);
        assert_eq!(default_caseless_match(first, second), d144);
        assert_eq!(canonical_caseless_match(first, second), d145);
        assert_eq!(compatibility_caseless_match(first, second), d146);
        #[cfg(feature = "nfkc_casefold")]
        assert_eq!(identifier_caseless_match(first, second), _d147);
        assert_eq!(bits & 7, d144 as u8 | (d145 as u8) << 1 | (d146 as u8) << 2);
        // The existing Python-compatible key is none of these, and keeps its behaviour.
        assert_eq!(nfkc_then_casefold(first) == nfkc_then_casefold(second), python);
        check_bounded(first);
        check_bounded(second);
    }
    // Default caseless matching is casefold, the existing function.
    assert_eq!(default_caseless_key("Stra\u{df}e"), casefold("Stra\u{df}e"));
    // Lengths differ only after folding: no prefix is a match.
    assert!(default_caseless_match("\u{df}", "SS"));
    assert!(!default_caseless_match("\u{df}", "S"));
    assert!(!default_caseless_match("S", "\u{df}"));
    assert!(!canonical_caseless_match("\u{df}", "s"));
    assert!(!compatibility_caseless_match("\u{fb03}", "ff"));
    assert!(default_caseless_match("", ""));
    assert!(!default_caseless_match("", "a"));

    // Bounded keys: limits are inclusive UTF-8 byte counts, the output counted exactly.
    let sharp = CaselessMatch::Default;
    assert_eq!(bounded_caseless_key(sharp, "\u{1e9e}", limits(3, 2)), Ok("ss".to_string()));
    assert_eq!(bounded_caseless_key(sharp, "\u{1e9e}", limits(3, 1)), Err(BoundedError::OutputTooLong));
    assert_eq!(bounded_caseless_key(sharp, "\u{1e9e}", limits(2, 9)), Err(BoundedError::InputTooLong));
    let canonical = CaselessMatch::Canonical;
    // U+1F82: 3 bytes in, 4 scalars and 8 bytes out ("\u{3b1}\u{313}\u{300}\u{3b9}").
    assert_eq!(bounded_caseless_key(canonical, "\u{1f82}", limits(3, 8)), Ok("\u{3b1}\u{313}\u{300}\u{3b9}".to_string()));
    assert_eq!(bounded_caseless_key(canonical, "\u{1f82}", limits(3, 7)), Err(BoundedError::OutputTooLong));
    let compatibility = CaselessMatch::Compatibility;
    assert_eq!(bounded_caseless_key(compatibility, "\u{3392}", limits(3, 3)), Ok("mhz".to_string()));
    assert_eq!(bounded_caseless_key(compatibility, "\u{3392}", limits(3, 2)), Err(BoundedError::OutputTooLong));
    // U+FDFA: 3 bytes in, 33 bytes out under D146; 3 bytes under D145.
    assert_eq!(bounded_caseless_key(compatibility, "\u{fdfa}", limits(3, 33)).map(|k| k.len()), Ok(33));
    assert_eq!(bounded_caseless_key(compatibility, "\u{fdfa}", limits(3, 32)), Err(BoundedError::OutputTooLong));
    assert_eq!(bounded_caseless_key(canonical, "\u{fdfa}", limits(3, 3)), Ok("\u{fdfa}".to_string()));
    for kind in KINDS {
        assert_eq!(bounded_caseless_key(kind, "ABC", limits(3, 3)), Ok("abc".to_string()));
        assert_eq!(bounded_caseless_key(kind, "ABC", limits(3, 2)), Err(BoundedError::OutputTooLong));
        assert_eq!(bounded_caseless_key(kind, "", limits(0, 0)), Ok(String::new()));
    }

    // Bounded matches: both inputs first, then both keys; the refused operand is named.
    let tight = limits(2, 2);
    assert_eq!(bounded_caseless_match(sharp, "\u{df}", "ss", tight), Ok(true));
    assert_eq!(bounded_caseless_match(sharp, "abc", "ss", tight), error(Operand::First, BoundedError::InputTooLong));
    assert_eq!(bounded_caseless_match(sharp, "ss", "abc", tight), error(Operand::Second, BoundedError::InputTooLong));
    assert_eq!(bounded_caseless_match(sharp, "\u{df}", "abc", tight), error(Operand::Second, BoundedError::InputTooLong));
    assert_eq!(bounded_caseless_match(canonical, "\u{1e9e}", "ss", limits(3, 1)), error(Operand::First, BoundedError::OutputTooLong));
    assert_eq!(bounded_caseless_match(canonical, "s", "\u{1e9e}", limits(3, 1)), error(Operand::Second, BoundedError::OutputTooLong));
    // Unequal keys within the limits: false, not an error.
    assert_eq!(bounded_caseless_match(compatibility, "\u{3392}", "mhy", limits(3, 3)), Ok(false));
    assert_eq!(bounded_caseless_match(compatibility, "\u{3392}", "MHZ", limits(3, 3)), Ok(true));

    // Invalid UTF-8: the input limits first, then the validity of the first, then the second.
    let bad = [0x61, 0xcc];
    let cut = [0xf0, 0x9f, 0x99];
    for kind in KINDS {
        assert_eq!(bounded_caseless_key_utf8(kind, &bad, limits(2, 9)), Err(BoundedError::InvalidUtf8 { valid_up_to: 1 }));
        assert_eq!(bounded_caseless_key_utf8(kind, &bad, limits(1, 9)), Err(BoundedError::InputTooLong));
        assert_eq!(bounded_caseless_key_utf8(kind, &[0xed, 0xa0, 0x80], limits(3, 9)), Err(BoundedError::InvalidUtf8 { valid_up_to: 0 }));
        assert_eq!(bounded_caseless_key_utf8(kind, &[0xc0, 0x80], limits(2, 9)), Err(BoundedError::InvalidUtf8 { valid_up_to: 0 }));
        assert_eq!(
            bounded_caseless_match_utf8(kind, &bad, &cut, limits(3, 9)),
            error(Operand::First, BoundedError::InvalidUtf8 { valid_up_to: 1 })
        );
        assert_eq!(
            bounded_caseless_match_utf8(kind, b"ab", &cut, limits(3, 9)),
            error(Operand::Second, BoundedError::InvalidUtf8 { valid_up_to: 0 })
        );
        assert_eq!(bounded_caseless_match_utf8(kind, &bad, b"abcd", limits(3, 9)), error(Operand::Second, BoundedError::InputTooLong));
        assert_eq!(bounded_caseless_match_utf8(kind, b"AB", b"ab", limits(2, 2)), Ok(true));
    }

    // A long combining run in reverse canonical order, with U+0345 inside each group.
    let mut run = String::from("\u{391}");
    for _ in 0..5000 {
        run.push_str("\u{345}\u{301}\u{323}");
    }
    check_bounded(&run);
    let mut folded = String::from("\u{3b1}");
    for _ in 0..5000 {
        folded.push_str("\u{3b9}\u{301}\u{323}");
    }
    check_pair(&run, &folded);

    #[cfg(feature = "nfkc_casefold")]
    identifier_tiny();
}

#[cfg(feature = "nfkc_casefold")]
fn identifier_tiny() {
    // Default ignorables are removed; the key is NFC.
    assert_eq!(identifier_caseless_key("\u{200b}"), "");
    assert_eq!(identifier_caseless_key("A\u{30a}"), "\u{e5}");
    assert_eq!(identifier_caseless_key("\u{1100}\u{1161}\u{11a8}"), "\u{ac01}");
    // The key can be empty while the input is not: no early refusal for a zero output limit.
    assert_eq!(bounded_identifier_caseless_key("\u{200b}\u{ad}", limits(5, 0)), Ok(String::new()));
    assert_eq!(bounded_identifier_caseless_key("\u{200b}a", limits(4, 0)), Err(BoundedError::OutputTooLong));
    assert_eq!(bounded_identifier_caseless_key("\u{fdfa}", limits(3, 33)).map(|k| k.len()), Ok(33));
    assert_eq!(bounded_identifier_caseless_key("\u{fdfa}", limits(3, 32)), Err(BoundedError::OutputTooLong));
    assert_eq!(bounded_identifier_caseless_key("\u{fdfa}", limits(2, 33)), Err(BoundedError::InputTooLong));
    // Three decomposed scalars compose into one 3-byte scalar; one byte less is refused only after
    // composition (the early check, ceil(3 / 4) = 1 byte, passes).
    assert_eq!(bounded_identifier_caseless_key("E\u{323}\u{302}", limits(5, 3)), Ok("\u{1ec7}".to_string()));
    assert_eq!(bounded_identifier_caseless_key("E\u{323}\u{302}", limits(5, 2)), Err(BoundedError::OutputTooLong));
    // U+0345 folds to iota, a starter, so it does not compose into U+1F82 here.
    assert_eq!(identifier_caseless_key("\u{391}\u{313}\u{300}\u{345}"), "\u{1f02}\u{3b9}");
    assert_eq!(bounded_identifier_caseless_key_utf8(&[0x61, 0xcc], limits(2, 9)), Err(BoundedError::InvalidUtf8 { valid_up_to: 1 }));
    assert_eq!(bounded_identifier_caseless_match("a\u{200b}b", "AB", limits(5, 2)), Ok(true));
    assert_eq!(bounded_identifier_caseless_match("abc", "AB", limits(2, 2)), error(Operand::First, BoundedError::InputTooLong));
    assert_eq!(bounded_identifier_caseless_match("AB", "ab\u{200b}", limits(5, 2)), Ok(true));
    assert_eq!(bounded_identifier_caseless_match("AB", "abc", limits(3, 2)), error(Operand::Second, BoundedError::OutputTooLong));
    assert_eq!(
        bounded_identifier_caseless_match_utf8(b"ab", &[0xff], limits(2, 2)),
        error(Operand::Second, BoundedError::InvalidUtf8 { valid_up_to: 0 })
    );
}

fn put(buf: &mut Vec<u8>, value: &str) {
    buf.extend_from_slice(&(value.len() as u32).to_be_bytes());
    buf.extend_from_slice(value.as_bytes());
}

fn emit(buf: &mut Vec<u8>, text: &str) {
    put(buf, &nfd(text));
    put(buf, &nfkd(text));
    for kind in KINDS {
        put(buf, &key(kind, text));
    }
    #[cfg(feature = "nfkc_casefold")]
    put(buf, &identifier_caseless_key(text));
}

// Bounded calls on `n` copies of `unit`, for tests/caseless_alloc.py. Every case builds its input
// first; `floor` makes no call. The other cases are `CASE KIND`: `early` must be refused with
// OutputTooLong at one byte under the exact key length (computed before any scratch exists for
// Canonical and Compatibility); `whole` must succeed at exactly that length (so the scratch is
// built); `differ` must be a bounded match that returns false on unequal scalar counts. The kind
// `Identifier` (feature nfkc_casefold) has its own cases, in alloc_identifier.
fn alloc_case(case: &str, kind: &str, n: usize) {
    let unit = if kind == "Canonical" { "\u{1f82}" } else { "\u{fdfa}" };
    let mut text = String::with_capacity(unit.len() * n + 1);
    for _ in 0..n {
        text.push_str(unit);
    }
    if case == "floor" {
        assert_eq!(text.len(), unit.len() * n);
        return;
    }
    #[cfg(feature = "nfkc_casefold")]
    {
        if kind == "Identifier" {
            alloc_identifier(case, unit, &text, n);
            return;
        }
    }
    let kind = *KINDS.iter().find(|k| format!("{:?}", k) == kind).expect("unknown kind");
    // The exact key length: n times the key of one copy (copies of these units do not interact).
    let length = n * key(kind, unit).len();
    if case == "early" {
        assert_eq!(bounded_caseless_key(kind, &text, limits(text.len(), length - 1)), Err(BoundedError::OutputTooLong));
    } else if case == "whole" {
        assert_eq!(bounded_caseless_key(kind, &text, limits(text.len(), length)).map(|k| k.len()), Ok(length));
    } else if case == "differ" {
        let mut longer = text.clone();
        longer.push('a');
        assert_eq!(bounded_caseless_match(kind, &text, &longer, limits(longer.len(), usize::MAX)), Ok(false));
    } else {
        panic!("unknown --alloc case");
    }
}

// The bounded identifier (D147) cases on `n` copies of `unit`. D, the key's decomposed scalar count
// before composition, is n times that of one copy (the NFD of its key: copies do not interact), and
// the early check refuses exactly when ceil(D / 4) > max_output_bytes. `early`, `first` and
// `second` (the key, and a match refusing the first or second operand) use the largest limit the
// early check must refuse, ceil(D / 4) - 1, and must be refused before any scratch; `late` uses
// ceil(D / 4), which passes the early check, so the key and NFD scratch are built before the
// composed length is refused.
#[cfg(feature = "nfkc_casefold")]
fn alloc_identifier(case: &str, unit: &str, text: &str, n: usize) {
    let decomposed = n * nfd(&identifier_caseless_key(unit)).chars().count();
    let least = (decomposed + 3) / 4;
    let refused = Err(BoundedError::OutputTooLong);
    if case == "early" {
        assert_eq!(bounded_identifier_caseless_key(text, limits(text.len(), least - 1)), refused);
    } else if case == "first" {
        assert_eq!(bounded_identifier_caseless_match(text, "", limits(text.len(), least - 1)), error(Operand::First, BoundedError::OutputTooLong));
    } else if case == "second" {
        assert_eq!(bounded_identifier_caseless_match("", text, limits(text.len(), least - 1)), error(Operand::Second, BoundedError::OutputTooLong));
    } else if case == "late" {
        assert!(identifier_caseless_key(unit).len() * n > least);
        assert_eq!(bounded_identifier_caseless_key(text, limits(text.len(), least)), refused);
    } else {
        panic!("unknown --alloc case for Identifier");
    }
}

fn own_peak_kib() -> u64 {
    let status = std::fs::read_to_string("/proc/self/status").unwrap_or_default();
    for line in status.lines() {
        if let Some(rest) = line.strip_prefix("VmHWM:") {
            return rest.trim().trim_end_matches("kB").trim().parse().unwrap_or(0);
        }
    }
    0
}

fn main() {
    tiny();
    let mode = std::env::args().nth(1).unwrap_or_default();
    if mode == "--tiny" {
        println!("caseless tiny regression tests passed");
        return;
    }
    if mode == "--alloc" {
        let case = std::env::args().nth(2).unwrap();
        let kind = std::env::args().nth(3).unwrap();
        let n: usize = std::env::args().nth(4).unwrap().parse().unwrap();
        alloc_case(&case, &kind, n);
        println!("{}", own_peak_kib());
        return;
    }
    let mut input = String::new();
    std::io::stdin().read_to_string(&mut input).unwrap();
    let mut out = Vec::new();
    let mut stdout = std::io::stdout();
    if mode == "--pairs" {
        let texts: Vec<&str> = input.split('\0').collect();
        assert!(texts.len() % 2 == 0);
        for pair in texts.chunks(2) {
            out.push(check_pair(pair[0], pair[1]));
        }
        stdout.write_all(&out).unwrap();
        return;
    }
    assert_eq!(mode, "--stream");
    for cp in 0..=0x10ffff {
        if let Some(ch) = char::from_u32(cp) {
            let text = ch.to_string();
            check_bounded(&text);
            emit(&mut out, &text);
            if out.len() >= 65536 {
                stdout.write_all(&out).unwrap();
                out.clear();
            }
        }
    }
    for text in input.split('\0') {
        check_bounded(text);
        emit(&mut out, text);
        if out.len() >= 65536 {
            stdout.write_all(&out).unwrap();
            out.clear();
        }
    }
    stdout.write_all(&out).unwrap();
}
