//! Optional Unicode transforms. Tables come from generate.py (Unicode 15.0.0, the default) or
//! generate_ucd.py (an explicitly named version) at build time; `UNICODE_VERSION` names it.
//! Limit untrusted input before normalization. This API returns a separate key.
//!
//! The crate depends only on Rattle's `core` and `std`; it names no Cascabel crate. The same
//! file is built as `cascabel_unicode` for Cascabel and under any other crate name elsewhere
//! (see USAGE.md and demo/).
const PROPS: &str = include_str!("props.txt");
const PAIRS: &str = include_str!("pairs.txt");
const NFKD: &str = include_str!("nfkd.txt");
const FOLD: &str = include_str!("fold.txt");
const VALUES: &str = include_str!("values.txt");
// Added tables (pinned in tests/data-extra.sha256). NFD holds full canonical decompositions
// only; compatibility mappings stay in NFKD. DIGITS holds the zero of each run of ten Nd digits.
const NFD: &str = include_str!("nfd.txt");
const NFD_VALUES: &str = include_str!("nfd_values.txt");
const DIGITS: &str = include_str!("digits.txt");

/// The Unicode version of the tables this crate was generated with. Record it next to every
/// persisted key. generate.py checks that this line states CPython's `unidata_version`
/// (15.0.0); generate_ucd.py writes the version it was asked for, after checking its inputs
/// against `versions/VERSION/sources.sha256`. See USAGE.md, "Unicode versions".
pub const UNICODE_VERSION: &str = "15.0.0";

/// At most this many scalars come out of decomposing one input UTF-8 byte (U+FDFA: 3 bytes,
/// 18 scalars). generate.py refuses data that exceeds it. See `bounded`.
pub const MAX_SCALARS_PER_INPUT_BYTE: usize = 6;

// At most this many decomposed scalars are composed into one output scalar: the full canonical
// decomposition of every composite that composition can produce has at most 4 scalars (U+1F82:
// 4; a Hangul LVT syllable: 3). generate.py refuses data that exceeds it. With case folding
// never mapping a scalar to nothing (also checked by generate.py), every output of a normalizing
// transform has at least ceil(D / 4) scalars, so at least that many UTF-8 bytes. See `bounded`.
const MAX_DECOMPOSED_PER_OUTPUT_SCALAR: usize = 4;

fn hex(bytes: &[u8]) -> u64 {
    let mut n = 0u64;
    for &b in bytes {
        n = (n << 4)
            | if b <= b'9' {
                (b - b'0') as u64
            } else {
                (b - b'a' + 10) as u64
            };
    }
    n
}

// The ASCII bytes bytes[start..start + digits] (digits <= 16) as one big-endian number. Where the
// table has room, one 8- or 16-byte load reads them; the byte loop gives the same number.
#[cfg(not(feature = "unicode_bounds"))]
fn ascii_key(bytes: &[u8], start: usize, digits: usize) -> u128 {
    if digits <= 8 && start + 8 <= bytes.len() {
        let mut word = [0u8; 8];
        word.copy_from_slice(&bytes[start..start + 8]);
        return (u64::from_be_bytes(word) >> (8 * (8 - digits))) as u128;
    }
    if digits <= 16 && start + 16 <= bytes.len() {
        let mut word = [0u8; 16];
        word.copy_from_slice(&bytes[start..start + 16]);
        return u128::from_be_bytes(word) >> (8 * (16 - digits));
    }
    let mut n = 0u128;
    for &b in &bytes[start..start + digits] {
        n = (n << 8) | b as u128;
    }
    n
}

// `key` written as `digits` lowercase hexadecimal ASCII digits, as `ascii_key` reads a row key.
// Every key fits its digits: a scalar (below 0x110000) in 6, a pair of scalars (below 2^48) in 12.
#[cfg(not(feature = "unicode_bounds"))]
fn ascii_query(key: u64, digits: usize) -> u128 {
    let mut n = 0u128;
    for i in 0..digits {
        let digit = ((key >> (4 * (digits - 1 - i))) & 15) as u8;
        let ascii = if digit < 10 { b'0' + digit } else { b'a' + digit - 10 };
        n = (n << 8) | ascii as u128;
    }
    n
}

// Last record whose fixed-width hexadecimal key is at most the query. Keys are lowercase
// hexadecimal digits of one width, and in ASCII '0' < ... < '9' < 'a' < ... < 'f', so comparing the
// key bytes as one big-endian number orders keys exactly as comparing their values (`hex`) does;
// the query is written in the same digits once, instead of parsing each probed key.
#[cfg(not(feature = "unicode_bounds"))]
fn floor(table: &str, width: usize, digits: usize, key: u64) -> Option<&[u8]> {
    let bytes = table.as_bytes();
    let query = ascii_query(key, digits);
    let mut low = 0;
    let mut high = bytes.len() / width;
    if high > 0 && ascii_key(bytes, 0, digits) > query {
        return None;
    }
    while low < high {
        let mid = low + (high - low) / 2;
        let start = mid * width;
        if ascii_key(bytes, start, digits) <= query {
            low = mid + 1;
        } else {
            high = mid;
        }
    }
    if low == 0 {
        None
    } else {
        Some(&bytes[(low - 1) * width..low * width])
    }
}

fn props(ch: char) -> u32 {
    let row = floor(PROPS, 9, 6, ch as u64).unwrap();
    hex(&row[6..]) as u32
}

pub fn is_other(ch: char) -> bool {
    props(ch) & 256 != 0
}
/// CPython str.isspace including U+001C..U+001F outside Unicode White_Space.
pub fn is_python_whitespace(ch: char) -> bool {
    props(ch) & 512 != 0
}

fn mapping_in(table: &str, values: &'static str, ch: char) -> Option<&'static str> {
    let row = floor(table, 14, 6, ch as u64)?;
    if hex(&row[..6]) != ch as u64 {
        return None;
    }
    let start = hex(&row[6..12]) as usize;
    Some(&values[start..start + hex(&row[12..]) as usize])
}

fn mapping(table: &str, ch: char) -> Option<&'static str> {
    mapping_in(table, VALUES, ch)
}

// The full decomposition of a scalar other than a Hangul syllable: compatibility (NFKD) or
// canonical only (NFD).
fn decomposition(ch: char, compatibility: bool) -> Option<&'static str> {
    if compatibility {
        mapping(NFKD, ch)
    } else {
        mapping_in(NFD, NFD_VALUES, ch)
    }
}

fn compose(a: char, b: char) -> Option<char> {
    let x = a as u32;
    let y = b as u32;
    if let Some(s) = hangul_compose(x, y) {
        return char::from_u32(s);
    }
    let key = ((x as u64) << 24) | y as u64;
    let row = floor(PAIRS, 18, 12, key)?;
    if hex(&row[..12]) != key {
        return None;
    }
    char::from_u32(hex(&row[12..]) as u32)
}

/// The Unicode decimal digit value: 0..9 for a scalar of general category Nd (such as `٣`
/// U+0663 or `９` U+FF19), otherwise `None`. Other numeric characters (superscripts, fractions,
/// Roman numerals, circled digits, CJK numerals) have none. This is one scalar's property; it
/// parses no number and applies no script-mixing policy.
pub fn decimal_digit_value(ch: char) -> Option<u8> {
    let cp = ch as u32;
    let row = floor(DIGITS, 6, 6, cp as u64)?;
    digit_in_run(cp, hex(row) as u32)
}

/// Only `0`..`9` (U+0030..U+0039) have a value here; every other scalar is `None`.
pub fn ascii_decimal_digit_value(ch: char) -> Option<u8> {
    ascii_digit_value_of_scalar(ch as u32)
}

// Helpers with proved implementations in the plain-Rattle crate `unicode_bounds` (unicode/proved).
// By default this file keeps its own unproved copies, so that it stays one file with dependencies
// core and std only. Building it with the feature `unicode_bounds`, and `unicode_bounds` added to
// its dependencies, makes it call that crate's functions instead (see USAGE.md, "Calling the
// proved helpers"). The proof is about those functions, never about the copies below;
// tests/bridge.rs compares the copies with them (agreement, not proof).
#[cfg(feature = "unicode_bounds")]
use unicode_bounds::{
    ascii_digit_value_of_scalar, bounded_add, bounded_emit_bytes, compose_can_try,
    compose_next_last, decomposed_fits_output_limit, digit_in_run, fits, floor_record_start,
    hangul_compose, hangul_decompose, hangul_decomposed_len, in_inclusive_range, utf8_scalar_len,
};

#[cfg(feature = "unicode_bounds")]
fn floor(table: &str, width: usize, digits: usize, key: u64) -> Option<&[u8]> {
    let mut buf = [0u8; 16];
    for i in 0..digits {
        let digit = ((key >> (4 * (digits - 1 - i))) & 15) as u8;
        buf[i] = if digit < 10 { b'0' + digit } else { b'a' + digit - 10 };
    }
    let bytes = table.as_bytes();
    let start = floor_record_start(bytes, width, digits, &buf[..digits])?;
    Some(&bytes[start..start + width])
}

// Copy of unicode_bounds::ascii_digit_value_of_scalar.
#[cfg(not(feature = "unicode_bounds"))]
fn ascii_digit_value_of_scalar(cp: u32) -> Option<u8> {
    if cp >= 48 && cp <= 57 {
        Some((cp - 48) as u8)
    } else {
        None
    }
}

// Copy of unicode_bounds::digit_in_run: the digit of `cp` in the run of ten whose zero is `zero`.
#[cfg(not(feature = "unicode_bounds"))]
fn digit_in_run(cp: u32, zero: u32) -> Option<u8> {
    if cp >= zero && cp - zero < 10 {
        Some((cp - zero) as u8)
    } else {
        None
    }
}

// Copy of unicode_bounds::fits: used + add <= limit, without overflow.
#[cfg(not(feature = "unicode_bounds"))]
fn fits(used: usize, add: usize, limit: usize) -> bool {
    add <= limit && used <= limit - add
}

// Copy of unicode_bounds::in_inclusive_range.
#[cfg(not(feature = "unicode_bounds"))]
fn in_inclusive_range(cp: u32, lo: u32, hi: u32) -> bool {
    cp >= lo && cp <= hi
}

// Copy of unicode_bounds::decomposed_fits_output_limit.
#[cfg(not(feature = "unicode_bounds"))]
fn decomposed_fits_output_limit(decomposed: usize, max_output_bytes: usize) -> bool {
    let least_output = decomposed / MAX_DECOMPOSED_PER_OUTPUT_SCALAR
        + if decomposed % MAX_DECOMPOSED_PER_OUTPUT_SCALAR == 0 { 0 } else { 1 };
    least_output <= max_output_bytes
}

// Copy of unicode_bounds::bounded_add.
#[cfg(not(feature = "unicode_bounds"))]
fn bounded_add(used: usize, add: usize, limit: usize) -> Option<usize> {
    if fits(used, add, limit) {
        Some(used + add)
    } else {
        None
    }
}

// Copy of unicode_bounds::bounded_emit_bytes.
#[cfg(not(feature = "unicode_bounds"))]
fn bounded_emit_bytes(out: &mut Vec<u8>, chunk: &[u8], limit: usize) -> bool {
    if fits(out.len(), chunk.len(), limit) {
        out.extend_from_slice(chunk);
        true
    } else {
        false
    }
}

// Copy of unicode_bounds::utf8_scalar_len.
#[cfg(not(feature = "unicode_bounds"))]
fn utf8_scalar_len(cp: u32) -> usize {
    if cp <= 0x7f {
        1
    } else if cp <= 0x7ff {
        2
    } else if cp <= 0xffff {
        3
    } else {
        4
    }
}

// Copy of unicode_bounds::compose_can_try.
#[cfg(not(feature = "unicode_bounds"))]
fn compose_can_try(has_starter: bool, last_ccc: u8, cur_ccc: u8) -> bool {
    has_starter && (last_ccc == 0 || last_ccc < cur_ccc)
}

// Copy of unicode_bounds::compose_next_last.
#[cfg(not(feature = "unicode_bounds"))]
fn compose_next_last(last_ccc: u8, cur_ccc: u8, composed: bool) -> u8 {
    if composed {
        last_ccc
    } else {
        cur_ccc
    }
}

// Copy of unicode_bounds::hangul_compose.
#[cfg(not(feature = "unicode_bounds"))]
fn hangul_compose(a: u32, b: u32) -> Option<u32> {
    if (0x1100..0x1113).contains(&a) && (0x1161..0x1176).contains(&b) {
        Some(0xac00 + ((a - 0x1100) * 21 + b - 0x1161) * 28)
    } else if (0xac00..=0xd7a3).contains(&a) && (a - 0xac00) % 28 == 0 && (0x11a8..=0x11c2).contains(&b) {
        Some(a + b - 0x11a7)
    } else {
        None
    }
}

// Copy of unicode_bounds::hangul_decomposed_len.
#[cfg(not(feature = "unicode_bounds"))]
fn hangul_decomposed_len(cp: u32) -> usize {
    if (0xac00..=0xd7a3).contains(&cp) {
        if (cp - 0xac00) % 28 != 0 { 3 } else { 2 }
    } else {
        1
    }
}

// Copy of unicode_bounds::hangul_decompose.
#[cfg(not(feature = "unicode_bounds"))]
fn hangul_decompose(cp: u32) -> Option<(u32, u32, u32)> {
    if (0xac00..=0xd7a3).contains(&cp) {
        let offset = cp - 0xac00;
        let l = 0x1100 + offset / 588;
        let v = 0x1161 + (offset % 588) / 28;
        let t = if offset % 28 != 0 { 0x11a7 + offset % 28 } else { 0 };
        Some((l, v, t))
    } else {
        None
    }
}

// Test-only: with the feature `test_bridge`, these entry points expose the helpers this build
// really uses (the copies above, or unicode_bounds' functions with the feature `unicode_bounds`)
// to tests/bridge.rs. They are not part of the documented API; no consumer build enables it.
#[cfg(feature = "test_bridge")]
#[doc(hidden)]
pub mod test_bridge {
    pub fn ascii_digit_value_of_scalar(cp: u32) -> Option<u8> {
        super::ascii_digit_value_of_scalar(cp)
    }

    pub fn digit_in_run(cp: u32, zero: u32) -> Option<u8> {
        super::digit_in_run(cp, zero)
    }

    pub fn fits(used: usize, add: usize, limit: usize) -> bool {
        super::fits(used, add, limit)
    }

    pub fn floor_row(table: &str, width: usize, digits: usize, key: u64) -> Option<&[u8]> {
        super::floor(table, width, digits, key)
    }

    pub fn in_inclusive_range(cp: u32, lo: u32, hi: u32) -> bool {
        super::in_inclusive_range(cp, lo, hi)
    }

    pub fn decomposed_fits_output_limit(decomposed: usize, max_output_bytes: usize) -> bool {
        super::decomposed_fits_output_limit(decomposed, max_output_bytes)
    }

    pub fn bounded_add(used: usize, add: usize, limit: usize) -> Option<usize> {
        super::bounded_add(used, add, limit)
    }

    pub fn bounded_emit_bytes(out: &mut Vec<u8>, chunk: &[u8], limit: usize) -> bool {
        super::bounded_emit_bytes(out, chunk, limit)
    }

    pub fn utf8_scalar_len(cp: u32) -> usize {
        super::utf8_scalar_len(cp)
    }

    pub fn compose_can_try(has_starter: bool, last_ccc: u8, cur_ccc: u8) -> bool {
        super::compose_can_try(has_starter, last_ccc, cur_ccc)
    }

    pub fn compose_next_last(last_ccc: u8, cur_ccc: u8, composed: bool) -> u8 {
        super::compose_next_last(last_ccc, cur_ccc, composed)
    }

    pub fn hangul_compose(a: u32, b: u32) -> Option<u32> {
        super::hangul_compose(a, b)
    }

    pub fn hangul_decomposed_len(cp: u32) -> usize {
        super::hangul_decomposed_len(cp)
    }

    pub fn hangul_decompose(cp: u32) -> Option<(u32, u32, u32)> {
        super::hangul_decompose(cp)
    }

    pub const PROPS_TABLE: &str = super::PROPS;
    pub const PAIRS_TABLE: &str = super::PAIRS;
    pub const DIGITS_TABLE: &str = super::DIGITS;

    /// Whether this build calls unicode_bounds (feature `unicode_bounds`) or its own copies.
    pub const LINKED: bool = cfg!(feature = "unicode_bounds");
}

#[derive(Debug, PartialEq, Eq)]
pub struct InputTooLarge;

/// Reject by UTF-8 byte length before any decomposition or allocation.
/// The caller sets the input budget. Output can expand.
pub fn checked_nfkc(text: &str, max_bytes: usize) -> Result<String, InputTooLarge> {
    if text.len() > max_bytes {
        return Err(InputTooLarge);
    }
    Ok(nfkc(text))
}

pub fn checked_nfkc_then_casefold(text: &str, max_bytes: usize) -> Result<String, InputTooLarge> {
    let normalized = checked_nfkc(text, max_bytes)?;
    Ok(casefold(&normalized))
}

// How many scalars decomposing `text` writes, without allocating.
fn decomposed_len(text: &str, compatibility: bool) -> usize {
    let mut n = 0;
    for ch in text.chars() {
        let cp = ch as u32;
        if (0xac00..=0xd7a3).contains(&cp) {
            n += hangul_decomposed_len(cp);
        } else if let Some(s) = decomposition(ch, compatibility) {
            n += s.chars().count();
        } else {
            n += 1;
        }
    }
    n
}

// Decomposition, canonical ordering and canonical composition (UAX #15), shared by NFC and
// NFKC. Each entry is (class << 56 | position, scalar); sorting runs of non-starters by that key
// is a stable sort by canonical combining class. The vector is allocated once with exactly
// `decomposed_len` entries and composed in place.
fn normalize(text: &str, compatibility: bool) -> Vec<(u64, char)> {
    normalize_counted(text, compatibility, decomposed_len(text, compatibility))
}

// `normalize` with `decomposed` = decomposed_len(text, compatibility) already counted.
fn normalize_counted(text: &str, compatibility: bool, decomposed: usize) -> Vec<(u64, char)> {
    let mut entries = decompose_counted(text, compatibility, decomposed);
    compose_in_place(&mut entries);
    entries
}

// Decomposition and canonical ordering of `text` into one vector of exactly `decomposed` entries.
fn decompose_counted(text: &str, compatibility: bool, decomposed: usize) -> Vec<(u64, char)> {
    let mut entries: Vec<(u64, char)> = Vec::with_capacity(decomposed);
    let mut start = 0;
    for ch in text.chars() {
        if let Some((l, v, t)) = hangul_decompose(ch as u32) {
            push_ordered(&mut entries, &mut start, char::from_u32(l).unwrap());
            push_ordered(&mut entries, &mut start, char::from_u32(v).unwrap());
            if t != 0 {
                push_ordered(&mut entries, &mut start, char::from_u32(t).unwrap());
            }
        } else if let Some(s) = decomposition(ch, compatibility) {
            for part in s.chars() {
                push_ordered(&mut entries, &mut start, part);
            }
        } else {
            push_ordered(&mut entries, &mut start, ch);
        }
    }
    entries[start..].sort_unstable_by_key(|v| v.0);
    entries
}

// Canonical composition of decomposed, canonically ordered entries, in place.
fn compose_in_place(entries: &mut Vec<(u64, char)>) {
    // Canonical composition. `last` is the class of the last scalar kept; a scalar composes
    // with the last starter unless a kept scalar between them blocks it.
    let mut kept = 0;
    let mut starter: Option<usize> = None;
    let mut last: u8 = 0;
    for read in 0..entries.len() {
        let (key, ch) = entries[read];
        let class = (key >> 56) as u8;
        let mut composed = false;
        if let Some(i) = starter {
            if compose_can_try(true, last, class) {
                if let Some(joined) = compose(entries[i].1, ch) {
                    entries[i].1 = joined;
                    composed = true;
                }
            }
        }
        if composed {
            last = compose_next_last(last, class, true);
            continue;
        }
        if class == 0 {
            starter = Some(kept);
        }
        last = compose_next_last(last, class, false);
        entries[kept] = (key, ch);
        kept += 1;
    }
    entries.truncate(kept);
}

// Appends one decomposed scalar. A starter closes the run of non-starters before it, which is
// then put in canonical order. Position breaks ties so equal classes keep their order.
fn push_ordered(entries: &mut Vec<(u64, char)>, start: &mut usize, ch: char) {
    let class = (props(ch) & 255) as u64;
    let index = entries.len();
    if class == 0 {
        entries[*start..].sort_unstable_by_key(|v| v.0);
        *start = index + 1;
    }
    entries.push(((class << 56) | index as u64, ch));
}

fn collect(entries: &[(u64, char)]) -> String {
    entries.iter().map(|v| v.1).collect()
}

/// Canonical decomposition, canonical ordering and canonical composition (Normalization Form C,
/// UAX #15). Compatibility mappings are not applied: `ﬁ`, `①` and fullwidth forms are kept.
/// Composition exclusions, singletons and non-starter decompositions are never recomposed.
pub fn nfc(text: &str) -> String {
    if text.is_ascii() {
        return text.to_string();
    }
    collect(&normalize(text, false))
}

pub fn nfkc(text: &str) -> String {
    if text.is_ascii() {
        return text.to_string();
    }
    collect(&normalize(text, true))
}

/// NFKC followed by default full case folding. No locale tailoring or
/// deletion of default-ignorable characters.
pub fn nfkc_then_casefold(text: &str) -> String {
    casefold(&nfkc(text))
}

/// Default full case folding alone, without normalization.
pub fn casefold(text: &str) -> String {
    let mut out = String::new();
    for ch in text.chars() {
        if let Some(s) = mapping(FOLD, ch) {
            out.push_str(s);
        } else {
            out.push(ch);
        }
    }
    out
}

/// What `bounded` computes. Each matches the unbounded function of the same name.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Transform {
    /// `nfc`
    Nfc,
    /// `nfkc`
    Nfkc,
    /// `nfkc_then_casefold`
    NfkcThenCasefold,
    /// `casefold`
    Casefold,
}

/// Inclusive UTF-8 byte limits for one call of `bounded` or `bounded_utf8`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Limits {
    pub max_input_bytes: usize,
    pub max_output_bytes: usize,
}

/// Why a bounded call refused. A refusal returns no partial output.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BoundedError {
    /// The input is longer than `max_input_bytes`. Checked first, before reading it.
    InputTooLong,
    /// The bytes are not UTF-8; `valid_up_to` bytes from the start are (a truncated scalar at
    /// the end counts as invalid). Checked second, without allocating.
    InvalidUtf8 { valid_up_to: usize },
    /// The result would be longer than `max_output_bytes`. Checked before the output is
    /// allocated.
    OutputTooLong,
}

/// Opt-in bounded transform of valid UTF-8 text.
///
/// Order of checks: input length (no work done), then, for a normalizing transform, the number D
/// of decomposed scalars against the output limit, then the transform, then output length.
/// Allocation: nothing before the input check. A normalizing transform counts D without
/// allocating and refuses with `OutputTooLong`, before any scratch exists, when D exceeds
/// 4 * max_output_bytes (every output scalar stands for at most 4 decomposed scalars and takes at
/// least one byte, so such an output cannot fit). Otherwise it allocates one scratch vector of
/// exactly D entries of 16 bytes, so D <= MAX_SCALARS_PER_INPUT_BYTE * max_input_bytes and
/// D <= 4 * max_output_bytes. `Casefold` needs no scratch. The output is allocated once, with
/// exactly its final length, only after that length is known to be within `max_output_bytes`.
/// On refusal the scratch is freed and no output is returned.
pub fn bounded(transform: Transform, text: &str, limits: Limits) -> Result<String, BoundedError> {
    if text.len() > limits.max_input_bytes {
        return Err(BoundedError::InputTooLong);
    }
    match transform {
        Transform::Casefold => fold_chars(text.chars(), limits.max_output_bytes),
        Transform::Nfc | Transform::Nfkc | Transform::NfkcThenCasefold => {
            let compatibility = transform != Transform::Nfc;
            if text.is_ascii() {
                // Every transform here maps ASCII to ASCII of the same length.
                if !fits(0, text.len(), limits.max_output_bytes) {
                    return Err(BoundedError::OutputTooLong);
                }
                if transform == Transform::NfkcThenCasefold {
                    return fold_chars(text.chars(), limits.max_output_bytes);
                }
                return Ok(text.to_string());
            }
            let decomposed = decomposed_len(text, compatibility);
            if !decomposed_fits_output_limit(decomposed, limits.max_output_bytes) {
                return Err(BoundedError::OutputTooLong);
            }
            let entries = normalize_counted(text, compatibility, decomposed);
            if transform == Transform::NfkcThenCasefold {
                return fold_chars(entries.iter().map(|v| v.1), limits.max_output_bytes);
            }
            let mut length = 0;
            for v in entries.iter() {
                length = match bounded_add(length, utf8_scalar_len(v.1 as u32), limits.max_output_bytes) {
                    Some(next) => next,
                    None => return Err(BoundedError::OutputTooLong),
                };
            }
            let mut out = Vec::with_capacity(length);
            let mut buf = [0u8; 4];
            for v in entries.iter() {
                let encoded = v.1.encode_utf8(&mut buf).as_bytes();
                if !bounded_emit_bytes(&mut out, encoded, length) {
                    return Err(BoundedError::OutputTooLong);
                }
            }
            Ok(String::from_utf8(out).unwrap())
        }
    }
}

/// The same as `bounded` for bytes that must be UTF-8. The input length is checked before the
/// bytes are read; invalid UTF-8 (including a scalar truncated at the end, an overlong form, a
/// surrogate or a value above U+10FFFF) is refused with no allocation.
pub fn bounded_utf8(transform: Transform, bytes: &[u8], limits: Limits) -> Result<String, BoundedError> {
    if bytes.len() > limits.max_input_bytes {
        return Err(BoundedError::InputTooLong);
    }
    match std::str::from_utf8(bytes) {
        Ok(text) => bounded(transform, text, limits),
        Err(error) => Err(BoundedError::InvalidUtf8 {
            valid_up_to: error.valid_up_to(),
        }),
    }
}

// Default full case folding of `chars`, measured first and then written into one allocation of
// exactly the output length.
fn fold_chars<I: Iterator<Item = char> + Clone>(chars: I, max_output_bytes: usize) -> Result<String, BoundedError> {
    let mut length = 0;
    for ch in chars.clone() {
        let add = match mapping(FOLD, ch) {
            Some(s) => s.len(),
            None => utf8_scalar_len(ch as u32),
        };
        length = match bounded_add(length, add, max_output_bytes) {
            Some(next) => next,
            None => return Err(BoundedError::OutputTooLong),
        };
    }
    let mut out = Vec::with_capacity(length);
    let mut buf = [0u8; 4];
    for ch in chars {
        let bytes = match mapping(FOLD, ch) {
            Some(s) => s.as_bytes(),
            None => ch.encode_utf8(&mut buf).as_bytes(),
        };
        if !bounded_emit_bytes(&mut out, bytes, length) {
            return Err(BoundedError::OutputTooLong);
        }
    }
    Ok(String::from_utf8(out).unwrap())
}

/// Canonical decomposition and canonical ordering (Normalization Form D, UAX #15), without
/// composition. Hangul syllables decompose into conjoining jamo. Compatibility mappings are not
/// applied.
pub fn nfd(text: &str) -> String {
    if text.is_ascii() {
        return text.to_string();
    }
    collect(&decompose_counted(text, false, decomposed_len(text, false)))
}

/// Compatibility decomposition and canonical ordering (Normalization Form KD, UAX #15), without
/// composition: `ﬁ` becomes `fi`, `①` becomes `1` and `Å` becomes `A` U+030A.
pub fn nfkd(text: &str) -> String {
    if text.is_ascii() {
        return text.to_string();
    }
    collect(&decompose_counted(text, true, decomposed_len(text, true)))
}

// Caseless matching (The Unicode Standard, chapter 3, section 3.13, definitions D144 to D147).
// Each key is built literally from its definition: NFD(X) is computed and put in canonical order
// before folding, because folding can turn a mark into a starter (U+0345 folds to U+03B9), which
// changes where canonical ordering may move the marks after it. Folding never maps a scalar to
// nothing (generate.py checks this) and decomposition never shrinks, so every stage of a
// canonical or compatibility key has at least as many scalars as the stage before it.

// The scalars of `inner`, each replaced by its full decomposition (canonical, or compatibility),
// in input order and not canonically ordered. Hangul syllables decompose arithmetically. The
// scalar count of the result does not depend on the order of `inner`.
struct Decomposed<I> {
    inner: I,
    compatibility: bool,
    mapped: std::str::Chars<'static>,
    jamo: [char; 2],
    next_jamo: usize,
    jamo_count: usize,
}

impl<I: Iterator<Item = char>> Decomposed<I> {
    fn new(inner: I, compatibility: bool) -> Decomposed<I> {
        Decomposed { inner, compatibility, mapped: "".chars(), jamo: ['\0', '\0'], next_jamo: 0, jamo_count: 0 }
    }
}

impl<I: Iterator<Item = char>> Iterator for Decomposed<I> {
    type Item = char;

    fn next(&mut self) -> Option<char> {
        if let Some(part) = self.mapped.next() {
            return Some(part);
        }
        if self.next_jamo < self.jamo_count {
            self.next_jamo += 1;
            return Some(self.jamo[self.next_jamo - 1]);
        }
        let ch = self.inner.next()?;
        if let Some((l, v, t)) = hangul_decompose(ch as u32) {
            self.jamo[0] = char::from_u32(v).unwrap();
            self.jamo_count = 1;
            if t != 0 {
                self.jamo[1] = char::from_u32(t).unwrap();
                self.jamo_count = 2;
            }
            self.next_jamo = 0;
            return char::from_u32(l);
        }
        match decomposition(ch, self.compatibility) {
            Some(s) => {
                self.mapped = s.chars();
                self.mapped.next()
            }
            None => Some(ch),
        }
    }
}

// The scalars of `inner`, each replaced by `lookup`'s mapping when it has one (which may be empty).
struct Mapped<I> {
    inner: I,
    lookup: fn(char) -> Option<&'static str>,
    mapped: std::str::Chars<'static>,
}

impl<I: Iterator<Item = char>> Mapped<I> {
    fn new(inner: I, lookup: fn(char) -> Option<&'static str>) -> Mapped<I> {
        Mapped { inner, lookup, mapped: "".chars() }
    }
}

impl<I: Iterator<Item = char>> Iterator for Mapped<I> {
    type Item = char;

    fn next(&mut self) -> Option<char> {
        loop {
            if let Some(part) = self.mapped.next() {
                return Some(part);
            }
            let ch = self.inner.next()?;
            match (self.lookup)(ch) {
                Some(s) => self.mapped = s.chars(),
                None => return Some(ch),
            }
        }
    }
}

// Default full case folding of one scalar (toCasefold, statuses C and F of CaseFolding.txt).
fn fold_of(ch: char) -> Option<&'static str> {
    mapping(FOLD, ch)
}

// Canonically ordered entries of the decomposed scalars `chars`, in one vector of exactly
// `capacity` entries (the number of scalars `chars` yields).
fn ordered<I: Iterator<Item = char>>(chars: I, capacity: usize) -> Vec<(u64, char)> {
    let mut entries: Vec<(u64, char)> = Vec::with_capacity(capacity);
    let mut start = 0;
    for ch in chars {
        push_ordered(&mut entries, &mut start, ch);
    }
    entries[start..].sort_unstable_by_key(|v| v.0);
    entries
}

// One stage: the decomposition (canonical or compatibility), canonically ordered, of the scalars
// of `entries` after `lookup`. Counted first, so the new vector is allocated once at its length.
fn stage(entries: &[(u64, char)], lookup: fn(char) -> Option<&'static str>, compatibility: bool) -> Vec<(u64, char)> {
    let count = Decomposed::new(Mapped::new(entries.iter().map(|v| v.1), lookup), compatibility).count();
    ordered(Decomposed::new(Mapped::new(entries.iter().map(|v| v.1), lookup), compatibility), count)
}

// NFD(toCasefold(NFD(X))) (D145).
fn canonical_entries(text: &str) -> Vec<(u64, char)> {
    let nfd = decompose_counted(text, false, decomposed_len(text, false));
    stage(&nfd, fold_of, false)
}

// NFKD(toCasefold(NFKD(toCasefold(NFD(X))))) (D146).
fn compatibility_entries(text: &str) -> Vec<(u64, char)> {
    let inner = {
        let nfd = decompose_counted(text, false, decomposed_len(text, false));
        stage(&nfd, fold_of, true)
    };
    stage(&inner, fold_of, true)
}

// The scalars of a canonical (D145) key in some order, without allocating: the same multiset as
// the key, so the same count and UTF-8 length.
fn canonical_unordered(text: &str) -> Decomposed<Mapped<Decomposed<std::str::Chars<'_>>>> {
    Decomposed::new(Mapped::new(Decomposed::new(text.chars(), false), fold_of), false)
}

// The scalars of a compatibility (D146) key in some order, without allocating.
fn compatibility_unordered(
    text: &str,
) -> Decomposed<Mapped<Decomposed<Mapped<Decomposed<std::str::Chars<'_>>>>>> {
    Decomposed::new(Mapped::new(Decomposed::new(Mapped::new(Decomposed::new(text.chars(), false), fold_of), true), fold_of), true)
}

// (scalars, UTF-8 bytes) of `chars`, or None as soon as the bytes exceed `max_bytes`.
fn measure<I: Iterator<Item = char>>(chars: I, max_bytes: usize) -> Option<(usize, usize)> {
    let mut scalars = 0;
    let mut bytes = 0;
    for ch in chars {
        bytes = bounded_add(bytes, utf8_scalar_len(ch as u32), max_bytes)?;
        scalars += 1;
    }
    Some((scalars, bytes))
}

fn same_chars<A: Iterator<Item = char>, B: Iterator<Item = char>>(mut a: A, mut b: B) -> bool {
    loop {
        let x = a.next();
        if x != b.next() {
            return false;
        }
        if x.is_none() {
            return true;
        }
    }
}

fn same_entries(a: &[(u64, char)], b: &[(u64, char)]) -> bool {
    a.len() == b.len() && same_chars(a.iter().map(|v| v.1), b.iter().map(|v| v.1))
}

/// The key of default caseless matching (D144): toCasefold(X), default full case folding without
/// normalization. The same as `casefold`.
pub fn default_caseless_key(text: &str) -> String {
    casefold(text)
}

/// Default caseless match (D144): toCasefold(X) == toCasefold(Y). Compares the two foldings
/// scalar by scalar as they are produced; allocates nothing.
pub fn default_caseless_match(first: &str, second: &str) -> bool {
    same_chars(Mapped::new(first.chars(), fold_of), Mapped::new(second.chars(), fold_of))
}

/// The key of canonical caseless matching (D145): NFD(toCasefold(NFD(X))), a decomposed string.
pub fn canonical_caseless_key(text: &str) -> String {
    if text.is_ascii() {
        return casefold(text);
    }
    collect(&canonical_entries(text))
}

/// Canonical caseless match (D145): NFD(toCasefold(NFD(X))) == NFD(toCasefold(NFD(Y))).
/// Two ASCII strings are compared with ASCII case-insensitive equality, without allocating: within
/// ASCII, default case folding maps exactly A..Z (to a..z), and no ASCII scalar decomposes (data
/// facts that the tests check on every scalar). Otherwise the scalar counts of both keys
/// are computed first without allocating, and unequal counts return false. Only then are both
/// keys built (the scratch vectors of `canonical_caseless_key`, no output strings).
pub fn canonical_caseless_match(first: &str, second: &str) -> bool {
    if first.is_ascii() && second.is_ascii() {
        return first.eq_ignore_ascii_case(second);
    }
    if canonical_unordered(first).count() != canonical_unordered(second).count() {
        return false;
    }
    same_entries(&canonical_entries(first), &canonical_entries(second))
}

/// The key of compatibility caseless matching (D146): NFKD(toCasefold(NFKD(toCasefold(NFD(X))))),
/// a decomposed string.
pub fn compatibility_caseless_key(text: &str) -> String {
    if text.is_ascii() {
        return casefold(text);
    }
    collect(&compatibility_entries(text))
}

/// Compatibility caseless match (D146). Allocates as `canonical_caseless_match` does, with the
/// scratch vectors of `compatibility_caseless_key`.
pub fn compatibility_caseless_match(first: &str, second: &str) -> bool {
    if first.is_ascii() && second.is_ascii() {
        return first.eq_ignore_ascii_case(second);
    }
    if compatibility_unordered(first).count() != compatibility_unordered(second).count() {
        return false;
    }
    same_entries(&compatibility_entries(first), &compatibility_entries(second))
}

/// Which caseless match of chapter 3, section 3.13 of the Unicode Standard a bounded call
/// computes. Identifier caseless matching (D147) has its own functions, with the feature
/// `nfkc_casefold`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CaselessMatch {
    /// D144: `default_caseless_key`, `default_caseless_match`
    Default,
    /// D145: `canonical_caseless_key`, `canonical_caseless_match`
    Canonical,
    /// D146: `compatibility_caseless_key`, `compatibility_caseless_match`
    Compatibility,
}

/// Which argument of a bounded match was refused.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Operand {
    First,
    Second,
}

/// Why a bounded match refused, and for which argument. A refusal returns no result.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct CaselessMatchError {
    pub operand: Operand,
    pub error: BoundedError,
}

fn refused(operand: Operand, error: BoundedError) -> CaselessMatchError {
    CaselessMatchError { operand, error }
}

/// The key of `kind`, within `limits`. Order of checks: input length (nothing read), then the
/// exact UTF-8 length of the key, measured by streaming its scalars without allocating, against
/// `max_output_bytes`. Only then are scratch and output allocated: for Canonical, the NFD of the
/// input (D1 entries of 16 bytes) and the key's own vector (D2 entries); for Compatibility, at
/// most two of its three stage vectors at a time (D1 <= D3 <= D5 entries); the output once, at its
/// exact length. Every entry of the last stage is a scalar of the output, so D1 <= D2 <=
/// max_output_bytes (Canonical) and D1 <= D3 <= D5 <= max_output_bytes (Compatibility): at most
/// 32 x max_output_bytes bytes of scratch. Each stage also has at most
/// MAX_SCALARS_PER_INPUT_BYTE x max_input_bytes entries: stage counts add up over the input's
/// scalars, and tests/caseless_ucd.py checks the largest ratio of any scalar (1.5 for Canonical,
/// 6 for Compatibility, U+FDFA, in Unicode 15.0.0); that is tested, not checked by the generator.
/// Default needs no scratch, nor does ASCII input. A refusal allocates nothing and returns no
/// partial key.
pub fn bounded_caseless_key(kind: CaselessMatch, text: &str, limits: Limits) -> Result<String, BoundedError> {
    if text.len() > limits.max_input_bytes {
        return Err(BoundedError::InputTooLong);
    }
    if kind == CaselessMatch::Default || text.is_ascii() {
        return fold_chars(text.chars(), limits.max_output_bytes);
    }
    let measured = if kind == CaselessMatch::Canonical {
        measure(canonical_unordered(text), limits.max_output_bytes)
    } else {
        measure(compatibility_unordered(text), limits.max_output_bytes)
    };
    let length = match measured {
        Some((_, bytes)) => bytes,
        None => return Err(BoundedError::OutputTooLong),
    };
    let entries = if kind == CaselessMatch::Canonical {
        canonical_entries(text)
    } else {
        compatibility_entries(text)
    };
    let mut out = Vec::with_capacity(length);
    let mut buf = [0u8; 4];
    for v in entries.iter() {
        let encoded = v.1.encode_utf8(&mut buf).as_bytes();
        if !bounded_emit_bytes(&mut out, encoded, length) {
            return Err(BoundedError::OutputTooLong);
        }
    }
    Ok(String::from_utf8(out).unwrap())
}

/// The same as `bounded_caseless_key` for bytes that must be UTF-8: the input length first, then
/// validity (`InvalidUtf8`, nothing allocated), as `bounded_utf8` does.
pub fn bounded_caseless_key_utf8(kind: CaselessMatch, bytes: &[u8], limits: Limits) -> Result<String, BoundedError> {
    if bytes.len() > limits.max_input_bytes {
        return Err(BoundedError::InputTooLong);
    }
    match std::str::from_utf8(bytes) {
        Ok(text) => bounded_caseless_key(kind, text, limits),
        Err(error) => Err(BoundedError::InvalidUtf8 {
            valid_up_to: error.valid_up_to(),
        }),
    }
}

// The scalar count of the key of `kind`, or OutputTooLong when its UTF-8 length exceeds
// `max_output_bytes`; allocates nothing.
fn measure_key(kind: CaselessMatch, text: &str, max_output_bytes: usize) -> Result<usize, BoundedError> {
    let measured = match kind {
        CaselessMatch::Default => measure(Mapped::new(text.chars(), fold_of), max_output_bytes),
        CaselessMatch::Canonical => measure(canonical_unordered(text), max_output_bytes),
        CaselessMatch::Compatibility => measure(compatibility_unordered(text), max_output_bytes),
    };
    match measured {
        Some((scalars, _)) => Ok(scalars),
        None => Err(BoundedError::OutputTooLong),
    }
}

/// Whether `first` and `second` match under `kind`, with `limits` applying to each argument and
/// its key separately. Order of checks: the input length of the first, then of the second; then
/// the length of the first key, then of the second (each measured without allocating). The
/// result is Ok only when both keys are within `max_output_bytes`, and is then exactly whether the
/// two keys are equal. Allocation: Default allocates nothing; so do two ASCII arguments and keys
/// of unequal scalar counts; otherwise both keys' scratch vectors are built as in
/// `bounded_caseless_key`, and no output string.
pub fn bounded_caseless_match(
    kind: CaselessMatch,
    first: &str,
    second: &str,
    limits: Limits,
) -> Result<bool, CaselessMatchError> {
    if first.len() > limits.max_input_bytes {
        return Err(refused(Operand::First, BoundedError::InputTooLong));
    }
    if second.len() > limits.max_input_bytes {
        return Err(refused(Operand::Second, BoundedError::InputTooLong));
    }
    let a = measure_key(kind, first, limits.max_output_bytes).map_err(|e| refused(Operand::First, e))?;
    let b = measure_key(kind, second, limits.max_output_bytes).map_err(|e| refused(Operand::Second, e))?;
    Ok(match kind {
        CaselessMatch::Default => default_caseless_match(first, second),
        _ if first.is_ascii() && second.is_ascii() => first.eq_ignore_ascii_case(second),
        _ if a != b => false,
        CaselessMatch::Canonical => same_entries(&canonical_entries(first), &canonical_entries(second)),
        CaselessMatch::Compatibility => same_entries(&compatibility_entries(first), &compatibility_entries(second)),
    })
}

/// The same as `bounded_caseless_match` for bytes that must be UTF-8. Order of checks: the input
/// length of the first, then of the second; the validity of the first, then of the second
/// (nothing allocated); then as `bounded_caseless_match`.
pub fn bounded_caseless_match_utf8(
    kind: CaselessMatch,
    first: &[u8],
    second: &[u8],
    limits: Limits,
) -> Result<bool, CaselessMatchError> {
    let (a, b) = utf8_pair(first, second, limits)?;
    bounded_caseless_match(kind, a, b, limits)
}

// Both arguments as text, after their input lengths and then their validity are checked.
fn utf8_pair<'a, 'b>(first: &'a [u8], second: &'b [u8], limits: Limits) -> Result<(&'a str, &'b str), CaselessMatchError> {
    if first.len() > limits.max_input_bytes {
        return Err(refused(Operand::First, BoundedError::InputTooLong));
    }
    if second.len() > limits.max_input_bytes {
        return Err(refused(Operand::Second, BoundedError::InputTooLong));
    }
    let a = std::str::from_utf8(first).map_err(|e| {
        refused(Operand::First, BoundedError::InvalidUtf8 { valid_up_to: e.valid_up_to() })
    })?;
    let b = std::str::from_utf8(second).map_err(|e| {
        refused(Operand::Second, BoundedError::InvalidUtf8 { valid_up_to: e.valid_up_to() })
    })?;
    Ok((a, b))
}

// Identifier caseless matching (D147) needs the NFKC_Casefold mapping, which only the opt-in step
// generate_nfkc_casefold.py writes (from DerivedNormalizationProps.txt). Without the feature
// `nfkc_casefold` none of this is compiled and no table is read.
//
// Table format: fixed-width records of 20 hex digits sorted by first code point: first and last
// code point of a range (6 digits each) whose scalars all have the same mapping, its offset into
// NFKC_CF_VALUES (6 digits) and its UTF-8 length (2 digits, possibly 0: mapped to nothing).
// Scalars in no range map to themselves (the file's @missing line).
#[cfg(feature = "nfkc_casefold")]
const NFKC_CF: &str = include_str!("nfkc_cf.txt");
#[cfg(feature = "nfkc_casefold")]
const NFKC_CF_VALUES: &str = include_str!("nfkc_cf_values.txt");

// NFKC_Casefold of one scalar (property NFKC_CF), when it maps to something other than itself.
#[cfg(feature = "nfkc_casefold")]
fn nfkc_casefold_of(ch: char) -> Option<&'static str> {
    let row = floor(NFKC_CF, 20, 6, ch as u64)?;
    if !in_inclusive_range(ch as u32, hex(&row[..6]) as u32, hex(&row[6..12]) as u32) {
        return None;
    }
    let start = hex(&row[12..18]) as usize;
    Some(&NFKC_CF_VALUES[start..start + hex(&row[18..]) as usize])
}

// The decomposed scalars of toNFKC_Casefold(NFD(X)) before composition, in some order, without
// allocating. Mapping to nothing removes scalars, so this count can be below the NFD's.
#[cfg(feature = "nfkc_casefold")]
fn identifier_unordered(text: &str) -> Decomposed<Mapped<Decomposed<std::str::Chars<'_>>>> {
    Decomposed::new(Mapped::new(Decomposed::new(text.chars(), false), nfkc_casefold_of), false)
}

// toNFKC_Casefold(NFD(X)) (D147, R5): each scalar of NFD(X) mapped by NFKC_Casefold, then NFC.
// ASCII input skips both normalizations: no ASCII scalar has a decomposition, and NFKC_Casefold
// maps ASCII only to ASCII starters that compose with nothing (data facts that
// tests/caseless_ucd.py checks on every scalar and on ASCII strings, not the generator).
#[cfg(feature = "nfkc_casefold")]
fn identifier_entries(text: &str) -> Vec<(u64, char)> {
    if text.is_ascii() {
        let mut entries: Vec<(u64, char)> = Vec::with_capacity(Mapped::new(text.chars(), nfkc_casefold_of).count());
        for ch in Mapped::new(text.chars(), nfkc_casefold_of) {
            entries.push((0, ch));
        }
        return entries;
    }
    let nfd = decompose_counted(text, false, decomposed_len(text, false));
    let mut entries = stage(&nfd, nfkc_casefold_of, false);
    compose_in_place(&mut entries);
    entries
}

/// The key of identifier caseless matching (D147): toNFKC_Casefold(NFD(X)), that is, each scalar
/// of NFD(X) replaced by its NFKC_Casefold mapping (which removes Default_Ignorable_Code_Point
/// characters), then NFC. Feature `nfkc_casefold`.
#[cfg(feature = "nfkc_casefold")]
pub fn identifier_caseless_key(text: &str) -> String {
    collect(&identifier_entries(text))
}

/// Identifier caseless match (D147). Two ASCII strings are compared mapping by mapping, without
/// allocating. Otherwise the decomposed scalar counts of both keys are compared first without
/// allocating (equal NFC forms have equal NFD forms); unequal counts return false. Otherwise both
/// keys' scratch vectors are built, and no output string. Feature `nfkc_casefold`.
#[cfg(feature = "nfkc_casefold")]
pub fn identifier_caseless_match(first: &str, second: &str) -> bool {
    if first.is_ascii() && second.is_ascii() {
        return same_chars(Mapped::new(first.chars(), nfkc_casefold_of), Mapped::new(second.chars(), nfkc_casefold_of));
    }
    if identifier_unordered(first).count() != identifier_unordered(second).count() {
        return false;
    }
    same_entries(&identifier_entries(first), &identifier_entries(second))
}

// The early output check of a bounded identifier key: the decomposed count D of the key is
// computed without allocating and refused when ceil(D / 4) exceeds the output limit (each composed
// scalar stands for at most 4 decomposed ones and takes at least one byte).
#[cfg(feature = "nfkc_casefold")]
fn identifier_early_check(text: &str, max_output_bytes: usize) -> Result<(), BoundedError> {
    let decomposed = identifier_unordered(text).count();
    if !decomposed_fits_output_limit(decomposed, max_output_bytes) {
        return Err(BoundedError::OutputTooLong);
    }
    Ok(())
}

// The composed entries of the identifier key, after the early check passed, or OutputTooLong when
// their UTF-8 length exceeds the limit. Allocates the NFD scratch (D1 entries, D1 <= 6 x the input
// bytes) and the key's vector (D entries, D <= 4 x max_output_bytes) before that last check.
#[cfg(feature = "nfkc_casefold")]
fn identifier_entries_within(text: &str, max_output_bytes: usize) -> Result<Vec<(u64, char)>, BoundedError> {
    let entries = identifier_entries(text);
    if measure(entries.iter().map(|v| v.1), max_output_bytes).is_none() {
        return Err(BoundedError::OutputTooLong);
    }
    Ok(entries)
}

/// The identifier caseless key (D147) within `limits`. Order of checks: input length (nothing
/// read); the early output check (see below; nothing allocated); the key; its exact length
/// against `max_output_bytes`, before the output is allocated. Unlike Canonical and
/// Compatibility, the key's length is known only after composition, so a refusal at the last
/// check has already allocated the scratch: D1 + D entries of 16 bytes, where D1 <=
/// MAX_SCALARS_PER_INPUT_BYTE x max_input_bytes and D <= 4 x max_output_bytes. Feature
/// `nfkc_casefold`.
#[cfg(feature = "nfkc_casefold")]
pub fn bounded_identifier_caseless_key(text: &str, limits: Limits) -> Result<String, BoundedError> {
    if text.len() > limits.max_input_bytes {
        return Err(BoundedError::InputTooLong);
    }
    identifier_early_check(text, limits.max_output_bytes)?;
    let entries = identifier_entries_within(text, limits.max_output_bytes)?;
    let length: usize = entries.iter().map(|v| utf8_scalar_len(v.1 as u32)).sum();
    let mut out = Vec::with_capacity(length);
    let mut buf = [0u8; 4];
    for v in entries.iter() {
        let encoded = v.1.encode_utf8(&mut buf).as_bytes();
        if !bounded_emit_bytes(&mut out, encoded, length) {
            return Err(BoundedError::OutputTooLong);
        }
    }
    Ok(String::from_utf8(out).unwrap())
}

/// `bounded_identifier_caseless_key` for bytes that must be UTF-8. Feature `nfkc_casefold`.
#[cfg(feature = "nfkc_casefold")]
pub fn bounded_identifier_caseless_key_utf8(bytes: &[u8], limits: Limits) -> Result<String, BoundedError> {
    if bytes.len() > limits.max_input_bytes {
        return Err(BoundedError::InputTooLong);
    }
    match std::str::from_utf8(bytes) {
        Ok(text) => bounded_identifier_caseless_key(text, limits),
        Err(error) => Err(BoundedError::InvalidUtf8 {
            valid_up_to: error.valid_up_to(),
        }),
    }
}

/// Identifier caseless match (D147) within `limits`, applied to each argument and its key. Order
/// of checks: the input length of the first, then of the second; the early output check of the
/// first key, then of the second (nothing allocated); then the first key is built and its length
/// checked, then the second's. The result is Ok only when both keys fit, so both keys' scratch
/// vectors are built whenever the early checks pass (no output string). Feature `nfkc_casefold`.
#[cfg(feature = "nfkc_casefold")]
pub fn bounded_identifier_caseless_match(first: &str, second: &str, limits: Limits) -> Result<bool, CaselessMatchError> {
    if first.len() > limits.max_input_bytes {
        return Err(refused(Operand::First, BoundedError::InputTooLong));
    }
    if second.len() > limits.max_input_bytes {
        return Err(refused(Operand::Second, BoundedError::InputTooLong));
    }
    identifier_early_check(first, limits.max_output_bytes).map_err(|e| refused(Operand::First, e))?;
    identifier_early_check(second, limits.max_output_bytes).map_err(|e| refused(Operand::Second, e))?;
    let a = identifier_entries_within(first, limits.max_output_bytes).map_err(|e| refused(Operand::First, e))?;
    let b = identifier_entries_within(second, limits.max_output_bytes).map_err(|e| refused(Operand::Second, e))?;
    Ok(same_entries(&a, &b))
}

/// `bounded_identifier_caseless_match` for bytes that must be UTF-8, with the order of checks of
/// `bounded_caseless_match_utf8`. Feature `nfkc_casefold`.
#[cfg(feature = "nfkc_casefold")]
pub fn bounded_identifier_caseless_match_utf8(first: &[u8], second: &[u8], limits: Limits) -> Result<bool, CaselessMatchError> {
    let (a, b) = utf8_pair(first, second, limits)?;
    bounded_identifier_caseless_match(a, b, limits)
}
