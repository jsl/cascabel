// PROXY self-check for client_js (plain Rust, run by check-with-rustc.sh).
// 1. `push_js_string` on exact cases and on every byte.
// 2. The Safety lemma's statement (proofs/Safety.antt), tested on all single
//    bytes and 200000 pseudo-random byte strings: inside the literal there is
//    no `"` not preceded by an odd run of `\`, no line break (10, 13), and
//    none of `< > &`.
// 3. Writes OUT/escape_check.js for Node to load and compare code units.
use client_js::push_js_string;

fn lit(text: &[u8]) -> Vec<u8> {
    let mut out = Vec::new();
    push_js_string(&mut out, text);
    out
}

fn safe(lit: &[u8]) -> bool {
    if lit.len() < 2 || lit[0] != b'"' || lit[lit.len() - 1] != b'"' { return false; }
    let inner = &lit[1..lit.len() - 1];
    let mut run = 0usize; // backslashes immediately before
    for &b in inner {
        if b == b'"' && run % 2 == 0 { return false; }
        if b == 10 || b == 13 || b == b'<' || b == b'>' || b == b'&' { return false; }
        if b == b'\\' { run += 1 } else { run = 0 }
    }
    // the closing quote must not be escaped
    run % 2 == 0
}

fn main() {
    let out_dir = std::env::args().nth(1).expect("usage: self_check OUTDIR");
    let cases: [(&[u8], &[u8]); 7] = [
        (b"", b"\"\""),
        (b"abc", b"\"abc\""),
        (b"a\"b\\c", b"\"a\\\"b\\\\c\""),
        (b"<&>", b"\"\\u003C\\u0026\\u003E\""),
        (b"\n\r\t\x00\x7f\x1f", b"\"\\u000A\\u000D\\u0009\\u0000\\u007F\\u001F\""),
        ("é".as_bytes(), "\"é\"".as_bytes()),
        (b"\xff\x80", b"\"\xff\x80\""),
    ];
    for (input, want) in cases.iter() {
        let got = lit(input);
        assert_eq!(&got[..], *want, "push_js_string({:?})", String::from_utf8_lossy(input));
    }
    for b in 0u8..=255 {
        assert!(safe(&lit(&[b])), "byte {}", b);
    }
    let mut seed: u64 = 0x9E3779B97F4A7C15;
    for _ in 0..200000 {
        seed = seed.wrapping_mul(6364136223846793005).wrapping_add(1442695040888963407);
        let len = (seed >> 59) as usize; // 0..31
        let mut s = Vec::with_capacity(len);
        for _ in 0..len {
            seed = seed.wrapping_mul(6364136223846793005).wrapping_add(1442695040888963407);
            // bias towards the interesting bytes
            let r = (seed >> 33) as u8;
            s.push(match r % 4 { 0 => b"\"\\<>&\n\r"[(r as usize / 4) % 7], _ => r });
        }
        assert!(safe(&lit(&s)), "random {:?}", s);
    }
    // Node check: all ASCII, then two non-ASCII characters (valid UTF-8).
    let mut text: Vec<u8> = (0u8..128).collect();
    text.extend_from_slice("é😀\u{2028}".as_bytes());
    let mut js = b"\"use strict\";\nmodule.exports = ".to_vec();
    js.extend(lit(&text));
    js.extend_from_slice(b";\n");
    std::fs::write(format!("{}/escape_check.js", out_dir), js).unwrap();
    let units: Vec<String> = String::from_utf8(text).unwrap().encode_utf16().map(|u| u.to_string()).collect();
    std::fs::write(format!("{}/escape_check.json", out_dir), format!("[{}]\n", units.join(","))).unwrap();
    println!("self_check: push_js_string exact cases ok; safety on 256 bytes + 200000 random strings ok");
}
