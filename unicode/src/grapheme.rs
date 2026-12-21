//! Optional extended grapheme cluster boundaries (UAX #29, the default rules GB1 to GB999, no
//! tailoring), for the one Unicode version and rule profile chosen at generation time. This
//! source states Unicode 15.0.0 and profile "uax29-r41" (UAX #29 revision 41: no rule GB9c); for
//! Unicode 18.0.0 generate_grapheme.py writes a copy that states profile "uax29-r49" (revision 49,
//! which adds GB9c and reads Indic_Conjunct_Break) and enables GB9c. The table comes from
//! generate_grapheme.py, an opt-in step separate from generate.py; see USAGE.md.
//!
//! The crate depends only on Rattle's `core` and `std`. It is a separate crate from lib.rs, so a
//! consumer of the transforms builds exactly as before. Iteration allocates nothing.
//!
//! Three lengths are kept apart:
//! - UTF-8 bytes: `text.len()`;
//! - Unicode scalar values: `text.chars().count()`;
//! - extended grapheme clusters: `grapheme_count(text)`.
//! "e" U+0301 has 3 bytes, 2 scalars and 1 grapheme cluster; "é" U+00E9 has 2, 1 and 1.
//! Every boundary is a UTF-8 byte offset into the text, and always on a scalar boundary.
const GRAPHEME: &str = include_str!("grapheme.txt");

/// The Unicode version of the property table. generate_grapheme.py checks that this source states
/// 15.0.0 and, for another version that has a rule profile, writes a copy stating that version;
/// a version without a profile is refused and no table is written.
pub const UNICODE_VERSION: &str = "15.0.0";

/// The rule profile this crate implements, chosen together with UNICODE_VERSION:
/// - "uax29-r41" (Unicode 15.0.0): UAX #29 revision 41, GB1 to GB999 without GB9c;
/// - "uax29-r49" (Unicode 18.0.0): UAX #29 revision 49, the same rules plus
///   GB9c `\p{InCB=Linker} \p{InCB=Extend}* × \p{InCB=Consonant}`.
pub const GRAPHEME_RULE_PROFILE: &str = "uax29-r41";

// Whether rule GB9c applies (stated by the profile; generate_grapheme.py writes it with the
// profile line above).
const GB9C: bool = false;

// Property codes of the table (generate_grapheme.py checks that these lines are stated here).
const OTHER: u8 = 0;
const CR: u8 = 1;
const LF: u8 = 2;
const CONTROL: u8 = 3;
const EXTEND: u8 = 4;
const ZWJ: u8 = 5;
const REGIONAL_INDICATOR: u8 = 6;
const PREPEND: u8 = 7;
const SPACINGMARK: u8 = 8;
const L: u8 = 9;
const V: u8 = 10;
const T: u8 = 11;
const LV: u8 = 12;
const LVT: u8 = 13;
// Flag added to the code of an Extended_Pictographic scalar (all of which are Other).
const EXTENDED_PICTOGRAPHIC: u8 = 16;
// Indic_Conjunct_Break, in bits 5 and 6 of a table value (code << INCB_SHIFT). Always None in
// a table of profile "uax29-r41", whose Unicode version has no such property.
const INCB_SHIFT: u8 = 5;
const INCB_LINKER: u8 = 1;
const INCB_CONSONANT: u8 = 2;
const INCB_EXTEND: u8 = 3;
const WIDTH: usize = 8;

/// The Grapheme_Cluster_Break property of a scalar (GraphemeBreakProperty.txt of
/// UNICODE_VERSION).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum GraphemeClusterBreak {
    Other,
    CR,
    LF,
    Control,
    Extend,
    ZWJ,
    RegionalIndicator,
    Prepend,
    SpacingMark,
    L,
    V,
    T,
    LV,
    LVT,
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

// The table value of `ch`: the property code, plus EXTENDED_PICTOGRAPHIC. The value of the last
// record whose code point is at most `ch` (the first record is at 0).
fn value(ch: char) -> u8 {
    let cp = ch as u32;
    if cp >= 0x20 && cp < 0x7f {
        // Printable ASCII is Other and not Extended_Pictographic (tests check every scalar
        // against the official files, these included).
        return OTHER;
    }
    let bytes = GRAPHEME.as_bytes();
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

/// The Grapheme_Cluster_Break property of `ch`.
pub fn grapheme_cluster_break(ch: char) -> GraphemeClusterBreak {
    match value(ch) & 15 {
        CR => GraphemeClusterBreak::CR,
        LF => GraphemeClusterBreak::LF,
        CONTROL => GraphemeClusterBreak::Control,
        EXTEND => GraphemeClusterBreak::Extend,
        ZWJ => GraphemeClusterBreak::ZWJ,
        REGIONAL_INDICATOR => GraphemeClusterBreak::RegionalIndicator,
        PREPEND => GraphemeClusterBreak::Prepend,
        SPACINGMARK => GraphemeClusterBreak::SpacingMark,
        L => GraphemeClusterBreak::L,
        V => GraphemeClusterBreak::V,
        T => GraphemeClusterBreak::T,
        LV => GraphemeClusterBreak::LV,
        LVT => GraphemeClusterBreak::LVT,
        _ => GraphemeClusterBreak::Other,
    }
}

/// The Extended_Pictographic property of `ch` (emoji-data.txt of UNICODE_VERSION).
pub fn is_extended_pictographic(ch: char) -> bool {
    value(ch) & EXTENDED_PICTOGRAPHIC != 0
}

/// The Indic_Conjunct_Break property of a scalar (DerivedCoreProperties.txt of
/// UNICODE_VERSION), which rule GB9c
/// reads. Unicode 15.0.0 has no such property: under profile "uax29-r41" every scalar is None.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum IndicConjunctBreak {
    None,
    Linker,
    Consonant,
    Extend,
}

fn incb(value: u8) -> u8 {
    (value >> INCB_SHIFT) & 3
}

/// The Indic_Conjunct_Break property of `ch` (None for every scalar under profile "uax29-r41").
pub fn indic_conjunct_break(ch: char) -> IndicConjunctBreak {
    match incb(value(ch)) {
        INCB_LINKER => IndicConjunctBreak::Linker,
        INCB_CONSONANT => IndicConjunctBreak::Consonant,
        INCB_EXTEND => IndicConjunctBreak::Extend,
        _ => IndicConjunctBreak::None,
    }
}

fn is_control(p: u8) -> bool {
    p == CR || p == LF || p == CONTROL
}

// Rules GB3 to GB9b, in order, for adjacent property codes `prev` and `cur` (0..=13): true when
// they join (no boundary between them). The rules that need more context (GB11, GB12, GB13)
// are applied by `joins`. Copy of unicode_bounds::pair_joins; tests/grapheme_bridge.rs compares
// the two on every pair of bytes.
#[cfg(not(feature = "unicode_bounds"))]
fn pair_joins(prev: u8, cur: u8) -> bool {
    if prev == CR && cur == LF {
        return true; // GB3
    }
    if is_control(prev) || is_control(cur) {
        return false; // GB4, GB5
    }
    if prev == L && (cur == L || cur == V || cur == LV || cur == LVT) {
        return true; // GB6
    }
    if (prev == LV || prev == V) && (cur == V || cur == T) {
        return true; // GB7
    }
    if (prev == LVT || prev == T) && cur == T {
        return true; // GB8
    }
    // GB9 (Extend, ZWJ), GB9a (SpacingMark), GB9b (Prepend)
    cur == EXTEND || cur == ZWJ || cur == SPACINGMARK || prev == PREPEND
}

// The proved grapheme helpers in the plain-Rattle crate `unicode_bounds` (unicode/proved):
// pair_joins (GB3-GB9b), conjunct_step and conjunct_joins (GB9c), pictographic_step and
// pictographic_joins (GB11), regional_step and regional_joins (GB12/GB13), grapheme_joins
// (ordered combination of all rules), the UTF-8 boundary helpers is_utf8_continuation,
// scalar_start and next_scalar_boundary, and the stateful cursor GraphemeCursor with
// grapheme_cursor_new, grapheme_cursor_from, grapheme_cursor_start_step, grapheme_cursor_feed,
// and grapheme_cursor_eof. By default this file keeps its own unproved copies below,
// so that it stays one file with dependencies core and std only. Building it with the feature
// `unicode_bounds`, and `unicode_bounds` added to its dependencies, makes the engine call that
// crate's functions instead (USAGE.md, "Calling the proved helpers"). The proof is about those
// functions, never about the copies; tests/grapheme_bridge.rs compares the copies with them
// (agreement, not proof).
#[cfg(feature = "unicode_bounds")]
use unicode_bounds::{
    conjunct_joins, conjunct_step, grapheme_cursor_eof, grapheme_cursor_feed, grapheme_cursor_from,
    grapheme_cursor_new, grapheme_cursor_start_step, grapheme_joins, is_utf8_continuation,
    next_scalar_boundary, pair_joins, pictographic_joins, pictographic_step, regional_joins,
    regional_step, scalar_start, GraphemeCursor,
};

// The item GB11 reads: the Grapheme_Cluster_Break code and the Extended_Pictographic flag.
const PICTOGRAPHIC_ITEM: u8 = 31;

// Copy of unicode_bounds::conjunct_step: the GB9c state after a scalar of Indic_Conjunct_Break
// code `i` follows the state `linker` (true after InCB=Linker InCB=Extend*).
#[cfg(not(feature = "unicode_bounds"))]
fn conjunct_step(linker: bool, i: u8) -> bool {
    i == INCB_LINKER || (i == INCB_EXTEND && linker)
}

// Copy of unicode_bounds::conjunct_joins: GB9c joins an InCB=Consonant after the state `linker`.
#[cfg(not(feature = "unicode_bounds"))]
fn conjunct_joins(linker: bool, i: u8) -> bool {
    linker && i == INCB_CONSONANT
}

// Copy of unicode_bounds::pictographic_step: the GB11 state after an item (`value & 31`) follows
// the state `pictographic` (1 after ExtPict Extend*, 2 after ExtPict Extend* ZWJ, otherwise 0).
#[cfg(not(feature = "unicode_bounds"))]
fn pictographic_step(pictographic: u8, item: u8) -> u8 {
    if item >= EXTENDED_PICTOGRAPHIC {
        1
    } else if item == EXTEND && pictographic == 1 {
        1
    } else if item == ZWJ && pictographic == 1 {
        2
    } else {
        0
    }
}

// Copy of unicode_bounds::pictographic_joins: GB11 joins an Extended_Pictographic item after
// the state 2.
#[cfg(not(feature = "unicode_bounds"))]
fn pictographic_joins(pictographic: u8, item: u8) -> bool {
    item >= EXTENDED_PICTOGRAPHIC && pictographic == 2
}

// Copy of unicode_bounds::regional_step: the GB12/GB13 `odd_regional` state after `cur_gcb`
// follows `(prev_gcb, odd_regional)`.
#[cfg(not(feature = "unicode_bounds"))]
fn regional_step(prev_gcb: u8, odd_regional: bool, cur_gcb: u8) -> bool {
    cur_gcb == REGIONAL_INDICATOR && !(prev_gcb == REGIONAL_INDICATOR && odd_regional)
}

// Copy of unicode_bounds::regional_joins: GB12/GB13 joins two Regional_Indicator scalars when
// the preceding run has odd parity.
#[cfg(not(feature = "unicode_bounds"))]
fn regional_joins(prev_gcb: u8, odd_regional: bool, cur_gcb: u8) -> bool {
    prev_gcb == REGIONAL_INDICATOR && cur_gcb == REGIONAL_INDICATOR && odd_regional
}

// Copy of unicode_bounds::grapheme_joins: ordered combination of GB3-GB999. The `!is_control(c)`
// guard on GB11 ensures control precedence holds unconditionally even for synthetic table values;
// real Unicode tables enforce Extended_Pictographic => Other.
#[cfg(not(feature = "unicode_bounds"))]
fn grapheme_joins(
    gb9c: bool,
    prev_val: u8,
    pictographic: u8,
    odd_regional: bool,
    linker: bool,
    cur_val: u8,
) -> bool {
    let p = prev_val & 15;
    let c = cur_val & 15;
    if pair_joins(p, c) {
        return true;
    }
    if gb9c && conjunct_joins(linker, incb(cur_val)) && !is_control(p) && !is_control(c) {
        return true; // GB9c
    }
    if p == ZWJ && !is_control(c) && pictographic_joins(pictographic, cur_val & PICTOGRAPHIC_ITEM) {
        return true; // GB11
    }
    regional_joins(p, odd_regional, c) // GB12, GB13
}

// Context carried across the text, enough for every rule.
#[derive(Debug, Clone, Copy)]
struct State {
    // Table value of the scalar before the position.
    prev: u8,
    // The scalars before the position end with Extended_Pictographic Extend* (pictographic = 1)
    // or Extended_Pictographic Extend* ZWJ (pictographic = 2); otherwise 0. For GB11.
    pictographic: u8,
    // The scalars before the position end with an odd number of Regional_Indicator. GB12, GB13.
    odd_regional: bool,
    // The scalars before the position end with InCB=Linker InCB=Extend* (GB9c; always false
    // when GB9C is false).
    linker: bool,
}

// Whether the position between the scalars described by `state` and a scalar of table value
// `cur` is not a boundary.
fn joins(state: State, cur: u8) -> bool {
    grapheme_joins(GB9C, state.prev, state.pictographic, state.odd_regional, state.linker, cur)
}

// The state after a scalar of table value `cur` follows `state`.
fn advance(state: State, cur: u8) -> State {
    let c = cur & 15;
    let pictographic = pictographic_step(state.pictographic, cur & PICTOGRAPHIC_ITEM);
    let odd_regional = regional_step(state.prev & 15, state.odd_regional, c);
    let linker = GB9C && conjunct_step(state.linker, incb(cur));
    State { prev: cur, pictographic, odd_regional, linker }
}

fn start_state(cur: u8) -> State {
    advance(State { prev: CONTROL, pictographic: 0, odd_regional: false, linker: false }, cur)
}

// Test-only: with the feature `test_bridge`, these entry points expose to tests/grapheme_bridge.rs
// the transition and cursor functions this build really calls (the copies above, or unicode_bounds'
// functions with the feature `unicode_bounds`), the production `joins`, `advance` and
// `start_state` on a state given by its fields, and the table lookup. They are not part of the
// documented API; no consumer build enables it.
#[cfg(feature = "test_bridge")]
#[doc(hidden)]
pub mod test_bridge {
    pub fn pair_joins(prev: u8, cur: u8) -> bool {
        super::pair_joins(prev, cur)
    }

    pub fn conjunct_step(linker: bool, i: u8) -> bool {
        super::conjunct_step(linker, i)
    }

    pub fn conjunct_joins(linker: bool, i: u8) -> bool {
        super::conjunct_joins(linker, i)
    }

    pub fn pictographic_step(pictographic: u8, item: u8) -> u8 {
        super::pictographic_step(pictographic, item)
    }

    pub fn pictographic_joins(pictographic: u8, item: u8) -> bool {
        super::pictographic_joins(pictographic, item)
    }

    pub fn regional_step(prev_gcb: u8, odd_regional: bool, cur_gcb: u8) -> bool {
        super::regional_step(prev_gcb, odd_regional, cur_gcb)
    }

    pub fn regional_joins(prev_gcb: u8, odd_regional: bool, cur_gcb: u8) -> bool {
        super::regional_joins(prev_gcb, odd_regional, cur_gcb)
    }

    pub fn grapheme_joins(
        gb9c: bool,
        prev_val: u8,
        pictographic: u8,
        odd_regional: bool,
        linker: bool,
        cur_val: u8,
    ) -> bool {
        super::grapheme_joins(gb9c, prev_val, pictographic, odd_regional, linker, cur_val)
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

    /// A state's fields: (prev, pictographic, odd_regional, linker).
    pub type Fields = (u8, u8, bool, bool);

    fn state(s: Fields) -> super::State {
        super::State { prev: s.0, pictographic: s.1, odd_regional: s.2, linker: s.3 }
    }

    fn fields(s: super::State) -> Fields {
        (s.prev, s.pictographic, s.odd_regional, s.linker)
    }

    /// The production `joins`: whether the position after the state `s` before a scalar of table
    /// value `cur` is not a boundary.
    pub fn joins(s: Fields, cur: u8) -> bool {
        super::joins(state(s), cur)
    }

    /// The production `advance`.
    pub fn advance(s: Fields, cur: u8) -> Fields {
        fields(super::advance(state(s), cur))
    }

    /// The production `start_state`.
    pub fn start_state(cur: u8) -> Fields {
        fields(super::start_state(cur))
    }

    /// The table value of a scalar.
    pub fn value(ch: char) -> u8 {
        super::value(ch)
    }

    /// Whether this build calls unicode_bounds (feature `unicode_bounds`) or its own copies.
    pub const LINKED: bool = cfg!(feature = "unicode_bounds");
    /// Whether rule GB9c is on (profile uax29-r49).
    pub const GB9C: bool = super::GB9C;
}

#[cfg(not(feature = "unicode_bounds"))]
fn is_utf8_continuation(b: u8) -> bool {
    b >= 128 && b < 192
}

// Where the scalar that ends at `end` (0 < end) starts: up to three continuation bytes back.
// Copy of unicode_bounds::scalar_start (proved there: the result is below `end` and at most 4
// bytes before it, with exact boundary properties); tests/grapheme_bridge.rs compares the two.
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

// Copy of unicode_bounds::next_scalar_boundary: skips UTF-8 continuation bytes starting at
// `offset`, stopping at the first non-continuation byte or at `bytes.len()`.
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

/// The scalar boundary before byte offset `offset`: where the scalar ending at `offset` starts.
/// `None` when `offset` is 0, past the end, or inside a scalar. This is the step every backward
/// read here uses; tests compare it with the proved `unicode_bounds::scalar_start`.
pub fn previous_scalar_boundary(text: &str, offset: usize) -> Option<usize> {
    let bytes = text.as_bytes();
    if offset == 0 || offset > bytes.len() {
        return None;
    }
    if offset < bytes.len() && is_utf8_continuation(bytes[offset]) {
        return None;
    }
    Some(scalar_start(bytes, offset))
}

// The state at scalar boundary `offset` (0 < offset), found by reading backwards only as far as
// the rules need: the Regional_Indicator run before it, Extend* back to a possible
// Extended_Pictographic scalar, and (GB9c) InCB=Extend* back to a possible InCB=Linker.
fn state_at(text: &str, offset: usize) -> State {
    let (start, ch) = scalar_before(text, offset);
    let prev = value(ch);
    let p = prev & 15;
    let mut odd_regional = false;
    if p == REGIONAL_INDICATOR {
        let mut at = offset;
        while at > 0 {
            let (s, c) = scalar_before(text, at);
            if value(c) & 15 != REGIONAL_INDICATOR {
                break;
            }
            odd_regional = !odd_regional;
            at = s;
        }
    }
    let mut pictographic = 0;
    if prev & EXTENDED_PICTOGRAPHIC != 0 {
        pictographic = 1;
    } else if p == EXTEND || p == ZWJ {
        let mut at = if p == ZWJ { start } else { offset };
        while at > 0 {
            let (s, c) = scalar_before(text, at);
            let v = value(c);
            if v & EXTENDED_PICTOGRAPHIC != 0 {
                pictographic = if p == ZWJ { 2 } else { 1 };
                break;
            }
            if v & 15 != EXTEND {
                break;
            }
            at = s;
        }
    }
    let mut linker = false;
    if GB9C {
        let i = incb(prev);
        if i == INCB_LINKER {
            linker = true;
        } else if i == INCB_EXTEND {
            let mut at = start;
            while at > 0 {
                let (s, c) = scalar_before(text, at);
                let j = incb(value(c));
                if j == INCB_LINKER {
                    linker = true;
                    break;
                }
                if j != INCB_EXTEND {
                    break;
                }
                at = s;
            }
        }
    }
    State { prev, pictographic, odd_regional, linker }
}

/// The boundaries of the extended grapheme clusters of a text, as UTF-8 byte offsets in
/// increasing order: 0 first and `text.len()` last, so one more than the number of clusters.
/// For empty text the only boundary is 0. Allocates nothing.
#[cfg(not(feature = "unicode_bounds"))]
#[derive(Debug, Clone)]
pub struct GraphemeBoundaries<'a> {
    text: &'a str,
    // Offset after the last scalar read; the next boundary is at or after it (once started).
    pos: usize,
    state: State,
    started: bool,
    done: bool,
}

#[cfg(not(feature = "unicode_bounds"))]
impl<'a> Iterator for GraphemeBoundaries<'a> {
    type Item = usize;

    fn next(&mut self) -> Option<usize> {
        if self.done {
            return None;
        }
        if !self.started {
            // sot: offset 0 is a boundary (GB1); the first scalar is read here.
            self.started = true;
            match self.text.chars().next() {
                Some(ch) => {
                    self.state = start_state(value(ch));
                    self.pos = ch.len_utf8();
                }
                None => self.done = true,
            }
            return Some(0);
        }
        loop {
            if self.pos == self.text.len() {
                self.done = true;
                return Some(self.pos);
            }
            let at = self.pos;
            let ch = self.text[at..].chars().next().unwrap();
            let cur = value(ch);
            let joined = joins(self.state, cur);
            self.state = advance(self.state, cur);
            self.pos = at + ch.len_utf8();
            if !joined {
                return Some(at);
            }
        }
    }
}

/// Every extended grapheme cluster boundary of `text` (see `GraphemeBoundaries`).
#[cfg(not(feature = "unicode_bounds"))]
pub fn grapheme_boundaries(text: &str) -> GraphemeBoundaries<'_> {
    GraphemeBoundaries {
        text,
        pos: 0,
        state: start_state(OTHER),
        started: false,
        done: false,
    }
}

/// The boundaries of the extended grapheme clusters of a text, as UTF-8 byte offsets in
/// increasing order: 0 first and `text.len()` last, so one more than the number of clusters.
/// For empty text the only boundary is 0. Allocates nothing.
#[cfg(feature = "unicode_bounds")]
pub struct GraphemeBoundaries<'a> {
    text: &'a str,
    cursor: GraphemeCursor,
}

#[cfg(feature = "unicode_bounds")]
impl<'a> Clone for GraphemeBoundaries<'a> {
    fn clone(&self) -> Self {
        GraphemeBoundaries { text: self.text, cursor: self.cursor }
    }
}

#[cfg(feature = "unicode_bounds")]
impl<'a> std::fmt::Debug for GraphemeBoundaries<'a> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("GraphemeBoundaries")
            .field("text", &self.text)
            .field("pos", &self.cursor.pos)
            .field("prev", &self.cursor.prev)
            .field("pictographic", &self.cursor.pictographic)
            .field("odd_regional", &self.cursor.odd_regional)
            .field("linker", &self.cursor.linker)
            .field("started", &self.cursor.started)
            .field("done", &self.cursor.done)
            .finish()
    }
}

#[cfg(feature = "unicode_bounds")]
impl<'a> Iterator for GraphemeBoundaries<'a> {
    type Item = usize;

    fn next(&mut self) -> Option<usize> {
        if self.cursor.done {
            let (next_c, _) = grapheme_cursor_eof(self.cursor);
            self.cursor = next_c;
            return None;
        }
        if !self.cursor.started {
            let (first_val, first_len) = match self.text.chars().next() {
                Some(ch) => (value(ch), ch.len_utf8()),
                None => (0, 0),
            };
            let (next_c, b0) = grapheme_cursor_start_step(self.cursor, first_val, first_len);
            self.cursor = next_c;
            return Some(b0);
        }
        loop {
            if self.cursor.pos == self.cursor.text_len {
                let (next_c, end_opt) = grapheme_cursor_eof(self.cursor);
                self.cursor = next_c;
                return end_opt;
            }
            let at = self.cursor.pos;
            let ch = self.text[at..].chars().next().unwrap();
            let cur = value(ch);
            let (next_c, emitted) = grapheme_cursor_feed(self.cursor, cur, ch.len_utf8());
            self.cursor = next_c;
            if let Some(b) = emitted {
                return Some(b);
            }
        }
    }
}

/// Every extended grapheme cluster boundary of `text` (see `GraphemeBoundaries`).
#[cfg(feature = "unicode_bounds")]
pub fn grapheme_boundaries(text: &str) -> GraphemeBoundaries<'_> {
    GraphemeBoundaries {
        text,
        cursor: grapheme_cursor_new(GB9C, text.len()),
    }
}

/// The extended grapheme clusters of a text as subslices, in order. Allocates nothing.
#[derive(Debug, Clone)]
pub struct Graphemes<'a> {
    boundaries: GraphemeBoundaries<'a>,
    start: usize,
}

impl<'a> Iterator for Graphemes<'a> {
    type Item = &'a str;

    fn next(&mut self) -> Option<&'a str> {
        let end = self.boundaries.next()?;
        let cluster = &self.boundaries.text[self.start..end];
        self.start = end;
        Some(cluster)
    }
}

/// The extended grapheme clusters of `text`, as subslices.
pub fn graphemes(text: &str) -> Graphemes<'_> {
    let mut boundaries = grapheme_boundaries(text);
    // Skip the leading boundary 0; for empty text nothing follows it.
    boundaries.next();
    Graphemes { boundaries, start: 0 }
}

/// The number of extended grapheme clusters in `text` (0 for empty text). Not the number of
/// scalars (`text.chars().count()`) and not the UTF-8 length (`text.len()`).
pub fn grapheme_count(text: &str) -> usize {
    grapheme_boundaries(text).count() - 1
}

/// Whether byte offset `offset` is an extended grapheme cluster boundary of `text`. Offsets 0
/// and `text.len()` are; an offset inside a scalar or past the end is not. Reads one scalar on
/// each side, and further back only after a ZWJ before an Extended_Pictographic scalar (GB11),
/// between two Regional_Indicator (GB12, GB13), or (profile "uax29-r49" only, GB9c) after an
/// InCB=Linker or InCB=Extend scalar before an InCB=Consonant one, as far as that context goes.
/// That backward read is linear in the length of the Regional_Indicator run, of the Extend run
/// before the ZWJ, or of the InCB=Extend run after the last InCB=Linker, that ends at `offset`,
/// so one call is not bounded by a constant and calling it at every offset of such a run costs
/// time quadratic in its length. To visit every boundary, use `grapheme_boundaries`, which reads
/// the text once.
pub fn is_grapheme_boundary(text: &str, offset: usize) -> bool {
    if offset == 0 || offset == text.len() {
        return true;
    }
    if offset > text.len() || !text.is_char_boundary(offset) {
        return false;
    }
    let cur = value(text[offset..].chars().next().unwrap());
    let (_, before) = scalar_before(text, offset);
    let pv = value(before);
    let p = pv & 15;
    if pair_joins(p, cur & 15) {
        return false;
    }
    // Only GB9c, GB11 and GB12/GB13 look further back; read backwards only when one could apply.
    let conjunct = GB9C && incb(cur) == INCB_CONSONANT && (incb(pv) == INCB_LINKER || incb(pv) == INCB_EXTEND);
    if conjunct
        || (p == ZWJ && !is_control(cur & 15) && cur & EXTENDED_PICTOGRAPHIC != 0)
        || regional_joins(p, true, cur & 15)
    {
        return !joins(state_at(text, offset), cur);
    }
    true
}

/// The first extended grapheme cluster boundary of `text` at or after byte offset `offset`, or
/// `None` when `offset` is past the end. An offset inside a scalar moves to a later boundary.
/// Reads backwards from `offset` only as far as the rules need (a run of Regional_Indicator, a
/// run of Extend before a possible emoji, or, for GB9c, a run of InCB=Extend before a possible
/// InCB=Linker), and forwards to the boundary; allocates nothing.
/// The cost is linear in those two distances, so it is not bounded by a constant: inside one
/// very long cluster, calling it at many offsets costs time quadratic in the cluster's length.
/// To visit every boundary, use `grapheme_boundaries`, which reads the text once.
pub fn next_grapheme_boundary(text: &str, offset: usize) -> Option<usize> {
    grapheme_boundaries_from(text, offset).next()
}

/// A forward cursor: the extended grapheme cluster boundaries of `text` at or after byte offset
/// `offset`, in increasing order, ending with `text.len()`. An offset inside a scalar moves to a
/// later boundary; past the end there are none. The first item is
/// `next_grapheme_boundary(text, offset)` and each later one is
/// `next_grapheme_boundary(text, previous + 1)`: the boundaries `grapheme_boundaries(text)` yields
/// from `offset` on.
///
/// Cost: creating it reads backwards from `offset` once, as far as `next_grapheme_boundary` does
/// (the Regional_Indicator, Extend or, for GB9c, InCB=Extend run that ends there); after that it
/// reads each scalar once and carries the segmentation state from one boundary to the next, so
/// stepping through every boundary after `offset` costs time linear in the length of the text
/// after `offset`, plus that one backward read. Calling `next_grapheme_boundary` once per boundary
/// instead reads the context again on every call, which inside a long Regional_Indicator run is
/// quadratic in its length. Allocates nothing; a clone saves a position.
#[cfg(not(feature = "unicode_bounds"))]
pub fn grapheme_boundaries_from(text: &str, offset: usize) -> GraphemeBoundaries<'_> {
    if offset > text.len() {
        return GraphemeBoundaries { text, pos: text.len(), state: start_state(OTHER), started: true, done: true };
    }
    let at = next_scalar_boundary(text.as_bytes(), offset);
    if at == 0 {
        return grapheme_boundaries(text);
    }
    // At the end the state is never read: the next item is `text.len()` itself.
    let state = if at == text.len() { start_state(OTHER) } else { state_at(text, at) };
    GraphemeBoundaries { text, pos: at, state, started: true, done: false }
}

#[cfg(feature = "unicode_bounds")]
pub fn grapheme_boundaries_from(text: &str, offset: usize) -> GraphemeBoundaries<'_> {
    if offset > text.len() {
        return GraphemeBoundaries {
            text,
            cursor: grapheme_cursor_from(GB9C, text.as_bytes(), offset, OTHER, 0, false, false),
        };
    }
    let at = next_scalar_boundary(text.as_bytes(), offset);
    if at == 0 {
        return grapheme_boundaries(text);
    }
    // At the end the state is never read: the next item is `text.len()` itself.
    let (prev, pictographic, odd_regional, linker) = if at == text.len() {
        (OTHER, 0, false, false)
    } else {
        let s = state_at(text, at);
        (s.prev, s.pictographic, s.odd_regional, s.linker)
    };
    GraphemeBoundaries {
        text,
        cursor: grapheme_cursor_from(GB9C, text.as_bytes(), at, prev, pictographic, odd_regional, linker),
    }
}

/// The three lengths of one text, kept apart.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct TextLengths {
    /// UTF-8 bytes (`text.len()`).
    pub utf8_bytes: usize,
    /// Unicode scalar values (`text.chars().count()`).
    pub scalars: usize,
    /// Extended grapheme clusters (`grapheme_count(text)`).
    pub graphemes: usize,
}

/// All three lengths of `text` in one pass.
#[cfg(not(feature = "unicode_bounds"))]
pub fn text_lengths(text: &str) -> TextLengths {
    let mut scalars = 0;
    let mut graphemes = 0;
    let mut state = State { prev: CONTROL, pictographic: 0, odd_regional: false, linker: false };
    for ch in text.chars() {
        let cur = value(ch);
        if scalars == 0 || !joins(state, cur) {
            graphemes += 1;
        }
        state = advance(state, cur);
        scalars += 1;
    }
    TextLengths { utf8_bytes: text.len(), scalars, graphemes }
}

/// All three lengths of `text` in one pass.
#[cfg(feature = "unicode_bounds")]
pub fn text_lengths(text: &str) -> TextLengths {
    let cursor = grapheme_cursor_new(GB9C, text.len());
    let mut chars = text.chars();
    let first = match chars.next() {
        Some(ch) => ch,
        None => {
            let (next_c, _) = grapheme_cursor_start_step(cursor, 0, 0);
            let (_, _) = grapheme_cursor_eof(next_c);
            return TextLengths { utf8_bytes: 0, scalars: 0, graphemes: 0 };
        }
    };
    let (mut cursor, _) = grapheme_cursor_start_step(cursor, value(first), first.len_utf8());
    let mut scalars = 1;
    let mut graphemes = 0;
    for ch in chars {
        let (next_c, emitted) = grapheme_cursor_feed(cursor, value(ch), ch.len_utf8());
        cursor = next_c;
        if emitted.is_some() {
            graphemes += 1;
        }
        scalars += 1;
    }
    let (_, end_opt) = grapheme_cursor_eof(cursor);
    if end_opt.is_some() {
        graphemes += 1;
    }
    TextLengths { utf8_bytes: text.len(), scalars, graphemes }
}

/// Inclusive limit for one bounded call, in the style of the transforms' `Limits`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct GraphemeLimits {
    pub max_input_bytes: usize,
}

/// Why a bounded call refused. A refusal returns no partial result.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum GraphemeError {
    /// The input is longer than `max_input_bytes`. Checked first, before reading it.
    InputTooLong,
    /// The bytes are not UTF-8; `valid_up_to` bytes from the start are. Checked second, before
    /// any boundary is computed.
    InvalidUtf8 { valid_up_to: usize },
}

fn checked<'a>(bytes: &'a [u8], limits: GraphemeLimits) -> Result<&'a str, GraphemeError> {
    if bytes.len() > limits.max_input_bytes {
        return Err(GraphemeError::InputTooLong);
    }
    match std::str::from_utf8(bytes) {
        Ok(text) => Ok(text),
        Err(error) => Err(GraphemeError::InvalidUtf8 {
            valid_up_to: error.valid_up_to(),
        }),
    }
}

/// `text_lengths` after checking the input length.
pub fn bounded_text_lengths(text: &str, limits: GraphemeLimits) -> Result<TextLengths, GraphemeError> {
    if text.len() > limits.max_input_bytes {
        return Err(GraphemeError::InputTooLong);
    }
    Ok(text_lengths(text))
}

/// `text_lengths` of bytes that must be UTF-8: the input length is checked first, then the
/// whole input is validated, and only then are the lengths computed.
pub fn bounded_text_lengths_utf8(bytes: &[u8], limits: GraphemeLimits) -> Result<TextLengths, GraphemeError> {
    Ok(text_lengths(checked(bytes, limits)?))
}

/// `grapheme_boundaries` of bytes that must be UTF-8, with the same checks in the same order.
/// The iterator is returned only after the whole input is known to be UTF-8, so a refusal never
/// follows a partial result.
pub fn bounded_grapheme_boundaries_utf8(
    bytes: &[u8],
    limits: GraphemeLimits,
) -> Result<GraphemeBoundaries<'_>, GraphemeError> {
    Ok(grapheme_boundaries(checked(bytes, limits)?))
}
