// Self-check for cascabel_json, run through the rustc PROXY (../check-with-rustc.sh).
//
// It is ordinary Rust: it links the contract-stripped decoder and checks it against
//   1. a hand-written corpus of valid and invalid documents, with expected error kinds
//      and offsets;
//   2. a REFERENCE decoder below, written separately from the spec's definitions in
//      specs/Grammar.antt (`number_ok`'s states, `char_step`/`unescape`, `utf8_step`,
//      `Val`, `depth`, `ok_nodes`), recursive and test-only, compared on every corpus
//      input and on ~200k fuzzed ones;
//   3. every proper prefix of several documents (all must fail with `UnexpectedEnd` at the
//      prefix's length);
//   4. nesting at and beyond the depth bound, and a 200 000-deep document decoded, encoded
//      and freed on a thread with a 256 KiB stack (nothing may recurse per level);
//   5. the round trip decode (encode v) = v on generated values.
//
// The library was compiled with overflow checks and debug assertions, so any overflow or
// out-of-bounds index (which, in Rattle, a proof would have to rule out) panics here.
// It cannot check linearity: rustc lets any value drop. See ../DEVELOPMENT.md.

use cascabel_json::*;

// ---------------------------------------------------------------------------
// A value type for comparisons, and the conversion from `Json`.
// ---------------------------------------------------------------------------

#[derive(Clone, Debug, PartialEq)]
enum V {
    Null,
    Bool(bool),
    Num(Vec<u8>),
    Str(Vec<u8>),
    Arr(Vec<V>),
    Obj(Vec<(Vec<u8>, V)>),
}

fn to_v(j: &Json) -> V {
    match j {
        Json::Null => V::Null,
        Json::Bool(b) => V::Bool(*b),
        Json::Number(n) => V::Num(n.text().to_vec()),
        Json::Str(s) => V::Str(s.clone()),
        Json::Array(items) => V::Arr(items.iter().map(to_v).collect()),
        Json::Object(ms) => V::Obj(ms.iter().map(|m| (m.key.clone(), to_v(&m.value))).collect()),
    }
}

fn from_v(v: &V) -> Json {
    match v {
        V::Null => Json::Null,
        V::Bool(b) => Json::Bool(*b),
        V::Num(t) => Json::Number(Number::parse(t).expect("generated number text is valid")),
        V::Str(s) => Json::Str(s.clone()),
        V::Arr(items) => Json::Array(items.iter().map(from_v).collect()),
        V::Obj(ms) => Json::Object(
            ms.iter().map(|(k, v)| Member { key: k.clone(), value: from_v(v) }).collect(),
        ),
    }
}

// ---------------------------------------------------------------------------
// The reference decoder, from specs/Grammar.antt.
// ---------------------------------------------------------------------------

mod spec {
    use super::V;

    pub fn is_ws(b: u8) -> bool {
        b == 32 || b == 9 || b == 10 || b == 13
    }
    fn is_digit(b: u8) -> bool {
        (48..=57).contains(&b)
    }
    fn is_exp_mark(b: u8) -> bool {
        b == b'e' || b == b'E'
    }

    // number_ok and its states, clause by clause.
    fn digits_to_end(t: &[u8]) -> bool {
        t.iter().all(|&b| is_digit(b))
    }
    fn exp_digits(t: &[u8]) -> bool {
        match t {
            [] => false,
            [b, rest @ ..] => is_digit(*b) && digits_to_end(rest),
        }
    }
    fn exp_sign(t: &[u8]) -> bool {
        match t {
            [] => false,
            [b, rest @ ..] => {
                if *b == b'+' || *b == b'-' {
                    exp_digits(rest)
                } else {
                    exp_digits(t)
                }
            }
        }
    }
    fn frac_more(t: &[u8]) -> bool {
        match t {
            [] => true,
            [b, rest @ ..] => {
                if is_digit(*b) {
                    frac_more(rest)
                } else if is_exp_mark(*b) {
                    exp_sign(rest)
                } else {
                    false
                }
            }
        }
    }
    fn frac(t: &[u8]) -> bool {
        match t {
            [] => false,
            [b, rest @ ..] => is_digit(*b) && frac_more(rest),
        }
    }
    fn after_int(t: &[u8]) -> bool {
        match t {
            [] => true,
            [b, rest @ ..] => {
                if *b == b'.' {
                    frac(rest)
                } else if is_exp_mark(*b) {
                    exp_sign(rest)
                } else {
                    false
                }
            }
        }
    }
    fn int_more(t: &[u8]) -> bool {
        match t {
            [] => true,
            [b, rest @ ..] => {
                if is_digit(*b) {
                    int_more(rest)
                } else {
                    after_int(t)
                }
            }
        }
    }
    fn int_start(t: &[u8]) -> bool {
        match t {
            [] => false,
            [b, rest @ ..] => {
                if *b == b'0' {
                    after_int(rest)
                } else if (49..=57).contains(b) {
                    int_more(rest)
                } else {
                    false
                }
            }
        }
    }
    pub fn number_ok(t: &[u8]) -> bool {
        match t {
            [] => false,
            [b, rest @ ..] => {
                if *b == b'-' {
                    int_start(rest)
                } else {
                    int_start(t)
                }
            }
        }
    }

    // Strings: char_step / unescape / utf8_step.
    fn hex_value(b: u8) -> Option<u32> {
        match b {
            b'0'..=b'9' => Some((b - 48) as u32),
            b'a'..=b'f' => Some((b - 87) as u32),
            b'A'..=b'F' => Some((b - 55) as u32),
            _ => None,
        }
    }
    fn hex4(a: u8, b: u8, c: u8, d: u8) -> Option<u32> {
        Some(hex_value(a)? * 4096 + hex_value(b)? * 256 + hex_value(c)? * 16 + hex_value(d)?)
    }
    fn is_high(u: u32) -> bool {
        (55296..=56319).contains(&u)
    }
    fn is_low(u: u32) -> bool {
        (56320..=57343).contains(&u)
    }
    pub fn utf8_of(u: u32) -> Vec<u8> {
        if u < 128 {
            vec![u as u8]
        } else if u < 2048 {
            vec![(192 + u / 64) as u8, (128 + u % 64) as u8]
        } else if u < 65536 {
            vec![(224 + u / 4096) as u8, (128 + (u / 64) % 64) as u8, (128 + u % 64) as u8]
        } else {
            vec![
                (240 + u / 262144) as u8,
                (128 + (u / 4096) % 64) as u8,
                (128 + (u / 64) % 64) as u8,
                (128 + u % 64) as u8,
            ]
        }
    }
    fn low_after(high: u32, t: &[u8]) -> Option<(Vec<u8>, &[u8])> {
        match t {
            [x, y, a, b, c, d, rest @ ..] if *x == 92 && *y == 117 => {
                let low = hex4(*a, *b, *c, *d)?;
                if is_low(low) {
                    Some((utf8_of(65536 + (high - 55296) * 1024 + (low - 56320)), rest))
                } else {
                    None
                }
            }
            _ => None,
        }
    }
    fn unicode_escape(t: &[u8]) -> Option<(Vec<u8>, &[u8])> {
        match t {
            [a, b, c, d, rest @ ..] => {
                let u = hex4(*a, *b, *c, *d)?;
                if is_high(u) {
                    low_after(u, rest)
                } else if is_low(u) {
                    None
                } else {
                    Some((utf8_of(u), rest))
                }
            }
            _ => None,
        }
    }
    fn simple_escape(c: u8) -> Option<u8> {
        match c {
            34 => Some(34),
            92 => Some(92),
            47 => Some(47),
            98 => Some(8),
            102 => Some(12),
            110 => Some(10),
            114 => Some(13),
            116 => Some(9),
            _ => None,
        }
    }
    fn escape_step(t: &[u8]) -> Option<(Vec<u8>, &[u8])> {
        match t {
            [] => None,
            [c, rest @ ..] => {
                if *c == 117 {
                    unicode_escape(rest)
                } else {
                    Some((vec![simple_escape(*c)?], rest))
                }
            }
        }
    }
    fn char_step(t: &[u8]) -> Option<(Vec<u8>, &[u8])> {
        match t {
            [] => None,
            [b, rest @ ..] => {
                if *b == 92 {
                    escape_step(rest)
                } else if *b < 32 || *b == 34 {
                    None
                } else {
                    Some((vec![*b], rest))
                }
            }
        }
    }
    #[allow(dead_code)]
    pub fn unescape(mut body: &[u8]) -> Option<Vec<u8>> {
        let mut out = Vec::new();
        while !body.is_empty() {
            let (bytes, rest) = char_step(body)?;
            out.extend(bytes);
            body = rest;
        }
        Some(out)
    }
    fn in_range(lo: u8, hi: u8, b: u8) -> bool {
        lo <= b && b <= hi
    }
    fn is_cont(b: u8) -> bool {
        in_range(128, 191, b)
    }
    fn utf8_step(t: &[u8]) -> Option<&[u8]> {
        let lead3 = |lo, hi, r: &'_ [u8]| -> Option<usize> {
            match r {
                [x, y, ..] if in_range(lo, hi, *x) && is_cont(*y) => Some(2),
                _ => None,
            }
        };
        let lead4 = |lo, hi, r: &'_ [u8]| -> Option<usize> {
            match r {
                [x, y, z, ..] if in_range(lo, hi, *x) && is_cont(*y) && is_cont(*z) => Some(3),
                _ => None,
            }
        };
        let (b, rest) = t.split_first()?;
        let b = *b;
        let n = if b < 128 {
            0
        } else if in_range(194, 223, b) {
            match rest {
                [x, ..] if is_cont(*x) => 1,
                _ => return None,
            }
        } else if b == 224 {
            lead3(160, 191, rest)?
        } else if in_range(225, 236, b) || in_range(238, 239, b) {
            lead3(128, 191, rest)?
        } else if b == 237 {
            lead3(128, 159, rest)?
        } else if b == 240 {
            lead4(144, 191, rest)?
        } else if in_range(241, 243, b) {
            lead4(128, 191, rest)?
        } else if b == 244 {
            lead4(128, 143, rest)?
        } else {
            return None;
        };
        Some(&rest[n..])
    }
    pub fn valid_utf8(mut t: &[u8]) -> bool {
        while !t.is_empty() {
            match utf8_step(t) {
                Some(rest) => t = rest,
                None => return false,
            }
        }
        true
    }

    // depth / ok_nodes
    pub fn depth(v: &V) -> usize {
        match v {
            V::Arr(xs) => 1 + xs.iter().map(depth).max().unwrap_or(0),
            V::Obj(ms) => 1 + ms.iter().map(|m| depth(&m.1)).max().unwrap_or(0),
            _ => 0,
        }
    }
    pub struct Lim {
        pub max_depth: usize,
        pub max_input: usize,
        pub max_number_len: usize,
        pub max_container_len: usize,
        pub reject_duplicates: bool,
    }
    pub fn ok_nodes(lim: &Lim, v: &V) -> bool {
        match v {
            V::Num(t) => t.len() <= lim.max_number_len,
            V::Arr(xs) => xs.len() <= lim.max_container_len && xs.iter().all(|x| ok_nodes(lim, x)),
            V::Obj(ms) => {
                let distinct = (0..ms.len()).all(|i| (i + 1..ms.len()).all(|j| ms[i].0 != ms[j].0));
                ms.len() <= lim.max_container_len
                    && (!lim.reject_duplicates || distinct)
                    && ms.iter().all(|m| ok_nodes(lim, &m.1))
            }
            _ => true,
        }
    }

    // `Val`, as a recursive-descent reader that returns the value and the rest.
    fn ws(t: &[u8]) -> &[u8] {
        let n = t.iter().take_while(|&&b| is_ws(b)).count();
        &t[n..]
    }
    // A string literal: its body runs to the first `"` that char_step does not consume.
    fn string_lit(t: &[u8]) -> Option<(Vec<u8>, &[u8])> {
        let mut body = t.strip_prefix(b"\"")?;
        let mut out = Vec::new();
        loop {
            if let Some(rest) = body.strip_prefix(b"\"") {
                if !valid_utf8(&out) {
                    return None;
                }
                return Some((out, rest));
            }
            let (bytes, rest) = char_step(body)?;
            out.extend(bytes);
            body = rest;
        }
    }
    fn val(t: &[u8]) -> Option<(V, &[u8])> {
        let first = *t.first()?;
        if t.starts_with(b"null") {
            return Some((V::Null, &t[4..]));
        }
        if t.starts_with(b"true") {
            return Some((V::Bool(true), &t[4..]));
        }
        if t.starts_with(b"false") {
            return Some((V::Bool(false), &t[5..]));
        }
        if first == b'"' {
            let (s, rest) = string_lit(t)?;
            return Some((V::Str(s), rest));
        }
        if first == b'[' {
            let after = ws(&t[1..]);
            if let Some(rest) = after.strip_prefix(b"]") {
                return Some((V::Arr(vec![]), rest));
            }
            let mut items = vec![];
            let mut cur = &t[1..];
            loop {
                let (v, rest) = val(ws(cur))?;
                items.push(v);
                let rest = ws(rest);
                if let Some(r) = rest.strip_prefix(b",") {
                    cur = r;
                } else {
                    return Some((V::Arr(items), rest.strip_prefix(b"]")?));
                }
            }
        }
        if first == b'{' {
            let after = ws(&t[1..]);
            if let Some(rest) = after.strip_prefix(b"}") {
                return Some((V::Obj(vec![]), rest));
            }
            let mut ms = vec![];
            let mut cur = &t[1..];
            loop {
                let (k, rest) = string_lit(ws(cur))?;
                let rest = ws(rest).strip_prefix(b":")?;
                let (v, rest) = val(ws(rest))?;
                ms.push((k, v));
                let rest = ws(rest);
                if let Some(r) = rest.strip_prefix(b",") {
                    cur = r;
                } else {
                    return Some((V::Obj(ms), rest.strip_prefix(b"}")?));
                }
            }
        }
        // A number: the maximal run of number bytes (no valid continuation starts with one).
        let n = t
            .iter()
            .take_while(|&&b| is_digit(b) || b == b'-' || b == b'+' || b == b'.' || is_exp_mark(b))
            .count();
        if n > 0 && number_ok(&t[..n]) {
            return Some((V::Num(t[..n].to_vec()), &t[n..]));
        }
        None
    }
    /// `Accepts lim input v`, decided.
    pub fn accepts(lim: &Lim, input: &[u8]) -> Option<V> {
        if input.len() > lim.max_input {
            return None;
        }
        let (v, rest) = val(ws(input))?;
        if !ws(rest).is_empty() {
            return None;
        }
        if depth(&v) > lim.max_depth || !ok_nodes(lim, &v) {
            return None;
        }
        Some(v)
    }
}

fn lim_of(l: &Limits) -> spec::Lim {
    spec::Lim {
        max_depth: l.max_depth,
        max_input: l.max_input,
        max_number_len: l.max_number_len,
        max_container_len: l.max_container_len,
        reject_duplicates: matches!(l.duplicate_keys, DuplicateKeys::Reject),
    }
}

// ---------------------------------------------------------------------------
// Harness
// ---------------------------------------------------------------------------

struct Count {
    checks: usize,
    failures: usize,
}

impl Count {
    fn check(&mut self, ok: bool, what: &dyn Fn() -> String) {
        self.checks += 1;
        if !ok {
            self.failures += 1;
            if self.failures <= 40 {
                eprintln!("FAIL: {}", what());
            }
        }
    }
}

fn show(bytes: &[u8]) -> String {
    let s: String = bytes.iter().take(80).flat_map(|&b| std::ascii::escape_default(b)).map(|c| c as char).collect();
    if bytes.len() > 80 { format!("{}… ({} bytes)", s, bytes.len()) } else { s }
}

fn kind_name(e: &Error) -> &'static str {
    e.kind.name()
}

/// The decoder agrees with the reference, and every error's offset is in range.
fn agree(c: &mut Count, input: &[u8], limits: Limits) -> Result<V, Error> {
    let got = decode_with(input, limits);
    // The reference recurses, so it is not run where it could overflow the test's stack.
    let opens = input.iter().filter(|&&b| b == b'[' || b == b'{').count();
    if opens > 2000 {
        if let Err(e) = &got {
            c.check(e.offset <= input.len(), &|| format!("{}: offset {} > len", show(input), e.offset));
        }
        return got.map(|j| to_v(&j));
    }
    let want = spec::accepts(&lim_of(&limits), input);
    match (&got, &want) {
        (Ok(v), Some(w)) => {
            let v = to_v(v);
            c.check(&v == w, &|| format!("{}: decoder {:?} vs reference {:?}", show(input), v, w));
        }
        (Err(e), None) => {
            c.check(e.offset <= input.len(), &|| format!("{}: offset {} > len", show(input), e.offset));
        }
        (Ok(v), None) => c.check(false, &|| format!("{}: decoder accepted {:?}, reference refused", show(input), to_v(v))),
        (Err(e), Some(_)) => c.check(false, &|| format!("{}: decoder refused ({} at {}), reference accepted", show(input), kind_name(e), e.offset)),
    }
    got.map(|j| to_v(&j))
}

fn expect_ok(c: &mut Count, input: &[u8], want: V) {
    match agree(c, input, Limits::new()) {
        Ok(v) => c.check(v == want, &|| format!("{}: got {:?}, want {:?}", show(input), v, want)),
        Err(e) => c.check(false, &|| format!("{}: refused ({} at {})", show(input), kind_name(&e), e.offset)),
    }
}

fn expect_err_with(c: &mut Count, input: &[u8], limits: Limits, kind: ErrorKind, offset: usize) {
    match agree(c, input, limits) {
        Ok(v) => c.check(false, &|| format!("{}: accepted {:?}, want {}", show(input), v, kind.name())),
        Err(e) => c.check(
            e.kind.name() == kind.name() && e.offset == offset,
            &|| format!("{}: got {} at {}, want {} at {}", show(input), e.kind.name(), e.offset, kind.name(), offset),
        ),
    }
}

fn expect_err(c: &mut Count, input: &[u8], kind: ErrorKind, offset: usize) {
    expect_err_with(c, input, Limits::new(), kind, offset)
}

fn num(t: &str) -> V {
    V::Num(t.as_bytes().to_vec())
}
fn st(t: &str) -> V {
    V::Str(t.as_bytes().to_vec())
}

struct Rng(u64);
impl Rng {
    fn next(&mut self) -> u64 {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        self.0
    }
    fn below(&mut self, n: usize) -> usize {
        (self.next() % n as u64) as usize
    }
}

// ---------------------------------------------------------------------------
// The checks
// ---------------------------------------------------------------------------

fn valid_corpus(c: &mut Count) {
    use V::*;
    expect_ok(c, b"null", Null);
    expect_ok(c, b" \t\r\ntrue \n", Bool(true));
    expect_ok(c, b"false", Bool(false));
    for t in ["0", "-0", "1", "-1", "10", "1.5", "-0.25", "1e10", "1E+2", "1e-2", "-1.5E-300",
              "123456789012345678901234567890", "0.000000000000000000001", "9007199254740993"] {
        expect_ok(c, t.as_bytes(), num(t));
    }
    expect_ok(c, b"\"\"", st(""));
    expect_ok(c, b"\"abc\"", st("abc"));
    expect_ok(c, br#""\"\\\/\b\f\n\r\t""#, Str(b"\"\\/\x08\x0c\n\r\t".to_vec()));
    expect_ok(c, br#""\u0041\u00e9\u20AC\uFFFF""#, st("Aé€\u{FFFF}"));
    expect_ok(c, br#""\uD83D\uDE00""#, st("😀"));
    expect_ok(c, br#""\udbff\udfff""#, st("\u{10FFFF}"));
    expect_ok(c, br#""\u0000""#, Str(vec![0]));
    expect_ok(c, "\"é€😀 raw\"".as_bytes(), st("é€😀 raw"));
    expect_ok(c, "\"\u{7FF}\u{800}\u{FFFF}\u{10000}\u{10FFFF}\u{D7FF}\u{E000}\"".as_bytes(),
              st("\u{7FF}\u{800}\u{FFFF}\u{10000}\u{10FFFF}\u{D7FF}\u{E000}"));
    expect_ok(c, b"[]", Arr(vec![]));
    expect_ok(c, b"[ \n ]", Arr(vec![]));
    expect_ok(c, b"{}", Obj(vec![]));
    expect_ok(c, b"{ \t }", Obj(vec![]));
    expect_ok(c, b"[1,\"a\",null,true,[],{}]",
              Arr(vec![num("1"), st("a"), Null, Bool(true), Arr(vec![]), Obj(vec![])]));
    expect_ok(c, b" { \"a\" : [ 1 , { \"b\" : null } ] , \"c\" : \"d\" } ",
              Obj(vec![(b"a".to_vec(), Arr(vec![num("1"), Obj(vec![(b"b".to_vec(), Null)])])),
                       (b"c".to_vec(), st("d"))]));
    expect_ok(c, b"[[[[[[]]]]]]", Arr(vec![Arr(vec![Arr(vec![Arr(vec![Arr(vec![Arr(vec![])])])])])]));
    // Keys that differ only after unescaping are equal keys; these differ.
    expect_ok(c, br#"{"a":1,"b":2,"A":3}"#,
              Obj(vec![(b"a".to_vec(), num("1")), (b"b".to_vec(), num("2")), (b"A".to_vec(), num("3"))]));
}

fn invalid_corpus(c: &mut Count) {
    use ErrorKind::*;
    // Ends and literals
    expect_err(c, b"", UnexpectedEnd, 0);
    expect_err(c, b"   ", UnexpectedEnd, 3);
    expect_err(c, b"tru", UnexpectedEnd, 3);
    expect_err(c, b"trUe", UnexpectedByte, 2);
    expect_err(c, b"True", UnexpectedByte, 0);
    expect_err(c, b"nul", UnexpectedEnd, 3);
    expect_err(c, b"NaN", UnexpectedByte, 0);
    expect_err(c, b"Infinity", UnexpectedByte, 0);
    expect_err(c, b"undefined", UnexpectedByte, 0);
    // Trailing data
    expect_err(c, b"1 2", TrailingData, 2);
    expect_err(c, b"[] []", TrailingData, 3);
    expect_err(c, b"{}x", TrailingData, 2);
    expect_err(c, b"truex", TrailingData, 4);
    expect_err(c, b"nullnull", TrailingData, 4);
    expect_err(c, b"\"a\"\"b\"", TrailingData, 3);
    expect_err(c, b"01", TrailingData, 1);
    expect_err(c, b"1\x00", TrailingData, 1);
    // Structure
    expect_err(c, b"[1,]", UnexpectedByte, 3);
    expect_err(c, b"[,1]", UnexpectedByte, 1);
    expect_err(c, b"[1 2]", UnexpectedByte, 3);
    expect_err(c, b"[01]", UnexpectedByte, 2);
    expect_err(c, b"[}", UnexpectedByte, 1);
    expect_err(c, b"{]", UnexpectedByte, 1);
    expect_err(c, b"[1}", UnexpectedByte, 2);
    expect_err(c, b"{\"a\":1]", UnexpectedByte, 6);
    expect_err(c, b"{\"a\"}", UnexpectedByte, 4);
    expect_err(c, b"{\"a\":}", UnexpectedByte, 5);
    expect_err(c, b"{a:1}", UnexpectedByte, 1);
    expect_err(c, b"{\"a\":1,}", UnexpectedByte, 7);
    expect_err(c, b"{,}", UnexpectedByte, 1);
    expect_err(c, b"{\"a\" 1}", UnexpectedByte, 5);
    expect_err(c, b"{1:2}", UnexpectedByte, 1);
    expect_err(c, b"]", UnexpectedByte, 0);
    expect_err(c, b":", UnexpectedByte, 0);
    expect_err(c, b"[\x0c]", UnexpectedByte, 1); // form feed is not JSON whitespace
    // Numbers
    expect_err(c, b"-", UnexpectedEnd, 1);
    expect_err(c, b"1.", UnexpectedEnd, 2);
    expect_err(c, b"1e", UnexpectedEnd, 2);
    expect_err(c, b"1e+", UnexpectedEnd, 3);
    expect_err(c, b"[1.]", BadNumber, 3);
    expect_err(c, b"[1e]", BadNumber, 3);
    expect_err(c, b"[1.e5]", BadNumber, 3);
    expect_err(c, b"-x", BadNumber, 1);
    expect_err(c, b"--1", BadNumber, 1);
    expect_err(c, b"-.5", BadNumber, 1);
    expect_err(c, b".5", UnexpectedByte, 0);
    expect_err(c, b"+1", UnexpectedByte, 0);
    expect_err(c, b"0x10", TrailingData, 1);
    expect_err(c, b"1.5.2", TrailingData, 3);
    // Strings
    expect_err(c, b"\"abc", UnexpectedEnd, 4);
    expect_err(c, b"\"\\", UnexpectedEnd, 2);
    expect_err(c, br#""\x""#, BadEscape, 1);
    expect_err(c, br#""\U0041""#, BadEscape, 1);
    expect_err(c, br#""\'""#, BadEscape, 1);
    expect_err(c, br#""\u12G4""#, BadUnicodeEscape, 1);
    expect_err(c, br#""\u12""#, BadUnicodeEscape, 1);
    expect_err(c, br#""\uD800""#, LoneSurrogate, 1);
    expect_err(c, br#""\uDC00""#, LoneSurrogate, 1);
    expect_err(c, br#""\uDFFF\uD800""#, LoneSurrogate, 1);
    expect_err(c, br#""\uD800\u0041""#, LoneSurrogate, 1);
    expect_err(c, br#""\uD800\uD800""#, LoneSurrogate, 1);
    expect_err(c, br#""\uD800x""#, LoneSurrogate, 1);
    expect_err(c, br#""\uD800\n""#, LoneSurrogate, 1);
    expect_err(c, br#""\uD800\uZZZZ""#, BadUnicodeEscape, 7);
    expect_err(c, b"\"a\nb\"", ControlInString, 2);
    expect_err(c, b"\"\x00\"", ControlInString, 1);
    expect_err(c, b"\"\x1f\"", ControlInString, 1);
    // Strict UTF-8
    expect_err(c, b"\"\xc0\x80\"", InvalidUtf8, 1); // overlong NUL
    expect_err(c, b"\"\xc1\xbf\"", InvalidUtf8, 1); // overlong
    expect_err(c, b"\"\xe0\x80\xaf\"", InvalidUtf8, 1); // overlong 3-byte
    expect_err(c, b"\"\xf0\x80\x80\xaf\"", InvalidUtf8, 1); // overlong 4-byte
    expect_err(c, b"\"\xed\xa0\x80\"", InvalidUtf8, 1); // encoded surrogate U+D800
    expect_err(c, b"\"\xed\xbf\xbf\"", InvalidUtf8, 1); // encoded surrogate U+DFFF
    expect_err(c, b"\"\xf4\x90\x80\x80\"", InvalidUtf8, 1); // above U+10FFFF
    expect_err(c, b"\"\xf5\x80\x80\x80\"", InvalidUtf8, 1);
    expect_err(c, b"\"\xff\"", InvalidUtf8, 1);
    expect_err(c, b"\"\x80\"", InvalidUtf8, 1); // lone continuation
    expect_err(c, b"\"\xe2\x82\"", InvalidUtf8, 1); // truncated, then a quote
    expect_err(c, b"\"\xe2\x82", UnexpectedEnd, 3); // truncated at the end
    expect_err(c, b"\"\xc3\xa9\xa9\"", InvalidUtf8, 3);
    // Raw bytes outside strings
    expect_err(c, b"\xef\xbb\xbf{}", UnexpectedByte, 0); // a BOM is not whitespace
    expect_err(c, b"\xc3\xa9", UnexpectedByte, 0);
}

fn limits_checks(c: &mut Count) {
    use ErrorKind::*;
    let base = Limits::new();
    // Depth: exactly at the bound, and one beyond.
    let deep = |n: usize| -> Vec<u8> { let mut v = vec![b'['; n]; v.extend(vec![b']'; n]); v };
    match agree(c, &deep(64), base) {
        Ok(_) => c.check(true, &|| String::new()),
        Err(e) => c.check(false, &|| format!("64 deep refused: {} at {}", e.kind.name(), e.offset)),
    }
    expect_err(c, &deep(65), TooDeep, 64);
    // Unclosed and far beyond: refused at the 65th bracket, without reading the rest.
    expect_err(c, &vec![b'['; 1_000_000], TooDeep, 64);
    let mut objects = Vec::new();
    for _ in 0..1000 {
        objects.extend_from_slice(b"{\"a\":");
    }
    expect_err(c, &objects, TooDeep, 64 * 5);
    // Mixed nesting, malformed deep inside, at and below the bound.
    let mut mixed = Vec::new();
    for i in 0..64 {
        mixed.extend_from_slice(if i % 2 == 0 { b"[" } else { b"{\"k\":" });
    }
    mixed.extend_from_slice(b"1}"); // innermost is an object, so `}`... then garbage
    mixed.extend_from_slice(b"]]]x");
    let len = mixed.len();
    let _ = len;
    let got = agree(c, &mixed, base);
    c.check(got.is_err(), &|| "mixed malformed nesting accepted".to_string());
    // Configurable depth
    expect_err_with(c, b"[[[]]]", base.with_max_depth(2), TooDeep, 2);
    expect_err_with(c, b"[]", base.with_max_depth(0), TooDeep, 0);
    expect_err_with(c, b"{}", base.with_max_depth(0), TooDeep, 0);
    let _ = agree(c, b"1", base.with_max_depth(0));
    // Input size
    expect_err_with(c, b"[1, 2]", base.with_max_input(5), TooLarge, 5);
    let _ = agree(c, b"[1,2]", base.with_max_input(5));
    // Number length
    let long: Vec<u8> = std::iter::repeat(b'9').take(1000).collect();
    expect_err(c, &long, NumberTooLong, 0);
    let mut wrapped = b"[".to_vec();
    wrapped.extend(&long);
    wrapped.push(b']');
    expect_err(c, &wrapped, NumberTooLong, 1);
    match agree(c, &long, base.with_max_number_len(1000)) {
        Ok(v) => c.check(v == V::Num(long.clone()), &|| "1000-digit number not kept exactly".into()),
        Err(e) => c.check(false, &|| format!("1000-digit number refused: {}", e.kind.name())),
    }
    let mut big_exp = b"1e".to_vec();
    big_exp.extend(std::iter::repeat(b'9').take(60));
    let _ = agree(c, &big_exp, base);
    // Container length
    expect_err_with(c, b"[1,2,3]", base.with_max_container_len(2), TooManyItems, 5);
    expect_err_with(c, br#"{"a":1,"b":2,"c":3}"#, base.with_max_container_len(2), TooManyItems, 13);
    let _ = agree(c, b"[1,2]", base.with_max_container_len(2));
    // Duplicate keys
    expect_err(c, br#"{"a":1,"a":2}"#, DuplicateKey, 7);
    expect_err(c, br#"{"a":1,"\u0061":2}"#, DuplicateKey, 7);
    // The first member, in document order, that repeats an earlier key.
    expect_err(c, br#"{"b":1,"a":2,"b":3,"a":4}"#, DuplicateKey, 13);
    expect_err(c, br#"{"x":{"a":1,"a":2},"x":0}"#, DuplicateKey, 12);
    // Many distinct keys: the check is O(n log n), so 65 536 keys take well under a second;
    // then one repeat of the very first key, at the end.
    let mut wide = b"{".to_vec();
    for i in 0..65535u32 {
        wide.extend_from_slice(format!("\"k{:05}\":0,", i).as_bytes());
    }
    let last = wide.len();
    wide.extend_from_slice(b"\"k00000\":1}");
    let started = std::time::Instant::now();
    expect_err(c, &wide, DuplicateKey, last);
    let mut distinct = wide[..last].to_vec();
    distinct.extend_from_slice(b"\"z\":1}");
    match decode(&distinct) {
        Ok(_) => c.check(true, &|| String::new()),
        Err(e) => c.check(false, &|| format!("65536 distinct keys refused: {} at {}", e.kind.name(), e.offset)),
    }
    let took = started.elapsed();
    c.check(took.as_secs_f64() < 2.0, &|| format!("65536-key objects took {:?}", took));
    println!("  two 65536-member objects (~{} KiB each): {:?}", wide.len() / 1024, took);
    match agree(c, br#"{"a":1,"a":2}"#, base.with_duplicate_keys(DuplicateKeys::KeepAll)) {
        Ok(v) => c.check(
            v == V::Obj(vec![(b"a".to_vec(), num("1")), (b"a".to_vec(), num("2"))]),
            &|| format!("KeepAll gave {:?}", v),
        ),
        Err(e) => c.check(false, &|| format!("KeepAll refused: {}", e.kind.name())),
    }
}

fn number_conversions(c: &mut Count) {
    let n = |t: &str| Number::parse(t.as_bytes()).unwrap();
    let u = |t: &str| n(t).as_u64();
    let i = |t: &str| n(t).as_i64();
    c.check(u("0") == Some(0), &|| "u 0".into());
    c.check(u("18446744073709551615") == Some(u64::MAX), &|| "u max".into());
    c.check(u("18446744073709551616").is_none(), &|| "u max+1".into());
    c.check(u("99999999999999999999999").is_none(), &|| "u huge".into());
    c.check(u("-1").is_none(), &|| "u -1".into());
    c.check(u("-0").is_none(), &|| "u -0".into());
    c.check(u("1.0").is_none(), &|| "u 1.0".into());
    c.check(u("1e2").is_none(), &|| "u 1e2".into());
    c.check(i("9223372036854775807") == Some(i64::MAX), &|| "i max".into());
    c.check(i("9223372036854775808").is_none(), &|| "i max+1".into());
    c.check(i("-9223372036854775808") == Some(i64::MIN), &|| "i min".into());
    c.check(i("-9223372036854775809").is_none(), &|| "i min-1".into());
    c.check(i("-0") == Some(0), &|| "i -0".into());
    c.check(i("-12") == Some(-12), &|| "i -12".into());
    c.check(i("-1.5").is_none(), &|| "i -1.5".into());
    c.check(i("-18446744073709551616").is_none(), &|| "i huge neg".into());
    for bad in ["", "-", "01", "1.", ".1", "+1", "1e", "1 ", " 1", "0x1", "NaN", "1e+", "--1"] {
        c.check(Number::parse(bad.as_bytes()).is_none(), &|| format!("Number::parse accepted {:?}", bad));
    }
    for good in ["0", "-0", "0.0", "1e0", "-1E-0", "12.34e+56"] {
        c.check(Number::parse(good.as_bytes()).is_some(), &|| format!("Number::parse refused {:?}", good));
    }
    for x in [0u64, 1, 9, 10, 255, 1 << 32, u64::MAX] {
        let t = Number::from_u64(x);
        c.check(t.as_u64() == Some(x) && t.text() == x.to_string().as_bytes(), &|| format!("from_u64 {}", x));
    }
    for x in [0i64, -1, 1, i64::MIN, i64::MAX, -1234567] {
        let t = Number::from_i64(x);
        c.check(t.as_i64() == Some(x) && t.text() == x.to_string().as_bytes(), &|| format!("from_i64 {}", x));
    }
}

fn prefixes(c: &mut Count) {
    let docs: [&[u8]; 8] = [
        br#"{"a": [1, 2.5e-3, -0, true, false, null], "b": {"c": "d\u00e9\uD83D\uDE00"}}"#,
        b"[\"\\\"\\\\\\/\\b\\f\\n\\r\\t\", \"\xc3\xa9\xe2\x82\xac\xf0\x9f\x98\x80\"]",
        br#"  [ [ [ ] ] , { } , { "k" : [ "v" ] } ]  "#,
        br#""a string with \u0041 and \uD834\uDD1E""#,
        br#"{"nested":{"deeper":{"deepest":[123456789012345678901234567890]}}}"#,
        br#"[-1.0e+10, 0, -0.5, 1E2]"#,
        br#"{"":""}"#,
        b"[[[[[[[[[[[[[[[[[[[[[[[[[[[[[[[[1]]]]]]]]]]]]]]]]]]]]]]]]]]]]]]]]",
    ];
    for doc in docs {
        let full = decode(doc);
        c.check(full.is_ok(), &|| format!("prefix doc refused: {}", show(doc)));
        // Every proper prefix that is not only leading whitespace is cut inside the value.
        for n in 0..doc.len() {
            let p = &doc[..n];
            let trimmed_end = doc.iter().rposition(|&b| !spec::is_ws(b)).unwrap() + 1;
            if n >= trimmed_end {
                continue; // the whole value plus some of its trailing whitespace
            }
            match agree(c, p, Limits::new()) {
                Ok(v) => c.check(false, &|| format!("prefix {} accepted as {:?}", show(p), v)),
                Err(e) => c.check(
                    matches!(e.kind, ErrorKind::UnexpectedEnd) && e.offset == n,
                    &|| format!("prefix {}: {} at {}, want unexpected end at {}", show(p), e.kind.name(), e.offset, n),
                ),
            }
        }
    }
}

fn gen_string(r: &mut Rng) -> Vec<u8> {
    let mut s = Vec::new();
    for _ in 0..r.below(8) {
        let cp = match r.below(8) {
            0 => r.below(32) as u32,                        // controls
            1 => [34, 92, 47, 60, 62, 38, 39, 127][r.below(8)], // specials
            2 => 32 + r.below(95) as u32,
            3 => 128 + r.below(1920) as u32,
            4 => 2048 + r.below(55296 - 2048) as u32,
            5 => 57344 + r.below(65536 - 57344) as u32,
            6 => 65536 + r.below(1114112 - 65536) as u32,
            _ => 0,
        };
        s.extend(spec::utf8_of(cp));
    }
    s
}

fn gen_value(r: &mut Rng, depth: usize) -> V {
    let pick = if depth == 0 { r.below(4) } else { r.below(6) };
    match pick {
        0 => V::Null,
        1 => V::Bool(r.below(2) == 0),
        2 => {
            let nums = ["0", "-0", "7", "-12", "3.25", "1e9", "-2.5E-7", "18446744073709551616", "1.0e+00"];
            num(nums[r.below(nums.len())])
        }
        3 => V::Str(gen_string(r)),
        4 => V::Arr((0..r.below(4)).map(|_| gen_value(r, depth - 1)).collect()),
        _ => {
            let mut ms: Vec<(Vec<u8>, V)> = Vec::new();
            for _ in 0..r.below(4) {
                let k = gen_string(r);
                if ms.iter().all(|m| m.0 != k) {
                    ms.push((k, gen_value(r, depth - 1)));
                }
            }
            V::Obj(ms)
        }
    }
}

fn round_trips(c: &mut Count) {
    let mut r = Rng(0x9E3779B97F4A7C15);
    for _ in 0..20000 {
        let v = gen_value(&mut r, 5);
        let json = from_v(&v);
        let text = encode(&json);
        c.check(std::str::from_utf8(&text).is_ok(), &|| format!("encode wrote invalid UTF-8 for {:?}", v));
        c.check(!text.contains(&b'<') && !text.contains(&b'>') && !text.contains(&b'&'),
                &|| format!("encode wrote a raw < > or &: {}", show(&text)));
        match agree(c, &text, Limits::new()) {
            Ok(back) => c.check(back == v, &|| format!("round trip {:?} -> {} -> {:?}", v, show(&text), back)),
            Err(e) => c.check(false, &|| format!("round trip refused {}: {} at {}", show(&text), e.kind.name(), e.offset)),
        }
        dispose(json);
    }
    // encode is canonical: decode then encode is a fixed point after one step.
    for doc in [&b" { \"a\" : [ 1 , 2 ] , \"b\":\"\\u00e9\\/\" } "[..], b"[ \"<&>\" , \"\\u007f\" ]"] {
        let once = encode(&decode(doc).ok().unwrap());
        let twice = encode(&decode(&once).ok().unwrap());
        c.check(once == twice, &|| format!("not canonical: {} vs {}", show(&once), show(&twice)));
    }
}

fn fuzz(c: &mut Count) {
    let seeds: Vec<&[u8]> = vec![
        br#"{"a": [1, 2.5e-3, -0, true, false, null], "b": {"c": "d\u00e9\uD83D\uDE00"}}"#,
        b"[\"\xc3\xa9\xe2\x82\xac\xf0\x9f\x98\x80\", {\"x\":{}}, [[]]]",
        br#"[{"a":1,"a":2},"\uDC00",01,1.,"\q"]"#,
        b"[[[[[[[[[[[[[[[[[[[[[[[[[[[[[[[[[[[[[[[[[[[[[[[[[[[[[[[[[[[[[[[[[[[[[]]]]]]]]]]]]]]]]]]]]]]]]]]]]]]]]]]]]]]]]]]]]]]]]]]]]]]]]]]]]]]]]]",
    ];
    let alphabet = b"[]{}:,\"\\ \t\n\r0123456789-+.eEtrufalsn/bu\xc3\xa9\xed\xa0\x80\xf4\x90\x00\x1f";
    let mut r = Rng(0xDEADBEEFCAFEF00D);
    let limit_choices = [
        Limits::new(),
        Limits::new().with_max_depth(3),
        Limits::new().with_max_container_len(2),
        Limits::new().with_max_number_len(3),
        Limits::new().with_duplicate_keys(DuplicateKeys::KeepAll),
        Limits::new().with_max_input(20),
    ];
    let mut accepted = 0;
    for round in 0..200000 {
        let mut doc: Vec<u8> = if round % 4 == 0 {
            (0..r.below(24)).map(|_| alphabet[r.below(alphabet.len())]).collect()
        } else {
            seeds[r.below(seeds.len())].to_vec()
        };
        for _ in 0..1 + r.below(4) {
            if doc.is_empty() {
                doc.push(alphabet[r.below(alphabet.len())]);
                continue;
            }
            let at = r.below(doc.len());
            match r.below(5) {
                0 => doc[at] = alphabet[r.below(alphabet.len())],
                1 => doc.insert(at, alphabet[r.below(alphabet.len())]),
                2 => { doc.remove(at); }
                3 => doc.truncate(at),
                _ => doc[at] = r.next() as u8,
            }
        }
        let limits = limit_choices[r.below(limit_choices.len())];
        if agree(c, &doc, limits).is_ok() {
            accepted += 1;
        }
    }
    c.check(accepted > 1000, &|| format!("fuzz accepted only {} inputs; the mutations are too harsh", accepted));
    println!("  fuzz: 200000 inputs, {} accepted, all compared with the reference", accepted);
}

fn constant_stack(c: &mut Count) {
    // 200 000 levels, on a 256 KiB stack: decode, encode and dispose must not recurse per
    // level (the reference decoder and derived drop would overflow here).
    let handle = std::thread::Builder::new()
        .stack_size(256 * 1024)
        .spawn(|| {
            let n = 200_000;
            let mut doc = vec![b'['; n];
            doc.extend(vec![b']'; n]);
            let limits = Limits::new().with_max_depth(n).with_max_input(2 * n);
            let value = decode_with(&doc, limits).map_err(|e| e.kind.name())?;
            let text = encode(&value);
            dispose(value);
            if text != doc {
                return Err("re-encoded text differs");
            }
            // And the refusal path of a deep stack: a mismatch at the very bottom.
            let mut bad = vec![b'['; n];
            bad.push(b'}');
            match decode_with(&bad, limits) {
                Err(e) if matches!(e.kind, ErrorKind::UnexpectedByte) && e.offset == n => Ok(()),
                _ => Err("deep mismatch not refused at its offset"),
            }
        })
        .unwrap();
    let result = handle.join();
    c.check(matches!(result, Ok(Ok(()))), &|| format!("constant-stack check: {:?}", result.as_ref().map(|r| r.clone())));
}

fn main() {
    let mut c = Count { checks: 0, failures: 0 };
    let sections: [(&str, fn(&mut Count)); 8] = [
        ("valid corpus", valid_corpus),
        ("invalid corpus", invalid_corpus),
        ("limits", limits_checks),
        ("number conversions", number_conversions),
        ("every prefix", prefixes),
        ("round trips", round_trips),
        ("fuzz vs reference", fuzz),
        ("constant stack", constant_stack),
    ];
    for (name, f) in sections {
        let before = (c.checks, c.failures);
        f(&mut c);
        println!("{}: {} checks, {} failed", name, c.checks - before.0, c.failures - before.1);
    }
    if c.failures > 0 {
        eprintln!("{} of {} checks FAILED", c.failures, c.checks);
        std::process::exit(1);
    }
    println!("cascabel_json self-check: all {} checks passed", c.checks);
}
