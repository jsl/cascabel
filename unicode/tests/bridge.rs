// Agreement test between the helpers the adapter really uses and the proved ones.
//
//   unicode_bridge [SAMPLES]   (default 4,000,000 pseudo-random samples per helper)
//
// Build the generated lib.rs with `--feature CRATE/test_bridge` (CRATE is its crate name, here
// `cascabel_unicode`), which exports `test_bridge` with the adapter's own `digit_in_run`, `fits`
// and `ascii_digit_value_of_scalar`: the functions `decimal_digit_value`, the bounded transforms
// and `ascii_decimal_digit_value` call, not a third copy. Each is compared with the function of
// the same name in `unicode_bounds`, whose contracts a verified build proves. Agreement on these
// inputs is a test; it does not transfer the proof to the adapter's copies. A build of the adapter
// with the feature `unicode_bounds` has no copies to test; the bridge refuses it (panics).
//
// The checks, per helper:
//   digit_in_run(cp, zero): every scalar cp (0..=0x10FFFF) against every zero of the real digit
//     table and against zero 0 and u32::MAX - 9; every (cp, zero) with both below 4,096; every
//     pair from a set of boundaries (0, 1, 9, 10, 11, each table zero and each such point +-1,
//     +9, +10, +11, 0x10FFFF and the u32::MAX extremes); pseudo-random pairs.
//   fits(used, add, limit): every triple with all three at most 64; every triple from a set of
//     boundaries around each limit (0, 1, 2, 64, 65,536, u32::MAX, 2^32, usize::MAX / 2,
//     usize::MAX - 1, usize::MAX) with add at 0, 1, limit - 1, limit, limit + 1 and used at
//     limit - add and one either side, plus 0, 1, usize::MAX - 1 and usize::MAX;
//     pseudo-random triples, a third of them at the exact boundary used + add = limit +- 1.
//   ascii_digit_value_of_scalar(cp): every cp in 0..=0x10FFFF, every cp within 1,024 of
//     u32::MAX, pseudo-random u32 values.
// The pseudo-random generator is splitmix64 with a fixed seed, so every run checks the same
// inputs.
use cascabel_unicode::decimal_digit_value;
use cascabel_unicode::test_bridge;

struct SplitMix(u64);

impl SplitMix {
    fn next(&mut self) -> u64 {
        self.0 = self.0.wrapping_add(0x9e3779b97f4a7c15);
        let mut z = self.0;
        z = (z ^ (z >> 30)).wrapping_mul(0xbf58476d1ce4e5b9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94d049bb133111eb);
        z ^ (z >> 31)
    }
}

fn digit(cp: u32, zero: u32, count: &mut u64) {
    *count += 1;
    let production = test_bridge::digit_in_run(cp, zero);
    let proved = unicode_bounds::digit_in_run(cp, zero);
    if production != proved {
        panic!("digit_in_run({}, {}): adapter {:?}, unicode_bounds {:?}", cp, zero, production, proved);
    }
}

fn fit(used: usize, add: usize, limit: usize, count: &mut u64) {
    *count += 1;
    let production = test_bridge::fits(used, add, limit);
    let proved = unicode_bounds::fits(used, add, limit);
    if production != proved {
        panic!("fits({}, {}, {}): adapter {}, unicode_bounds {}", used, add, limit, production, proved);
    }
}

fn ascii(cp: u32, count: &mut u64) {
    *count += 1;
    let production = test_bridge::ascii_digit_value_of_scalar(cp);
    let proved = unicode_bounds::ascii_digit_value_of_scalar(cp);
    if production != proved {
        panic!("ascii_digit_value_of_scalar({}): adapter {:?}, unicode_bounds {:?}", cp, production, proved);
    }
}

// Each point and its neighbours at -1, +1, +9, +10, +11, wrapping, without duplicates.
fn around(points: &[u32]) -> Vec<u32> {
    let mut out = Vec::new();
    for &p in points {
        for delta in [0u32, 1, 9, 10, 11] {
            out.push(p.wrapping_add(delta));
        }
        out.push(p.wrapping_sub(1));
    }
    out.sort();
    out.dedup();
    out
}

fn check_digit_in_run(samples: u64, rng: &mut SplitMix) -> u64 {
    let mut count = 0u64;
    // The zeros of the real table: the scalars whose decimal digit value is 0.
    let mut zeros = Vec::new();
    for cp in 0..=0x10ffffu32 {
        if let Some(ch) = char::from_u32(cp) {
            if decimal_digit_value(ch) == Some(0) {
                zeros.push(cp);
            }
        }
    }
    assert_eq!(zeros.len(), 68, "the digit table has 68 runs");
    let mut every_zero = zeros.clone();
    every_zero.push(0);
    every_zero.push(u32::MAX - 9);
    for &zero in &every_zero {
        for cp in 0..=0x10ffffu32 {
            digit(cp, zero, &mut count);
        }
    }
    for zero in 0..4096u32 {
        for cp in 0..4096u32 {
            digit(cp, zero, &mut count);
        }
    }
    let mut points = vec![0u32, 1, 9, 10, 11, 0x10ffff, u32::MAX - 11, u32::MAX - 10, u32::MAX - 9, u32::MAX];
    points.extend_from_slice(&zeros);
    let points = around(&points);
    for &zero in &points {
        for &cp in &points {
            digit(cp, zero, &mut count);
        }
    }
    for _ in 0..samples {
        let r = rng.next();
        let (a, b) = (r as u32, (r >> 32) as u32);
        digit(a, b, &mut count);
        // Near pairs: cp within 16 of zero, either side.
        digit(b.wrapping_add((a % 33).wrapping_sub(16)), b, &mut count);
    }
    println!("digit_in_run: {} pairs agreed (68 table zeros)", count);
    count
}

fn check_fits(samples: u64, rng: &mut SplitMix) -> u64 {
    let mut count = 0u64;
    for limit in 0..=64usize {
        for add in 0..=64usize {
            for used in 0..=64usize {
                fit(used, add, limit, &mut count);
            }
        }
    }
    let max = usize::MAX;
    let limits = [0usize, 1, 2, 64, 65_536, u32::MAX as usize, (u32::MAX as usize).wrapping_add(1), max / 2, max - 1, max];
    for &limit in &limits {
        let mut adds = vec![0usize, 1, max - 1, max];
        for delta in [0usize, 1] {
            adds.push(limit.wrapping_sub(delta));
        }
        adds.push(limit.wrapping_add(1));
        for &add in &adds {
            let edge = limit.wrapping_sub(add);
            let useds = [0usize, 1, max - 1, max, edge, edge.wrapping_sub(1), edge.wrapping_add(1)];
            for &used in &useds {
                fit(used, add, limit, &mut count);
                // The same with used and add swapped.
                fit(add, used, limit, &mut count);
            }
        }
    }
    for _ in 0..samples {
        let (a, b, c) = (rng.next() as usize, rng.next() as usize, rng.next() as usize);
        fit(a, b, c, &mut count);
        // Small values, where most budgets are.
        fit(a % 70_000, b % 70_000, c % 140_000, &mut count);
        // The exact boundary used + add = limit, and one either side.
        let add = b % c.wrapping_add(1).max(1);
        let edge = c.wrapping_sub(add);
        let delta = [0usize, 1, max][(a % 3) as usize];
        fit(edge.wrapping_add(delta), add, c, &mut count);
    }
    println!("fits: {} triples agreed", count);
    count
}

fn check_ascii(samples: u64, rng: &mut SplitMix) -> u64 {
    let mut count = 0u64;
    for cp in 0..=0x10ffffu32 {
        ascii(cp, &mut count);
    }
    for cp in (u32::MAX - 1024)..=u32::MAX {
        ascii(cp, &mut count);
    }
    for _ in 0..samples {
        ascii(rng.next() as u32, &mut count);
    }
    println!("ascii_digit_value_of_scalar: {} values agreed", count);
    count
}

fn check_in_range(rng: &mut SplitMix) -> u64 {
    let mut count = 0u64;
    let pts = [0u32, 1, 0x7f, 0x80, 0x7ff, 0x800, 0x1100, 0x1113, 0xac00, 0xd7a3, 0xffff, 0x10ffff, u32::MAX];
    for &lo in &pts {
        for &hi in &pts {
            for &cp in &pts {
                count += 1;
                let a = test_bridge::in_inclusive_range(cp, lo, hi);
                let b = unicode_bounds::in_inclusive_range(cp, lo, hi);
                assert_eq!(a, b, "in_inclusive_range({}, {}, {})", cp, lo, hi);
            }
        }
    }
    for _ in 0..10_000u64 {
        let r = rng.next();
        let cp = r as u32;
        let lo = (r >> 32) as u32;
        let hi = rng.next() as u32;
        count += 1;
        assert_eq!(
            test_bridge::in_inclusive_range(cp, lo, hi),
            unicode_bounds::in_inclusive_range(cp, lo, hi)
        );
    }
    println!("in_inclusive_range: {} triples agreed", count);
    count
}

fn check_decomposed_fits(rng: &mut SplitMix) -> u64 {
    let mut count = 0u64;
    let max = usize::MAX;
    let limits = [0usize, 1, 2, 3, 4, 16, 65_536, (1usize << 62) - 1, 1usize << 62, (1usize << 62) + 1, max - 1, max];
    let decomps = [0usize, 1, 2, 3, 4, 5, 8, 9, 12, 13, 18, 19, max - 4, max - 3, max - 1, max];
    for &limit in &limits {
        for &d in &decomps {
            count += 1;
            let a = test_bridge::decomposed_fits_output_limit(d, limit);
            let b = unicode_bounds::decomposed_fits_output_limit(d, limit);
            assert_eq!(a, b, "decomposed_fits_output_limit({}, {})", d, limit);
        }
    }
    for _ in 0..10_000u64 {
        let d = rng.next() as usize;
        let limit = rng.next() as usize;
        count += 1;
        assert_eq!(
            test_bridge::decomposed_fits_output_limit(d, limit),
            unicode_bounds::decomposed_fits_output_limit(d, limit)
        );
    }
    println!("decomposed_fits_output_limit: {} pairs agreed", count);
    count
}

fn check_bounded_add_and_emit(rng: &mut SplitMix) -> u64 {
    let mut count = 0u64;
    let max = usize::MAX;
    let pts = [0usize, 1, 2, 4, 10, 65_536, max / 2, max - 1, max];
    for &limit in &pts {
        for &add in &pts {
            for &used in &pts {
                count += 1;
                assert_eq!(
                    test_bridge::bounded_add(used, add, limit),
                    unicode_bounds::bounded_add(used, add, limit),
                    "bounded_add({}, {}, {})", used, add, limit
                );
            }
        }
    }
    for _ in 0..10_000u64 {
        let used = rng.next() as usize;
        let add = rng.next() as usize;
        let limit = rng.next() as usize;
        count += 1;
        assert_eq!(
            test_bridge::bounded_add(used, add, limit),
            unicode_bounds::bounded_add(used, add, limit)
        );
    }
    // bounded_emit_bytes: fits, exact, refused (leaves unchanged)
    let cases: &[(&[u8], &[u8], usize)] = &[
        (b"", b"", 0),
        (b"", b"a", 0),
        (b"ab", b"cd", 4),
        (b"ab", b"cde", 4),
        (b"hello", b"", 5),
    ];
    for &(init, chunk, limit) in cases {
        count += 1;
        let mut a = init.to_vec();
        let mut b = init.to_vec();
        let ra = test_bridge::bounded_emit_bytes(&mut a, chunk, limit);
        let rb = unicode_bounds::bounded_emit_bytes(&mut b, chunk, limit);
        assert_eq!(ra, rb, "bounded_emit_bytes result");
        assert_eq!(a, b, "bounded_emit_bytes buffer");
    }
    println!("bounded_add/emit: {} checks agreed", count);
    count
}

fn check_utf8_len() -> u64 {
    let mut count = 0u64;
    for cp in 0..=0x10ffffu32 {
        count += 1;
        let a = test_bridge::utf8_scalar_len(cp);
        let b = unicode_bounds::utf8_scalar_len(cp);
        assert_eq!(a, b, "utf8_scalar_len({})", cp);
        if let Some(ch) = char::from_u32(cp) {
            assert_eq!(a, ch.len_utf8(), "utf8_scalar_len({}) vs char::len_utf8", cp);
        }
    }
    println!("utf8_scalar_len: {} scalars agreed", count);
    count
}

fn check_compose_blocking() -> u64 {
    let mut count = 0u64;
    for has in [false, true] {
        for last in 0..=255u8 {
            for cur in 0..=255u8 {
                count += 1;
                assert_eq!(
                    test_bridge::compose_can_try(has, last, cur),
                    unicode_bounds::compose_can_try(has, last, cur),
                    "compose_can_try({}, {}, {})", has, last, cur
                );
            }
        }
    }
    for composed in [false, true] {
        for last in 0..=255u8 {
            for cur in 0..=255u8 {
                count += 1;
                assert_eq!(
                    test_bridge::compose_next_last(last, cur, composed),
                    unicode_bounds::compose_next_last(last, cur, composed),
                    "compose_next_last({}, {}, {})", last, cur, composed
                );
            }
        }
    }
    println!("compose_can_try/next_last: {} triples agreed", count);
    count
}

fn check_hangul() -> u64 {
    let mut count = 0u64;
    // Exhaustive over all 11,172 Hangul syllables for decompose, len, and roundtrip.
    for cp in 0xac00u32..=0xd7a3u32 {
        count += 1;
        let a_len = test_bridge::hangul_decomposed_len(cp);
        let b_len = unicode_bounds::hangul_decomposed_len(cp);
        assert_eq!(a_len, b_len, "hangul_decomposed_len({})", cp);
        let a_dec = test_bridge::hangul_decompose(cp);
        let b_dec = unicode_bounds::hangul_decompose(cp);
        assert_eq!(a_dec, b_dec, "hangul_decompose({})", cp);
        let (l, v, t) = a_dec.unwrap();
        let lv = test_bridge::hangul_compose(l, v).unwrap();
        assert_eq!(Some(lv), unicode_bounds::hangul_compose(l, v));
        if t == 0 {
            assert_eq!(a_len, 2);
            assert_eq!(lv, cp);
        } else {
            assert_eq!(a_len, 3);
            let lvt = test_bridge::hangul_compose(lv, t).unwrap();
            assert_eq!(Some(lvt), unicode_bounds::hangul_compose(lv, t));
            assert_eq!(lvt, cp);
        }
    }
    // Boundaries and non-Hangul.
    let others = [0u32, 65, 0x10ff, 0x1100, 0x1112, 0x1113, 0x1160, 0x1161, 0x1175, 0x1176,
                  0x11a7, 0x11a8, 0x11c2, 0x11c3, 0xabff, 0xd7a4, 0x10ffff];
    for &cp in &others {
        count += 1;
        assert_eq!(test_bridge::hangul_decomposed_len(cp), unicode_bounds::hangul_decomposed_len(cp));
        assert_eq!(test_bridge::hangul_decompose(cp), unicode_bounds::hangul_decompose(cp));
        for &b in &others {
            count += 1;
            assert_eq!(test_bridge::hangul_compose(cp, b), unicode_bounds::hangul_compose(cp, b));
        }
    }
    // LVT + T must not compose.
    assert_eq!(test_bridge::hangul_compose(0xac01, 0x11a8), None);
    assert_eq!(unicode_bounds::hangul_compose(0xac01, 0x11a8), None);
    println!("hangul: {} checks agreed (all 11,172 syllables roundtripped)", count);
    count
}

fn check_floor_tables() -> u64 {
    let mut count = 0u64;
    let hex_query = |key: u64, digits: usize| -> Vec<u8> {
        let mut q = vec![0u8; digits];
        for i in 0..digits {
            let d = ((key >> (4 * (digits - 1 - i))) & 15) as u8;
            q[i] = if d < 10 { b'0' + d } else { b'a' + d - 10 };
        }
        q
    };
    let check_table = |name: &str, table: &str, width: usize, digits: usize, keys: &[u64]| -> u64 {
        let mut c = 0u64;
        let bytes = table.as_bytes();
        for &key in keys {
            c += 1;
            let q = hex_query(key, digits);
            let adapter = test_bridge::floor_row(table, width, digits, key);
            let proved = unicode_bounds::floor_record_start(bytes, width, digits, &q)
                .map(|s| &bytes[s..s + width]);
            assert_eq!(adapter, proved, "floor mismatch on {} key {:#x}", name, key);
        }
        c
    };
    let mut props_keys: Vec<u64> = (0u64..=0x10ffff).step_by(257).collect();
    props_keys.extend_from_slice(&[0, 1, 0x00e9, 0x1f82, 0xac00, 0xd7a3, 0xfdfa, 0x10ffff]);
    count += check_table("PROPS", test_bridge::PROPS_TABLE, 9, 6, &props_keys);
    let mut digits_keys: Vec<u64> = (0u64..=0x10ffff).step_by(513).collect();
    digits_keys.extend_from_slice(&[0, 0x2f, 0x30, 0x39, 0x3a, 0x660, 0x669, 0x1fbf9, 0x10ffff]);
    count += check_table("DIGITS", test_bridge::DIGITS_TABLE, 6, 6, &digits_keys);
    let mut pairs_keys = vec![0u64, 0x0041_0300, 0x0041_0301, 0x0065_0301, 0x0915_093c, 0x1fffff_1fffff];
    let pbytes = test_bridge::PAIRS_TABLE.as_bytes();
    let pcount = pbytes.len() / 18;
    for idx in [0, 1, pcount / 2, pcount - 2, pcount - 1] {
        let row = std::str::from_utf8(&pbytes[idx * 18..idx * 18 + 12]).unwrap();
        let k = u64::from_str_radix(row, 16).unwrap();
        pairs_keys.push(k);
        if k > 0 { pairs_keys.push(k - 1); }
        pairs_keys.push(k + 1);
    }
    count += check_table("PAIRS", test_bridge::PAIRS_TABLE, 18, 12, &pairs_keys);
    // Also check empty and width == 0 behavior of floor_record_start.
    assert_eq!(unicode_bounds::floor_record_start(b"", 6, 4, b"0001"), None);
    assert_eq!(unicode_bounds::floor_record_start(b"00010\n", 0, 0, b""), None);
    count += 2;
    println!("floor_record_start: {} table lookups agreed (PROPS, DIGITS, PAIRS)", count);
    count
}

fn main() {
    let samples: u64 = std::env::args().nth(1).map_or(4_000_000, |v| v.parse().unwrap());
    let mut rng = SplitMix(0x5eed_2026_1220_0002);
    // With the feature `unicode_bounds` the adapter calls unicode_bounds itself, so every
    // comparison below would compare unicode_bounds with itself and pass whatever the copies do.
    // The bridge tests the copies only, so such a build must fail rather than report agreement.
    assert!(
        !test_bridge::LINKED,
        "bridge: the adapter was built with the feature unicode_bounds, so the bridge would compare \
         unicode_bounds with itself; build it without that feature to test the adapter's own copies"
    );
    println!("adapter helpers: the adapter's own copies");
    let total = check_digit_in_run(samples, &mut rng)
        + check_fits(samples, &mut rng)
        + check_ascii(samples, &mut rng)
        + check_in_range(&mut rng)
        + check_decomposed_fits(&mut rng)
        + check_bounded_add_and_emit(&mut rng)
        + check_utf8_len()
        + check_compose_blocking()
        + check_hangul()
        + check_floor_tables();
    println!("bridge: {} comparisons agreed", total);
}
