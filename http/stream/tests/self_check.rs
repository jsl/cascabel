//! `http_stream_check`: cascabel_http_stream run on concrete inputs (Rust dialect).
//!
//! 1. Known vectors: valid chunked bodies, every refusal of the decoder with its status, and
//!    the request-smuggling shapes of framing (TE+CL, CL+CL, TE lists, HTTP/1.0, obs-fold).
//! 2. A differential fuzz corpus (deterministic seed): random bodies framed with random
//!    chunk sizes, hex case, leading zeros, extensions and trailers, decoded under random
//!    splits of the input; random mutations of those encodings, decoded one-shot and split,
//!    and compared with an independent whole-buffer reference decoder written below.
//! 3. The encoder: frames, trailers, and encode -> decode.
//!
//! Last line: `http_stream_check: N passed, M failed`.

use cascabel_http_stream::{
    encode_body, feed, push_chunk, push_last, push_trailer, request_framing, status, Decoder, Error, Field, Framing,
    BodyLimit, FramingError, Limits, Status,
};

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
            println!("FAIL {}", what);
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
        if n == 0 {
            0
        } else {
            self.next() % n
        }
    }
}

#[derive(Clone, Copy, PartialEq, Debug)]
enum Outcome {
    Done(usize),
    Refused,
    NeedMore,
}

/// The decoder over `input` fed in the slices that end at `cuts`.
fn decode_split(limits: Limits, input: &[u8], cuts: &[usize]) -> (Outcome, Vec<u8>, Status) {
    let mut d = Decoder::new(limits);
    let mut out = Vec::new();
    let mut at = 0;
    let mut consumed = 0;
    let mut ends: Vec<usize> = cuts.iter().cloned().filter(|c| *c <= input.len()).collect();
    ends.push(input.len());
    for &end in ends.iter() {
        if end < at {
            continue;
        }
        let used = feed(&mut d, &input[at..end], &mut out);
        consumed += used;
        if used < end - at {
            break;
        }
        at = end;
    }
    let st = status(&d);
    let outcome = match st {
        Status::Done => Outcome::Done(consumed),
        Status::Refused(_) => Outcome::Refused,
        Status::NeedMore => Outcome::NeedMore,
    };
    (outcome, out, st)
}

fn decode_once(limits: Limits, input: &[u8]) -> (Outcome, Vec<u8>, Status) {
    decode_split(limits, input, &[])
}

fn refused_with(limits: Limits, input: &[u8]) -> Option<Error> {
    match decode_once(limits, input).2 {
        Status::Refused(e) => Some(e),
        _ => None,
    }
}

// ---------------------------------------------------------------------------
// The reference decoder: RFC 9112 §7.1 read over the whole buffer, with the same limits,
// written independently of the machine (recursive descent, not a state machine).
// ---------------------------------------------------------------------------

#[derive(Clone, Copy)]
struct RefLimits {
    max_chunk: u64,
    max_total: u64,
    max_line: u64,
    max_trailers: u64,
    refuse_ext: bool,
    refuse_trailers: bool,
}

fn is_hex(b: u8) -> bool {
    b.is_ascii_hexdigit()
}

fn is_tchar(b: u8) -> bool {
    b.is_ascii_alphanumeric() || b"!#$%&'*+-.^_`|~".contains(&b)
}

fn is_text(b: u8) -> bool {
    b == 9 || (32..=126).contains(&b) || b >= 128
}

const FORBIDDEN: [&str; 17] = [
    "content-length", "transfer-encoding", "host", "trailer", "te", "connection", "keep-alive", "upgrade", "expect",
    "content-encoding", "content-type", "content-range", "authorization", "proxy-authorization", "cookie",
    "set-cookie", "max-forwards",
];

fn reference(input: &[u8], l: RefLimits) -> (Outcome, Vec<u8>) {
    let mut out = Vec::new();
    let mut i = 0usize;
    let mut total = 0u64;
    loop {
        // chunk-size: 1 to 16 hex digits, the value at most max_chunk after each digit.
        let mut v: u64 = 0;
        let mut digits = 0u64;
        loop {
            let b = match input.get(i) {
                Some(b) => *b,
                None => return (Outcome::NeedMore, out),
            };
            if !is_hex(b) {
                break;
            }
            if digits >= 16 {
                return (Outcome::Refused, out);
            }
            v = v * 16 + (b as char).to_digit(16).unwrap() as u64;
            if v > l.max_chunk {
                return (Outcome::Refused, out);
            }
            digits += 1;
            i += 1;
        }
        if digits == 0 {
            return (Outcome::Refused, out);
        }
        let mut line = digits;
        // [ BWS ";" ext ] CRLF
        let mut b = input[i];
        if b == b' ' || b == b'\t' {
            while b == b' ' || b == b'\t' {
                if line >= l.max_line {
                    return (Outcome::Refused, out);
                }
                line += 1;
                i += 1;
                b = match input.get(i) {
                    Some(b) => *b,
                    None => return (Outcome::NeedMore, out),
                };
            }
            if b != b';' {
                return (Outcome::Refused, out);
            }
        }
        if b == b';' {
            if l.refuse_ext || line >= l.max_line {
                return (Outcome::Refused, out);
            }
            line += 1;
            i += 1;
            loop {
                let e = match input.get(i) {
                    Some(b) => *b,
                    None => return (Outcome::NeedMore, out),
                };
                if e == b'\r' {
                    break;
                }
                if !is_text(e) || line >= l.max_line {
                    return (Outcome::Refused, out);
                }
                line += 1;
                i += 1;
            }
            b = b'\r';
        }
        if b != b'\r' {
            return (Outcome::Refused, out);
        }
        i += 1;
        match input.get(i) {
            None => return (Outcome::NeedMore, out),
            Some(b'\n') => i += 1,
            Some(_) => return (Outcome::Refused, out),
        }
        if v == 0 {
            break;
        }
        if total + v > l.max_total {
            return (Outcome::Refused, out);
        }
        // chunk-data CRLF
        for _ in 0..v {
            match input.get(i) {
                None => return (Outcome::NeedMore, out),
                Some(b) => out.push(*b),
            }
            i += 1;
            total += 1;
        }
        for want in [b'\r', b'\n'] {
            match input.get(i) {
                None => return (Outcome::NeedMore, out),
                Some(b) if *b == want => i += 1,
                Some(_) => return (Outcome::Refused, out),
            }
        }
    }
    // trailer-section CRLF
    let mut count = 0u64;
    loop {
        let b = match input.get(i) {
            Some(b) => *b,
            None => return (Outcome::NeedMore, out),
        };
        if b == b'\r' {
            return match input.get(i + 1) {
                None => (Outcome::NeedMore, out),
                Some(b'\n') => (Outcome::Done(i + 2), out),
                Some(_) => (Outcome::Refused, out),
            };
        }
        if !is_tchar(b) || l.refuse_trailers || count >= l.max_trailers {
            return (Outcome::Refused, out);
        }
        count += 1;
        let mut name = vec![b.to_ascii_lowercase()];
        let mut line = 1u64;
        i += 1;
        loop {
            let c = match input.get(i) {
                Some(b) => *b,
                None => return (Outcome::NeedMore, out),
            };
            if c == b':' {
                break;
            }
            if !is_tchar(c) || line >= l.max_line {
                return (Outcome::Refused, out);
            }
            name.push(c.to_ascii_lowercase());
            line += 1;
            i += 1;
        }
        let lowered = String::from_utf8_lossy(&name).to_string();
        if FORBIDDEN.contains(&lowered.as_str()) || line >= l.max_line {
            return (Outcome::Refused, out);
        }
        line += 1;
        i += 1;
        loop {
            let c = match input.get(i) {
                Some(b) => *b,
                None => return (Outcome::NeedMore, out),
            };
            if c == b'\r' {
                break;
            }
            if !is_text(c) || line >= l.max_line {
                return (Outcome::Refused, out);
            }
            line += 1;
            i += 1;
        }
        i += 1;
        match input.get(i) {
            None => return (Outcome::NeedMore, out),
            Some(b'\n') => i += 1,
            Some(_) => return (Outcome::Refused, out),
        }
    }
}

fn limits_of(r: RefLimits) -> Limits {
    let mut l = Limits::new(BodyLimit::new(r.max_total)).with_max_chunk(r.max_chunk).with_max_line(r.max_line).with_max_trailers(r.max_trailers);
    if r.refuse_ext {
        l = l.refusing_extensions();
    }
    if r.refuse_trailers {
        l = l.refusing_trailers();
    }
    l
}

fn default_ref(max_total: u64) -> RefLimits {
    RefLimits { max_chunk: 16777216, max_total, max_line: 4096, max_trailers: 16, refuse_ext: false, refuse_trailers: false }
}

// ---------------------------------------------------------------------------
// Encoding with variety (the fuzz corpus's valid inputs)
// ---------------------------------------------------------------------------

fn hex_text(n: u64, upper: bool, zeros: usize) -> Vec<u8> {
    let mut s = if upper { format!("{:X}", n) } else { format!("{:x}", n) };
    for _ in 0..zeros {
        if s.len() < 16 {
            s.insert(0, '0');
        }
    }
    s.into_bytes()
}

fn varied_encoding(rng: &mut Rng, body: &[u8], max_piece: u64) -> Vec<u8> {
    let mut out = Vec::new();
    let mut at = 0;
    while at < body.len() {
        let n = 1 + rng.below(std::cmp::min(max_piece, (body.len() - at) as u64)) as usize;
        out.extend_from_slice(&hex_text(n as u64, rng.below(2) == 0, rng.below(4) as usize));
        match rng.below(6) {
            0 => out.extend_from_slice(b";a=b"),
            1 => out.extend_from_slice(b" \t;name=\"quoted value\""),
            2 => out.extend_from_slice(b";x"),
            _ => {}
        }
        out.extend_from_slice(b"\r\n");
        out.extend_from_slice(&body[at..at + n]);
        out.extend_from_slice(b"\r\n");
        at += n;
    }
    out.extend_from_slice(&hex_text(0, true, rng.below(3) as usize));
    if rng.below(4) == 0 {
        out.extend_from_slice(b";last=1");
    }
    out.extend_from_slice(b"\r\n");
    let trailers = rng.below(3);
    for k in 0..trailers {
        out.extend_from_slice(format!("X-Check-{}: value {}\r\n", k, rng.below(1000)).as_bytes());
    }
    out.extend_from_slice(b"\r\n");
    out
}

fn random_cuts(rng: &mut Rng, len: usize) -> Vec<usize> {
    let mut cuts = Vec::new();
    let pieces = rng.below(8);
    for _ in 0..pieces {
        cuts.push(rng.below(len as u64 + 1) as usize);
    }
    if rng.below(5) == 0 {
        // Every byte in its own call.
        cuts = (0..len).collect();
    }
    cuts.sort();
    cuts
}

fn mutate(rng: &mut Rng, input: &[u8]) -> Vec<u8> {
    let mut v = input.to_vec();
    let picks: &[u8] = b"\r\n \t;:0fFG-+xX\x00\x7f";
    for _ in 0..1 + rng.below(3) {
        if v.is_empty() {
            break;
        }
        let at = rng.below(v.len() as u64) as usize;
        let byte = if rng.below(2) == 0 { picks[rng.below(picks.len() as u64) as usize] } else { rng.below(256) as u8 };
        match rng.below(4) {
            0 => v[at] = byte,
            1 => {
                v.remove(at);
            }
            2 => v.insert(at, byte),
            _ => v.truncate(at),
        }
    }
    v
}

// ---------------------------------------------------------------------------

fn field(name: &str, value: &str) -> Field {
    Field { name: name.as_bytes().to_vec(), value: value.as_bytes().to_vec() }
}

fn framing(minor: u8, fields: &[(&str, &str)]) -> Result<Framing, FramingError> {
    let fs: Vec<Field> = fields.iter().map(|(n, v)| field(n, v)).collect();
    request_framing(minor, &fs)
}

fn check_framing(c: &mut Checks) {
    use Framing::*;
    use FramingError::*;
    let cases: Vec<(u8, Vec<(&str, &str)>, Result<Framing, FramingError>)> = vec![
        (1, vec![], Ok(Empty)),
        (1, vec![("Host", "a")], Ok(Empty)),
        (1, vec![("Content-Length", "5")], Ok(Length(5))),
        (1, vec![("content-length", "0")], Ok(Length(0))),
        (1, vec![("Content-Length", "5"), ("Content-Length", "5")], Ok(Length(5))),
        (1, vec![("Content-Length", "5"), ("Content-Length", "6")], Err(ConflictingContentLength)),
        (1, vec![("Content-Length", "5"), ("Content-Length", "05")], Err(ConflictingContentLength)),
        (1, vec![("Content-Length", "5, 5")], Err(BadContentLength)),
        (1, vec![("Content-Length", "")], Err(BadContentLength)),
        (1, vec![("Content-Length", "+5")], Err(BadContentLength)),
        (1, vec![("Content-Length", "-1")], Err(BadContentLength)),
        (1, vec![("Content-Length", "0x10")], Err(BadContentLength)),
        (1, vec![("Content-Length", "1234567890123456")], Err(BadContentLength)),
        (1, vec![("Content-Length", "123456789012345")], Ok(Length(123456789012345))),
        (1, vec![("Transfer-Encoding", "chunked")], Ok(Chunked)),
        (1, vec![("transfer-encoding", "CHUNKED")], Ok(Chunked)),
        (1, vec![("Transfer-Encoding", "chunked ")], Ok(Chunked)),
        (1, vec![("Transfer-Encoding", ", chunked")], Ok(Chunked)),
        (1, vec![("Transfer-Encoding", "chunked,")], Ok(Chunked)),
        (1, vec![("Transfer-Encoding", "chunked, chunked")], Err(ChunkedTwice)),
        (1, vec![("Transfer-Encoding", "chunked"), ("Transfer-Encoding", "chunked")], Err(ChunkedTwice)),
        (1, vec![("Transfer-Encoding", "gzip, chunked")], Err(UnsupportedCoding)),
        (1, vec![("Transfer-Encoding", "gzip"), ("Transfer-Encoding", "chunked")], Err(UnsupportedCoding)),
        (1, vec![("Transfer-Encoding", "chunked, gzip")], Err(ChunkedNotFinal)),
        (1, vec![("Transfer-Encoding", "gzip")], Err(ChunkedNotFinal)),
        (1, vec![("Transfer-Encoding", "identity")], Err(ChunkedNotFinal)),
        (1, vec![("Transfer-Encoding", "")], Err(ChunkedNotFinal)),
        (1, vec![("Transfer-Encoding", " , ")], Err(ChunkedNotFinal)),
        (1, vec![("Transfer-Encoding", "chunked;q=1")], Err(BadEncoding)),
        (1, vec![("Transfer-Encoding", "chu nked")], Err(BadEncoding)),
        (1, vec![("Transfer-Encoding", "\"chunked\"")], Err(BadEncoding)),
        (1, vec![("Transfer-Encoding", "xchunked")], Err(ChunkedNotFinal)),
        (1, vec![("Transfer-Encoding", "chunked"), ("Content-Length", "5")], Err(BothLengthAndEncoding)),
        (1, vec![("Content-Length", "5"), ("Transfer-Encoding", "gzip")], Err(BothLengthAndEncoding)),
        (0, vec![("Transfer-Encoding", "chunked")], Err(EncodingInHttp10)),
        (0, vec![("Content-Length", "3")], Ok(Length(3))),
        (1, vec![(" Transfer-Encoding", "chunked")], Err(ObsFold)),
        (1, vec![("\tContent-Length", "5")], Err(ObsFold)),
        (1, vec![("X", "a\r\n b")], Err(ObsFold)),
        (1, vec![("Content-Length", "5\n")], Err(ObsFold)),
        (1, vec![("Transfer_Encoding", "chunked")], Ok(Empty)),
        (1, vec![("Transfer-Encoding ", "chunked")], Ok(Empty)),
    ];
    let mut n = 0;
    for (minor, fields, want) in cases.iter() {
        let got = framing(*minor, fields);
        let code = match want { Ok(_) => "ok", Err(e) => e.code() };
        c.check(got == *want, &format!("framing {:?} HTTP/1.{} -> {}", fields, minor, code));
        n += 1;
    }
    c.check(FramingError::UnsupportedCoding.status() == 501 && FramingError::ChunkedTwice.status() == 400, "framing statuses");
    c.check(FramingError::BothLengthAndEncoding.code() == "framing.both_length_and_encoding", "framing code");
    println!("framing vectors: {}", n);
}

fn check_vectors(c: &mut Checks) {
    let big = Limits::new(BodyLimit::new(1 << 20));
    let ok = |input: &[u8], body: &[u8]| -> bool {
        let (o, out, _) = decode_once(Limits::new(BodyLimit::new(1 << 20)), input);
        o == Outcome::Done(input.len()) && out == body
    };
    c.check(ok(b"5\r\nhello\r\n0\r\n\r\n", b"hello"), "simple body");
    c.check(ok(b"0\r\n\r\n", b""), "empty body");
    c.check(ok(b"5\r\nhello\r\n6\r\n world\r\n0\r\n\r\n", b"hello world"), "two chunks");
    c.check(ok(b"A\r\n0123456789\r\n0\r\n\r\n", b"0123456789"), "upper hex");
    c.check(ok(b"a\r\n0123456789\r\n0\r\n\r\n", b"0123456789"), "lower hex");
    c.check(ok(b"0000000000000005\r\nhello\r\n0\r\n\r\n", b"hello"), "16 digits with leading zeros");
    c.check(ok(b"5;ext=1\r\nhello\r\n0;x\r\n\r\n", b"hello"), "extensions ignored");
    c.check(ok(b"5 ; e\r\nhello\r\n0\r\n\r\n", b"hello"), "BWS before an extension");
    c.check(ok(b"5\r\nhello\r\n0\r\nX-Sum: 1\r\nX-Other:  2 \r\n\r\n", b"hello"), "trailers checked and dropped");
    c.check(ok(b"5\r\nhe\r\nl\r\n0\r\n\r\n", b"he\r\nl"), "CR LF inside data is data");
    // Pipelining: the body ends where the decoder stops.
    let (o, out, _) = decode_once(big, b"3\r\nabc\r\n0\r\n\r\nGET / HTTP/1.1\r\n");
    c.check(o == Outcome::Done(13) && out == b"abc", "stops at the end of the body");
    let (o, _, _) = decode_once(big, b"3\r\nabc\r\n0\r\n\r");
    c.check(o == Outcome::NeedMore, "incomplete is NeedMore");

    let refusals: Vec<(&[u8], Error, u16)> = vec![
        (b"5\nhello\r\n0\r\n\r\n", Error::BareLf, 400),
        (b"5\r\nhello\n0\r\n\r\n", Error::BareLf, 400),
        (b"5\r\nhello\r\n0\n\r\n", Error::BareLf, 400),
        (b"5\r\nhello\r\n0\r\n\n", Error::BareLf, 400),
        (b"\n", Error::BareLf, 400),
        (b"5\rhello", Error::BareCr, 400),
        (b"5\r\nhello\rX", Error::BareCr, 400),
        (b"5\r\nhello\r\n0\r\n\rX", Error::BareCr, 400),
        (b"x\r\n", Error::BadChunkSize, 400),
        (b"0x5\r\nhello\r\n0\r\n\r\n", Error::BadChunkSize, 400),
        (b"-5\r\n", Error::BadChunkSize, 400),
        (b"+5\r\n", Error::BadChunkSize, 400),
        (b" 5\r\n", Error::BadChunkSize, 400),
        (b"5 \r\nhello\r\n0\r\n\r\n", Error::BadChunkSize, 400),
        (b"5 x\r\n", Error::BadChunkSize, 400),
        (b"\r\n", Error::BadChunkSize, 400),
        (b"00000000000000005\r\n", Error::SizeTooLong, 400),
        (b"FFFFFFFFFFFFFFFFF\r\n", Error::ChunkTooLarge, 413),
        (b"1000001\r\n", Error::ChunkTooLarge, 413),
        (b"5\r\nhelloX\r\n", Error::MissingChunkEnd, 400),
        (b"5\r\nhell\r\n0\r\n\r\n", Error::BareLf, 400),
        (b"3\r\nhello\r\n", Error::MissingChunkEnd, 400),
        (b"5;a\x01\r\n", Error::BadExtension, 400),
        (b"5;a\x7f\r\n", Error::BadExtension, 400),
        (b"5\r\nhello\r\n0\r\n Folded: x\r\n\r\n", Error::ObsFold, 400),
        (b"5\r\nhello\r\n0\r\nContent-Length: 5\r\n\r\n", Error::ForbiddenTrailer, 400),
        (b"5\r\nhello\r\n0\r\ntransfer-ENCODING: chunked\r\n\r\n", Error::ForbiddenTrailer, 400),
        (b"5\r\nhello\r\n0\r\nHost: evil\r\n\r\n", Error::ForbiddenTrailer, 400),
        (b"5\r\nhello\r\n0\r\nAuthorization: x\r\n\r\n", Error::ForbiddenTrailer, 400),
        (b"5\r\nhello\r\n0\r\nBad Name: x\r\n\r\n", Error::BadTrailer, 400),
        (b"5\r\nhello\r\n0\r\n:x\r\n\r\n", Error::BadTrailer, 400),
        (b"5\r\nhello\r\n0\r\nX: a\x00b\r\n\r\n", Error::BadTrailer, 400),
    ];
    let mut n = 0;
    for (input, want, st) in refusals.iter() {
        let got = refused_with(big, input);
        c.check(got == Some(*want) && want.status() == *st, &format!("refuse {:?} as {}", String::from_utf8_lossy(input), want.code()));
        n += 1;
    }
    // Limits.
    let small = Limits::new(BodyLimit::new(10));
    c.check(refused_with(small, b"B\r\n") == Some(Error::BodyTooLarge), "a chunk past max_total is 413 at its size line");
    c.check(refused_with(small, b"5\r\nhello\r\n6\r\n") == Some(Error::BodyTooLarge), "chunks together past max_total");
    let (o, out, _) = decode_once(small, b"5\r\nhello\r\n5\r\nworld\r\n0\r\n\r\n");
    c.check(o == Outcome::Done(25) && out.len() == 10, "exactly max_total is accepted");
    c.check(refused_with(Limits::new(BodyLimit::new(100)).with_max_chunk(4), b"5\r\n") == Some(Error::ChunkTooLarge), "max_chunk on a one-digit size");
    c.check(refused_with(Limits::new(BodyLimit::new(100)).with_max_chunk(4), b"05\r\n") == Some(Error::ChunkTooLarge), "max_chunk on a later digit");
    c.check(refused_with(Limits::new(BodyLimit::new(100)).with_max_chunk(5), b"5\r\nhello\r\n0\r\n\r\n").is_none(), "max_chunk is inclusive");
    c.check(refused_with(big.refusing_extensions(), b"5;a\r\n") == Some(Error::ExtensionRefused), "extensions refused by policy");
    c.check(refused_with(big.refusing_trailers(), b"0\r\nX: 1\r\n\r\n") == Some(Error::TrailerRefused), "trailers refused by policy");
    c.check(refused_with(big.with_max_trailers(1), b"0\r\nX: 1\r\nY: 2\r\n\r\n") == Some(Error::TooManyTrailers), "max_trailers");
    let long_ext = format!("5;{}\r\n", "e".repeat(40));
    c.check(refused_with(big.with_max_line(32), long_ext.as_bytes()) == Some(Error::LineTooLong), "max_line on an extension");
    let long_trailer = format!("0\r\nX: {}\r\n\r\n", "v".repeat(40));
    c.check(refused_with(big.with_max_line(32), long_trailer.as_bytes()) == Some(Error::LineTooLong), "max_line on a trailer");
    c.check(Limits::new(BodyLimit::new(1)).with_max_line(1).line_limit() == 32 && Limits::new(BodyLimit::new(1)).with_max_chunk(0).chunk_limit() == 1, "limits are clamped");
    // A refused or finished decoder takes nothing more.
    let mut d = Decoder::new(big);
    let mut out = Vec::new();
    feed(&mut d, b"0\r\n\r\n", &mut out);
    c.check(feed(&mut d, b"5\r\nhello\r\n", &mut out) == 0 && status(&d) == Status::Done, "done takes nothing more");
    let mut d = Decoder::new(big);
    feed(&mut d, b"zz", &mut out);
    c.check(feed(&mut d, b"5\r\n", &mut out) == 0 && status(&d) == Status::Refused(Error::BadChunkSize), "refused takes nothing more");
    println!("decoder refusal vectors: {}", n);
}

fn check_encoder(c: &mut Checks) {
    let mut out = Vec::new();
    c.check(push_chunk(&mut out, b"hello") && out == b"00000005\r\nhello\r\n", "push_chunk frame");
    let mut out = Vec::new();
    c.check(push_chunk(&mut out, b"") && out.is_empty(), "empty slice writes nothing");
    push_last(&mut out);
    c.check(out == b"0\r\n\r\n", "push_last");
    let mut out = Vec::new();
    c.check(push_trailer(&mut out, b"X-Sum", b"abc") && out == b"X-Sum: abc\r\n", "push_trailer");
    let mut out = Vec::new();
    c.check(!push_trailer(&mut out, b"Content-Length", b"5") && out.is_empty(), "forbidden trailer refused");
    c.check(!push_trailer(&mut out, b"SET-COOKIE", b"a=b") && out.is_empty(), "forbidden trailer refused in any case");
    c.check(!push_trailer(&mut out, b"X", b"a\r\nb") && out.is_empty(), "trailer value with CR LF refused");
    c.check(!push_trailer(&mut out, b"", b"a") && !push_trailer(&mut out, b"A B", b"a"), "trailer names must be tokens");
    let slices = vec![b"abc".to_vec(), Vec::new(), b"defgh".to_vec()];
    let body = encode_body(&slices).unwrap();
    c.check(body == b"00000003\r\nabc\r\n00000005\r\ndefgh\r\n0\r\n\r\n", "encode_body");
    let (o, out, _) = decode_once(Limits::new(BodyLimit::new(100)), &body);
    c.check(o == Outcome::Done(body.len()) && out == b"abcdefgh", "encode_body decodes back");
}

fn check_fuzz(c: &mut Checks) {
    let mut rng = Rng(0x9e3779b97f4a7c15);
    let mut valid = 0u64;
    let mut mutated = 0u64;
    let mut agree_reference = 0u64;
    let mut splits = 0u64;
    let mut outcomes = [0u64; 3];
    for round in 0..1500 {
        let len = if round % 50 == 0 { rng.below(70000) } else { rng.below(3000) } as usize;
        let body: Vec<u8> = (0..len).map(|_| rng.below(256) as u8).collect();
        let max_piece = if rng.below(3) == 0 { 7 } else { 2000 };
        let enc = varied_encoding(&mut rng, &body, max_piece);
        // Valid: every split decodes the body exactly.
        let lim = default_ref(1 << 24);
        for _ in 0..3 {
            let cuts = random_cuts(&mut rng, enc.len());
            let (o, out, _) = decode_split(limits_of(lim), &enc, &cuts);
            c.check(o == Outcome::Done(enc.len()) && out == body, &format!("valid round {} split {:?}", round, &cuts[..std::cmp::min(4, cuts.len())]));
            splits += 1;
        }
        let (ro, rout) = reference(&enc, lim);
        c.check(ro == Outcome::Done(enc.len()) && rout == body, &format!("reference accepts valid round {}", round));
        valid += 1;
        // Mutated, under random limits: one-shot = split = reference.
        for _ in 0..6 {
            let m = mutate(&mut rng, &enc);
            let r = RefLimits {
                max_chunk: if rng.below(3) == 0 { 1 + rng.below(3000) } else { 16777216 },
                max_total: if rng.below(3) == 0 { rng.below(4000) } else { 1 << 24 },
                max_line: 32 + rng.below(64),
                max_trailers: rng.below(4),
                refuse_ext: rng.below(5) == 0,
                refuse_trailers: rng.below(6) == 0,
            };
            let lm = limits_of(r);
            let one = decode_once(lm, &m);
            let cuts = random_cuts(&mut rng, m.len());
            let split = decode_split(lm, &m, &cuts);
            c.check(one.0 == split.0 && one.1 == split.1 && one.2 == split.2, &format!("mutation round {}: split independent", round));
            let (ro, rout) = reference(&m, r);
            let same = ro == one.0 && rout == one.1;
            if same {
                agree_reference += 1;
            }
            c.check(same, &format!("mutation round {}: reference {:?} vs decoder {:?} on {:?}", round, ro, one.0,
                String::from_utf8_lossy(&m[..std::cmp::min(60, m.len())])));
            match one.0 {
                Outcome::Done(_) => outcomes[0] += 1,
                Outcome::Refused => outcomes[1] += 1,
                Outcome::NeedMore => outcomes[2] += 1,
            }
            if let Outcome::Done(_) = one.0 {
                c.check(one.1.len() as u64 <= r.max_total, "never past max_total");
            }
            mutated += 1;
        }
    }
    println!(
        "fuzz: {} valid encodings x {} splits, {} mutations (done {}, refused {}, need more {}), reference agreed {}",
        valid, splits, mutated, outcomes[0], outcomes[1], outcomes[2], agree_reference
    );
}

fn main() {
    let mut c = Checks { passed: 0, failed: 0 };
    check_framing(&mut c);
    check_vectors(&mut c);
    check_encoder(&mut c);
    check_fuzz(&mut c);
    c.check(cascabel_http_stream::describe().starts_with("cascabel_http_stream:"), "describe");
    println!("http_stream_check: {} passed, {} failed", c.passed, c.failed);
    if c.failed > 0 {
        std::process::exit(1);
    }
}
