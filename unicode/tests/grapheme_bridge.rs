// Agreement test between the grapheme crate's own fallback helpers and the proved `unicode_bounds`
// crate.
//
//   grapheme_bridge [SEQUENCES]   (default 200,000 pseudo-random sequences)
//
// Build the generated grapheme.rs with `--feature CRATE/test_bridge` (CRATE is its crate name,
// here `cascabel_unicode_grapheme`), which exports `test_bridge`: the copies of `pair_joins`,
// `conjunct_step`, `conjunct_joins`, `pictographic_step`, `pictographic_joins`, `regional_step`,
// `regional_joins`, `grapheme_joins`, `is_utf8_continuation`, `scalar_start` and
// `next_scalar_boundary` that `joins`, `advance`, `previous_scalar_boundary` and
// `grapheme_boundaries_from` call, and the production `joins`, `advance` and `start_state`
// themselves. They are compared with `unicode_bounds`, whose contracts a verified build proves;
// for `conjunct_joins_after`, `pictographic_joins_after`, `regional_joins_after` and
// `grapheme_joins_after` those contracts are the declarative rules (GB9c, GB11, GB12/13, and the
// ordered combination `GraphemeJoins`). Agreement on these inputs is a test: it does not transfer
// the proof to the crate's copies. A build with the feature `unicode_bounds` has no copies to
// test; the bridge refuses it (panics).
use cascabel_unicode_grapheme::test_bridge;
use cascabel_unicode_grapheme::{grapheme_boundaries, is_grapheme_boundary, GRAPHEME_RULE_PROFILE, UNICODE_VERSION};

struct SplitMix(u64);

impl SplitMix {
    fn next(&mut self) -> u64 {
        self.0 = self.0.wrapping_add(0x9e3779b97f4a7c15);
        let mut z = self.0;
        z = (z ^ (z >> 30)).wrapping_mul(0xbf58476d1ce4e5b9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94d049bb133111eb);
        z ^ (z >> 31)
    }

    fn below(&mut self, n: usize) -> usize {
        (self.next() % n as u64) as usize
    }
}

const CONTROL: u8 = 3;
const REGIONAL_INDICATOR: u8 = 6;
const INCB_CONSONANT: u8 = 2;
const PICTOGRAPHIC: u8 = 16;

fn incb(value: u8) -> u8 {
    (value >> 5) & 3
}

// 1. The copies against the proved functions on every input (plus extra helpers).
fn copies() -> u64 {
    let mut count = 0;
    for linker in [false, true] {
        for i in 0..=255u8 {
            assert_eq!(test_bridge::conjunct_step(linker, i), unicode_bounds::conjunct_step(linker, i),
                       "conjunct_step({}, {})", linker, i);
            assert_eq!(test_bridge::conjunct_joins(linker, i), unicode_bounds::conjunct_joins(linker, i),
                       "conjunct_joins({}, {})", linker, i);
            count += 2;
        }
    }
    for s in 0..=255u8 {
        for item in 0..=255u8 {
            assert_eq!(test_bridge::pictographic_step(s, item), unicode_bounds::pictographic_step(s, item),
                       "pictographic_step({}, {})", s, item);
            assert_eq!(test_bridge::pictographic_joins(s, item), unicode_bounds::pictographic_joins(s, item),
                       "pictographic_joins({}, {})", s, item);
            count += 2;
        }
    }
    println!("copies: {} comparisons of conjunct_step, conjunct_joins, pictographic_step and \
              pictographic_joins with unicode_bounds agreed (every input)", count);

    let mut extra = 0u64;
    for p in 0..=255u8 {
        assert_eq!(test_bridge::is_utf8_continuation(p), unicode_bounds::is_utf8_continuation(p),
                   "is_utf8_continuation({})", p);
        extra += 1;
        for c in 0..=255u8 {
            assert_eq!(test_bridge::pair_joins(p, c), unicode_bounds::pair_joins(p, c),
                       "pair_joins({}, {})", p, c);
            extra += 1;
        }
    }
    for p in 0..32u8 {
        for odd in [false, true] {
            for c in 0..32u8 {
                assert_eq!(test_bridge::regional_step(p, odd, c), unicode_bounds::regional_step(p, odd, c),
                           "regional_step({}, {}, {})", p, odd, c);
                assert_eq!(test_bridge::regional_joins(p, odd, c), unicode_bounds::regional_joins(p, odd, c),
                           "regional_joins({}, {}, {})", p, odd, c);
                extra += 2;
            }
        }
    }
    // Check cursor helpers on synthetic byte buffers including 1-, 2-, 3-, 4-byte UTF-8 and EOF.
    let samples: [&[u8]; 4] = [
        b"",
        b"a\xc3\xa9\xe2\x9c\x93\xf0\x9f\x99\x82z",
        &[0x80, 0x80, 0x80, 0x80, 0x80, 0x41],
        &[0xf0, 0x9f, 0x99, 0x82, 0x80, 0x80],
    ];
    for bytes in samples {
        for offset in 0..=bytes.len() {
            assert_eq!(test_bridge::next_scalar_boundary(bytes, offset),
                       unicode_bounds::next_scalar_boundary(bytes, offset),
                       "next_scalar_boundary({:?}, {})", bytes, offset);
            extra += 1;
            if offset > 0 {
                assert_eq!(test_bridge::scalar_start(bytes, offset),
                           unicode_bounds::scalar_start(bytes, offset),
                           "scalar_start({:?}, {})", bytes, offset);
                extra += 1;
            }
        }
    }
    println!("extra_copies: {} comparisons of pair_joins, regional_step, regional_joins, \
              is_utf8_continuation, scalar_start and next_scalar_boundary with unicode_bounds agreed", extra);
    count + extra
}

// The joins decision built directly from the proved `unicode_bounds::grapheme_joins`.
fn reference_joins(s: test_bridge::Fields, cur: u8) -> bool {
    unicode_bounds::grapheme_joins(test_bridge::GB9C, s.0, s.1, s.2, s.3, cur)
}

// The next state built directly from the proved transition functions.
fn reference_advance(s: test_bridge::Fields, cur: u8) -> test_bridge::Fields {
    let odd = unicode_bounds::regional_step(s.0 & 15, s.2, cur & 15);
    (cur, unicode_bounds::pictographic_step(s.1, cur & 31), odd,
     test_bridge::GB9C && unicode_bounds::conjunct_step(s.3, incb(cur)))
}

// 2. The production advance, joins, and fallback grapheme_joins on every state and value.
fn states() -> u64 {
    let mut count = 0;
    for prev in 0..128u8 {
        for pictographic in 0..4u8 {
            for odd in [false, true] {
                for linker in [false, true] {
                    let s = (prev, pictographic, odd, linker);
                    for cur in 0..128u8 {
                        let next = test_bridge::advance(s, cur);
                        let expected = reference_advance(s, cur);
                        assert_eq!(next.0, expected.0, "advance({:?}, {}): prev", s, cur);
                        assert_eq!(next.1, expected.1, "advance({:?}, {}): pictographic", s, cur);
                        assert_eq!(next.2, expected.2, "advance({:?}, {}): odd_regional", s, cur);
                        assert_eq!(next.3, expected.3, "advance({:?}, {}): linker", s, cur);
                        assert_eq!(test_bridge::joins(s, cur), reference_joins(s, cur), "joins({:?}, {})", s, cur);
                        for gb9c in [false, true] {
                            assert_eq!(
                                test_bridge::grapheme_joins(gb9c, prev, pictographic, odd, linker, cur),
                                unicode_bounds::grapheme_joins(gb9c, prev, pictographic, odd, linker, cur),
                                "grapheme_joins({}, {}, {}, {}, {}, {})",
                                gb9c, prev, pictographic, odd, linker, cur
                            );
                        }
                        count += 1;
                    }
                }
            }
        }
    }
    let starts = test_bridge::start_state(0);
    assert_eq!((starts.1, starts.2, starts.3), (0, false, false), "start_state");
    println!("states: production advance (all four fields) and joins agreed with unicode_bounds \
              (including regional_step and grapheme_joins for both profiles) on all {} (state, value) combinations",
             count);
    count
}

// Scalars of each table value the table has, at most eight each, for drawing sequences.
fn pool() -> Vec<char> {
    let mut by_value: Vec<Vec<char>> = vec![Vec::new(); 256];
    for cp in 0..=0x10ffffu32 {
        if let Some(ch) = char::from_u32(cp) {
            let v = test_bridge::value(ch) as usize;
            if by_value[v].len() < 8 {
                by_value[v].push(ch);
            }
        }
    }
    let mut out = Vec::new();
    for chars in by_value {
        out.extend(chars);
    }
    out
}

// The production state `s` after values[..k] against all four proved sequence functions:
// `conjunct_joins_after`, `pictographic_joins_after`, `regional_joins_after`, and
// `grapheme_joins_after` (whose contracts are the declarative rules).
fn against_sequence_functions(
    s: test_bridge::Fields,
    values: &[u8],
    gcbs: &[u8],
    incbs: &[u8],
    items: &[u8],
    k: usize,
    joined: bool,
) {
    let cur = values[k];
    let linker = test_bridge::GB9C && unicode_bounds::conjunct_joins_after(&incbs[..k], INCB_CONSONANT);
    assert_eq!(s.3, linker, "linker after {:?}", &values[..k]);
    assert_eq!(s.1 == 2, unicode_bounds::pictographic_joins_after(&items[..k], PICTOGRAPHIC),
               "pictographic after {:?}", &values[..k]);
    let p = s.0 & 15;
    if p == REGIONAL_INDICATOR {
        assert_eq!(s.2, unicode_bounds::regional_joins_after(&gcbs[..k], REGIONAL_INDICATOR),
                   "odd_regional after {:?}", &values[..k]);
    }
    let combined = unicode_bounds::grapheme_joins_after(test_bridge::GB9C, &values[..k], cur);
    assert_eq!(joined, combined, "grapheme_joins_after after {:?} before {}", &values[..k], cur);
}

// 3. Pseudo-random sequences.
fn sequences(n: u64, rng: &mut SplitMix) -> u64 {
    let pool = pool();
    let mut favoured = Vec::new();
    for &ch in &pool {
        let v = test_bridge::value(ch);
        if incb(v) != 0 || v & PICTOGRAPHIC != 0 || v & 15 == 4 || v & 15 == 5 || v & 15 == REGIONAL_INDICATOR {
            favoured.push(ch);
        }
    }
    let mut positions = 0;
    let mut compared = 0;
    let mut offsets = 0;
    assert_eq!(
        grapheme_boundaries("").collect::<Vec<usize>>(),
        unicode_bounds::collect_grapheme_boundaries(test_bridge::GB9C, b"", &[], &[]),
        "collect_grapheme_boundaries(\"\")"
    );
    for _ in 0..n {
        let long = rng.below(16) == 0;
        let len = if long { 64 + rng.below(961) } else { 1 + rng.below(48) };
        let mut text = String::new();
        for _ in 0..len {
            let ch = if rng.below(4) == 0 { pool[rng.below(pool.len())] } else { favoured[rng.below(favoured.len())] };
            text.push(ch);
        }
        let values: Vec<u8> = text.chars().map(test_bridge::value).collect();
        let lens: Vec<u8> = text.chars().map(|ch| ch.len_utf8() as u8).collect();
        let gcbs: Vec<u8> = values.iter().map(|&v| v & 15).collect();
        let incbs: Vec<u8> = values.iter().map(|&v| incb(v)).collect();
        let items: Vec<u8> = values.iter().map(|&v| v & 31).collect();
        let mut expected = vec![0usize];
        let mut s = test_bridge::start_state(values[0]);
        let mut r = reference_advance((CONTROL, 0, false, false), values[0]);
        let mut at = text.chars().next().unwrap().len_utf8();
        for (k, ch) in text.chars().enumerate().skip(1) {
            let cur = values[k];
            let joined = test_bridge::joins(s, cur);
            if !long || rng.below(32) == 0 {
                against_sequence_functions(s, &values, &gcbs, &incbs, &items, k, joined);
                compared += 1;
            }
            assert_eq!(reference_joins(r, cur), joined, "reference joins after {:?}", &values[..k]);
            if !joined {
                expected.push(at);
            }
            s = test_bridge::advance(s, cur);
            r = reference_advance(r, cur);
            at += ch.len_utf8();
            positions += 1;
        }
        expected.push(text.len());
        let actual: Vec<usize> = grapheme_boundaries(&text).collect();
        assert_eq!(actual, expected, "grapheme_boundaries({:?})", text);
        let collected: Vec<usize> = unicode_bounds::collect_grapheme_boundaries(
            test_bridge::GB9C,
            text.as_bytes(),
            &values,
            &lens,
        );
        assert_eq!(actual, collected, "collect_grapheme_boundaries({:?})", text);
        let mut is_boundary = vec![false; text.len() + 1];
        for &b in &expected {
            is_boundary[b] = true;
        }
        let bytes = text.as_bytes();
        for (offset, _) in text.char_indices().chain(std::iter::once((text.len(), ' '))) {
            assert_eq!(is_grapheme_boundary(&text, offset), is_boundary[offset],
                       "is_grapheme_boundary({:?}, {})", text, offset);
            assert_eq!(test_bridge::next_scalar_boundary(bytes, offset),
                       unicode_bounds::next_scalar_boundary(bytes, offset),
                       "next_scalar_boundary({:?}, {})", text, offset);
            if offset > 0 {
                assert_eq!(test_bridge::scalar_start(bytes, offset),
                           unicode_bounds::scalar_start(bytes, offset),
                           "scalar_start({:?}, {})", text, offset);
            }
            offsets += 1;
        }
    }
    println!("sequences: {} pseudo-random texts (pool of {} scalars), {} positions: production joins \
              agreed with the proved reference at all of them, and the production state and joins \
              with conjunct_joins_after, pictographic_joins_after, regional_joins_after and \
              grapheme_joins_after at {}; grapheme_boundaries, is_grapheme_boundary and cursor \
              helpers ({} offsets) agreed with the proved reference",
             n, pool.len(), positions, compared, offsets);
    positions + compared + offsets
}

fn main() {
    let n: u64 = std::env::args().nth(1).map_or(200_000, |v| v.parse().unwrap());
    assert!(
        !test_bridge::LINKED,
        "grapheme bridge: the crate was built with the feature unicode_bounds, so the bridge would \
         compare unicode_bounds with itself; build it without that feature to test the crate's own copies"
    );
    println!("grapheme bridge: Unicode {}, rule profile {}, GB9c {}, the crate's own copies",
             UNICODE_VERSION, GRAPHEME_RULE_PROFILE, if test_bridge::GB9C { "on" } else { "off" });
    let mut rng = SplitMix(0x5eed_2026_1220_0b9c);
    let total = copies() + states();
    let total = total + sequences(n, &mut rng);
    println!("grapheme bridge: {} comparisons agreed", total);
}
