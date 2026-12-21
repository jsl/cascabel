//! Optional default word boundaries (UAX #29, rules WB1 to WB999, no tailoring), for the one
//! Unicode version and rule profile chosen at generation time. The constants UNICODE_VERSION and
//! WORD_RULE_PROFILE below say which this file is: src/word.rs states Unicode 15.0.0 and profile
//! "uax29-r41" (UAX #29 revision 41), and for Unicode 18.0.0 generate_word.py writes a copy whose
//! two constants state 18.0.0 and "uax29-r49" (revision 49, whose word rules are those of
//! revision 41; only the property data differs). The table comes from generate_word.py, an opt-in
//! step separate from generate.py; see USAGE.md, "Word boundaries".
//!
//! The crate depends only on Rattle's `core` and `std`. It is a separate crate from lib.rs and
//! from grapheme.rs, so a consumer of the transforms or of graphemes builds exactly as before.
//! Iteration allocates nothing.
//!
//! Every boundary is a UTF-8 byte offset into the text, always on a scalar boundary. The default
//! rules split text into segments: words, but also runs of spaces, single punctuation marks,
//! single ideographs and so on. `is_word_segment` says which segments are words in the sense
//! defined there (from Word_Break values alone, with no language-specific notion).
//!
//! Counts are kept apart: UTF-8 bytes (`text.len()`), scalars (`text.chars().count()`),
//! segments (`segment_count`) and word segments (`word_count`). Grapheme clusters are counted by
//! the separate grapheme crate.
const WORD: &str = include_str!("word.txt");

/// The Unicode version of the property table. generate_word.py checks that src/word.rs states
/// 15.0.0 and, for another version that has a word rule profile, writes a copy stating that
/// version; a version without a profile is refused and no table is written.
pub const UNICODE_VERSION: &str = "15.0.0";

/// The word rule profile this crate implements, chosen together with UNICODE_VERSION:
/// - "uax29-r41" (Unicode 15.0.0): UAX #29 revision 41, WB1 to WB999;
/// - "uax29-r49" (Unicode 18.0.0): UAX #29 revision 49, whose rules WB1 to WB999 are the same
///   (the code is the same; the Word_Break and Extended_Pictographic data differ).
/// The profile names match GRAPHEME_RULE_PROFILE of the grapheme crate for the same version,
/// but the two crates stay independent: neither reads the other.
pub const WORD_RULE_PROFILE: &str = "uax29-r41";

// Property codes of the table (generate_word.py checks that these lines are stated here).
const OTHER: u8 = 0;
const CR: u8 = 1;
const LF: u8 = 2;
const NEWLINE: u8 = 3;
const EXTEND: u8 = 4;
const ZWJ: u8 = 5;
const REGIONAL_INDICATOR: u8 = 6;
const FORMAT: u8 = 7;
const KATAKANA: u8 = 8;
const HEBREW_LETTER: u8 = 9;
const ALETTER: u8 = 10;
const SINGLE_QUOTE: u8 = 11;
const DOUBLE_QUOTE: u8 = 12;
const MIDNUMLET: u8 = 13;
const MIDLETTER: u8 = 14;
const MIDNUM: u8 = 15;
const NUMERIC: u8 = 16;
const EXTENDNUMLET: u8 = 17;
const WSEGSPACE: u8 = 18;
// Not table values: start of text and end of text, for the rules' context.
const SOT: u8 = 30;
const EOT: u8 = 31;
// Mask of the property code and flag added to the code of an Extended_Pictographic scalar.
const PROPERTY: u8 = 31;
const EXTENDED_PICTOGRAPHIC: u8 = 32;
const WIDTH: usize = 8;

/// The Word_Break property of a scalar (WordBreakProperty.txt of UNICODE_VERSION). The obsolete
/// values E_Base, E_Modifier, Glue_After_Zwj and E_Base_GAZ are assigned to no scalar in 15.0.0
/// or 18.0.0 (generate_word.py refuses data that uses them) and are not listed.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum WordBreak {
    Other,
    CR,
    LF,
    Newline,
    Extend,
    ZWJ,
    RegionalIndicator,
    Format,
    Katakana,
    HebrewLetter,
    ALetter,
    SingleQuote,
    DoubleQuote,
    MidNumLet,
    MidLetter,
    MidNum,
    Numeric,
    ExtendNumLet,
    WSegSpace,
}

fn hex(bytes: &[u8]) -> u32 {
    let mut n = 0u32;
    for &b in bytes {
        n = (n << 4)
            | if b <= b'9' {
                (b - b'0') as u32
            } else {
                (b - b'a' + 10) as u32
            };
    }
    n
}

// The Word_Break value of an ASCII scalar, as WordBreakProperty.txt assigns it in 15.0.0 and in
// 18.0.0 (generate_word.py refuses a table that disagrees; tests check every scalar against the
// official files, these included). No ASCII scalar is Extended_Pictographic.
fn ascii_value(b: u8) -> u8 {
    match b {
        b'a'..=b'z' | b'A'..=b'Z' => ALETTER,
        b'0'..=b'9' => NUMERIC,
        b' ' => WSEGSPACE,
        b'\n' => LF,
        b'\r' => CR,
        0x0b | 0x0c => NEWLINE,
        b'\'' => SINGLE_QUOTE,
        b'"' => DOUBLE_QUOTE,
        b'.' => MIDNUMLET,
        b':' => MIDLETTER,
        b',' | b';' => MIDNUM,
        b'_' => EXTENDNUMLET,
        _ => OTHER,
    }
}

// The table value of `ch`: the property code, plus EXTENDED_PICTOGRAPHIC. The value of the last
// record whose code point is at most `ch` (the first record is at 0).
fn value(ch: char) -> u8 {
    let cp = ch as u32;
    if cp < 0x80 {
        return ascii_value(cp as u8);
    }
    let bytes = WORD.as_bytes();
    let mut low = 0;
    let mut high = bytes.len() / WIDTH;
    while low < high {
        let mid = low + (high - low) / 2;
        let start = mid * WIDTH;
        if hex(&bytes[start..start + 6]) <= cp {
            low = mid + 1;
        } else {
            high = mid;
        }
    }
    let start = (low - 1) * WIDTH;
    hex(&bytes[start + 6..start + WIDTH]) as u8
}

/// The Word_Break property of `ch`.
pub fn word_break(ch: char) -> WordBreak {
    match value(ch) & PROPERTY {
        CR => WordBreak::CR,
        LF => WordBreak::LF,
        NEWLINE => WordBreak::Newline,
        EXTEND => WordBreak::Extend,
        ZWJ => WordBreak::ZWJ,
        REGIONAL_INDICATOR => WordBreak::RegionalIndicator,
        FORMAT => WordBreak::Format,
        KATAKANA => WordBreak::Katakana,
        HEBREW_LETTER => WordBreak::HebrewLetter,
        ALETTER => WordBreak::ALetter,
        SINGLE_QUOTE => WordBreak::SingleQuote,
        DOUBLE_QUOTE => WordBreak::DoubleQuote,
        MIDNUMLET => WordBreak::MidNumLet,
        MIDLETTER => WordBreak::MidLetter,
        MIDNUM => WordBreak::MidNum,
        NUMERIC => WordBreak::Numeric,
        EXTENDNUMLET => WordBreak::ExtendNumLet,
        WSEGSPACE => WordBreak::WSegSpace,
        _ => WordBreak::Other,
    }
}

/// The Extended_Pictographic property of `ch` (emoji-data.txt of UNICODE_VERSION), which rule
/// WB3c uses.
pub fn is_extended_pictographic(ch: char) -> bool {
    value(ch) & EXTENDED_PICTOGRAPHIC != 0
}

// The proved word helpers in the plain-Rattle crate `unicode_bounds` (unicode/proved). By
// default this file keeps its own unproved copies below, so that it stays one file with
// dependencies core and std only. Building it with the feature `unicode_bounds`, and
// `unicode_bounds` added to its dependencies, makes the engine call that crate's functions
// instead. The proof is about those functions, never about the copies; tests/word_bridge.rs
// compares the copies with them (agreement, not proof).
#[cfg(feature = "unicode_bounds")]
use unicode_bounds::{
    is_utf8_continuation, next_scalar_boundary, scalar_start, word_advance_left, word_advance_left2,
    word_advance_odd_ri, word_breaks_context, word_breaks_locally, word_cursor_eof,
    word_cursor_feed, word_cursor_from, word_cursor_needs_lookahead, word_cursor_new,
    word_cursor_start_step, word_is_hard, word_is_ignorable, word_needs_lookahead, WordCursor,
};

// Extend, Format and ZWJ: the scalars rule WB4 makes the rules after it skip.
// Copy of unicode_bounds::word_is_ignorable.
#[cfg(not(feature = "unicode_bounds"))]
fn word_is_ignorable(p: u8) -> bool {
    p == EXTEND || p == FORMAT || p == ZWJ
}

// sot, CR, LF and Newline: after these, WB4 does not attach Extend, Format or ZWJ.
// Copy of unicode_bounds::word_is_hard.
#[cfg(not(feature = "unicode_bounds"))]
fn word_is_hard(p: u8) -> bool {
    p == SOT || p == CR || p == LF || p == NEWLINE
}

// Copy of unicode_bounds::word_advance_left.
#[cfg(not(feature = "unicode_bounds"))]
fn word_advance_left(prev: u8, left: u8, cur: u8) -> u8 {
    let c = cur & PROPERTY;
    if word_is_ignorable(c) && !word_is_hard(prev) {
        left
    } else {
        c
    }
}

// Copy of unicode_bounds::word_advance_left2.
#[cfg(not(feature = "unicode_bounds"))]
fn word_advance_left2(prev: u8, left: u8, left2: u8, cur: u8) -> u8 {
    let c = cur & PROPERTY;
    if word_is_ignorable(c) && !word_is_hard(prev) {
        left2
    } else {
        left
    }
}

// Copy of unicode_bounds::word_advance_odd_ri.
#[cfg(not(feature = "unicode_bounds"))]
fn word_advance_odd_ri(prev: u8, left: u8, odd_ri: bool, cur: u8) -> bool {
    let c = cur & PROPERTY;
    if word_is_ignorable(c) && !word_is_hard(prev) {
        odd_ri
    } else {
        c == REGIONAL_INDICATOR && !(left == REGIONAL_INDICATOR && odd_ri)
    }
}

fn is_ignorable(p: u8) -> bool {
    word_is_ignorable(p)
}

fn is_ahletter(p: u8) -> bool {
    p == ALETTER || p == HEBREW_LETTER
}

#[cfg(not(feature = "unicode_bounds"))]
fn is_midnumletq(p: u8) -> bool {
    p == MIDNUMLET || p == SINGLE_QUOTE
}

// The values that make a segment a word (see `is_word_segment`).
fn is_word_value(p: u8) -> bool {
    p == ALETTER || p == HEBREW_LETTER || p == NUMERIC || p == KATAKANA
}

// Context carried across the text, enough for every rule. Property codes, not table values.
#[derive(Debug, Clone, Copy)]
struct State {
    // The scalar before the position (SOT at the start), as written: for WB3 to WB4.
    prev: u8,
    // The last item before the position once WB4 has attached Extend, Format and ZWJ to the item
    // before them: for WB5 to WB16. An Extend, Format or ZWJ after sot, CR, LF or Newline is an
    // item of its own (WB4 does not apply there).
    left: u8,
    // The item before `left` (SOT when there is none): for WB7, WB7c and WB11.
    left2: u8,
    // The items before the position end with an odd number of Regional_Indicator: WB15, WB16.
    odd_regional: bool,
}

const START: State = State { prev: SOT, left: SOT, left2: SOT, odd_regional: false };

// The first item at or after byte offset `from` once WB4 is applied: the first scalar that is
// not Extend, Format or ZWJ (EOT at the end). Used for the one-item lookahead of WB6, WB7b and
// WB12, where the scalar just before `from` is never sot, CR, LF or Newline.
fn item_from(text: &str, from: usize) -> u8 {
    for ch in text[from..].chars() {
        let p = value(ch) & PROPERTY;
        if !is_ignorable(p) {
            return p;
        }
    }
    EOT
}

// Rules WB3 to WB4, which read only the property code `p` of the scalar before the position and
// the table value `cur` of the scalar at it: the answer of the first that applies, or None when
// none does (the rules from WB5 on then decide, with the context of a `State`).
// Copy of unicode_bounds::word_breaks_locally.
#[cfg(not(feature = "unicode_bounds"))]
#[inline(always)]
fn word_breaks_locally(p: u8, cur: u8) -> Option<bool> {
    let c = cur & PROPERTY;
    if p == CR && c == LF {
        return Some(false); // WB3
    }
    if p == CR || p == LF || p == NEWLINE {
        return Some(true); // WB3a
    }
    if c == CR || c == LF || c == NEWLINE {
        return Some(true); // WB3b
    }
    if p == ZWJ && cur & EXTENDED_PICTOGRAPHIC != 0 {
        return Some(false); // WB3c
    }
    if p == WSEGSPACE && c == WSEGSPACE {
        return Some(false); // WB3d
    }
    if word_is_ignorable(c) {
        return Some(false); // WB4
    }
    None
}

// Copy of unicode_bounds::word_needs_lookahead.
#[cfg(not(feature = "unicode_bounds"))]
#[inline(always)]
fn word_needs_lookahead(left: u8, cur_prop: u8) -> bool {
    (is_ahletter(left) && (cur_prop == MIDLETTER || is_midnumletq(cur_prop)))
        || (left == HEBREW_LETTER && cur_prop == DOUBLE_QUOTE)
        || (left == NUMERIC && (cur_prop == MIDNUM || is_midnumletq(cur_prop)))
}

// Rules WB5 to WB16 and WB999.
// Copy of unicode_bounds::word_breaks_context.
#[cfg(not(feature = "unicode_bounds"))]
fn word_breaks_context(l: u8, l2: u8, odd_regional: bool, c: u8, next_item: u8) -> bool {
    if is_ahletter(l) && is_ahletter(c) {
        return false; // WB5
    }
    if is_ahletter(l) && (c == MIDLETTER || is_midnumletq(c)) && is_ahletter(next_item) {
        return false; // WB6
    }
    if is_ahletter(l2) && (l == MIDLETTER || is_midnumletq(l)) && is_ahletter(c) {
        return false; // WB7
    }
    if l == HEBREW_LETTER && c == SINGLE_QUOTE {
        return false; // WB7a
    }
    if l == HEBREW_LETTER && c == DOUBLE_QUOTE && next_item == HEBREW_LETTER {
        return false; // WB7b
    }
    if l2 == HEBREW_LETTER && l == DOUBLE_QUOTE && c == HEBREW_LETTER {
        return false; // WB7c
    }
    if l == NUMERIC && c == NUMERIC {
        return false; // WB8
    }
    if is_ahletter(l) && c == NUMERIC {
        return false; // WB9
    }
    if l == NUMERIC && is_ahletter(c) {
        return false; // WB10
    }
    if l2 == NUMERIC && (l == MIDNUM || is_midnumletq(l)) && c == NUMERIC {
        return false; // WB11
    }
    if l == NUMERIC && (c == MIDNUM || is_midnumletq(c)) && next_item == NUMERIC {
        return false; // WB12
    }
    if l == KATAKANA && c == KATAKANA {
        return false; // WB13
    }
    if (is_ahletter(l) || l == NUMERIC || l == KATAKANA || l == EXTENDNUMLET) && c == EXTENDNUMLET {
        return false; // WB13a
    }
    if l == EXTENDNUMLET && (is_ahletter(c) || c == NUMERIC || c == KATAKANA) {
        return false; // WB13b
    }
    if l == REGIONAL_INDICATOR && c == REGIONAL_INDICATOR && odd_regional {
        return false; // WB15, WB16
    }
    true // WB999
}

#[inline(always)]
fn breaks_locally(p: u8, cur: u8) -> Option<bool> {
    word_breaks_locally(p, cur)
}

// Whether there is a boundary between the text described by `state` and the scalar of table
// value `cur` that ends at byte offset `after` (the lookahead reads `text` from there). Rules
// WB3 to WB999 in order; WB1 and WB2 are the callers'.
fn breaks(state: State, cur: u8, text: &str, after: usize) -> bool {
    if let Some(answer) = word_breaks_locally(state.prev, cur) {
        return answer;
    }
    let c = cur & PROPERTY;
    let next_item = if word_needs_lookahead(state.left, c) {
        item_from(text, after)
    } else {
        EOT
    };
    word_breaks_context(state.left, state.left2, state.odd_regional, c, next_item)
}

// The state after a scalar of table value `cur` follows `state`.
fn advance(state: State, cur: u8) -> State {
    let c = cur & PROPERTY;
    let left = word_advance_left(state.prev, state.left, cur);
    let left2 = word_advance_left2(state.prev, state.left, state.left2, cur);
    let odd_regional = word_advance_odd_ri(state.prev, state.left, state.odd_regional, cur);
    State { prev: c, left, left2, odd_regional }
}

// Copy of unicode_bounds::is_utf8_continuation.
#[cfg(not(feature = "unicode_bounds"))]
fn is_utf8_continuation(b: u8) -> bool {
    b >= 128 && b < 192
}

// Where the scalar that ends at `end` (0 < end) starts: up to three continuation bytes back.
// Copy of unicode_bounds::scalar_start.
#[cfg(not(feature = "unicode_bounds"))]
fn scalar_start(bytes: &[u8], end: usize) -> usize {
    let mut s = end - 1;
    for _ in 0..3 {
        if s > 0 && is_utf8_continuation(bytes[s]) {
            s -= 1;
        }
    }
    s
}

// Copy of unicode_bounds::next_scalar_boundary.
#[cfg(not(feature = "unicode_bounds"))]
fn next_scalar_boundary(bytes: &[u8], offset: usize) -> usize {
    let mut at = offset;
    while at < bytes.len() && is_utf8_continuation(bytes[at]) {
        at += 1;
    }
    at
}

// The scalar that ends at byte offset `end` (> 0, a scalar boundary) and where it starts.
fn scalar_before(text: &str, end: usize) -> (usize, char) {
    let start = scalar_start(text.as_bytes(), end);
    (start, text[start..end].chars().next().unwrap())
}

// Test-only: with the feature `test_bridge`, these entry points expose to tests/word_bridge.rs
// the helper functions this build really calls (the copies above, or unicode_bounds' functions
// with the feature `unicode_bounds`), the production `advance`, `breaks`, `item_from` and table
// lookup. They are not part of the documented API; no consumer build enables it.
#[cfg(feature = "test_bridge")]
#[doc(hidden)]
pub mod test_bridge {
    pub type StateFields = (u8, u8, u8, bool);

    pub fn word_is_ignorable(p: u8) -> bool {
        super::word_is_ignorable(p)
    }

    pub fn word_is_hard(p: u8) -> bool {
        super::word_is_hard(p)
    }

    pub fn word_advance_left(prev: u8, left: u8, cur: u8) -> u8 {
        super::word_advance_left(prev, left, cur)
    }

    pub fn word_advance_left2(prev: u8, left: u8, left2: u8, cur: u8) -> u8 {
        super::word_advance_left2(prev, left, left2, cur)
    }

    pub fn word_advance_odd_ri(prev: u8, left: u8, odd_ri: bool, cur: u8) -> bool {
        super::word_advance_odd_ri(prev, left, odd_ri, cur)
    }

    pub fn word_breaks_locally(prev: u8, cur: u8) -> Option<bool> {
        super::word_breaks_locally(prev, cur)
    }

    pub fn word_needs_lookahead(left: u8, cur_prop: u8) -> bool {
        super::word_needs_lookahead(left, cur_prop)
    }

    pub fn word_breaks_context(left: u8, left2: u8, odd_ri: bool, cur_prop: u8, next_item: u8) -> bool {
        super::word_breaks_context(left, left2, odd_ri, cur_prop, next_item)
    }

    pub fn is_utf8_continuation(b: u8) -> bool {
        super::is_utf8_continuation(b)
    }

    pub fn scalar_start(bytes: &[u8], end: usize) -> usize {
        super::scalar_start(bytes, end)
    }

    pub fn next_scalar_boundary(bytes: &[u8], offset: usize) -> usize {
        super::next_scalar_boundary(bytes, offset)
    }

    pub fn start_state() -> StateFields {
        (super::START.prev, super::START.left, super::START.left2, super::START.odd_regional)
    }

    pub fn advance(s: StateFields, cur: u8) -> StateFields {
        let next = super::advance(
            super::State { prev: s.0, left: s.1, left2: s.2, odd_regional: s.3 },
            cur,
        );
        (next.prev, next.left, next.left2, next.odd_regional)
    }

    pub fn breaks(s: StateFields, cur: u8, text: &str, after: usize) -> bool {
        super::breaks(
            super::State { prev: s.0, left: s.1, left2: s.2, odd_regional: s.3 },
            cur,
            text,
            after,
        )
    }

    pub fn item_from(text: &str, from: usize) -> u8 {
        super::item_from(text, from)
    }

    pub fn value(ch: char) -> u8 {
        super::value(ch)
    }

    pub const LINKED: bool = cfg!(feature = "unicode_bounds");
}

// The last item that ends at or before scalar boundary `end`, once WB4 is applied, and where it
// starts: (SOT, 0) when there is none. Reads back over a run of Extend, Format and ZWJ to the
// scalar before it; if that scalar is CR, LF or Newline, or the run starts the text, the run's
// first scalar is the item.
fn item_before(text: &str, end: usize) -> (u8, usize) {
    let mut at = end;
    let mut first = (SOT, 0);
    while at > 0 {
        let (start, ch) = scalar_before(text, at);
        let p = value(ch) & PROPERTY;
        if is_ignorable(p) {
            first = (p, start);
            at = start;
            continue;
        }
        if first.0 != SOT && (p == CR || p == LF || p == NEWLINE) {
            return first;
        }
        return (p, start);
    }
    first
}

// The state at scalar boundary `offset`, found by reading backwards only as far as the rules
// need: the scalar before it, two items (each across a run of Extend, Format and ZWJ), and the
// run of Regional_Indicator items when the last item is one.
fn state_at(text: &str, offset: usize) -> State {
    if offset == 0 {
        return START;
    }
    let (_, ch) = scalar_before(text, offset);
    let prev = value(ch) & PROPERTY;
    let (left, start) = item_before(text, offset);
    let left2 = if start == 0 { SOT } else { item_before(text, start).0 };
    let mut odd_regional = false;
    if left == REGIONAL_INDICATOR {
        let mut at = offset;
        while at > 0 {
            let (p, s) = item_before(text, at);
            if p != REGIONAL_INDICATOR {
                break;
            }
            odd_regional = !odd_regional;
            at = s;
        }
    }
    State { prev, left, left2, odd_regional }
}

/// The default word boundaries of a text, as UTF-8 byte offsets in increasing order: 0 first
/// and `text.len()` last, so one more than the number of segments. For empty text the only
/// boundary is 0 (and there are no segments). Allocates nothing.
#[cfg(not(feature = "unicode_bounds"))]
#[derive(Debug, Clone)]
pub struct WordBoundaries<'a> {
    text: &'a str,
    // Offset after the last scalar read; the next boundary is at or after it (once started).
    pos: usize,
    state: State,
    started: bool,
    done: bool,
    // Whether the segment being read so far holds a scalar of a word value.
    open_word: bool,
    // Whether the segment that ends at the boundary returned last is a word segment.
    closed_word: bool,
}

#[cfg(not(feature = "unicode_bounds"))]
impl<'a> Iterator for WordBoundaries<'a> {
    type Item = usize;

    fn next(&mut self) -> Option<usize> {
        if self.done {
            return None;
        }
        if !self.started {
            // WB1: offset 0 is a boundary; the first scalar is read here.
            self.started = true;
            match self.text.chars().next() {
                Some(ch) => {
                    let cur = value(ch);
                    self.state = advance(START, cur);
                    self.pos = ch.len_utf8();
                    self.open_word = is_word_value(cur & PROPERTY);
                }
                None => self.done = true,
            }
            return Some(0);
        }
        loop {
            if self.pos == self.text.len() {
                // WB2
                self.done = true;
                self.closed_word = self.open_word;
                return Some(self.pos);
            }
            let at = self.pos;
            let ch = self.text[at..].chars().next().unwrap();
            let cur = value(ch);
            let after = at + ch.len_utf8();
            let boundary = breaks(self.state, cur, self.text, after);
            self.state = advance(self.state, cur);
            self.pos = after;
            let word = is_word_value(cur & PROPERTY);
            if boundary {
                self.closed_word = self.open_word;
                self.open_word = word;
                return Some(at);
            }
            self.open_word = self.open_word || word;
        }
    }
}

/// Every default word boundary of `text` (see `WordBoundaries`).
#[cfg(not(feature = "unicode_bounds"))]
pub fn word_boundaries(text: &str) -> WordBoundaries<'_> {
    WordBoundaries {
        text,
        pos: 0,
        state: START,
        started: false,
        done: false,
        open_word: false,
        closed_word: false,
    }
}

/// The default word boundaries of a text, as UTF-8 byte offsets in increasing order: 0 first
/// and `text.len()` last, so one more than the number of segments. For empty text the only
/// boundary is 0 (and there are no segments). Allocates nothing.
#[cfg(feature = "unicode_bounds")]
pub struct WordBoundaries<'a> {
    text: &'a str,
    cursor: WordCursor,
    // Whether the segment being read so far holds a scalar of a word value.
    open_word: bool,
    // Whether the segment that ends at the boundary returned last is a word segment.
    closed_word: bool,
}

#[cfg(feature = "unicode_bounds")]
impl<'a> Clone for WordBoundaries<'a> {
    fn clone(&self) -> Self {
        WordBoundaries {
            text: self.text,
            cursor: self.cursor,
            open_word: self.open_word,
            closed_word: self.closed_word,
        }
    }
}

#[cfg(feature = "unicode_bounds")]
impl<'a> std::fmt::Debug for WordBoundaries<'a> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("WordBoundaries")
            .field("text", &self.text)
            .field("pos", &self.cursor.pos)
            .field("prev", &self.cursor.prev)
            .field("left", &self.cursor.left)
            .field("left2", &self.cursor.left2)
            .field("odd_regional", &self.cursor.odd_regional)
            .field("started", &self.cursor.started)
            .field("done", &self.cursor.done)
            .field("open_word", &self.open_word)
            .field("closed_word", &self.closed_word)
            .finish()
    }
}

#[cfg(feature = "unicode_bounds")]
impl<'a> Iterator for WordBoundaries<'a> {
    type Item = usize;

    fn next(&mut self) -> Option<usize> {
        if self.cursor.done {
            let (next_c, _) = word_cursor_eof(self.cursor);
            self.cursor = next_c;
            return None;
        }
        if !self.cursor.started {
            let (first_val, first_len) = match self.text.chars().next() {
                Some(ch) => {
                    let cur = value(ch);
                    self.open_word = is_word_value(cur & PROPERTY);
                    (cur, ch.len_utf8())
                }
                None => (0, 0),
            };
            let (next_c, b0) = word_cursor_start_step(self.cursor, first_val, first_len);
            self.cursor = next_c;
            return Some(b0);
        }
        loop {
            if self.cursor.pos == self.cursor.text_len {
                let (next_c, end_opt) = word_cursor_eof(self.cursor);
                self.cursor = next_c;
                self.closed_word = self.open_word;
                return end_opt;
            }
            let at = self.cursor.pos;
            let ch = self.text[at..].chars().next().unwrap();
            let cur = value(ch);
            let scalar_len = ch.len_utf8();
            let next_item = if word_cursor_needs_lookahead(self.cursor, cur) {
                item_from(self.text, at + scalar_len)
            } else {
                EOT
            };
            let (next_c, emitted) = word_cursor_feed(self.cursor, cur, scalar_len, next_item);
            self.cursor = next_c;
            let word = is_word_value(cur & PROPERTY);
            if let Some(b) = emitted {
                self.closed_word = self.open_word;
                self.open_word = word;
                return Some(b);
            }
            self.open_word = self.open_word || word;
        }
    }
}

/// Every default word boundary of `text` (see `WordBoundaries`).
#[cfg(feature = "unicode_bounds")]
pub fn word_boundaries(text: &str) -> WordBoundaries<'_> {
    WordBoundaries {
        text,
        cursor: word_cursor_new(text.len()),
        open_word: false,
        closed_word: false,
    }
}

/// The segments between consecutive word boundaries, as subslices in order: words, spaces,
/// punctuation and everything else. Their concatenation is the text. Allocates nothing.
#[derive(Debug, Clone)]
pub struct WordSegments<'a> {
    boundaries: WordBoundaries<'a>,
    start: usize,
}

impl<'a> Iterator for WordSegments<'a> {
    type Item = &'a str;

    fn next(&mut self) -> Option<&'a str> {
        let end = self.boundaries.next()?;
        let segment = &self.boundaries.text[self.start..end];
        self.start = end;
        Some(segment)
    }
}

/// Every segment of `text` between consecutive default word boundaries.
pub fn word_segments(text: &str) -> WordSegments<'_> {
    let mut boundaries = word_boundaries(text);
    // Skip the leading boundary 0; for empty text nothing follows it.
    boundaries.next();
    WordSegments { boundaries, start: 0 }
}

/// Only the word segments of a text (see `is_word_segment`), as subslices in order. Allocates
/// nothing and reads the text once.
#[derive(Debug, Clone)]
pub struct Words<'a> {
    boundaries: WordBoundaries<'a>,
    start: usize,
}

impl<'a> Iterator for Words<'a> {
    type Item = &'a str;

    fn next(&mut self) -> Option<&'a str> {
        loop {
            let end = self.boundaries.next()?;
            let segment = &self.boundaries.text[self.start..end];
            self.start = end;
            if self.boundaries.closed_word {
                return Some(segment);
            }
        }
    }
}

/// The word segments of `text`: the segments of `word_segments` for which `is_word_segment`
/// holds.
pub fn words(text: &str) -> Words<'_> {
    let mut boundaries = word_boundaries(text);
    boundaries.next();
    Words { boundaries, start: 0 }
}

/// Whether `segment` holds at least one scalar whose Word_Break value is ALetter,
/// Hebrew_Letter, Numeric or Katakana. Applied to a segment of `word_segments`, this is the
/// crate's definition of a word segment: one the default rules built from letters, digits or
/// Katakana. Every other segment is not a word: runs of WSegSpace, CR LF and other line ends,
/// punctuation (including ExtendNumLet alone, such as "_"), flags, and every scalar whose value
/// is Other, which includes ideographs, Hiragana, the letters of Thai, Lao, Khmer and Myanmar
/// (the default rules make each of these a segment of its own, or join only its marks to it),
/// and most symbols and emoji. Symbols and emoji are words when they hold a scalar of those four
/// values: digit keycaps ("1\u{fe0f}\u{20e3}", not "#\u{fe0f}\u{20e3}"), the enclosed Latin
/// letters (U+24B6..U+24E9, U+1F130..U+1F149, U+1F150..U+1F169, U+1F170..U+1F189) and the
/// circled and squared Katakana (U+32D0..U+32FE, U+3300..U+3357). No language or script is
/// consulted beyond the Word_Break value.
pub fn is_word_segment(segment: &str) -> bool {
    segment.chars().any(|ch| is_word_value(value(ch) & PROPERTY))
}

/// The number of segments of `text` (0 for empty text): not the number of words, of scalars,
/// of bytes or of grapheme clusters.
pub fn segment_count(text: &str) -> usize {
    word_boundaries(text).count() - 1
}

/// The number of word segments of `text` (see `is_word_segment`).
pub fn word_count(text: &str) -> usize {
    words(text).count()
}

/// Whether byte offset `offset` is a default word boundary of `text`. Offsets 0 and
/// `text.len()` are (for empty text, 0 is); an offset inside a scalar or past the end is not.
/// Reads the scalar before `offset` and the scalar at it; when rules WB3 to WB4 decide from
/// those two alone (the scalar at `offset` is Extend, Format, ZWJ, CR, LF or Newline, the scalar
/// before it is CR, LF or Newline, or WB3c or WB3d applies), that is the answer, in time bounded
/// by a constant. Otherwise it also reads backwards over two items before `offset`, each across
/// its run of Extend, Format and ZWJ, and the run of Regional_Indicator items before it when the
/// last item is one, and, for WB6, WB7b and WB12, forwards across the Extend, Format and ZWJ
/// after the scalar at `offset` to one more scalar. Each of those runs can be arbitrarily long,
/// so such a call is not bounded by a constant, and calling it at every offset of a long run of
/// Regional_Indicator costs time quadratic in its length (inside a run of Extend, Format and
/// ZWJ, every call but the one at its end is answered by WB4). To visit every boundary, use
/// `word_boundaries`, which reads the text once.
pub fn is_word_boundary(text: &str, offset: usize) -> bool {
    if offset == 0 || offset == text.len() {
        return true;
    }
    if offset > text.len() || !text.is_char_boundary(offset) {
        return false;
    }
    let ch = text[offset..].chars().next().unwrap();
    let cur = value(ch);
    let (_, before) = scalar_before(text, offset);
    if let Some(answer) = breaks_locally(value(before) & PROPERTY, cur) {
        return answer;
    }
    breaks(state_at(text, offset), cur, text, offset + ch.len_utf8())
}

/// The first default word boundary of `text` at or after byte offset `offset`, or `None` when
/// `offset` is past the end. An offset inside a scalar moves to a later boundary. Reads
/// backwards as `is_word_boundary` does, then forwards to the boundary (with the same
/// lookahead); allocates nothing. The cost is linear in those distances, so it is not bounded
/// by a constant: inside one very long segment, calling it at many offsets costs time quadratic
/// in the segment's length. To visit every boundary, use `word_boundaries`.
pub fn next_word_boundary(text: &str, offset: usize) -> Option<usize> {
    word_boundaries_from(text, offset).next()
}

/// A forward cursor: the default word boundaries of `text` at or after byte offset `offset`, in
/// increasing order, ending with `text.len()`. An offset inside a scalar moves to a later
/// boundary; past the end there are none. The first item is `next_word_boundary(text, offset)`
/// and each later one is `next_word_boundary(text, previous + 1)`: the boundaries
/// `word_boundaries(text)` yields from `offset` on.
///
/// Cost: creating it reads backwards from `offset` once, as `next_word_boundary` does (two items,
/// each across a run of Extend, Format and ZWJ, and the run of Regional_Indicator items when the
/// last item is one); after that it reads each scalar once, with the same one-item lookahead as
/// `word_boundaries`, and carries the state from one boundary to the next, so stepping through
/// every boundary after `offset` costs time linear in the length of the text after `offset`, plus
/// that one backward read. Calling `next_word_boundary` once per boundary instead reads the
/// context again on every call, which inside a long Regional_Indicator run is quadratic in its
/// length. Allocates nothing; a clone saves a position. Only boundaries are reported: whether a
/// segment is a word is for `words` and `word_segments`.
#[cfg(not(feature = "unicode_bounds"))]
pub fn word_boundaries_from(text: &str, offset: usize) -> WordBoundaries<'_> {
    let at_end = |pos, done| WordBoundaries {
        text,
        pos,
        state: START,
        started: true,
        done,
        open_word: false,
        closed_word: false,
    };
    if offset > text.len() {
        return at_end(text.len(), true);
    }
    let at = next_scalar_boundary(text.as_bytes(), offset);
    if at == 0 {
        return word_boundaries(text);
    }
    if at == text.len() {
        // The state is never read: the next item is `text.len()` itself.
        return at_end(at, false);
    }
    WordBoundaries { state: state_at(text, at), ..at_end(at, false) }
}

#[cfg(feature = "unicode_bounds")]
pub fn word_boundaries_from(text: &str, offset: usize) -> WordBoundaries<'_> {
    if offset > text.len() {
        return WordBoundaries {
            text,
            cursor: word_cursor_from(text.as_bytes(), offset, SOT, SOT, SOT, false),
            open_word: false,
            closed_word: false,
        };
    }
    let at = next_scalar_boundary(text.as_bytes(), offset);
    if at == 0 {
        return word_boundaries(text);
    }
    // At the end the state is never read: the next item is `text.len()` itself.
    let state = if at == text.len() { START } else { state_at(text, at) };
    WordBoundaries {
        text,
        cursor: word_cursor_from(
            text.as_bytes(),
            at,
            state.prev,
            state.left,
            state.left2,
            state.odd_regional,
        ),
        open_word: false,
        closed_word: false,
    }
}

/// The lengths of one text that word segmentation distinguishes, kept apart.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct WordCounts {
    /// UTF-8 bytes (`text.len()`).
    pub utf8_bytes: usize,
    /// Unicode scalar values (`text.chars().count()`).
    pub scalars: usize,
    /// Segments between default word boundaries (`segment_count(text)`).
    pub segments: usize,
    /// Word segments (`word_count(text)`).
    pub words: usize,
}

/// All four counts of `text` in one pass.
pub fn word_counts(text: &str) -> WordCounts {
    let mut boundaries = word_boundaries(text);
    boundaries.next();
    let mut segments = 0;
    let mut words = 0;
    while boundaries.next().is_some() {
        segments += 1;
        if boundaries.closed_word {
            words += 1;
        }
    }
    WordCounts { utf8_bytes: text.len(), scalars: text.chars().count(), segments, words }
}

/// Inclusive limit for one bounded call, in the style of the transforms' `Limits`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct WordLimits {
    pub max_input_bytes: usize,
}

/// Why a bounded call refused. A refusal returns no partial result.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum WordError {
    /// The input is longer than `max_input_bytes`. Checked first, before reading it.
    InputTooLong,
    /// The bytes are not UTF-8; `valid_up_to` bytes from the start are. Checked second, before
    /// any boundary is computed.
    InvalidUtf8 { valid_up_to: usize },
}

fn checked<'a>(bytes: &'a [u8], limits: WordLimits) -> Result<&'a str, WordError> {
    if bytes.len() > limits.max_input_bytes {
        return Err(WordError::InputTooLong);
    }
    match std::str::from_utf8(bytes) {
        Ok(text) => Ok(text),
        Err(error) => Err(WordError::InvalidUtf8 {
            valid_up_to: error.valid_up_to(),
        }),
    }
}

/// `word_counts` after checking the input length.
pub fn bounded_word_counts(text: &str, limits: WordLimits) -> Result<WordCounts, WordError> {
    if text.len() > limits.max_input_bytes {
        return Err(WordError::InputTooLong);
    }
    Ok(word_counts(text))
}

/// `word_counts` of bytes that must be UTF-8: the input length is checked first, then the whole
/// input is validated, and only then are the counts computed.
pub fn bounded_word_counts_utf8(bytes: &[u8], limits: WordLimits) -> Result<WordCounts, WordError> {
    Ok(word_counts(checked(bytes, limits)?))
}

/// `word_boundaries` of bytes that must be UTF-8, with the same checks in the same order. The
/// iterator is returned only after the whole input is known to be UTF-8, so a refusal never
/// follows a partial result.
pub fn bounded_word_boundaries_utf8(bytes: &[u8], limits: WordLimits) -> Result<WordBoundaries<'_>, WordError> {
    Ok(word_boundaries(checked(bytes, limits)?))
}

/// `word_segments` of bytes that must be UTF-8, with the same checks in the same order.
pub fn bounded_word_segments_utf8(bytes: &[u8], limits: WordLimits) -> Result<WordSegments<'_>, WordError> {
    Ok(word_segments(checked(bytes, limits)?))
}
