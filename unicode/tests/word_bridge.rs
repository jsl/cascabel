// Agreement test between the word crate's own fallback helpers and the proved `unicode_bounds`
// crate.
//
//   word_bridge [SEQUENCES]   (default 50,000 pseudo-random sequences)
//
// Build the generated word.rs with `--feature CRATE/test_bridge` (CRATE is its crate name, here
// `cascabel_unicode_word`), which exports `test_bridge`: the fallback copies of
// `word_is_ignorable`, `word_is_hard`, `word_advance_left`, `word_advance_left2`,
// `word_advance_odd_ri`, `word_breaks_locally`, `word_needs_lookahead`, `word_breaks_context`,
// `is_utf8_continuation`, `scalar_start` and `next_scalar_boundary`, plus the production
// `advance`, `breaks`, `item_from` and table lookup. They are compared with `unicode_bounds`,
// whose contracts a verified build proves (including `word_ri_joins_after`, `word_lookahead` and
// `first_word_break_offset`). Agreement on these inputs is a test: it does not transfer the proof
// to the crate's copies. A build with the feature `unicode_bounds` has no copies to test; the
// bridge refuses it (panics).
use cascabel_unicode_word::test_bridge;
use cascabel_unicode_word::{is_word_boundary, word_boundaries, UNICODE_VERSION, WORD_RULE_PROFILE};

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

const PROPERTY: u8 = 31;
const EOT: u8 = 31;
const REGIONAL_INDICATOR: u8 = 6;
const CODES: [u8; 21] = [0, 1, 2, 3, 4, 5, 6, 7, 8, 9, 10, 11, 12, 13, 14, 15, 16, 17, 18, 30, 31];

fn copies() -> u64 {
    let mut count = 0u64;
    for p in 0..=255u8 {
        assert_eq!(test_bridge::word_is_ignorable(p), unicode_bounds::word_is_ignorable(p),
                   "word_is_ignorable({})", p);
        assert_eq!(test_bridge::word_is_hard(p), unicode_bounds::word_is_hard(p),
                   "word_is_hard({})", p);
        assert_eq!(test_bridge::is_utf8_continuation(p), unicode_bounds::is_utf8_continuation(p),
                   "is_utf8_continuation({})", p);
        count += 3;
        for c in 0..=255u8 {
            assert_eq!(test_bridge::word_breaks_locally(p, c), unicode_bounds::word_breaks_locally(p, c),
                       "word_breaks_locally({}, {})", p, c);
            assert_eq!(test_bridge::word_needs_lookahead(p, c), unicode_bounds::word_needs_lookahead(p, c),
                       "word_needs_lookahead({}, {})", p, c);
            count += 2;
        }
    }
    for prev in CODES {
        for left in CODES {
            for odd in [false, true] {
                for cur in CODES {
                    for flag in [0u8, 32u8] {
                        let v = cur | flag;
                        assert_eq!(test_bridge::word_advance_left(prev, left, v),
                                   unicode_bounds::word_advance_left(prev, left, v),
                                   "word_advance_left({}, {}, {})", prev, left, v);
                        assert_eq!(test_bridge::word_advance_left2(prev, left, 10, v),
                                   unicode_bounds::word_advance_left2(prev, left, 10, v),
                                   "word_advance_left2({}, {}, 10, {})", prev, left, v);
                        assert_eq!(test_bridge::word_advance_odd_ri(prev, left, odd, v),
                                   unicode_bounds::word_advance_odd_ri(prev, left, odd, v),
                                   "word_advance_odd_ri({}, {}, {}, {})", prev, left, odd, v);
                        let s = (prev, left, 10, odd);
                        let got = test_bridge::advance(s, v);
                        let want = (
                            v & PROPERTY,
                            unicode_bounds::word_advance_left(prev, left, v),
                            unicode_bounds::word_advance_left2(prev, left, 10, v),
                            unicode_bounds::word_advance_odd_ri(prev, left, odd, v),
                        );
                        assert_eq!(got, want, "advance({:?}, {})", s, v);
                        count += 4;
                    }
                }
            }
        }
    }
    // Check `word_breaks_context` across the full domain of valid property codes (plus SOT/EOT).
    for l in CODES {
        for l2 in CODES {
            for odd in [false, true] {
                for c in CODES {
                    for n in [0u8, 9, 10, 16, 31] {
                        assert_eq!(test_bridge::word_breaks_context(l, l2, odd, c, n),
                                   unicode_bounds::word_breaks_context(l, l2, odd, c, n),
                                   "word_breaks_context({}, {}, {}, {}, {})", l, l2, odd, c, n);
                        count += 1;
                    }
                }
            }
        }
    }
    // Cursor helpers on synthetic UTF-8 buffers.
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
            count += 1;
            if offset > 0 {
                assert_eq!(test_bridge::scalar_start(bytes, offset),
                           unicode_bounds::scalar_start(bytes, offset),
                           "scalar_start({:?}, {})", bytes, offset);
                count += 1;
            }
        }
    }
    println!("copies: {} exhaustive comparisons of word helpers, advance and cursor helpers with unicode_bounds agreed", count);
    count
}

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

fn sequences(n: u64, rng: &mut SplitMix) -> u64 {
    let pool = pool();
    let mut favoured = Vec::new();
    for &ch in &pool {
        let v = test_bridge::value(ch);
        let p = v & PROPERTY;
        if p == 1 || p == 2 || p == 4 || p == 5 || p == 6 || p == 7 || p == 9 || p == 10
            || p == 11 || p == 12 || p == 13 || p == 14 || p == 15 || p == 16 || v & 32 != 0
        {
            favoured.push(ch);
        }
    }
    let mut positions = 0u64;
    let mut offset_checks = 0u64;
    assert_eq!(
        word_boundaries("").collect::<Vec<usize>>(),
        unicode_bounds::collect_word_boundaries(b"", &[], &[]),
        "collect_word_boundaries(\"\")"
    );
    for _ in 0..n {
        let len = 1 + rng.below(32);
        let mut text = String::new();
        for _ in 0..len {
            let ch = if rng.below(4) == 0 {
                pool[rng.below(pool.len())]
            } else {
                favoured[rng.below(favoured.len())]
            };
            text.push(ch);
        }
        let values: Vec<u8> = text.chars().map(test_bridge::value).collect();
        let lens: Vec<u8> = text.chars().map(|ch| ch.len_utf8() as u8).collect();
        let mut expected = vec![0usize];
        let mut s = test_bridge::advance(test_bridge::start_state(), values[0]);
        let mut at = lens[0] as usize;
        for k in 1..values.len() {
            let cur = values[k];
            let after = at + lens[k] as usize;
            let la_prod = test_bridge::item_from(&text, after);
            let la_proved = unicode_bounds::word_lookahead(&values[k + 1..]);
            assert_eq!(la_prod, la_proved, "word_lookahead({:?}[{}..])", text, k + 1);
            let prod_breaks = test_bridge::breaks(s, cur, &text, after);
            let proved_breaks = match unicode_bounds::word_breaks_locally(s.0, cur) {
                Some(ans) => ans,
                None => {
                    let ni = if unicode_bounds::word_needs_lookahead(s.1, cur & PROPERTY) {
                        la_proved
                    } else {
                        EOT
                    };
                    unicode_bounds::word_breaks_context(s.1, s.2, s.3, cur & PROPERTY, ni)
                }
            };
            assert_eq!(prod_breaks, proved_breaks, "breaks({:?}, {:?}, {})", s, text, k);
            // Cross-check WB15/WB16 sequence function when previous effective item is RI.
            if s.1 == REGIONAL_INDICATOR && (cur & PROPERTY) == REGIONAL_INDICATOR {
                let ri_joins = unicode_bounds::word_ri_joins_after(&values[..k], cur);
                assert_eq!(s.3, ri_joins, "word_ri_joins_after({:?}[..{}], {})", values, k, cur);
            }
            if prod_breaks {
                expected.push(at);
            }
            s = test_bridge::advance(s, cur);
            at = after;
            positions += 1;
        }
        expected.push(text.len());
        let actual: Vec<usize> = word_boundaries(&text).collect();
        assert_eq!(actual, expected, "word_boundaries({:?})", text);
        let collected: Vec<usize> = unicode_bounds::collect_word_boundaries(
            text.as_bytes(),
            &values,
            &lens,
        );
        assert_eq!(actual, collected, "collect_word_boundaries({:?})", text);
        // Check first_word_break_offset against actual next boundary from start of text after first scalar.
        let first_val = values[0];
        let s0 = test_bridge::advance(test_bridge::start_state(), first_val);
        let first_break = unicode_bounds::first_word_break_offset(
            s0.0, s0.1, s0.2, s0.3, &values[1..], &lens[1..], lens[0] as usize,
        );
        assert_eq!(first_break, actual[1], "first_word_break_offset({:?})", text);
        let mut is_b = vec![false; text.len() + 1];
        for &b in &expected {
            is_b[b] = true;
        }
        let bytes = text.as_bytes();
        for (offset, _) in text.char_indices().chain(std::iter::once((text.len(), ' '))) {
            assert_eq!(is_word_boundary(&text, offset), is_b[offset],
                       "is_word_boundary({:?}, {})", text, offset);
            assert_eq!(test_bridge::next_scalar_boundary(bytes, offset),
                       unicode_bounds::next_scalar_boundary(bytes, offset),
                       "next_scalar_boundary({:?}, {})", text, offset);
            if offset > 0 {
                assert_eq!(test_bridge::scalar_start(bytes, offset),
                           unicode_bounds::scalar_start(bytes, offset),
                           "scalar_start({:?}, {})", text, offset);
            }
            offset_checks += 1;
        }
    }
    println!("sequences: {} pseudo-random texts (pool of {} scalars), {} positions: production advance, breaks, word_boundaries, is_word_boundary, word_lookahead, word_ri_joins_after and first_word_break_offset ({} offsets) agreed with unicode_bounds",
             n, pool.len(), positions, offset_checks);
    positions + offset_checks
}

fn main() {
    let n: u64 = std::env::args().nth(1).map_or(50_000, |v| v.parse().unwrap());
    assert!(
        !test_bridge::LINKED,
        "word bridge: the crate was built with the feature unicode_bounds, so the bridge would \
         compare unicode_bounds with itself; build it without that feature to test the crate's own copies"
    );
    println!("word bridge: Unicode {}, rule profile {}, the crate's own copies",
             UNICODE_VERSION, WORD_RULE_PROFILE);
    let mut rng = SplitMix(0x5eed_2026_1221_0b15);
    let total = copies() + sequences(n, &mut rng);
    println!("word bridge: {} comparisons agreed", total);
}
