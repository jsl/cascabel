// Self-check and stream producer for the comparison scripts.
//
//   unicode_check           per-scalar and per-string output for tests/compare.py (CPython)
//   unicode_check --ucd     per-scalar and per-string output for tests/ucd.py (official files)
//   unicode_check --tiny    only the small fixed regression tests, then exit
//   unicode_check --unicode-version
//                           after the fixed tests, print UNICODE_VERSION (check-with-rattle.sh
//                           compares it with the version the tables were generated for)
//   unicode_check --alloc CASE N [MAX_OUTPUT_BYTES [TRANSFORM]]
//                           bounded calls on N copies of U+FDFA, for tests/alloc.py, which
//                           compares their peak RSS with CASE `floor` (the same input, no call);
//                           prints this process's own peak RSS (VmHWM, KiB; 0 if unavailable)
//
// The fixed tests run first in every mode. tests/planted.py checks that they fail when a
// compatibility mapping, the Nd lookup, the NFC table or composition, or a budget check is broken.
use cascabel_unicode::{
    ascii_decimal_digit_value, bounded, bounded_utf8, casefold, checked_nfkc, checked_nfkc_then_casefold,
    decimal_digit_value, is_other, is_python_whitespace, nfc, nfkc, nfkc_then_casefold, BoundedError, InputTooLarge,
    Limits, Transform, MAX_SCALARS_PER_INPUT_BYTE, UNICODE_VERSION,
};
use std::io::{Read, Write};

fn emit(buf: &mut Vec<u8>, text: &str) {
    for value in [nfkc(text), nfkc_then_casefold(text), nfc(text)] {
        put(buf, &value);
    }
}

fn put(buf: &mut Vec<u8>, value: &str) {
    buf.extend_from_slice(&(value.len() as u32).to_be_bytes());
    buf.extend_from_slice(value.as_bytes());
}

fn digit_byte(value: Option<u8>) -> u8 {
    match value {
        Some(v) => v,
        None => 255,
    }
}

fn limits(max_input_bytes: usize, max_output_bytes: usize) -> Limits {
    Limits { max_input_bytes, max_output_bytes }
}

const TRANSFORMS: [Transform; 4] = [Transform::Nfc, Transform::Nfkc, Transform::NfkcThenCasefold, Transform::Casefold];

fn unbounded(transform: Transform, text: &str) -> String {
    match transform {
        Transform::Nfc => nfc(text),
        Transform::Nfkc => nfkc(text),
        Transform::NfkcThenCasefold => nfkc_then_casefold(text),
        Transform::Casefold => casefold(text),
    }
}

// Each bounded transform equals its unbounded function at exact limits, and refuses one byte
// under either limit with the right error and no output.
fn check_bounded(text: &str) {
    for transform in TRANSFORMS {
        let want = unbounded(transform, text);
        let exact = limits(text.len(), want.len());
        assert_eq!(bounded(transform, text, exact), Ok(want.clone()));
        assert_eq!(bounded_utf8(transform, text.as_bytes(), exact), Ok(want.clone()));
        if !want.is_empty() {
            assert_eq!(bounded(transform, text, limits(text.len(), want.len() - 1)), Err(BoundedError::OutputTooLong));
        }
        if !text.is_empty() {
            assert_eq!(bounded(transform, text, limits(text.len() - 1, usize::MAX)), Err(BoundedError::InputTooLong));
        }
    }
}

// The `valid_up_to` that every transform reports for invalid bytes, or None if any accepts.
fn invalid(bytes: &[u8]) -> Option<usize> {
    let mut first = None;
    for transform in TRANSFORMS {
        match bounded_utf8(transform, bytes, limits(bytes.len(), usize::MAX)) {
            Err(BoundedError::InvalidUtf8 { valid_up_to }) => {
                assert!(first.is_none() || first == Some(valid_up_to));
                first = Some(valid_up_to);
            }
            _ => return None,
        }
    }
    first
}

// Small fixed regression tests. Expected values are those of Unicode 15.0.0; the full scripts
// check the same functions against CPython and the official files for every scalar.
fn tiny() {
    // Old input-only API, unchanged.
    assert_eq!(checked_nfkc("", 0).unwrap(), "");
    assert_eq!(checked_nfkc("é", 1), Err(InputTooLarge));
    assert_eq!(checked_nfkc("é", 2).unwrap(), "é");
    assert_eq!(checked_nfkc_then_casefold("ﬃ", 2), Err(InputTooLarge));
    assert_eq!(checked_nfkc_then_casefold("ﬃ", 3).unwrap(), "ffi");
    assert_eq!(checked_nfkc_then_casefold(&"ﷺ".repeat(65536), 32), Err(InputTooLarge));
    for c in 28..=31 {
        assert!(is_python_whitespace(char::from_u32(c).unwrap()));
    }
    let fdfa_nfkc = "\u{635}\u{644}\u{649} \u{627}\u{644}\u{644}\u{647} \u{639}\u{644}\u{64a}\u{647} \u{648}\u{633}\u{644}\u{645}";
    // The old API limits input only: a 3-byte input at its budget still expands to 33 bytes.
    assert_eq!(checked_nfkc("\u{fdfa}", 3).unwrap(), fdfa_nfkc);
    assert_eq!(checked_nfkc("\u{fdfa}", 2), Err(InputTooLarge));

    // Compatibility mappings: in NFKC, never in NFC.
    assert_eq!(nfkc("\u{fb01}"), "fi");
    assert_eq!(nfkc("\u{2460}"), "1");
    assert_eq!(nfkc("\u{ff21}\u{ff22}"), "AB");
    assert_eq!(nfkc("\u{fdfa}"), fdfa_nfkc);
    assert_eq!(nfkc_then_casefold("\u{ff21}"), "a");
    assert_eq!(nfc("\u{fb01}"), "\u{fb01}");
    assert_eq!(nfc("\u{2460}"), "\u{2460}");
    assert_eq!(nfc("\u{ff21}"), "\u{ff21}");
    assert_eq!(nfc("\u{fdfa}"), "\u{fdfa}");
    // Canonical equivalence: singletons, composition exclusions, non-starter decompositions,
    // canonical ordering, Hangul.
    assert_eq!(nfc("\u{212b}"), "\u{c5}");
    assert_eq!(nfc("\u{2126}"), "\u{3a9}");
    assert_eq!(nfc("A\u{30a}"), "\u{c5}");
    assert_eq!(nfc("\u{958}"), "\u{915}\u{93c}");
    assert_eq!(nfc("\u{344}"), "\u{308}\u{301}");
    assert_eq!(nfc("a\u{301}\u{323}"), "\u{1ea1}\u{301}");
    assert_eq!(nfc("\u{1100}\u{1161}\u{11a8}"), "\u{ac01}");
    assert_eq!(nfc("Nguye\u{302}\u{303}n"), "Nguy\u{1ec5}n");
    assert_eq!(nfc("\u{1e9e}"), "\u{1e9e}");
    // Blocking: U+0305 (class 230, composes with nothing) blocks U+0301 (also 230) from `a`; a
    // mark of a lower class (U+05B0, class 10) does not block U+0300.
    assert_eq!(nfc("a\u{305}\u{301}"), "a\u{305}\u{301}");
    assert_eq!(nfc("a\u{5b0}\u{300}"), "\u{e0}\u{5b0}");
    // Hangul LV + T: T runs from U+11A8 to U+11C2 inclusive; U+11A7 and U+11C3 are not T.
    assert_eq!(nfc("\u{1100}\u{1161}\u{11c2}"), "\u{ac1b}");
    assert_eq!(nfc("\u{1100}\u{1161}\u{11a7}"), "\u{ac00}\u{11a7}");
    assert_eq!(nfc("\u{ac00}\u{11c3}"), "\u{ac00}\u{11c3}");

    // Unicode decimal digit value (general category Nd) and the ASCII-only alternative.
    assert_eq!(decimal_digit_value('7'), Some(7));
    assert_eq!(decimal_digit_value('\u{660}'), Some(0));
    assert_eq!(decimal_digit_value('\u{662}'), Some(2));
    assert_eq!(decimal_digit_value('\u{663}'), Some(3));
    assert_eq!(decimal_digit_value('\u{669}'), Some(9));
    assert_eq!(decimal_digit_value('\u{6f5}'), Some(5));
    assert_eq!(decimal_digit_value('\u{966}'), Some(0));
    assert_eq!(decimal_digit_value('\u{ff19}'), Some(9));
    assert_eq!(decimal_digit_value('\u{1d7ce}'), Some(0));
    assert_eq!(decimal_digit_value('\u{1d7ff}'), Some(9));
    // Not Nd: ASCII neighbours, superscript, fraction, Roman numeral, circled digit, CJK
    // numerals, Tibetan half digit, digit full stop, accents, emoji and emoji joiners.
    for ch in [
        ':', '/', 'a', '\u{66a}', '\u{b2}', '\u{bd}', '\u{216b}', '\u{2460}', '\u{4e09}', '\u{3007}', '\u{f33}',
        '\u{1f100}', '\u{e9}', '\u{301}', '\u{1f642}', '\u{200d}', '\u{fe0f}', '\u{20e3}',
    ] {
        assert_eq!(decimal_digit_value(ch), None);
    }
    // Multilingual names with precomposed and decomposed accents, and emoji sequences, hold
    // no Nd scalar; digits mixed into text keep their per-scalar values (no parsing).
    for text in [
        "Jos\u{e9}", "Jose\u{301}", "Nguy\u{1ec5}n", "Nguye\u{302}\u{303}n", "Dvo\u{159}\u{e1}k", "Dvor\u{30c}a\u{301}k",
        "\u{39b}\u{3ad}\u{3bd}\u{3b7}", "\u{645}\u{62d}\u{645}\u{62f}", "\u{ae40}\u{bbfc}\u{c900}", "\u{1100}\u{1175}\u{11b7}",
        "\u{674e}\u{5c0f}\u{9f8d}", "\u{1f469}\u{200d}\u{1f4bb}", "\u{1f44d}\u{1f3fd}", "\u{1f1ea}\u{1f1e8}",
    ] {
        assert!(text.chars().all(|ch| decimal_digit_value(ch).is_none()));
    }
    let mixed: Vec<Option<u8>> = "A\u{663}\u{ff17}1\u{fe0f}\u{20e3}\u{b2}".chars().map(decimal_digit_value).collect();
    assert_eq!(mixed, [None, Some(3), Some(7), Some(1), None, None, None]);
    let ascii_mixed: Vec<Option<u8>> = "A\u{663}\u{ff17}1".chars().map(ascii_decimal_digit_value).collect();
    assert_eq!(ascii_mixed, [None, None, None, Some(1)]);
    assert_eq!(ascii_decimal_digit_value('9'), Some(9));
    assert_eq!(ascii_decimal_digit_value('0'), Some(0));
    assert_eq!(ascii_decimal_digit_value('\u{663}'), None);
    assert_eq!(ascii_decimal_digit_value('\u{ff19}'), None);
    assert_eq!(ascii_decimal_digit_value(':'), None);
    assert_eq!(ascii_decimal_digit_value('/'), None);

    // Bounded API: exact limits, expansion, refusal order.
    let fdfa = "\u{fdfa}";
    assert_eq!(fdfa.len(), 3);
    assert_eq!(fdfa_nfkc.len(), 33);
    assert_eq!(bounded(Transform::Nfkc, fdfa, limits(3, 33)), Ok(fdfa_nfkc.to_string()));
    assert_eq!(bounded(Transform::Nfkc, fdfa, limits(3, 32)), Err(BoundedError::OutputTooLong));
    assert_eq!(bounded(Transform::Nfkc, fdfa, limits(2, 33)), Err(BoundedError::InputTooLong));
    assert_eq!(bounded(Transform::Nfc, fdfa, limits(3, 3)), Ok(fdfa.to_string()));
    assert_eq!(bounded(Transform::NfkcThenCasefold, "\u{fb03}", limits(3, 3)), Ok("ffi".to_string()));
    assert_eq!(bounded(Transform::NfkcThenCasefold, "\u{fb03}", limits(3, 2)), Err(BoundedError::OutputTooLong));
    assert_eq!(bounded(Transform::Casefold, "\u{1e9e}", limits(3, 2)), Ok("ss".to_string()));
    assert_eq!(bounded(Transform::Casefold, "\u{390}", limits(2, 6)), Ok("\u{3b9}\u{308}\u{301}".to_string()));
    assert_eq!(bounded(Transform::Casefold, "\u{390}", limits(2, 5)), Err(BoundedError::OutputTooLong));
    assert_eq!(bounded(Transform::Nfc, "", limits(0, 0)), Ok(String::new()));
    assert_eq!(bounded(Transform::NfkcThenCasefold, "ABC", limits(3, 3)), Ok("abc".to_string()));
    assert_eq!(bounded(Transform::NfkcThenCasefold, "ABC", limits(3, 2)), Err(BoundedError::OutputTooLong));
    assert_eq!(bounded(Transform::Nfkc, "ABC", limits(2, 9)), Err(BoundedError::InputTooLong));
    // The ASCII fast path checks the output limit too.
    for transform in TRANSFORMS {
        assert_eq!(bounded(transform, "ABC", limits(3, 2)), Err(BoundedError::OutputTooLong));
        assert_eq!(bounded(transform, "abc", limits(3, 3)), Ok("abc".to_string()));
    }
    // Four decomposed scalars compose into one 3-byte scalar (U+1F82), the tightest case of the
    // check of decomposed scalars against the output limit made before the scratch exists.
    let alpha = "\u{3b1}\u{313}\u{300}\u{345}";
    assert_eq!(bounded(Transform::Nfc, alpha, limits(8, 3)), Ok("\u{1f82}".to_string()));
    assert_eq!(bounded(Transform::Nfc, alpha, limits(8, 2)), Err(BoundedError::OutputTooLong));
    check_bounded(alpha);

    // Invalid UTF-8 at byte boundaries, including every truncation of a four-byte scalar.
    let whole = "x\u{1f642}y".as_bytes();
    assert_eq!(whole.len(), 6);
    for cut in 2..5 {
        assert_eq!(invalid(&whole[..cut]), Some(1));
    }
    assert_eq!(bounded_utf8(Transform::Nfc, &whole[..5], limits(5, 5)), Ok("x\u{1f642}".to_string()));
    assert_eq!(invalid(&[0xc3]), Some(0));
    assert_eq!(invalid(&[0xe2, 0x82]), Some(0));
    assert_eq!(invalid(&[0x61, 0x62, 0xf0, 0x9f, 0x99]), Some(2));
    assert_eq!(invalid(&[0xc0, 0x80]), Some(0));
    assert_eq!(invalid(&[0xe0, 0x80, 0x80]), Some(0));
    assert_eq!(invalid(&[0xed, 0xa0, 0x80]), Some(0));
    assert_eq!(invalid(&[0xf4, 0x90, 0x80, 0x80]), Some(0));
    assert_eq!(invalid(&[0x80]), Some(0));
    assert_eq!(invalid(&[0x41, 0xff, 0x41]), Some(1));
    assert_eq!(invalid(&[0x41, 0xcc, 0x81, 0xcc]), Some(3));
    // The input limit is checked before validity.
    assert_eq!(bounded_utf8(Transform::Nfc, &[0xff, 0xff], limits(1, 9)), Err(BoundedError::InputTooLong));

    // A long combining run in reverse canonical order (classes 232, 230, 220), put in order.
    let mut run = String::from("a");
    for _ in 0..20000 {
        run.push_str("\u{315}\u{301}\u{323}");
    }
    let mut ordered = String::from("\u{1ea1}");
    for _ in 0..19999 {
        ordered.push_str("\u{323}");
    }
    for _ in 0..20000 {
        ordered.push_str("\u{301}");
    }
    for _ in 0..20000 {
        ordered.push_str("\u{315}");
    }
    assert_eq!(nfc(&run), ordered);
    check_bounded(&run);
    assert_eq!(MAX_SCALARS_PER_INPUT_BYTE, 6);
    check_bounded(fdfa);
    check_bounded("Dvor\u{30c}a\u{301}k \u{ae40}\u{1100}\u{1161} \u{1f469}\u{200d}\u{1f4bb} 1\u{fe0f}\u{20e3}");
    table_lookup_edges();
}

// The table lookup compares key bytes instead of parsing them and answers a query below a table's
// first key after one comparison: the first and last records of each table, the scalar just below
// a first key, and keys with the digits a to f, in either Unicode version.
fn table_lookup_edges() {
    // props.txt: first record (U+0000) and the run that ends the table.
    assert!(is_other('\u{0}'));
    assert!(!is_other('\u{e01ef}'));
    assert!(is_other('\u{10ffff}'));
    // nfkd.txt starts at U+00A0, nfd.txt at U+00C0, fold.txt at U+0041, digits.txt at U+0030,
    // pairs.txt at U+003C U+0338.
    assert_eq!(nfkc("\u{9f}"), "\u{9f}");
    assert_eq!(nfkc("\u{a0}"), " ");
    assert_eq!(nfkc("\u{2fa1d}"), "\u{2a600}");
    assert_eq!(nfc("\u{bf}"), "\u{bf}");
    assert_eq!(nfc("\u{c0}"), "\u{c0}");
    assert_eq!(nfc("A\u{300}"), "\u{c0}");
    assert_eq!(nfc("\u{2fa1d}"), "\u{2a600}");
    assert_eq!(casefold("@"), "@");
    assert_eq!(casefold("A"), "a");
    assert_eq!(casefold("\u{1e921}"), "\u{1e943}");
    assert_eq!(casefold("\u{ff3a}"), "\u{ff5a}");
    assert_eq!(decimal_digit_value('/'), None);
    assert_eq!(decimal_digit_value('0'), Some(0));
    assert_eq!(decimal_digit_value('\u{1e959}'), Some(9));
    assert_eq!(decimal_digit_value('\u{1fbf0}'), Some(0));
    assert_eq!(decimal_digit_value('\u{1fbf9}'), Some(9));
    assert_eq!(decimal_digit_value('\u{1fbfa}'), None);
    assert_eq!(nfc(";\u{338}"), ";\u{338}");
    assert_eq!(nfc("<\u{338}"), "\u{226e}");
    assert_eq!(nfc("\u{11935}\u{11930}"), "\u{11938}");
    assert_eq!(nfkc("\u{1d7ce}\u{1d7ff}"), "09");
    assert_eq!(nfc("\u{1d15e}"), "\u{1d157}\u{1d165}");
}

// Bounded calls on `n` copies of U+FDFA (3 bytes, 18 scalars under NFKD), or none for `floor`.
// Every case builds the same input buffer first, so tests/alloc.py can compare peaks. Case
// `output` uses `max_output_bytes` (0 when not given) and every transform, or only `only` when
// given (Nfc, Nfkc, NfkcThenCasefold or Casefold); each call must be refused with OutputTooLong.
fn alloc_case(case: &str, n: usize, max_output_bytes: usize, only: Option<Transform>) {
    let mut bytes: Vec<u8> = Vec::with_capacity(3 * n + 1);
    for _ in 0..n {
        bytes.extend_from_slice("\u{fdfa}".as_bytes());
    }
    let len = bytes.len();
    if case == "utf8" {
        // Invalid UTF-8 at the very end: refused after reading, without allocating.
        bytes.push(0xff);
        for transform in TRANSFORMS {
            let got = bounded_utf8(transform, &bytes, limits(len + 1, usize::MAX));
            assert_eq!(got, Err(BoundedError::InvalidUtf8 { valid_up_to: len }));
        }
        return;
    }
    let text = std::str::from_utf8(&bytes).unwrap();
    if case == "floor" {
        assert_eq!(text.len(), len);
    } else if case == "input" {
        // One byte over the input limit: refused before the text is read.
        for transform in TRANSFORMS {
            assert_eq!(bounded(transform, text, limits(len - 1, usize::MAX)), Err(BoundedError::InputTooLong));
        }
    } else if case == "output" {
        // Over the output limit. Whether the refusal comes before the scratch (D > 4 x the limit)
        // or after it depends on the limit; tests/alloc.py derives its bound from the limit.
        for transform in TRANSFORMS {
            if only.map_or(true, |t| t == transform) {
                assert_eq!(bounded(transform, text, limits(len, max_output_bytes)), Err(BoundedError::OutputTooLong));
            }
        }
    } else {
        panic!("unknown --alloc case");
    }
}

// This process's own peak resident set (VmHWM in /proc/self/status, KiB), or 0 where that file
// is missing. It starts at zero at exec, unlike the ru_maxrss a parent reads, which on Linux
// also carries the parent's peak at fork.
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
        println!("tiny regression tests passed");
        return;
    }
    if mode == "--unicode-version" {
        println!("{}", UNICODE_VERSION);
        return;
    }
    if mode == "--alloc" {
        let case = std::env::args().nth(2).unwrap();
        let n: usize = std::env::args().nth(3).unwrap().parse().unwrap();
        let max_output_bytes: usize = std::env::args().nth(4).map_or(0, |v| v.parse().unwrap());
        let only = std::env::args().nth(5).map(|name| {
            *TRANSFORMS.iter().find(|t| format!("{:?}", t) == name).expect("unknown transform")
        });
        alloc_case(&case, n, max_output_bytes, only);
        println!("{}", own_peak_kib());
        return;
    }
    let independent = mode == "--ucd";
    // The proved crate and the adapter's copy agree on every byte and scalar.
    for b in 0..=255u8 {
        assert_eq!(unicode_bounds::ascii_digit_value(b), ascii_decimal_digit_value(b as char));
    }
    let mut out = Vec::new();
    let mut stdout = std::io::stdout();
    for cp in 0..=0x10ffff {
        if let Some(ch) = char::from_u32(cp) {
            let text = ch.to_string();
            assert_eq!(unicode_bounds::ascii_digit_value_of_scalar(cp), ascii_decimal_digit_value(ch));
            if !independent {
                check_bounded(&text);
            }
            out.push(digit_byte(decimal_digit_value(ch)));
            if independent {
                put(&mut out, &casefold(&text));
                put(&mut out, &nfc(&text));
                put(&mut out, &nfkc(&text));
            } else {
                out.push(is_other(ch) as u8 + 2 * is_python_whitespace(ch) as u8);
                out.push(digit_byte(ascii_decimal_digit_value(ch)));
                emit(&mut out, &text);
            }
            if out.len() >= 65536 {
                stdout.write_all(&out).unwrap();
                out.clear();
            }
        }
    }
    let mut cases = String::new();
    std::io::stdin().read_to_string(&mut cases).unwrap();
    // Every string, the NormalizationTest.txt columns included in --ucd mode, also goes through
    // the bounded API at exact limits and one byte under them.
    for text in cases.split('\0') {
        check_bounded(text);
        emit(&mut out, text);
    }
    stdout.write_all(&out).unwrap();
}
