//! Self-check of shed_uuid (Rust dialect; built as `uuid_check`). What the proofs cover is in
//! ../PROOF-STATUS.md; this checks behaviour at run time, with counted checks.
//!
//!   uuid_check                the checks (fixed vectors, rejections, seeded roundtrips)
//!   uuid_check --emit SEED N  prints, for N pseudo-random inputs from SEED, one line each:
//!                             `<input hex> <result>` where result is the formatted UUID or
//!                             `ERR:<code>`; scripts/differential.py compares the lines with
//!                             Python's uuid module. Inputs are given in hex so any byte passes.
//!   uuid_check --stdin        the same output for each line of stdin (`-` or hex of the input),
//!                             so Python can drive inputs it generated itself.

use shed_uuid::{hex_digit, hex_value, Error, Order, Uuid, Variant};

struct Checks {
    passed: u64,
    failed: u64,
}

impl Checks {
    fn check(&mut self, ok: bool, what: &str) {
        if ok {
            self.passed += 1;
        } else {
            self.failed += 1;
            if self.failed <= 40 {
                println!("FAIL {}", what);
            }
        }
    }
}

struct Rng(u64);

impl Rng {
    fn next(&mut self) -> u64 {
        let mut x = self.0;
        x ^= x << 13;
        x ^= x >> 7;
        x ^= x << 17;
        self.0 = x;
        x
    }

    fn below(&mut self, n: u64) -> u64 {
        self.next() % n
    }

    fn bytes16(&mut self) -> [u8; 16] {
        let mut b = [0u8; 16];
        let mut i = 0;
        while i < 16 {
            b[i] = (self.next() & 255) as u8;
            i += 1;
        }
        b
    }
}

fn text(s: &str) -> Vec<u8> {
    s.as_bytes().to_vec()
}

fn fmt(u: &Uuid) -> String {
    String::from_utf8(u.format()).unwrap()
}

fn parse_str(s: &str) -> Result<Uuid, Error> {
    Uuid::parse(s.as_bytes())
}

fn err_code(r: &Result<Uuid, Error>) -> &'static str {
    match r {
        Ok(_) => "ok",
        Err(e) => e.code(),
    }
}

fn order_name(o: Order) -> &'static str {
    match o {
        Order::Less => "less",
        Order::Equal => "equal",
        Order::Greater => "greater",
    }
}

/// An input for the differential: mostly near-canonical text with mutations.
fn random_input(r: &mut Rng) -> Vec<u8> {
    let hexchars = b"0123456789abcdefABCDEF";
    let mut t: Vec<u8> = Vec::new();
    let mut i = 0;
    while i < 36 {
        if i == 8 || i == 13 || i == 18 || i == 23 {
            t.push(45);
        } else {
            t.push(hexchars[r.below(22) as usize]);
        }
        i += 1;
    }
    match r.below(10) {
        0 => {
            // one arbitrary byte replaced
            let p = r.below(36) as usize;
            t[p] = (r.next() & 255) as u8;
        }
        1 => {
            // a byte removed or added
            let p = r.below(36) as usize;
            if r.below(2) == 0 {
                t.remove(p);
            } else {
                t.insert(p, hexchars[r.below(22) as usize]);
            }
        }
        2 => {
            // a dash and a digit swapped
            let p = [8usize, 13, 18, 23][r.below(4) as usize];
            let q = p + 1;
            t.swap(p, q);
        }
        3 => {
            // entirely random bytes, random length
            let n = r.below(40) as usize;
            t.clear();
            let mut k = 0;
            while k < n {
                t.push((r.next() & 255) as u8);
                k += 1;
            }
        }
        _ => {}
    }
    t
}

fn unhex(line: &str) -> Vec<u8> {
    let b = line.as_bytes();
    let mut out: Vec<u8> = Vec::new();
    if line == "-" {
        return out;
    }
    let mut i = 0;
    while i + 1 < b.len() {
        let hi = hex_value(b[i]).unwrap();
        let lo = hex_value(b[i + 1]).unwrap();
        out.push(hi * 16 + lo);
        i += 2;
    }
    out
}

fn answer(t: &[u8]) -> String {
    match Uuid::parse(t) {
        Ok(u) => fmt(&u),
        Err(e) => format!("ERR:{}", e.code()),
    }
}

fn from_stdin() {
    let mut line = String::new();
    loop {
        line.clear();
        let n = std::io::stdin().read_line(&mut line).unwrap();
        if n == 0 {
            break;
        }
        let l = line.trim_end();
        println!("{} {}", l, answer(&unhex(l)));
    }
}

fn emit(seed: u64, n: u64) {
    let mut r = Rng(seed);
    let mut k = 0;
    while k < n {
        let t = random_input(&mut r);
        let mut hex = String::new();
        for b in t.iter() {
            hex.push_str(&format!("{:02x}", b));
        }
        if hex.is_empty() {
            hex.push('-');
        }
        println!("{} {}", hex, answer(&t));
        k += 1;
    }
}

fn main() {
    let args: Vec<String> = std::env::args().collect();
    if args.len() == 4 && args[1] == "--emit" {
        emit(args[2].parse().unwrap(), args[3].parse().unwrap());
        return;
    }
    if args.len() == 2 && args[1] == "--stdin" {
        from_stdin();
        return;
    }
    let mut c = Checks { passed: 0, failed: 0 };

    // Every byte through hex_value; every nibble through hex_digit and back.
    let mut b: u32 = 0;
    while b < 256 {
        let c8 = b as u8;
        let want: Option<u8> = if c8 >= b'0' && c8 <= b'9' {
            Some(c8 - b'0')
        } else if c8 >= b'a' && c8 <= b'f' {
            Some(c8 - b'a' + 10)
        } else if c8 >= b'A' && c8 <= b'F' {
            Some(c8 - b'A' + 10)
        } else {
            None
        };
        c.check(hex_value(c8) == want, &format!("hex_value({})", b));
        b += 1;
    }
    let mut n: u8 = 0;
    while n < 16 {
        let d = hex_digit(n);
        c.check(b"0123456789abcdef"[n as usize] == d, &format!("hex_digit({})", n));
        c.check(hex_value(d) == Some(n), &format!("hex_value(hex_digit({}))", n));
        n += 1;
    }

    // Good vectors (vectors/good.txt holds the same list for the Python side).
    let good: [(&str, &str, u8, &str); 6] = [
        ("00000000-0000-0000-0000-000000000000", "00000000-0000-0000-0000-000000000000", 0, "ncs"),
        ("FFFFFFFF-FFFF-FFFF-FFFF-FFFFFFFFFFFF", "ffffffff-ffff-ffff-ffff-ffffffffffff", 15, "future"),
        ("6ba7b810-9dad-11d1-80b4-00c04fd430c8", "6ba7b810-9dad-11d1-80b4-00c04fd430c8", 1, "rfc9562"),
        ("6BA7B811-9DAD-11D1-80B4-00C04FD430C8", "6ba7b811-9dad-11d1-80b4-00c04fd430c8", 1, "rfc9562"),
        ("f81d4fae-7dec-11d0-A765-00a0c91e6bf6", "f81d4fae-7dec-11d0-a765-00a0c91e6bf6", 1, "rfc9562"),
        ("017f22e2-79b0-7cc3-98c4-dc0c0c07398f", "017f22e2-79b0-7cc3-98c4-dc0c0c07398f", 7, "rfc9562"),
    ];
    for (input, want, ver, var) in good.iter() {
        match parse_str(input) {
            Ok(u) => {
                c.check(fmt(&u) == *want, &format!("format(parse({})) == {}", input, want));
                c.check(u.version() == *ver, &format!("version of {}", input));
                let vn = match u.variant() {
                    Variant::Ncs => "ncs",
                    Variant::Rfc9562 => "rfc9562",
                    Variant::Microsoft => "microsoft",
                    Variant::Future => "future",
                };
                c.check(vn == *var, &format!("variant of {}", input));
                let again = Uuid::parse(&u.format());
                c.check(matches!(again, Ok(v) if v.equals(&u)), &format!("parse(format) of {}", input));
            }
            Err(e) => c.check(false, &format!("parse({}) refused: {}", input, e.code())),
        }
    }
    let rfc = parse_str("6ba7b810-9dad-11d1-80b4-00c04fd430c8").ok().unwrap();
    c.check(
        rfc.as_bytes() == [0x6b, 0xa7, 0xb8, 0x10, 0x9d, 0xad, 0x11, 0xd1, 0x80, 0xb4, 0x00, 0xc0, 0x4f, 0xd4, 0x30, 0xc8],
        "as_bytes of the RFC namespace UUID",
    );
    let mut out: Vec<u8> = text("id=");
    rfc.push_to(&mut out);
    c.check(out == text("id=6ba7b810-9dad-11d1-80b4-00c04fd430c8"), "push_to appends");

    // Variant table on byte 8.
    for (byte8, want) in [(0x00u8, "ncs"), (0x7f, "ncs"), (0x80, "rfc9562"), (0xbf, "rfc9562"), (0xc0, "microsoft"), (0xdf, "microsoft"), (0xe0, "future"), (0xff, "future")] {
        let mut bs = [0u8; 16];
        bs[8] = byte8;
        let vn = match Uuid::from_bytes(bs).variant() {
            Variant::Ncs => "ncs",
            Variant::Rfc9562 => "rfc9562",
            Variant::Microsoft => "microsoft",
            Variant::Future => "future",
        };
        c.check(vn == want, &format!("variant of byte 8 = {:#x}", byte8));
    }

    // Nil and max policy.
    c.check(Uuid::nil().is_nil() && !Uuid::nil().is_max(), "nil is nil");
    c.check(Uuid::max().is_max() && !Uuid::max().is_nil(), "max is max");
    c.check(Uuid::nil().as_bytes() == [0u8; 16], "nil bytes");
    c.check(Uuid::max().as_bytes() == [255u8; 16], "max bytes");
    c.check(fmt(&Uuid::nil()) == "00000000-0000-0000-0000-000000000000", "nil text");
    c.check(fmt(&Uuid::max()) == "ffffffff-ffff-ffff-ffff-ffffffffffff", "max text");
    c.check(order_name(Uuid::nil().compare(&Uuid::max())) == "less", "nil < max");

    // Rejection vectors (vectors/bad.txt holds the same list for the Python side).
    let bad: [(&str, &str); 14] = [
        ("", "uuid.bad_length"),
        ("6ba7b810-9dad-11d1-80b4-00c04fd430c", "uuid.bad_length"),
        ("6ba7b810-9dad-11d1-80b4-00c04fd430c80", "uuid.bad_length"),
        ("6ba7b8109dad11d180b400c04fd430c8", "uuid.bad_length"),
        ("{6ba7b810-9dad-11d1-80b4-00c04fd430c8}", "uuid.bad_length"),
        ("urn:uuid:6ba7b810-9dad-11d1-80b4-00c04fd430c8", "uuid.bad_length"),
        (" 6ba7b810-9dad-11d1-80b4-00c04fd430c8", "uuid.bad_length"),
        ("6ba7b8109-dad-11d1-80b4-00c04fd430c8", "uuid.bad_dash"),
        ("6ba7b810-9dad-11d1-80b4+00c04fd430c8", "uuid.bad_dash"),
        ("6ba7b810_9dad_11d1_80b4_00c04fd430c8", "uuid.bad_dash"),
        ("6ba7b810-9dad-11d1-80b4-00c04fd430cg", "uuid.bad_hex_digit"),
        ("6ba7b810-9dad-11d1-80b4-00c04fd430c ", "uuid.bad_hex_digit"),
        ("+ba7b810-9dad-11d1-80b4-00c04fd430c8", "uuid.bad_hex_digit"),
        ("6ba7b810-9dad-11d1-80b4--0c04fd430c8", "uuid.bad_hex_digit"),
    ];
    for (input, want) in bad.iter() {
        let r = parse_str(input);
        c.check(err_code(&r) == *want, &format!("parse({:?}) is {} (got {})", input, want, err_code(&r)));
    }
    // Non-ASCII: a UTF-8 'é' (2 bytes) in place of two digits keeps the length.
    let mut utf = text("6ba7b810-9dad-11d1-80b4-00c04fd430c8");
    utf[34] = 0xc3;
    utf[35] = 0xa9;
    c.check(err_code(&Uuid::parse(&utf)) == "uuid.bad_hex_digit", "non-ASCII refused");

    // Seeded roundtrips: bytes -> Uuid -> text -> Uuid -> bytes, and upper-case text.
    let mut r = Rng(0x5eed_0001_cafe_f00d);
    let mut k = 0;
    while k < 20000 {
        let bs = r.bytes16();
        let u = Uuid::from_bytes(bs);
        c.check(u.as_bytes() == bs, "as_bytes(from_bytes(b)) == b");
        let t = u.format();
        let mut ok_shape = t.len() == 36;
        let mut j = 0;
        while j < t.len() {
            let ch = t[j];
            if j == 8 || j == 13 || j == 18 || j == 23 {
                ok_shape = ok_shape && ch == 45;
            } else {
                ok_shape = ok_shape && ((ch >= b'0' && ch <= b'9') || (ch >= b'a' && ch <= b'f'));
            }
            j += 1;
        }
        c.check(ok_shape, "format is 36 lower-case canonical bytes");
        match Uuid::parse(&t) {
            Ok(v) => c.check(v.equals(&u) && v.as_bytes() == bs, "parse(format(u)) == u"),
            Err(_) => c.check(false, "parse(format(u)) refused"),
        }
        let upper: Vec<u8> = t.iter().map(|&ch| if ch >= b'a' && ch <= b'f' { ch - 32 } else { ch }).collect();
        match Uuid::parse(&upper) {
            Ok(v) => c.check(v.format() == t, "format(parse(upper(t))) == t"),
            Err(_) => c.check(false, "upper-case refused"),
        }
        // compare agrees with byte-wise lexicographic order.
        let bs2 = if r.below(4) == 0 { bs } else { r.bytes16() };
        let u2 = Uuid::from_bytes(bs2);
        let want = if bs < bs2 { "less" } else if bs > bs2 { "greater" } else { "equal" };
        c.check(order_name(u.compare(&u2)) == want, "compare is byte order");
        c.check(u.equals(&u2) == (bs == bs2), "equals is byte equality");
        c.check(u.version() == bs[6] >> 4, "version is byte 6 >> 4");
        k += 1;
    }

    println!("shed_uuid self-check: {} checks, {} failed", c.passed + c.failed, c.failed);
    if c.failed > 0 {
        std::process::exit(1);
    }
}
