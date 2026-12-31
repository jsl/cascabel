// Self-check for cascabel_core, built by real Rattle (`rattle build --unproved`,
// see ../RATTLE-COMPILE.md) and also by the rustc proxy. Each check compares a
// function's output with a value worked out by hand from the doc comments and
// the specs in ../specs/Lib.antt. It prints one line per failure and a summary,
// and exits 1 if anything failed.

use cascabel_core::*;

struct Checks {
    run: u32,
    failed: u32,
}

impl Checks {
    fn bytes(&mut self, name: &str, got: &[u8], want: &[u8]) {
        self.run += 1;
        if got != want {
            self.failed += 1;
            std::println!("FAIL {}: got {:?}, want {:?}", name, show(got), show(want));
        }
    }

    fn truth(&mut self, name: &str, ok: bool) {
        self.run += 1;
        if !ok {
            self.failed += 1;
            std::println!("FAIL {}", name);
        }
    }
}

fn show(bytes: &[u8]) -> &str {
    match core::str::from_utf8(bytes) {
        Ok(text) => text,
        Err(_) => "<not utf-8>",
    }
}

fn span_bytes<'a>(bytes: &'a [u8], span: Span) -> &'a [u8] {
    &bytes[span.start..span.end]
}

struct Rng {
    state: u64,
}

impl Rng {
    fn new(seed: u64) -> Rng {
        let s = if seed == 0 { 0x9e37_79b9_7f4a_7c15u64 } else { seed };
        Rng { state: s }
    }

    fn next_u64(&mut self) -> u64 {
        let mut x = self.state;
        x ^= x << 13;
        x ^= x >> 7;
        x ^= x << 17;
        self.state = x;
        x
    }

    fn range(&mut self, n: usize) -> usize {
        if n == 0 {
            return 0;
        }
        (self.next_u64() % (n as u64)) as usize
    }
}

fn parse_seed(text: &str) -> Option<u64> {
    if text.is_empty() {
        return None;
    }
    let bytes = text.as_bytes();
    if bytes.len() > 2 && bytes[0] == b'0' && (bytes[1] == b'x' || bytes[1] == b'X') {
        let mut acc: u64 = 0;
        let mut i = 2;
        while i < bytes.len() {
            let b = bytes[i];
            let d = if b >= b'0' && b <= b'9' {
                (b - b'0') as u64
            } else if b >= b'a' && b <= b'f' {
                (b - b'a' + 10) as u64
            } else if b >= b'A' && b <= b'F' {
                (b - b'A' + 10) as u64
            } else if b == b'_' {
                i += 1;
                continue;
            } else {
                return None;
            };
            acc = acc.wrapping_mul(16).wrapping_add(d);
            i += 1;
        }
        return Some(acc);
    }
    let mut acc: u64 = 0;
    let mut i = 0;
    while i < bytes.len() {
        let b = bytes[i];
        if b < b'0' || b > b'9' {
            return None;
        }
        acc = acc.wrapping_mul(10).wrapping_add((b - b'0') as u64);
        i += 1;
    }
    Some(acc)
}

fn oracle_lower(b: u8) -> u8 {
    if b >= b'A' && b <= b'Z' { b + 32 } else { b }
}

fn oracle_eq_ic(a: &[u8], b: &[u8]) -> bool {
    if a.len() != b.len() {
        return false;
    }
    let mut i = 0;
    while i < a.len() {
        if oracle_lower(a[i]) != oracle_lower(b[i]) {
            return false;
        }
        i += 1;
    }
    true
}

fn oracle_is_token_byte(b: u8) -> bool {
    if (b >= b'a' && b <= b'z') || (b >= b'A' && b <= b'Z') || (b >= b'0' && b <= b'9') {
        return true;
    }
    let extra = b"!#$%&'*+-.^_`|~";
    let mut i = 0;
    while i < extra.len() {
        if extra[i] == b {
            return true;
        }
        i += 1;
    }
    false
}

fn oracle_is_token_bytes(bytes: &[u8]) -> bool {
    if bytes.is_empty() {
        return false;
    }
    let mut i = 0;
    while i < bytes.len() {
        if !oracle_is_token_byte(bytes[i]) {
            return false;
        }
        i += 1;
    }
    true
}

fn oracle_is_header_value(bytes: &[u8]) -> bool {
    let mut i = 0;
    while i < bytes.len() {
        let b = bytes[i];
        if (b < 0x20 && b != b'\t') || b == 0x7f {
            return false;
        }
        i += 1;
    }
    true
}

fn oracle_classify_header(name: &[u8]) -> ResponseHeaderClass {
    if !oracle_is_token_bytes(name) {
        return ResponseHeaderClass::InvalidName;
    }
    let reserved: [&[u8]; 6] = [
        b"content-length",
        b"transfer-encoding",
        b"connection",
        b"upgrade",
        b"trailer",
        b"set-cookie",
    ];
    let mut i = 0;
    while i < reserved.len() {
        if oracle_eq_ic(name, reserved[i]) {
            return ResponseHeaderClass::Reserved;
        }
        i += 1;
    }
    ResponseHeaderClass::Allowed
}

fn oracle_decide_response_framing(
    status: u16,
    body_len: usize,
    head_only: bool,
    mode: ResponseMode,
) -> ResponseFraming {
    let is_fixed = mode == ResponseMode::Fixed;
    if status < 200 || status > 599 {
        ResponseFraming {
            status: 500,
            status_valid: false,
            emit_content_length: is_fixed,
            content_length: 0,
            emit_body: false,
        }
    } else if status == 204 || status == 304 {
        ResponseFraming {
            status,
            status_valid: true,
            emit_content_length: false,
            content_length: 0,
            emit_body: false,
        }
    } else if status == 205 {
        ResponseFraming {
            status: 205,
            status_valid: true,
            emit_content_length: is_fixed,
            content_length: 0,
            emit_body: false,
        }
    } else {
        ResponseFraming {
            status,
            status_valid: true,
            emit_content_length: is_fixed,
            content_length: if is_fixed { body_len } else { 0 },
            emit_body: !head_only,
        }
    }
}

fn oracle_find_head_end(buf: &[u8]) -> Option<usize> {
    if buf.len() < 4 {
        return None;
    }
    let mut i = 0;
    while i <= buf.len() - 4 {
        if buf[i] == b'\r' && buf[i + 1] == b'\n' && buf[i + 2] == b'\r' && buf[i + 3] == b'\n' {
            return Some(i + 4);
        }
        i += 1;
    }
    None
}

fn oracle_parse_decimal(bytes: &[u8]) -> Option<u64> {
    if bytes.is_empty() || bytes.len() > 15 {
        return None;
    }
    let mut val: u64 = 0;
    let mut i = 0;
    while i < bytes.len() {
        let b = bytes[i];
        if b < b'0' || b > b'9' {
            return None;
        }
        val = val * 10 + ((b - b'0') as u64);
        i += 1;
    }
    Some(val)
}

fn oracle_parse_request_line(bytes: &[u8], line: Span) -> Result<(usize, usize, usize, usize, u8), u16> {
    if line.start > line.end || line.end > bytes.len() {
        return Err(400);
    }
    let mut space_positions = Vec::new();
    let mut i = line.start;
    while i < line.end {
        if bytes[i] == b' ' {
            space_positions.push(i);
        }
        i += 1;
    }
    if space_positions.len() != 2 {
        return Err(400);
    }
    let s1 = space_positions[0];
    let s2 = space_positions[1];
    let method = &bytes[line.start..s1];
    let target = &bytes[s1 + 1..s2];
    let version = &bytes[s2 + 1..line.end];
    if !oracle_is_token_bytes(method) {
        return Err(400);
    }
    if target.is_empty() || target[0] != b'/' {
        return Err(400);
    }
    let mut ti = 0;
    while ti < target.len() {
        if target[ti] <= 0x20 || target[ti] == 0x7f {
            return Err(400);
        }
        ti += 1;
    }
    if oracle_eq_ic(version, b"HTTP/1.1") {
        Ok((line.start, s1, s1 + 1, s2, 1))
    } else if oracle_eq_ic(version, b"HTTP/1.0") {
        Ok((line.start, s1, s1 + 1, s2, 0))
    } else {
        Err(505)
    }
}

fn oracle_parse_header_line(bytes: &[u8], line: Span) -> Option<(usize, usize, usize, usize)> {
    if line.start > line.end || line.end > bytes.len() {
        return None;
    }
    let mut colon = line.start;
    while colon < line.end && bytes[colon] != b':' {
        colon += 1;
    }
    if colon == line.end {
        return None;
    }
    if !oracle_is_token_bytes(&bytes[line.start..colon]) {
        return None;
    }
    let mut vs = colon + 1;
    let mut ve = line.end;
    while vs < ve && (bytes[vs] == b' ' || bytes[vs] == b'\t') {
        vs += 1;
    }
    while ve > vs && (bytes[ve - 1] == b' ' || bytes[ve - 1] == b'\t') {
        ve -= 1;
    }
    if !oracle_is_header_value(&bytes[vs..ve]) {
        return None;
    }
    Some((line.start, colon, vs, ve))
}

fn oracle_parse_head(head: &[u8]) -> Result<(usize, usize, usize, usize, u8, Vec<(usize, usize, usize, usize)>), u16> {
    if head.len() > MAX_HEAD_BYTES {
        return Err(431);
    }
    let mut lines: Vec<Span> = Vec::new();
    let mut start = 0;
    let mut i = 0;
    while i < head.len() {
        if i + 1 < head.len() && head[i] == b'\r' && head[i + 1] == b'\n' {
            lines.push(Span { start, end: i });
            i += 2;
            start = i;
        } else {
            i += 1;
        }
    }
    if start < head.len() {
        lines.push(Span { start, end: head.len() });
    }
    if lines.is_empty() {
        return Err(400);
    }
    let rl = match oracle_parse_request_line(head, lines[0]) {
        Ok(v) => v,
        Err(st) => return Err(st),
    };
    let mut headers = Vec::new();
    let mut li = 1;
    while li < lines.len() {
        let sp = lines[li];
        if sp.end > sp.start {
            if headers.len() >= MAX_HEADERS {
                return Err(431);
            }
            match oracle_parse_header_line(head, sp) {
                Some(p) => headers.push(p),
                None => return Err(400),
            }
        }
        li += 1;
    }
    Ok((rl.0, rl.1, rl.2, rl.3, rl.4, headers))
}

fn oracle_fixed_length_fold(pairs: &[(&[u8], &[u8])], limit: u64) -> Result<u64, FixedLengthError> {
    let mut found: Option<u64> = None;
    let mut i = 0;
    while i < pairs.len() {
        let (name, value) = pairs[i];
        if oracle_eq_ic(name, b"transfer-encoding") {
            return Err(FixedLengthError::TransferEncodingNotSupported);
        }
        if oracle_eq_ic(name, b"content-length") {
            let n = match oracle_parse_decimal(value) {
                Some(v) => v,
                None => return Err(FixedLengthError::MalformedContentLength),
            };
            match found {
                Some(prev) => {
                    if prev != n {
                        return Err(FixedLengthError::ConflictingContentLength);
                    }
                }
                None => found = Some(n),
            }
        }
        i += 1;
    }
    let total = match found {
        Some(n) => n,
        None => 0,
    };
    if total > limit {
        Err(FixedLengthError::TooLarge)
    } else {
        Ok(total)
    }
}

fn check_parse_head_oracle(c: &mut Checks, name: &str, head: &[u8]) {
    let got = parse_head(head);
    let want = oracle_parse_head(head);
    match (got, want) {
        (Ok(g), Ok(w)) => {
            let mut same = g.line.method.start == w.0
                && g.line.method.end == w.1
                && g.line.target.start == w.2
                && g.line.target.end == w.3
                && g.line.minor == w.4
                && g.headers.len() == w.5.len();
            let mut i = 0;
            while same && i < g.headers.len() {
                let p = g.headers[i];
                let q = w.5[i];
                if p.key.start != q.0 || p.key.end != q.1 || p.value.start != q.2 || p.value.end != q.3 {
                    same = false;
                }
                i += 1;
            }
            c.truth(name, same);
        }
        (Err(gs), Err(ws)) => c.truth(name, gs == ws),
        _ => c.truth(name, false),
    }
}

fn check_fold_equivalence(c: &mut Checks, name: &str, pairs: &[(&[u8], &[u8])], limit: u64) {
    let mut head = Vec::new();
    let mut spans = Vec::new();
    let mut fold = FixedLengthFold::new();
    let mut fold_res: Option<FixedLengthError> = None;
    let mut i = 0;
    while i < pairs.len() {
        let (k, v) = pairs[i];
        let ks = head.len();
        head.extend_from_slice(k);
        let ke = head.len();
        head.extend_from_slice(b": ");
        let vs = head.len();
        head.extend_from_slice(v);
        let ve = head.len();
        head.extend_from_slice(b"\r\n");
        spans.push(Pair {
            key: Span { start: ks, end: ke },
            value: Span { start: vs, end: ve },
        });
        if fold_res.is_none() {
            match fold.step(k, v) {
                Ok(next) => fold = next,
                Err(err) => fold_res = Some(err),
            }
        }
        i += 1;
    }
    let fold_final = match fold_res {
        Some(err) => Err(err),
        None => fold.finish(limit),
    };
    let oracle_final = oracle_fixed_length_fold(pairs, limit);
    let fold_status = match fold_final {
        Ok(n) => Ok(n),
        Err(err) => Err(err.status()),
    };
    let fbl = fixed_body_length(head.as_slice(), spans.as_slice(), limit);
    c.truth(name, fold_final == oracle_final && fbl == fold_status);
}

fn random_case_flip(rng: &mut Rng, src: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(src.len());
    let mut i = 0;
    while i < src.len() {
        let b = src[i];
        if b >= b'a' && b <= b'z' && rng.range(2) == 1 {
            out.push(b - 32);
        } else if b >= b'A' && b <= b'Z' && rng.range(2) == 1 {
            out.push(b + 32);
        } else {
            out.push(b);
        }
        i += 1;
    }
    out
}

fn oracle_find_head_end_bounded(buf: &[u8], limit: usize) -> HeadScanStatus {
    match oracle_find_head_end(buf) {
        Some(end) => {
            if end <= limit {
                HeadScanStatus::Found(end)
            } else {
                HeadScanStatus::TooLarge
            }
        }
        None => {
            if buf.len() > limit {
                HeadScanStatus::TooLarge
            } else {
                HeadScanStatus::Pending
            }
        }
    }
}

fn check_scanner_fixed_chunk(c: &mut Checks, name: &str, buf: &[u8], limit: usize, chunk_size: usize) {
    let want = oracle_find_head_end_bounded(buf, limit);
    let mut scanner = HeadScanner::new(limit);
    c.truth(name, scanner.limit() == limit && scanner.scanned() == 0 && scanner.status() == HeadScanStatus::Pending);
    let mut acc = Vec::with_capacity(buf.len());
    let mut pos = 0;
    while pos < buf.len() {
        let end = if pos + chunk_size < buf.len() { pos + chunk_size } else { buf.len() };
        acc.extend_from_slice(&buf[pos..end]);
        let prev_status = scanner.status();
        let prev_scanned = scanner.scanned();
        let got = scanner.advance(acc.as_slice());
        let expected_step = oracle_find_head_end_bounded(acc.as_slice(), limit);
        c.truth(name, got == expected_step);
        c.truth(name, scanner.status() == got);
        if got == HeadScanStatus::Pending {
            c.truth(name, scanner.scanned() == acc.len());
        } else if prev_status != HeadScanStatus::Pending {
            c.truth(name, scanner.scanned() == prev_scanned);
        }
        pos = end;
    }
    c.truth(name, scanner.status() == want);
    // Calling advance again after completion or failure must be idempotent.
    if want != HeadScanStatus::Pending {
        let saved_scanned = scanner.scanned();
        let mut extra = acc;
        extra.extend_from_slice(b"\r\n\r\nextra");
        let again = scanner.advance(extra.as_slice());
        c.truth(name, again == want);
        c.truth(name, scanner.scanned() == saved_scanned);
    }
}

fn run_fast_oracles(c: &mut Checks) {
    // 1. M4 find_head_end oracle across curated buffers and all split boundaries.
    let split_bufs: [&[u8]; 5] = [
        b"",
        b"\r\n\r",
        b"\r\n\r\n",
        b"GET / HTTP/1.1\r\nHost: a\r\n\r\n",
        b"POST /x HTTP/1.1\r\nContent-Length: 4\r\n\r\nbodyGET /2 HTTP/1.1\r\n\r\n",
    ];
    let mut bi = 0;
    while bi < split_bufs.len() {
        let buf = split_bufs[bi];
        let want = oracle_find_head_end(buf);
        c.truth("oracle find_head_end full", find_head_end(buf) == want);
        let mut s = 0;
        while s <= buf.len() {
            let left = &buf[..s];
            let right = &buf[s..];
            let got = match find_head_end(left) {
                Some(idx) => Some(idx),
                None => {
                    let mut combined = Vec::with_capacity(buf.len());
                    combined.extend_from_slice(left);
                    combined.extend_from_slice(right);
                    find_head_end(combined.as_slice())
                }
            };
            c.truth("oracle find_head_end split", got == want);
            s += 1;
        }
        bi += 1;
    }

    // 1b. Reserve Slice 8: HeadScanner & find_head_end_bounded checks.
    let mut ov: usize = 0;
    while ov <= 10 {
        let got = head_scan_overlap_start(ov);
        let want = if ov >= 3 { ov - 3 } else { 0 };
        c.truth("s8 head_scan_overlap_start", got == want && got <= ov && ov <= got + 3);
        ov += 1;
    }
    c.truth("s8 overlap large", head_scan_overlap_start(16384) == 16381);
    c.truth("s8 from_offset start > len", find_head_end_from_offset(b"GET /\r\n\r\n", 100, 64) == HeadScanStatus::Pending);
    c.truth("s8 from_offset start == MAX", find_head_end_from_offset(b"GET /\r\n\r\n", usize::MAX, 64) == HeadScanStatus::Pending);
    c.truth("s8 from_offset start > len over limit", find_head_end_from_offset(b"GET /\r\n\r\n", 100, 4) == HeadScanStatus::TooLarge);

    // 4-way split across every byte of `\r\n\r\n` with trailing body bytes.
    let s8_chunks: [&[u8]; 4] = [b"GET / HTTP/1.1\r", b"\n", b"\r", b"\nbody"];
    let mut s8_acc = Vec::new();
    let mut s8_scan = HeadScanner::new(64);
    let mut s8_i = 0;
    while s8_i < s8_chunks.len() {
        s8_acc.extend_from_slice(s8_chunks[s8_i]);
        let st = s8_scan.advance(s8_acc.as_slice());
        if s8_i < 3 {
            c.truth("s8 4way pending", st == HeadScanStatus::Pending);
        } else {
            c.truth("s8 4way found 18", st == HeadScanStatus::Found(18));
        }
        s8_i += 1;
    }
    // Exact limit precedence: end == 18 == limit < buf.len() == 22 -> Found(18).
    let s8_full = b"GET / HTTP/1.1\r\n\r\nbody";
    c.truth("s8 exact limit with body", find_head_end_bounded(s8_full, 18) == HeadScanStatus::Found(18));
    c.truth("s8 delimiter at limit+1", find_head_end_bounded(s8_full, 17) == HeadScanStatus::TooLarge);
    c.truth("s8 no delim exact limit", find_head_end_bounded(b"GET / HTTP/1.1\r", 15) == HeadScanStatus::Pending);
    c.truth("s8 no delim over limit", find_head_end_bounded(b"GET / HTTP/1.1\r", 14) == HeadScanStatus::TooLarge);
    c.truth("s8 min delim exact limit 4", find_head_end_bounded(b"\r\n\r\nxyz", 4) == HeadScanStatus::Found(4));
    c.truth("s8 min delim limit 3", find_head_end_bounded(b"\r\n\r\nxyz", 3) == HeadScanStatus::TooLarge);
    c.truth("s8 empty limit 0", find_head_end_bounded(b"", 0) == HeadScanStatus::Pending);
    c.truth("s8 1-byte limit 0", find_head_end_bounded(b"G", 0) == HeadScanStatus::TooLarge);

    // Specific splits `\r|\n\r\n` and `\r\n\r|\n` (the latter directly catches backing up 2 bytes instead of 3).
    let mut s8_two = Vec::new();
    let mut s8_sc2 = HeadScanner::new(64);
    s8_two.extend_from_slice(b"GET / HTTP/1.1\r");
    c.truth("s8 r|nrn p1", s8_sc2.advance(s8_two.as_slice()) == HeadScanStatus::Pending);
    c.truth("s8 r|nrn scanned 15", s8_sc2.scanned() == 15);
    s8_two.extend_from_slice(b"\n\r\n");
    c.truth("s8 r|nrn p2", s8_sc2.advance(s8_two.as_slice()) == HeadScanStatus::Found(18));

    let mut s8_three = Vec::new();
    let mut s8_sc3 = HeadScanner::new(64);
    s8_three.extend_from_slice(b"GET / HTTP/1.1\r\n\r");
    c.truth("s8 rnr|n p1", s8_sc3.advance(s8_three.as_slice()) == HeadScanStatus::Pending);
    c.truth("s8 rnr|n scanned 17", s8_sc3.scanned() == 17);
    s8_three.extend_from_slice(b"\n");
    c.truth("s8 rnr|n p2", s8_sc3.advance(s8_three.as_slice()) == HeadScanStatus::Found(18));

    // Fixed chunk sizes 1, 2, 3, 4 across curated buffers and limits.
    let s8_limits: [usize; 6] = [0, 3, 4, 17, 18, 64];
    let mut s8_bi = 0;
    while s8_bi < split_bufs.len() {
        let buf = split_bufs[s8_bi];
        let mut s8_li = 0;
        while s8_li < s8_limits.len() {
            let lim = s8_limits[s8_li];
            let mut cs = 1;
            while cs <= 4 {
                check_scanner_fixed_chunk(c, "s8 fixed chunk", buf, lim, cs);
                cs += 1;
            }
            s8_li += 1;
        }
        // All 3-way splits on curated buffers.
        let mut a = 0;
        while a <= buf.len() {
            let mut b = a;
            while b <= buf.len() {
                let mut sc = HeadScanner::new(18);
                let mut acc = Vec::with_capacity(buf.len());
                acc.extend_from_slice(&buf[..a]);
                let s1 = sc.advance(acc.as_slice());
                c.truth("s8 3way s1", s1 == oracle_find_head_end_bounded(acc.as_slice(), 18));
                acc.extend_from_slice(&buf[a..b]);
                let s2 = sc.advance(acc.as_slice());
                c.truth("s8 3way s2", s2 == oracle_find_head_end_bounded(acc.as_slice(), 18));
                acc.extend_from_slice(&buf[b..]);
                let s3 = sc.advance(acc.as_slice());
                c.truth("s8 3way s3", s3 == oracle_find_head_end_bounded(buf, 18));
                b += 1;
            }
            a += 1;
        }
        s8_bi += 1;
    }

    // 1c. Slice 4: HeadScanner terminal absorption, empty-chunk idempotence, and reset.
    let mut s4_found = HeadScanner::new(64);
    let s4_head = b"GET / HTTP/1.1\r\n\r\n";
    c.truth("s4 found init", s4_found.advance(s4_head) == HeadScanStatus::Found(18));
    let s4_found_snap = s4_found;
    let s4_other_bufs: [&[u8]; 4] = [
        b"",
        b"\r\n\r\n",
        b"POST /x HTTP/1.1\r\n\r\nbody",
        b"GET / HTTP/1.1\r\n\r\nGET /2 HTTP/1.1\r\n\r\n",
    ];
    let mut s4_i = 0;
    while s4_i < s4_other_bufs.len() {
        let st = s4_found.advance(s4_other_bufs[s4_i]);
        c.truth("s4 found absorbs subsequent", st == HeadScanStatus::Found(18) && s4_found == s4_found_snap);
        s4_i += 1;
    }

    let mut s4_tl = HeadScanner::new(14);
    c.truth("s4 toolarge init", s4_tl.advance(b"GET / HTTP/1.1\r") == HeadScanStatus::TooLarge);
    let s4_tl_snap = s4_tl;
    let mut s4_j = 0;
    while s4_j < s4_other_bufs.len() {
        let st = s4_tl.advance(s4_other_bufs[s4_j]);
        c.truth("s4 toolarge absorbs subsequent", st == HeadScanStatus::TooLarge && s4_tl == s4_tl_snap);
        s4_j += 1;
    }

    // Empty-chunk idempotence while Pending.
    let mut s4_emp = HeadScanner::new(64);
    let mut s4_emp_buf = Vec::new();
    c.truth("s4 empty chunk on empty", s4_emp.advance(s4_emp_buf.as_slice()) == HeadScanStatus::Pending && s4_emp.scanned() == 0);
    s4_emp_buf.extend_from_slice(b"GET / HTTP/1.1\r");
    c.truth("s4 empty chunk pre", s4_emp.advance(s4_emp_buf.as_slice()) == HeadScanStatus::Pending && s4_emp.scanned() == 15);
    let s4_emp_snap = s4_emp;
    let mut s4_k = 0;
    while s4_k < 3 {
        c.truth("s4 empty chunk idempotent", s4_emp.advance(s4_emp_buf.as_slice()) == HeadScanStatus::Pending && s4_emp == s4_emp_snap);
        s4_k += 1;
    }
    s4_emp_buf.extend_from_slice(b"\n\r\nbody");
    c.truth("s4 empty chunk finishes", s4_emp.advance(s4_emp_buf.as_slice()) == HeadScanStatus::Found(18));

    // Buffer reset via fresh HeadScanner::new ignores prior buffer state.
    let mut s4_reset = HeadScanner::new(64);
    let mut s4_rbuf = Vec::new();
    s4_rbuf.extend_from_slice(b"POST /first HTTP/1.1\r\n\r\n");
    c.truth("s4 reset prior found", s4_reset.advance(s4_rbuf.as_slice()) == HeadScanStatus::Found(24));
    s4_reset = HeadScanner::new(64);
    s4_rbuf.clear();
    c.truth("s4 reset fresh state", s4_reset.status() == HeadScanStatus::Pending && s4_reset.scanned() == 0 && s4_reset.limit() == 64);
    s4_rbuf.extend_from_slice(b"GET /a\r\n\r\n");
    c.truth("s4 reset second found", s4_reset.advance(s4_rbuf.as_slice()) == HeadScanStatus::Found(10));

    // 2. M1-M3 parse_request_line, parse_header_line, parse_head oracle parity.
    let rl_cases: [&[u8]; 12] = [
        b"GET / HTTP/1.1",
        b"POST /a/b?c=1 HTTP/1.0",
        b"HEAD /x hTtP/1.1",
        b"GET / HTTP/2.0",
        b"GET bad HTTP/2.0",
        b"B@D / HTTP/2.0",
        b"GET /  HTTP/1.1",
        b"GET /",
        b"GET /\x7f HTTP/1.1",
        b"GET /\t HTTP/1.1",
        b"",
        b"PUT /\x80\xff HTTP/1.0",
    ];
    let mut rli = 0;
    while rli < rl_cases.len() {
        let line = rl_cases[rli];
        let sp = Span { start: 0, end: line.len() };
        let ok = match (parse_request_line(line, sp), oracle_parse_request_line(line, sp)) {
            (Ok(g), Ok(w)) => {
                g.method.start == w.0 && g.method.end == w.1 && g.target.start == w.2 && g.target.end == w.3 && g.minor == w.4
            }
            (Err(gs), Err(ws)) => gs == ws,
            _ => false,
        };
        c.truth("oracle parse_request_line", ok);
        rli += 1;
    }

    let hl_cases: [&[u8]; 12] = [
        b"Host: example.com",
        b"X-Pad: \t a \t b \t ",
        b"X-Empty:",
        b"X-All-Ows:  \t ",
        b"X-Col: a:b:c",
        b"NoColon",
        b": noval",
        b"Bad Name: v",
        b"X-Bad: a\rb",
        b"X-Bad: a\nb",
        b"X-Bad: a\x7fb",
        b"X-Obs: \x80\xff",
    ];
    let mut hli = 0;
    while hli < hl_cases.len() {
        let line = hl_cases[hli];
        let sp = Span { start: 0, end: line.len() };
        let ok = match (parse_header_line(line, sp), oracle_parse_header_line(line, sp)) {
            (Some(g), Some(w)) => g.key.start == w.0 && g.key.end == w.1 && g.value.start == w.2 && g.value.end == w.3,
            (None, None) => true,
            _ => false,
        };
        c.truth("oracle parse_header_line", ok);
        hli += 1;
    }

    let ph_cases: [&[u8]; 8] = [
        b"",
        b"\r\n\r\n",
        b"GET / HTTP/1.1\r\n\r\n",
        b"GET / HTTP/1.1\r\nHost: x\r\nX-A:  1 \t\r\n\r\n",
        b"GET / HTTP/2.0\r\nbad\r\n\r\n",
        b"GET / HTTP/1.1\r\nX-Bad: \r\n\r\n",
        b"GET / HTTP/1.1\r\nBad Header\r\n\r\n",
        b"GET / HTTP/1.0\r\nHost: a\r\nX: \x80\r\n\r\n",
    ];
    let mut phi = 0;
    while phi < ph_cases.len() {
        check_parse_head_oracle(c, "oracle parse_head", ph_cases[phi]);
        phi += 1;
    }

    // 3. M5 fixed_body_length == FixedLengthFold == oracle_fixed_length_fold.
    check_fold_equivalence(c, "oracle fold absent", &[(b"Host", b"localhost")], 0);
    check_fold_equivalence(c, "oracle fold single", &[(b"Content-Length", b"5")], 5);
    check_fold_equivalence(c, "oracle fold over", &[(b"Content-Length", b"6")], 5);
    check_fold_equivalence(c, "oracle fold dup numeric", &[(b"Content-Length", b"05"), (b"content-length", b"5")], 5);
    check_fold_equivalence(c, "oracle fold conflict", &[(b"Content-Length", b"5"), (b"Content-Length", b"6")], 100);
    check_fold_equivalence(c, "oracle fold te", &[(b"Transfer-Encoding", b"chunked")], 100);
    check_fold_equivalence(c, "oracle fold te before bad cl", &[(b"tRaNsFeR-eNcOdInG", b"chunked"), (b"Content-Length", b"abc")], 100);
    check_fold_equivalence(c, "oracle fold bad cl before te", &[(b"Content-Length", b"abc"), (b"Transfer-Encoding", b"chunked")], 100);
    check_fold_equivalence(c, "oracle fold over cl before te", &[(b"Content-Length", b"50"), (b"Transfer-Encoding", b"chunked")], 10);
    check_fold_equivalence(c, "oracle fold 15 digits ok", &[(b"Content-Length", b"999999999999999")], 999999999999999);
    check_fold_equivalence(c, "oracle fold 16 digits bad", &[(b"Content-Length", b"1234567890123456")], 9999999999999999);

    // 4. decide_response_framing oracle across 0..=610 + 999 + 1000 x {Fixed, Stream} x {false, true}.
    let mut st: u16 = 0;
    loop {
        let modes = [ResponseMode::Fixed, ResponseMode::Stream];
        let mut mi = 0;
        while mi < modes.len() {
            let heads = [false, true];
            let mut hi = 0;
            while hi < heads.len() {
                let got = decide_response_framing(st, 42, heads[hi], modes[mi]);
                let want = oracle_decide_response_framing(st, 42, heads[hi], modes[mi]);
                c.truth("oracle decide_response_framing", got == want);
                hi += 1;
            }
            mi += 1;
        }
        if st <= 609 {
            st += 1;
        } else if st == 610 {
            st = 999;
        } else if st == 999 {
            st = 1000;
        } else {
            break;
        }
    }

    // 5. All 256 byte values for is_token_byte, single-byte classify_response_header_name, HeaderValue::new.
    let mut b_val: u16 = 0;
    while b_val <= 255 {
        let b = b_val as u8;
        let single = [b];
        c.truth("oracle is_token_byte 0..=255", is_token_byte(b) == oracle_is_token_byte(b));
        c.truth(
            "oracle classify single byte 0..=255",
            classify_response_header_name(&single) == oracle_classify_header(&single),
        );
        c.truth(
            "oracle HeaderValue single byte 0..=255",
            HeaderValue::new(&single).is_some() == oracle_is_header_value(&single),
        );
        b_val += 1;
    }

    // 6. Reserved headers in mixed case + near-misses.
    let reserved_base: [&[u8]; 6] = [
        b"content-length",
        b"transfer-encoding",
        b"connection",
        b"upgrade",
        b"trailer",
        b"set-cookie",
    ];
    let mut rng = Rng::new(0x1234_5678_9abc_def0u64);
    let mut rbi = 0;
    while rbi < reserved_base.len() {
        let base = reserved_base[rbi];
        let mut p = 0;
        while p < 8 {
            let mixed = random_case_flip(&mut rng, base);
            c.truth(
                "oracle classify reserved mixed-case",
                classify_response_header_name(mixed.as_slice()) == ResponseHeaderClass::Reserved,
            );
            p += 1;
        }
        let mut near = base.to_vec();
        near.push(b'x');
        c.truth(
            "oracle classify reserved near-miss",
            classify_response_header_name(near.as_slice()) == ResponseHeaderClass::Allowed,
        );
        rbi += 1;
    }

    // 7. Wire invariant for extra header lines (valid token + clean HeaderValue round-trips through parse_header_line).
    let extra_pairs: [(&[u8], &[u8]); 5] = [
        (b"X-Cascabel-Stale", b"1"),
        (b"Retry-After", b"30"),
        (b"Strict-Transport-Security", b"max-age=63072000"),
        (b"X-Tab", b"a\tb"),
        (b"X-Empty", b""),
    ];
    let mut ei = 0;
    while ei < extra_pairs.len() {
        let (name, val) = extra_pairs[ei];
        c.truth("extra allowed class", classify_response_header_name(name) == ResponseHeaderClass::Allowed);
        match HeaderValue::new(val) {
            Some(hv) => {
                let mut line = Vec::new();
                line.extend_from_slice(name);
                line.extend_from_slice(b": ");
                line.extend_from_slice(hv.as_bytes());
                line.extend_from_slice(b"\r\n");
                let body = &line[..line.len() - 2];
                match parse_header_line(body, Span { start: 0, end: body.len() }) {
                    Some(p) => {
                        c.bytes("extra roundtrip name", span_bytes(body, p.key), name);
                        c.bytes("extra roundtrip val", span_bytes(body, p.value), val);
                    }
                    None => c.truth("extra roundtrip parse", false),
                }
            }
            None => c.truth("extra HeaderValue::new", false),
        }
        ei += 1;
    }
}

fn run_exhaustive_oracles(c: &mut Checks, seed: u64) {
    let mut rng = Rng::new(seed);

    // 1. Seeded find_head_end across all 2-way splits of 200 random buffers.
    let alphabet_head = b"\r\n\r\nGET / HTTP/1.1\r\nX: a";
    let mut i = 0;
    while i < 200 {
        let len = rng.range(48);
        let mut buf = Vec::with_capacity(len);
        let mut j = 0;
        while j < len {
            let pick = rng.range(10);
            if pick < 3 {
                buf.push(b'\r');
            } else if pick < 6 {
                buf.push(b'\n');
            } else {
                buf.push(alphabet_head[rng.range(alphabet_head.len())]);
            }
            j += 1;
        }
        let want = oracle_find_head_end(buf.as_slice());
        c.truth("exh find_head_end full", find_head_end(buf.as_slice()) == want);
        let mut s = 0;
        while s <= buf.len() {
            let left = &buf[..s];
            let right = &buf[s..];
            let got = match find_head_end(left) {
                Some(idx) => Some(idx),
                None => {
                    let mut acc = Vec::with_capacity(buf.len());
                    acc.extend_from_slice(left);
                    acc.extend_from_slice(right);
                    find_head_end(acc.as_slice())
                }
            };
            c.truth("exh find_head_end split", got == want);
            s += 1;
        }
        i += 1;
    }

    // 2. Seeded parse_request_line oracle (500 random inputs).
    let rl_pool: [&[u8]; 9] = [b"GET", b"POST", b"B@D", b"", b"/", b"/a?b=1", b"bad", b"/\x7f", b"HTTP/1.1"];
    let ver_pool: [&[u8]; 5] = [b"HTTP/1.1", b"hTtP/1.0", b"HTTP/2.0", b"HTTP/1.2", b""];
    let mut rli = 0;
    while rli < 500 {
        let mut line = Vec::new();
        if rng.range(5) == 0 {
            let len = rng.range(24);
            let mut j = 0;
            while j < len {
                let kind = rng.range(6);
                if kind == 0 {
                    line.push(b' ');
                } else if kind == 1 {
                    line.push(b'/');
                } else if kind == 2 {
                    line.push((rng.range(33)) as u8);
                } else if kind == 3 {
                    line.push(0x7f);
                } else {
                    line.push(b'A' + (rng.range(26) as u8));
                }
                j += 1;
            }
        } else {
            line.extend_from_slice(rl_pool[rng.range(rl_pool.len())]);
            let sp1 = rng.range(3);
            let mut s = 0;
            while s < sp1 {
                line.push(b' ');
                s += 1;
            }
            line.extend_from_slice(rl_pool[rng.range(rl_pool.len())]);
            line.push(b' ');
            line.extend_from_slice(ver_pool[rng.range(ver_pool.len())]);
            if rng.range(8) == 0 {
                line.push(b' ');
            }
        }
        let sp = Span { start: 0, end: line.len() };
        let ok = match (parse_request_line(line.as_slice(), sp), oracle_parse_request_line(line.as_slice(), sp)) {
            (Ok(g), Ok(w)) => {
                g.method.start == w.0 && g.method.end == w.1 && g.target.start == w.2 && g.target.end == w.3 && g.minor == w.4
            }
            (Err(gs), Err(ws)) => gs == ws,
            _ => false,
        };
        c.truth("exh parse_request_line", ok);
        rli += 1;
    }

    // 3. Seeded parse_header_line oracle (500 random inputs).
    let mut hli = 0;
    while hli < 500 {
        let len = rng.range(32);
        let mut line = Vec::with_capacity(len);
        let mut j = 0;
        while j < len {
            let pick = rng.range(12);
            if pick == 0 {
                line.push(b':');
            } else if pick == 1 {
                line.push(b' ');
            } else if pick == 2 {
                line.push(b'\t');
            } else if pick == 3 {
                line.push(b'\r');
            } else if pick == 4 {
                line.push(b'\n');
            } else if pick == 5 {
                line.push(0x7f);
            } else if pick == 6 {
                line.push(0x80 + (rng.range(128) as u8));
            } else if pick == 7 {
                line.push(rng.range(32) as u8);
            } else {
                line.push(0x21 + (rng.range(94) as u8));
            }
            j += 1;
        }
        let sp = Span { start: 0, end: line.len() };
        let ok = match (parse_header_line(line.as_slice(), sp), oracle_parse_header_line(line.as_slice(), sp)) {
            (Some(g), Some(w)) => g.key.start == w.0 && g.key.end == w.1 && g.value.start == w.2 && g.value.end == w.3,
            (None, None) => true,
            _ => false,
        };
        c.truth("exh parse_header_line", ok);
        hli += 1;
    }

    // 4. Seeded parse_head oracle (200 random multi-line heads, including near-100 header counts).
    let mut phi = 0;
    while phi < 200 {
        let mut head = Vec::new();
        let rl_choice = rng.range(5);
        if rl_choice == 0 {
            head.extend_from_slice(b"GET / HTTP/2.0\r\n");
        } else if rl_choice == 1 {
            head.extend_from_slice(b"BAD\r\n");
        } else if rl_choice == 2 {
            head.extend_from_slice(b"POST /x HTTP/1.0\r\n");
        } else {
            head.extend_from_slice(b"GET /x HTTP/1.1\r\n");
        }
        let n_hdr = if phi < 20 { 98 + rng.range(5) } else { rng.range(12) };
        let mut hi = 0;
        while hi < n_hdr {
            let kind = rng.range(8);
            if kind == 0 {
                head.extend_from_slice(b"\r\n");
            } else if kind == 1 && phi >= 20 {
                head.extend_from_slice(b"bad header\r\n");
            } else {
                head.extend_from_slice(b"X-H: v\r\n");
            }
            hi += 1;
        }
        head.extend_from_slice(b"\r\n");
        check_parse_head_oracle(c, "exh parse_head", head.as_slice());
        phi += 1;
    }

    // 5. Seeded FixedLengthFold == fixed_body_length == oracle across 600 randomized multi-header inputs.
    let cl_vals: [&[u8]; 12] = [
        b"0", b"00", b"5", b"05", b"6", b"10", b"", b"abc", b"+5", b"5, 5",
        b"999999999999999", b"1234567890123456",
    ];
    let limits: [u64; 6] = [0, 4, 5, 10, 100, 999999999999999];
    let mut fi = 0;
    while fi < 600 {
        let count = rng.range(6);
        let mut owned_k: Vec<Vec<u8>> = Vec::with_capacity(count);
        let mut owned_v: Vec<Vec<u8>> = Vec::with_capacity(count);
        let mut j = 0;
        while j < count {
            let kind = rng.range(6);
            if kind < 3 {
                owned_k.push(random_case_flip(&mut rng, b"content-length"));
                owned_v.push(cl_vals[rng.range(cl_vals.len())].to_vec());
            } else if kind == 3 {
                owned_k.push(random_case_flip(&mut rng, b"transfer-encoding"));
                owned_v.push(b"chunked".to_vec());
            } else {
                owned_k.push(b"Host".to_vec());
                owned_v.push(b"localhost".to_vec());
            }
            j += 1;
        }
        let mut refs: Vec<(&[u8], &[u8])> = Vec::with_capacity(count);
        let mut ri = 0;
        while ri < count {
            refs.push((owned_k[ri].as_slice(), owned_v[ri].as_slice()));
            ri += 1;
        }
        let limit = limits[rng.range(limits.len())];
        check_fold_equivalence(c, "exh fold equivalence", refs.as_slice(), limit);
        fi += 1;
    }

    // 6. Exhaustive decide_response_framing across all statuses 0..=1024 x {Fixed, Stream} x {false, true} x {0, 1, 42}.
    let body_lens: [usize; 3] = [0, 1, 42];
    let mut st: u16 = 0;
    while st <= 1024 {
        let mut bli = 0;
        while bli < body_lens.len() {
            let bl = body_lens[bli];
            let f_get = decide_response_framing(st, bl, false, ResponseMode::Fixed);
            let f_head = decide_response_framing(st, bl, true, ResponseMode::Fixed);
            let s_get = decide_response_framing(st, bl, false, ResponseMode::Stream);
            let s_head = decide_response_framing(st, bl, true, ResponseMode::Stream);
            c.truth("exh rf fixed get", f_get == oracle_decide_response_framing(st, bl, false, ResponseMode::Fixed));
            c.truth("exh rf fixed head", f_head == oracle_decide_response_framing(st, bl, true, ResponseMode::Fixed));
            c.truth("exh rf stream get", s_get == oracle_decide_response_framing(st, bl, false, ResponseMode::Stream));
            c.truth("exh rf stream head", s_head == oracle_decide_response_framing(st, bl, true, ResponseMode::Stream));
            bli += 1;
        }
        st += 1;
    }

    // 7. Seeded classify_response_header_name fuzz (500 random names).
    let mut ci = 0;
    while ci < 500 {
        let len = rng.range(24);
        let mut name = Vec::with_capacity(len);
        let mut j = 0;
        while j < len {
            let pick = rng.range(8);
            if pick == 0 {
                name.push(b' ');
            } else if pick == 1 {
                name.push(b':');
            } else if pick == 2 {
                name.push(b'-');
            } else {
                name.push(rng.range(256) as u8);
            }
            j += 1;
        }
        c.truth(
            "exh classify random name",
            classify_response_header_name(name.as_slice()) == oracle_classify_header(name.as_slice()),
        );
        ci += 1;
    }

    // 7. Reserve Slice 8: seeded random chunk partitions for HeadScanner.
    let mut s8i = 0;
    while s8i < 120 {
        let len = rng.range(48);
        let mut buf = Vec::with_capacity(len);
        let mut j = 0;
        while j < len {
            let pick = rng.range(10);
            if pick < 3 {
                buf.push(b'\r');
            } else if pick < 6 {
                buf.push(b'\n');
            } else {
                buf.push(alphabet_head[rng.range(alphabet_head.len())]);
            }
            j += 1;
        }
        let lim = rng.range(len + 6);
        let want = oracle_find_head_end_bounded(buf.as_slice(), lim);
        c.truth("exh s8 bounded full", find_head_end_bounded(buf.as_slice(), lim) == want);

        // Random multi-chunk partition (chunk sizes in 0..=7).
        let mut p = 0;
        let mut rep = 0;
        while rep < 4 {
            let mut sc = HeadScanner::new(lim);
            let mut acc = Vec::with_capacity(len);
            p = 0;
            while p < len {
                let step = rng.range(8);
                let next = if p + step < len { p + step } else { len };
                acc.extend_from_slice(&buf[p..next]);
                let got = sc.advance(acc.as_slice());
                let exp = oracle_find_head_end_bounded(acc.as_slice(), lim);
                c.truth("exh s8 chunk step", got == exp);
                p = next;
                if step == 0 && p < len {
                    // Ensure progress after testing an empty chunk.
                    acc.push(buf[p]);
                    let got2 = sc.advance(acc.as_slice());
                    let exp2 = oracle_find_head_end_bounded(acc.as_slice(), lim);
                    c.truth("exh s8 chunk after empty", got2 == exp2);
                    p += 1;
                }
            }
            c.truth("exh s8 chunk final", sc.status() == want);
            rep += 1;
        }
        s8i += 1;
    }
}

fn main() {
    let args: Vec<String> = std::env::args().collect();
    let mut exhaustive = false;
    let mut seed: u64 = 0xC45C_AB31_0006_5EEDu64;
    let mut ai = 1;
    while ai < args.len() {
        if args[ai] == "--exhaustive" {
            exhaustive = true;
        } else if args[ai] == "--seed" {
            if ai + 1 >= args.len() {
                std::println!("missing value for --seed");
                std::process::exit(2);
            }
            match parse_seed(args[ai + 1].as_str()) {
                Some(v) => seed = v,
                None => {
                    std::println!("invalid --seed value: {}", args[ai + 1]);
                    std::process::exit(2);
                }
            }
            ai += 1;
        } else {
            std::println!("unknown argument: {}", args[ai]);
            std::process::exit(2);
        }
        ai += 1;
    }

    let mut c = Checks { run: 0, failed: 0 };

    // Escaping.
    c.bytes("escape_text", escape_text(b"a<b>&c\"'").as_slice(), b"a&lt;b&gt;&amp;c\"'");
    c.bytes("escape_attribute", escape_attribute(b"a<b>&c\"'").as_slice(), b"a&lt;b&gt;&amp;c&quot;&#39;");
    let mut out = Vec::new();
    push_json_string(&mut out, b"q\"\\\n\r\t<\x01\x7f");
    c.bytes("push_json_string", out.as_slice(), b"\"q\\\"\\\\\\n\\r\\t\\u003C\\u0001\\u007F\"");

    // One submitted name, three destinations. Preserve the original data.
    let name = b"O'Brien & \"Co\"";
    c.bytes("name as HTML text", escape_text(name).as_slice(), b"O'Brien &amp; \"Co\"");
    c.bytes("name as an attribute", escape_attribute(name).as_slice(), b"O&#39;Brien &amp; &quot;Co&quot;");
    let mut json_name = Vec::new();
    push_json_string(&mut json_name, name);
    c.bytes("name as JSON", json_name.as_slice(), b"\"O'Brien \\u0026 \\\"Co\\\"\"");
    c.bytes("text expansion reaches five bytes per input byte",
            escape_text(b"&&").as_slice(), b"&amp;&amp;");

    // Names and tags.
    c.truth("is_valid_name ok", is_valid_name(b"data-x_1:a.b"));
    c.truth("is_valid_name empty", !is_valid_name(b""));
    c.truth("is_valid_name space", !is_valid_name(b"a b"));
    let mut tag = Vec::new();
    c.truth("push_start_tag_open bad", !push_start_tag_open(&mut tag, b"a>"));
    c.bytes("push_start_tag_open bad appends nothing", tag.as_slice(), b"");
    c.truth("push_attribute", push_attribute(&mut tag, b"title", b"x\"y"));
    c.truth("push_flag", push_flag(&mut tag, b"hidden"));
    c.truth("push_end_tag", push_end_tag(&mut tag, b"p"));
    c.bytes("attribute bytes", tag.as_slice(), b" title=\"x&quot;y\" hidden</p>");

    // Bytes and numbers.
    c.truth("bytes_equal", bytes_equal(b"abc", b"abc") && !bytes_equal(b"abc", b"abd") && !bytes_equal(b"ab", b"abc"));
    c.truth("span_equals_ignore_case", span_equals_ignore_case(b"xHtTp/1.1", Span { start: 1, end: 9 }, b"HTTP/1.1"));
    c.truth("span_equals_ignore_case out of bounds", !span_equals_ignore_case(b"ab", Span { start: 1, end: 5 }, b"b"));
    c.truth("parse_decimal", parse_decimal(b"0123") == Some(123));
    c.truth("parse_decimal sign", parse_decimal(b"-1").is_none());
    c.truth("parse_decimal 16 digits", parse_decimal(b"1234567890123456").is_none());
    c.truth("parse_u64 max", parse_u64(b"18446744073709551615") == Some(18446744073709551615));
    c.truth("parse_u64 max+1", parse_u64(b"18446744073709551616").is_none());
    c.truth("parse_u64 empty", parse_u64(b"").is_none());

    // Percent-coding.
    c.bytes("percent_decode", percent_decode(b"a%41+%2x%", false).as_slice(), b"aA+%2x%");
    c.bytes("percent_decode plus", percent_decode(b"a+b%20c", true).as_slice(), b"a b c");
    c.bytes("percent_encode", percent_encode(b"a b/~\xff").as_slice(), b"a%20b%2F~%FF");
    let form = b"a=1&&b&c=x%3D";
    match split_urlencoded(form) {
        Some(pairs) => {
            c.truth("split_urlencoded count", pairs.len() == 3);
            if pairs.len() == 3 {
                c.bytes("pair 0 key", span_bytes(form, pairs[0].key), b"a");
                c.bytes("pair 0 value", span_bytes(form, pairs[0].value), b"1");
                c.bytes("pair 1 key", span_bytes(form, pairs[1].key), b"b");
                c.bytes("pair 1 value", span_bytes(form, pairs[1].value), b"");
                c.bytes("pair 2 value", span_bytes(form, pairs[2].value), b"x%3D");
            }
        }
        None => c.truth("split_urlencoded", false),
    }
    let mut many = Vec::new();
    let mut k = 0;
    while k <= MAX_PAIRS {
        many.push(b'a');
        many.push(b'&');
        k += 1;
    }
    c.truth("split_urlencoded over MAX_PAIRS", split_urlencoded(many.as_slice()).is_none());

    // HTTP heads.
    let request = b"GET /a?b=1 HTTP/1.1\r\nHost: x\r\nX-Pad:  v \t\r\n\r\nbody";
    let end = find_head_end(request);
    c.truth("find_head_end", end == Some(45));
    match parse_head(&request[..45]) {
        Ok(head) => {
            c.bytes("method", span_bytes(request, head.line.method), b"GET");
            c.bytes("target", span_bytes(request, head.line.target), b"/a?b=1");
            c.truth("minor", head.line.minor == 1);
            c.truth("header count", head.headers.len() == 2);
            if head.headers.len() == 2 {
                c.bytes("header name", span_bytes(request, head.headers[1].key), b"X-Pad");
                c.bytes("header value trimmed", span_bytes(request, head.headers[1].value), b"v");
            }
        }
        Err(status) => {
            std::println!("parse_head failed with {}", status);
            c.truth("parse_head", false);
        }
    }
    c.truth("parse_head 505", matches!(parse_head(b"GET / HTTP/2.0\r\n\r\n"), Err(505)));
    c.truth("parse_head 400 target", matches!(parse_head(b"GET a HTTP/1.1\r\n\r\n"), Err(400)));
    c.truth("parse_head 400 header", matches!(parse_head(b"GET / HTTP/1.0\r\nbad header\r\n\r\n"), Err(400)));

    // M1: is_token_span acceptance & refusal.
    c.truth("is_token_span GET", is_token_span(b"GET", Span { start: 0, end: 3 }));
    c.truth("is_token_span subspan", is_token_span(b"__GET__", Span { start: 2, end: 5 }));
    let tchars = b"X-Custom_1!#$%&'*+-.^_`|~";
    c.truth("is_token_span tchars", is_token_span(tchars, Span { start: 0, end: tchars.len() }));
    c.truth("is_token_span empty", !is_token_span(b"GET", Span { start: 1, end: 1 }));
    c.truth("is_token_span inverted", !is_token_span(b"GET", Span { start: 2, end: 1 }));
    c.truth("is_token_span oob", !is_token_span(b"GET", Span { start: 0, end: 4 }));
    c.truth("is_token_span space", !is_token_span(b"A B", Span { start: 0, end: 3 }));
    c.truth("is_token_span tab", !is_token_span(b"A\tB", Span { start: 0, end: 3 }));
    c.truth("is_token_span colon", !is_token_span(b"A:B", Span { start: 0, end: 3 }));
    c.truth("is_token_span ctl 0", !is_token_span(b"A\x00B", Span { start: 0, end: 3 }));
    c.truth("is_token_span ctl 31", !is_token_span(b"A\x1fB", Span { start: 0, end: 3 }));
    c.truth("is_token_span cr", !is_token_span(b"A\rB", Span { start: 0, end: 3 }));
    c.truth("is_token_span lf", !is_token_span(b"A\nB", Span { start: 0, end: 3 }));
    c.truth("is_token_span del", !is_token_span(b"A\x7fB", Span { start: 0, end: 3 }));
    c.truth("is_token_span high 0x80", !is_token_span(b"A\x80B", Span { start: 0, end: 3 }));
    c.truth("is_token_span high 0xff", !is_token_span(b"A\xffB", Span { start: 0, end: 3 }));
    let seps = b"()<>@,;:\\\"/[]?={}";
    let mut si = 0;
    while si < seps.len() {
        c.truth("is_token_span separator", !is_token_span(seps, Span { start: si, end: si + 1 }));
        si += 1;
    }

    // M1: parse_header_line exact-offset acceptance & refusal.
    match parse_header_line(b"Host: example.com", Span { start: 0, end: 17 }) {
        Some(p) => c.truth("hdr host exact", p.key.start == 0 && p.key.end == 4 && p.value.start == 6 && p.value.end == 17),
        None => c.truth("hdr host", false),
    }
    match parse_header_line(b"X-Col: a:b:c", Span { start: 0, end: 12 }) {
        Some(p) => {
            c.truth("hdr first colon exact", p.key.start == 0 && p.key.end == 5 && p.value.start == 7 && p.value.end == 12);
            c.bytes("hdr first colon val", span_bytes(b"X-Col: a:b:c", p.value), b"a:b:c");
        }
        None => c.truth("hdr first colon", false),
    }
    let padded = b"X-Pad: \t  a \t b  \t ";
    match parse_header_line(padded, Span { start: 0, end: 19 }) {
        Some(p) => {
            c.truth("hdr ows exact", p.key.start == 0 && p.key.end == 5 && p.value.start == 10 && p.value.end == 15);
            c.bytes("hdr ows val", span_bytes(padded, p.value), b"a \t b");
        }
        None => c.truth("hdr ows", false),
    }
    match parse_header_line(b"X-Empty:", Span { start: 0, end: 8 }) {
        Some(p) => c.truth("hdr empty exact", p.key.start == 0 && p.key.end == 7 && p.value.start == 8 && p.value.end == 8),
        None => c.truth("hdr empty", false),
    }
    match parse_header_line(b"X-OWS:  \t ", Span { start: 0, end: 10 }) {
        Some(p) => c.truth("hdr all-ows exact == line.end", p.key.start == 0 && p.key.end == 5 && p.value.start == 10 && p.value.end == 10),
        None => c.truth("hdr all-ows", false),
    }
    let subbuf = b"PREFIXHost: vSUFFIX";
    match parse_header_line(subbuf, Span { start: 6, end: 13 }) {
        Some(p) => {
            c.truth("hdr subspan exact", p.key.start == 6 && p.key.end == 10 && p.value.start == 12 && p.value.end == 13);
            c.bytes("hdr subspan key", span_bytes(subbuf, p.key), b"Host");
            c.bytes("hdr subspan val", span_bytes(subbuf, p.value), b"v");
        }
        None => c.truth("hdr subspan", false),
    }
    let obstext = b"X: \x80\xff";
    match parse_header_line(obstext, Span { start: 0, end: 5 }) {
        Some(p) => c.truth("hdr obs-text exact", p.key.start == 0 && p.key.end == 1 && p.value.start == 3 && p.value.end == 5),
        None => c.truth("hdr obs-text", false),
    }
    c.truth("hdr inverted", parse_header_line(b"Host: x", Span { start: 5, end: 3 }).is_none());
    c.truth("hdr oob", parse_header_line(b"Host: x", Span { start: 0, end: 100 }).is_none());
    c.truth("hdr empty line", parse_header_line(b"", Span { start: 0, end: 0 }).is_none());
    c.truth("hdr no colon", parse_header_line(b"Host example.com", Span { start: 0, end: 16 }).is_none());
    c.truth("hdr empty name", parse_header_line(b": value", Span { start: 0, end: 7 }).is_none());
    c.truth("hdr sp before colon", parse_header_line(b"Host : x", Span { start: 0, end: 8 }).is_none());
    c.truth("hdr leading sp", parse_header_line(b" Host: x", Span { start: 0, end: 8 }).is_none());
    c.truth("hdr leading tab", parse_header_line(b"\tHost: x", Span { start: 0, end: 8 }).is_none());
    c.truth("hdr bad name @", parse_header_line(b"H@st: x", Span { start: 0, end: 7 }).is_none());
    c.truth("hdr bad name 0x80", parse_header_line(b"Host\x80: x", Span { start: 0, end: 8 }).is_none());
    c.truth("hdr val NUL", parse_header_line(b"X: a\x00b", Span { start: 0, end: 6 }).is_none());
    c.truth("hdr val CR", parse_header_line(b"X: a\rb", Span { start: 0, end: 6 }).is_none());
    c.truth("hdr val LF", parse_header_line(b"X: a\nb", Span { start: 0, end: 6 }).is_none());
    c.truth("hdr val bare CR", parse_header_line(b"X: \r", Span { start: 0, end: 4 }).is_none());
    c.truth("hdr val DEL", parse_header_line(b"X: \x7f", Span { start: 0, end: 4 }).is_none());
    c.truth("hdr val US 0x1f", parse_header_line(b"X: \x1f", Span { start: 0, end: 4 }).is_none());

    // M2: span_equals_ignore_case edge cases.
    c.truth("eq_ic empty", span_equals_ignore_case(b"", Span { start: 0, end: 0 }, b""));
    c.truth("eq_ic empty subspan", span_equals_ignore_case(b"abc", Span { start: 2, end: 2 }, b""));
    c.truth("eq_ic inverted", !span_equals_ignore_case(b"abc", Span { start: 2, end: 1 }, b""));
    c.truth("eq_ic oob", !span_equals_ignore_case(b"abc", Span { start: 0, end: 4 }, b"abc"));
    c.truth("eq_ic len mismatch", !span_equals_ignore_case(b"HTTP/1.10", Span { start: 0, end: 9 }, b"HTTP/1.1"));
    c.truth("eq_ic mixed case", span_equals_ignore_case(b"hTtP/1.0", Span { start: 0, end: 8 }, b"HTTP/1.0"));
    c.truth("eq_ic mismatch char", !span_equals_ignore_case(b"HTTP/1.2", Span { start: 0, end: 8 }, b"HTTP/1.1"));
    c.truth("eq_ic non-alpha boundary", !span_equals_ignore_case(b"[", Span { start: 0, end: 1 }, b"{"));
    c.truth("eq_ic @ vs `", !span_equals_ignore_case(b"@", Span { start: 0, end: 1 }, b"`"));
    c.truth("eq_ic a vs A", span_equals_ignore_case(b"azAZ", Span { start: 0, end: 4 }, b"AZaz"));

    // M2: parse_request_line exact offsets, spaces, method, target, version, 400-before-505.
    let rl11 = b"GET /a?b=1 HTTP/1.1";
    match parse_request_line(rl11, Span { start: 0, end: rl11.len() }) {
        Ok(r) => {
            c.truth("rl 1.1 offsets", r.method.start == 0 && r.method.end == 3 && r.target.start == 4 && r.target.end == 10 && r.minor == 1);
            c.bytes("rl 1.1 method", span_bytes(rl11, r.method), b"GET");
            c.bytes("rl 1.1 target", span_bytes(rl11, r.target), b"/a?b=1");
        }
        Err(_) => c.truth("rl 1.1", false),
    }
    let rl10 = b"POST /x HTTP/1.0";
    match parse_request_line(rl10, Span { start: 0, end: rl10.len() }) {
        Ok(r) => c.truth("rl 1.0 offsets", r.method.start == 0 && r.method.end == 4 && r.target.start == 5 && r.target.end == 7 && r.minor == 0),
        Err(_) => c.truth("rl 1.0", false),
    }
    let rl_mix = b"HEAD / hTtP/1.1";
    match parse_request_line(rl_mix, Span { start: 0, end: rl_mix.len() }) {
        Ok(r) => c.truth("rl mixed-case 1.1", r.method.start == 0 && r.method.end == 4 && r.target.start == 5 && r.target.end == 6 && r.minor == 1),
        Err(_) => c.truth("rl mixed-case 1.1", false),
    }
    let rl_mix10 = b"GET / http/1.0";
    match parse_request_line(rl_mix10, Span { start: 0, end: rl_mix10.len() }) {
        Ok(r) => c.truth("rl lower 1.0", r.method.start == 0 && r.method.end == 3 && r.target.start == 4 && r.target.end == 5 && r.minor == 0),
        Err(_) => c.truth("rl lower 1.0", false),
    }
    let rl_sub = b"PRE__PUT /p/1 HTTP/1.1__POST";
    match parse_request_line(rl_sub, Span { start: 5, end: 22 }) {
        Ok(r) => {
            c.truth("rl subspan offsets", r.method.start == 5 && r.method.end == 8 && r.target.start == 9 && r.target.end == 13 && r.minor == 1);
            c.bytes("rl subspan method", span_bytes(rl_sub, r.method), b"PUT");
            c.bytes("rl subspan target", span_bytes(rl_sub, r.target), b"/p/1");
        }
        Err(_) => c.truth("rl subspan", false),
    }
    let rl_obs = b"GET /\x80\xff HTTP/1.1";
    match parse_request_line(rl_obs, Span { start: 0, end: rl_obs.len() }) {
        Ok(r) => c.truth("rl obs-text target ok", r.target.start == 4 && r.target.end == 7 && r.minor == 1),
        Err(_) => c.truth("rl obs-text target ok", false),
    }
    // Malformed spans.
    c.truth("rl inverted", matches!(parse_request_line(rl11, Span { start: 5, end: 3 }), Err(400)));
    c.truth("rl oob", matches!(parse_request_line(rl11, Span { start: 0, end: 100 }), Err(400)));
    c.truth("rl empty", matches!(parse_request_line(b"", Span { start: 0, end: 0 }), Err(400)));
    // Space counts: 0, 1, 3+.
    c.truth("rl 0 spaces", matches!(parse_request_line(b"GET", Span { start: 0, end: 3 }), Err(400)));
    c.truth("rl 1 space", matches!(parse_request_line(b"GET /", Span { start: 0, end: 5 }), Err(400)));
    c.truth("rl 1 space trailing", matches!(parse_request_line(b"GET ", Span { start: 0, end: 4 }), Err(400)));
    c.truth("rl 3 spaces", matches!(parse_request_line(b"GET /  HTTP/1.1", Span { start: 0, end: 15 }), Err(400)));
    c.truth("rl 3 spaces trailing", matches!(parse_request_line(b"GET / HTTP/1.1 ", Span { start: 0, end: 15 }), Err(400)));
    c.truth("rl 4 spaces", matches!(parse_request_line(b" GET /  HTTP/1.1", Span { start: 0, end: 16 }), Err(400)));
    // Bad methods.
    c.truth("rl empty method", matches!(parse_request_line(b" / HTTP/1.1", Span { start: 0, end: 11 }), Err(400)));
    c.truth("rl bad method !", matches!(parse_request_line(b"G@T / HTTP/1.1", Span { start: 0, end: 14 }), Err(400)));
    c.truth("rl bad method tab", matches!(parse_request_line(b"G\tT / HTTP/1.1", Span { start: 0, end: 14 }), Err(400)));
    // Bad targets.
    c.truth("rl empty target", matches!(parse_request_line(b"GET  HTTP/1.1", Span { start: 0, end: 13 }), Err(400)));
    c.truth("rl target no slash", matches!(parse_request_line(b"GET index.html HTTP/1.1", Span { start: 0, end: 23 }), Err(400)));
    c.truth("rl target NUL", matches!(parse_request_line(b"GET /\x00 HTTP/1.1", Span { start: 0, end: 15 }), Err(400)));
    c.truth("rl target tab", matches!(parse_request_line(b"GET /\t HTTP/1.1", Span { start: 0, end: 15 }), Err(400)));
    c.truth("rl target CR", matches!(parse_request_line(b"GET /\r HTTP/1.1", Span { start: 0, end: 15 }), Err(400)));
    c.truth("rl target LF", matches!(parse_request_line(b"GET /\n HTTP/1.1", Span { start: 0, end: 15 }), Err(400)));
    c.truth("rl target US 0x1f", matches!(parse_request_line(b"GET /\x1f HTTP/1.1", Span { start: 0, end: 15 }), Err(400)));
    c.truth("rl target DEL", matches!(parse_request_line(b"GET /\x7f HTTP/1.1", Span { start: 0, end: 15 }), Err(400)));
    // 400 precedes 505!
    c.truth("rl 400 before 505 bad target", matches!(parse_request_line(b"GET bad HTTP/2.0", Span { start: 0, end: 16 }), Err(400)));
    c.truth("rl 400 before 505 bad method", matches!(parse_request_line(b"B@D / HTTP/2.0", Span { start: 0, end: 14 }), Err(400)));
    c.truth("rl 400 before 505 3 spaces", matches!(parse_request_line(b"GET /  HTTP/2.0", Span { start: 0, end: 15 }), Err(400)));
    c.truth("rl 400 before 505 target DEL", matches!(parse_request_line(b"GET /\x7f HTTP/2.0", Span { start: 0, end: 15 }), Err(400)));
    // 505 unsupported versions.
    c.truth("rl 505 HTTP/2.0", matches!(parse_request_line(b"GET / HTTP/2.0", Span { start: 0, end: 14 }), Err(505)));
    c.truth("rl 505 HTTP/1.2", matches!(parse_request_line(b"GET / HTTP/1.2", Span { start: 0, end: 14 }), Err(505)));
    c.truth("rl 505 empty version", matches!(parse_request_line(b"GET / ", Span { start: 0, end: 6 }), Err(505)));
    c.truth("rl 505 garbage version", matches!(parse_request_line(b"GET / FOO", Span { start: 0, end: 9 }), Err(505)));

    // M3: parse_head exact composition, boundaries, and precedence.
    c.truth("ph empty input", matches!(parse_head(b""), Err(400)));
    c.truth("ph crlfcrlf find_head_end == 4", find_head_end(b"\r\n\r\n") == Some(4));
    c.truth("ph crlfcrlf 400", matches!(parse_head(b"\r\n\r\n"), Err(400)));
    let zero_hdr = b"GET / HTTP/1.1\r\n\r\n";
    match parse_head(zero_hdr) {
        Ok(h) => {
            c.truth("ph zero headers offsets", h.line.method.start == 0 && h.line.method.end == 3 && h.line.target.start == 4 && h.line.target.end == 5 && h.line.minor == 1);
            c.truth("ph zero headers count", h.headers.len() == 0);
        }
        Err(_) => c.truth("ph zero headers", false),
    }
    let dup_hdr = b"GET / HTTP/1.1\r\nX-A: 1\r\nX-A: 2\r\n\r\n";
    match parse_head(dup_hdr) {
        Ok(h) => {
            c.truth("ph dup headers count", h.headers.len() == 2);
            if h.headers.len() == 2 {
                c.bytes("ph dup 0 key", span_bytes(dup_hdr, h.headers[0].key), b"X-A");
                c.bytes("ph dup 0 val", span_bytes(dup_hdr, h.headers[0].value), b"1");
                c.bytes("ph dup 1 key", span_bytes(dup_hdr, h.headers[1].key), b"X-A");
                c.bytes("ph dup 1 val", span_bytes(dup_hdr, h.headers[1].value), b"2");
            }
        }
        Err(_) => c.truth("ph dup headers", false),
    }
    // Exact byte boundary: MAX_HEAD_BYTES (16384) accepted vs 16385 rejected with 431 even with bad request line.
    let mut exact_max = Vec::new();
    exact_max.extend_from_slice(b"GET / HTTP/1.1\r\nX: ");
    while exact_max.len() + 4 < MAX_HEAD_BYTES {
        exact_max.push(b'a');
    }
    exact_max.extend_from_slice(b"\r\n\r\n");
    c.truth("ph exact MAX_HEAD_BYTES len", exact_max.len() == MAX_HEAD_BYTES);
    c.truth("ph exact MAX_HEAD_BYTES ok", match parse_head(exact_max.as_slice()) {
        Ok(h) => h.headers.len() == 1 && h.headers[0].value.end - h.headers[0].value.start == MAX_HEAD_BYTES - 23,
        Err(_) => false,
    });
    let mut over_max_bad_rl = Vec::new();
    over_max_bad_rl.extend_from_slice(b"BAD");
    while over_max_bad_rl.len() < MAX_HEAD_BYTES + 1 {
        over_max_bad_rl.push(b'!');
    }
    c.truth("ph MAX_HEAD_BYTES+1 len", over_max_bad_rl.len() == MAX_HEAD_BYTES + 1);
    c.truth("ph MAX_HEAD_BYTES+1 431 before 400 rl", matches!(parse_head(over_max_bad_rl.as_slice()), Err(431)));
    // Exact header count boundary: 100 accepted, 100 + trailing empty lines accepted, 101 valid -> 431, 100 valid + malformed 101st -> 431.
    let mut h100 = Vec::new();
    h100.extend_from_slice(b"GET / HTTP/1.1\r\n");
    let mut hi = 0;
    while hi < MAX_HEADERS {
        h100.extend_from_slice(b"X: 1\r\n");
        hi += 1;
    }
    let mut h100_term = h100.clone();
    h100_term.extend_from_slice(b"\r\n");
    c.truth("ph 100 headers ok", match parse_head(h100_term.as_slice()) {
        Ok(h) => h.headers.len() == MAX_HEADERS,
        Err(_) => false,
    });
    let mut h100_empty = h100.clone();
    h100_empty.extend_from_slice(b"\r\n\r\n\r\n");
    c.truth("ph 100 headers + trailing empty lines ok", match parse_head(h100_empty.as_slice()) {
        Ok(h) => h.headers.len() == MAX_HEADERS,
        Err(_) => false,
    });
    let mut h101 = h100.clone();
    h101.extend_from_slice(b"X: 2\r\n\r\n");
    c.truth("ph 101 valid headers 431", matches!(parse_head(h101.as_slice()), Err(431)));
    let mut h101_bad = h100.clone();
    h101_bad.extend_from_slice(b"bad header\r\n\r\n");
    c.truth("ph 100 valid + malformed 101st 431 before 400", matches!(parse_head(h101_bad.as_slice()), Err(431)));
    // Direct arbitrary slice skips interior empty line vs prefix cut at find_head_end stops at first \r\n\r\n.
    let with_interior = b"GET / HTTP/1.1\r\n\r\nHost: x\r\n";
    let cut_at = find_head_end(with_interior);
    c.truth("ph find_head_end cuts before interior hdr", cut_at == Some(18));
    match parse_head(&with_interior[..18]) {
        Ok(h) => c.truth("ph cut at find_head_end has 0 headers", h.headers.len() == 0),
        Err(_) => c.truth("ph cut at find_head_end", false),
    }
    match parse_head(with_interior) {
        Ok(h) => {
            c.truth("ph direct slice skips interior empty line", h.headers.len() == 1);
            if h.headers.len() == 1 {
                c.bytes("ph direct slice hdr key", span_bytes(with_interior, h.headers[0].key), b"Host");
                c.bytes("ph direct slice hdr val", span_bytes(with_interior, h.headers[0].value), b"x");
            }
        }
        Err(_) => c.truth("ph direct slice", false),
    }
    // Precedence: 505 before 400 header; 400 request line before 431 header count.
    c.truth("ph 505 before 400 header", matches!(parse_head(b"GET / HTTP/2.0\r\nbad\r\n\r\n"), Err(505)));
    let mut bad_rl_101 = Vec::new();
    bad_rl_101.extend_from_slice(b"BAD\r\n");
    let mut bi = 0;
    while bi < MAX_HEADERS + 1 {
        bad_rl_101.extend_from_slice(b"X: 1\r\n");
        bi += 1;
    }
    bad_rl_101.extend_from_slice(b"\r\n");
    c.truth("ph 400 rl before 431 header count", matches!(parse_head(bad_rl_101.as_slice()), Err(400)));
    // split_lines exact spans on direct slice and terminated head.
    let sl = split_lines(b"A\r\n\r\nB");
    c.truth("split_lines exact spans", sl.len() == 3 && sl[0].start == 0 && sl[0].end == 1 && sl[1].start == 3 && sl[1].end == 3 && sl[2].start == 5 && sl[2].end == 6);

    // M4: Incremental reading — earliest head, suffix stability, minimal prefix, every 2-way split.
    let m4_incomplete = [b"".as_slice(), b"\r\n", b"\r\n\r", b"\r\r\n", b"\n\r\n", b"\r\n\n", b"GET / HTTP/1.1\r\n\r"];
    let mut ii = 0;
    while ii < m4_incomplete.len() {
        c.truth("m4 incomplete find_head_end none", find_head_end(m4_incomplete[ii]).is_none());
        ii += 1;
    }
    let m4_fixtures = [
        (b"GET / HTTP/1.1\r\n\r\n".as_slice(), 18usize, 0usize),
        (b"GET /a HTTP/1.1\r\nX-A: 1\r\n\r\n".as_slice(), 27usize, 0usize),
        (b"POST /x HTTP/1.1\r\nContent-Length: 5\r\n\r\nhello".as_slice(), 39usize, 5usize),
        (b"POST / HTTP/1.1\r\nContent-Length: 5\r\n\r\nhelloGET /2 HTTP/1.1\r\n\r\n".as_slice(), 38usize, 5usize),
    ];
    let mut fi = 0;
    while fi < m4_fixtures.len() {
        let (buf, want_end, want_body_len) = m4_fixtures[fi];
        c.truth("m4 fixture find_head_end", find_head_end(buf) == Some(want_end));
        c.truth("m4 minimal prefix complete", find_head_end(&buf[..want_end]) == Some(want_end));
        // Every strict prefix returns None.
        let mut p = 0;
        while p < want_end {
            c.truth("m4 strict prefix none", find_head_end(&buf[..p]).is_none());
            p += 1;
        }
        // Every 2-way split reproduces the exact same head end and head/body/suffix slices.
        let mut k = 0;
        while k <= buf.len() {
            let left = &buf[..k];
            let right = &buf[k..];
            let scanned = match find_head_end(left) {
                Some(e) => {
                    c.truth("m4 early stop in left", e == want_end && e <= k);
                    Some(e)
                }
                None => {
                    let mut acc = Vec::new();
                    acc.extend_from_slice(left);
                    acc.extend_from_slice(right);
                    find_head_end(acc.as_slice())
                }
            };
            c.truth("m4 2-way split matches full", scanned == Some(want_end));
            // Also verify suffix stability for every prefix that already completed the head.
            if k >= want_end {
                c.truth("m4 suffix stable", find_head_end(left) == Some(want_end));
            }
            k += 1;
        }
        // Check consumed prefix + preserved suffix via parse_head & parse_decimal.
        match parse_head(&buf[..want_end]) {
            Ok(h) => {
                let mut body_len = 0usize;
                let mut hi = 0;
                while hi < h.headers.len() {
                    if span_equals_ignore_case(&buf[..want_end], h.headers[hi].key, b"content-length") {
                        match parse_decimal(span_bytes(&buf[..want_end], h.headers[hi].value)) {
                            Some(n) => body_len = n as usize,
                            None => c.truth("m4 parse_decimal content-length", false),
                        }
                    }
                    hi += 1;
                }
                c.truth("m4 body_len exact", body_len == want_body_len);
                let total = want_end + body_len;
                c.truth("m4 conservation", total <= buf.len());
            }
            Err(_) => c.truth("m4 parse_head fixture", false),
        }
        fi += 1;
    }
    // 3-way split witness matching Incremental.antt::frame_request-witness-pipelined (split inside \r\n|\r\n and hel|lo).
    let pipe_chunks = [
        b"POST / HTTP/1.1\r\nContent-Length: 5\r\n".as_slice(),
        b"\r\nhel".as_slice(),
        b"loGET /2 HTTP/1.1\r\n\r\n".as_slice(),
    ];
    let mut p_acc = Vec::new();
    let mut p_end: Option<usize> = None;
    let mut ci = 0;
    while ci < pipe_chunks.len() {
        p_acc.extend_from_slice(pipe_chunks[ci]);
        if p_end.is_none() {
            p_end = find_head_end(p_acc.as_slice());
        }
        ci += 1;
    }
    c.truth("m4 3-way pipelined head end", p_end == Some(38));
    if let Some(pe) = p_end {
        match parse_head(&p_acc[..pe]) {
            Ok(h) => {
                c.bytes("m4 3-way method", span_bytes(p_acc.as_slice(), h.line.method), b"POST");
                c.bytes("m4 3-way target", span_bytes(p_acc.as_slice(), h.line.target), b"/");
                c.truth("m4 3-way header count", h.headers.len() == 1);
                if h.headers.len() == 1 {
                    let cl_val = span_bytes(p_acc.as_slice(), h.headers[0].value);
                    c.truth("m4 3-way cl == 5", parse_decimal(cl_val) == Some(5));
                    let total = pe + 5;
                    c.bytes("m4 3-way body", &p_acc[pe..total], b"hello");
                    c.bytes("m4 3-way suffix", &p_acc[total..], b"GET /2 HTTP/1.1\r\n\r\n");
                }
            }
            Err(_) => c.truth("m4 3-way parse_head", false),
        }
    }

    // M5: fixed_body_length adequacy, limits, and refusal precedence.
    let m5_absent = b"Host: x";
    let m5_absent_h = [Pair { key: Span { start: 0, end: 4 }, value: Span { start: 6, end: 7 } }];
    c.truth("m5 absent limit 0", matches!(fixed_body_length(m5_absent, &m5_absent_h, 0), Ok(0)));
    c.truth("m5 empty headers limit 0", matches!(fixed_body_length(b"", &[], 0), Ok(0)));
    let m5_agree = b"Content-Length: 05\r\ncontent-length: 5";
    let m5_agree_h = [
        Pair { key: Span { start: 0, end: 14 }, value: Span { start: 16, end: 18 } },
        Pair { key: Span { start: 20, end: 34 }, value: Span { start: 36, end: 37 } },
    ];
    c.truth("m5 agreeing 05+5 ok at limit 5", matches!(fixed_body_length(m5_agree, &m5_agree_h, 5), Ok(5)));
    c.truth("m5 agreeing 05+5 413 at limit 4", matches!(fixed_body_length(m5_agree, &m5_agree_h, 4), Err(413)));
    let m5_conflict = b"Content-Length: 5\r\nContent-Length: 6";
    let m5_conflict_h = [
        Pair { key: Span { start: 0, end: 14 }, value: Span { start: 16, end: 17 } },
        Pair { key: Span { start: 19, end: 33 }, value: Span { start: 35, end: 36 } },
    ];
    c.truth("m5 conflicting 5+6 400", matches!(fixed_body_length(m5_conflict, &m5_conflict_h, 100), Err(400)));
    // Malformed / overflow CL.
    c.truth("m5 empty cl 400", matches!(fixed_body_length(b"content-length", &[Pair { key: Span { start: 0, end: 14 }, value: Span { start: 14, end: 14 } }], 100), Err(400)));
    c.truth("m5 sign +5 cl 400", matches!(fixed_body_length(b"content-length+5", &[Pair { key: Span { start: 0, end: 14 }, value: Span { start: 14, end: 16 } }], 100), Err(400)));
    c.truth("m5 sign -5 cl 400", matches!(fixed_body_length(b"content-length-5", &[Pair { key: Span { start: 0, end: 14 }, value: Span { start: 14, end: 16 } }], 100), Err(400)));
    c.truth("m5 comma-list cl 400", matches!(fixed_body_length(b"content-length5, 5", &[Pair { key: Span { start: 0, end: 14 }, value: Span { start: 14, end: 18 } }], 100), Err(400)));
    c.truth("m5 16-digit cl 400", matches!(fixed_body_length(b"content-length1234567890123456", &[Pair { key: Span { start: 0, end: 14 }, value: Span { start: 14, end: 30 } }], 10000000000000000), Err(400)));
    // 15-digit CL accepted when within limit, 413 when above.
    c.truth("m5 15-digit cl ok", matches!(fixed_body_length(b"content-length999999999999999", &[Pair { key: Span { start: 0, end: 14 }, value: Span { start: 14, end: 29 } }], 999999999999999), Ok(999999999999999)));
    c.truth("m5 15-digit cl 413", matches!(fixed_body_length(b"content-length999999999999999", &[Pair { key: Span { start: 0, end: 14 }, value: Span { start: 14, end: 29 } }], 999999999999998), Err(413)));
    // Limit boundary.
    c.truth("m5 cl 0 limit 0 ok", matches!(fixed_body_length(b"content-length0", &[Pair { key: Span { start: 0, end: 14 }, value: Span { start: 14, end: 15 } }], 0), Ok(0)));
    c.truth("m5 cl 1 limit 0 413", matches!(fixed_body_length(b"content-length1", &[Pair { key: Span { start: 0, end: 14 }, value: Span { start: 14, end: 15 } }], 0), Err(413)));
    c.truth("m5 cl 5 limit 5 ok", matches!(fixed_body_length(b"content-length5", &[Pair { key: Span { start: 0, end: 14 }, value: Span { start: 14, end: 15 } }], 5), Ok(5)));
    c.truth("m5 cl 6 limit 5 413", matches!(fixed_body_length(b"content-length6", &[Pair { key: Span { start: 0, end: 14 }, value: Span { start: 14, end: 15 } }], 5), Err(413)));
    // Refusal precedence.
    c.truth("m5 te before malformed cl 501", matches!(fixed_body_length(b"Transfer-Encodingcontent-lengtha", &[
        Pair { key: Span { start: 0, end: 17 }, value: Span { start: 0, end: 0 } },
        Pair { key: Span { start: 17, end: 31 }, value: Span { start: 31, end: 32 } },
    ], 100), Err(501)));
    c.truth("m5 malformed cl before te 400", matches!(fixed_body_length(b"content-lengthaTransfer-Encoding", &[
        Pair { key: Span { start: 0, end: 14 }, value: Span { start: 14, end: 15 } },
        Pair { key: Span { start: 15, end: 32 }, value: Span { start: 15, end: 15 } },
    ], 100), Err(400)));
    c.truth("m5 oversize cl before te 501", matches!(fixed_body_length(b"content-length50Transfer-Encoding", &[
        Pair { key: Span { start: 0, end: 14 }, value: Span { start: 14, end: 16 } },
        Pair { key: Span { start: 16, end: 33 }, value: Span { start: 16, end: 16 } },
    ], 10), Err(501)));
    c.truth("m5 conflict cl before te 400", matches!(fixed_body_length(b"Content-Length: 5\r\nContent-Length: 6Transfer-Encoding", &[
        Pair { key: Span { start: 0, end: 14 }, value: Span { start: 16, end: 17 } },
        Pair { key: Span { start: 19, end: 33 }, value: Span { start: 35, end: 36 } },
        Pair { key: Span { start: 36, end: 53 }, value: Span { start: 36, end: 36 } },
    ], 100), Err(400)));
    // OOB spans.
    c.truth("m5 oob cl value 400", matches!(fixed_body_length(b"content-length", &[Pair { key: Span { start: 0, end: 14 }, value: Span { start: 0, end: 15 } }], 100), Err(400)));
    c.truth("m5 inverted cl value 400", matches!(fixed_body_length(b"content-length5", &[Pair { key: Span { start: 0, end: 14 }, value: Span { start: 15, end: 14 } }], 100), Err(400)));
    c.truth("m5 oob key skipped ok", matches!(fixed_body_length(b"content-length", &[Pair { key: Span { start: 0, end: 20 }, value: Span { start: 0, end: 0 } }], 100), Ok(0)));
    c.truth("m5 mixed-case TE 501", matches!(fixed_body_length(b"tRaNsFeR-eNcOdInG", &[Pair { key: Span { start: 0, end: 17 }, value: Span { start: 0, end: 0 } }], 100), Err(501)));

    // Paths.
    c.truth("is_clean_path", is_clean_path(b"/a/b/"));
    c.truth("is_clean_path dot-dot", !is_clean_path(b"/a/%2e%2e/b"));
    c.truth("is_clean_path slash", !is_clean_path(b"/a%2Fb"));
    let pattern = [Segment::Literal(b"about".to_vec()), Segment::Param, Segment::CatchAll];
    let path = b"/%61bout/42/x/y";
    match match_path(&pattern, path) {
        Some(captures) => {
            c.truth("match_path captures", captures.len() == 2);
            if captures.len() == 2 {
                c.bytes("param", span_bytes(path, captures[0]), b"42");
                c.bytes("catch-all", span_bytes(path, captures[1]), b"x/y");
            }
        }
        None => c.truth("match_path", false),
    }
    c.truth("match_path too short", match_path(&pattern, b"/about/42").is_none());
    c.truth("match_path trailing slash", match_path(&pattern[..2], b"/about/42/").is_none());
    c.truth("is_pattern_prefix", is_pattern_prefix(&pattern[..2], &pattern));

    // Safe values.
    c.truth("Href javascript:", Href::parse(b"javascript:alert(1)").is_none());
    c.truth("Href //host", Href::parse(b"//evil.example").is_none());
    c.truth("Href::from_static unclean", Href::from_static(b"/a/../b").is_none());
    let link = PathBuilder::root().push_segment(b"notes").and_then(|p| p.push_segment(b"a b?c"));
    match link {
        Some(builder) => {
            let href = builder.query().push(b"q", b"x&y").push(b"n", b"1").finish();
            c.bytes("PathBuilder + QueryBuilder", href.as_bytes(), b"/notes/a%20b%3Fc?q=x%26y&n=1");
            let value = HeaderValue::from_href(&href);
            let mut head = Vec::new();
            push_header(&mut head, HeaderName::Location, &value);
            c.bytes("push_header", head.as_slice(), b"Location: /notes/a%20b%3Fc?q=x%26y&n=1\r\n");
        }
        None => c.truth("PathBuilder", false),
    }
    c.truth("push_segment dot-dot", PathBuilder::root().push_segment(b"..").is_none());
    c.truth("HeaderValue CRLF", HeaderValue::new(b"a\r\nSet-Cookie: x").is_none());

    // M7: All 10 HeaderName variants, HeaderValue checks, multi-header order, and round-trip.
    let all_headers: [(HeaderName, &[u8]); 10] = [
        (HeaderName::ContentType, b"Content-Type"),
        (HeaderName::Location, b"Location"),
        (HeaderName::CacheControl, b"Cache-Control"),
        (HeaderName::Allow, b"Allow"),
        (HeaderName::Vary, b"Vary"),
        (HeaderName::XContentTypeOptions, b"X-Content-Type-Options"),
        (HeaderName::ContentSecurityPolicy, b"Content-Security-Policy"),
        (HeaderName::ReferrerPolicy, b"Referrer-Policy"),
        (HeaderName::XFrameOptions, b"X-Frame-Options"),
        (HeaderName::CascabelLocation, b"X-Cascabel-Location"),
    ];
    let mut multi = Vec::new();
    let mut hi = 0;
    while hi < all_headers.len() {
        let (hn, expected_name) = all_headers[hi];
        c.bytes("m7 header_name", header_name(hn), expected_name);
        c.truth("m7 header_name token", is_token_span(header_name(hn), Span { start: 0, end: header_name(hn).len() }));
        match HeaderValue::new(b"v\t1") {
            Some(hv) => {
                c.bytes("m7 HeaderValue::as_bytes", hv.as_bytes(), b"v\t1");
                let mut one = Vec::new();
                push_header(&mut one, hn, &hv);
                let mut want = Vec::new();
                want.extend_from_slice(expected_name);
                want.extend_from_slice(b": v\t1\r\n");
                c.bytes("m7 push_header exact", one.as_slice(), want.as_slice());
                let body = &one.as_slice()[..one.len() - 2];
                match parse_header_line(body, Span { start: 0, end: body.len() }) {
                    Some(p) => {
                        c.bytes("m7 roundtrip key", span_bytes(body, p.key), expected_name);
                        c.bytes("m7 roundtrip val", span_bytes(body, p.value), b"v\t1");
                    }
                    None => c.truth("m7 roundtrip parse_header_line", false),
                }
                push_header(&mut multi, hn, &hv);
            }
            None => c.truth("m7 HeaderValue::new valid tab", false),
        }
        hi += 1;
    }
    let lines = split_lines(multi.as_slice());
    c.truth("m7 multi-header line count", lines.len() == 10);
    let mut li = 0;
    while li < lines.len() && li < all_headers.len() {
        let mut want = Vec::new();
        want.extend_from_slice(all_headers[li].1);
        want.extend_from_slice(b": v\t1");
        c.bytes("m7 multi-header order", span_bytes(multi.as_slice(), lines[li]), want.as_slice());
        li += 1;
    }
    c.truth("m7 HeaderValue rejects CR", HeaderValue::new(b"a\rb").is_none());
    c.truth("m7 HeaderValue rejects LF", HeaderValue::new(b"a\nb").is_none());
    c.truth("m7 HeaderValue rejects NUL", HeaderValue::new(b"a\x00b").is_none());
    c.truth("m7 HeaderValue rejects 0x1f", HeaderValue::new(b"a\x1fb").is_none());
    c.truth("m7 HeaderValue rejects DEL", HeaderValue::new(b"a\x7fb").is_none());
    c.truth("m7 HeaderValue allows HTAB", HeaderValue::new(b"\t").is_some());
    c.truth("m7 HeaderValue allows empty", HeaderValue::new(b"").is_some());
    c.truth("m7 HeaderValue allows obs-text", HeaderValue::new(b"\x80\xff").is_some());
    match Href::parse(b"/items/42?q=ok") {
        Some(href) => {
            let hv = HeaderValue::from_href(&href);
            c.bytes("m7 from_href roundtrip", hv.as_bytes(), href.as_bytes());
        }
        None => c.truth("m7 Href::parse", false),
    }

    let mut page = Html::doctype();
    let attrs = Attrs::new().set(AttrName::Class, b"x\"y").flag(Flag::Hidden, true).data(b"id", b"<7>").data(b"Bad", b"z");
    page.push(Html::element(Tag::P, attrs, Html::text(b"<script>")));
    page.push(Html::void_element(VoidTag::Br, Attrs::new()));
    let cells = Node::<InRow>::td(Attrs::new(), Html::text(b"1"));
    let rows = Node::<InRowGroup>::tr(Attrs::new(), cells);
    page.push(Html::table(Attrs::new(), Node::<InTable>::tbody(Attrs::new(), rows)));
    c.bytes(
        "Html",
        page.as_bytes(),
        b"<!DOCTYPE html><p class=\"x&quot;y\" hidden data-id=\"&lt;7&gt;\">&lt;script&gt;</p><br><table><tbody><tr><td>1</td></tr></tbody></table>",
    );

    // Slice 2: Final HTTP/1.1 response framing policy.
    c.truth("rf info 99", !is_informational_status(99));
    c.truth("rf info 100", is_informational_status(100));
    c.truth("rf info 101", is_informational_status(101));
    c.truth("rf info 199", is_informational_status(199));
    c.truth("rf info 200", !is_informational_status(200));

    c.truth("rf valid 0", !is_valid_final_status(0));
    c.truth("rf valid 199", !is_valid_final_status(199));
    c.truth("rf valid 200", is_valid_final_status(200));
    c.truth("rf valid 204", is_valid_final_status(204));
    c.truth("rf valid 205", is_valid_final_status(205));
    c.truth("rf valid 304", is_valid_final_status(304));
    c.truth("rf valid 599", is_valid_final_status(599));
    c.truth("rf valid 600", !is_valid_final_status(600));
    c.truth("rf valid 1000", !is_valid_final_status(1000));

    c.truth("rf bodyless 99", !is_bodyless_status(99));
    c.truth("rf bodyless 100", is_bodyless_status(100));
    c.truth("rf bodyless 199", is_bodyless_status(199));
    c.truth("rf bodyless 200", !is_bodyless_status(200));
    c.truth("rf bodyless 204", is_bodyless_status(204));
    c.truth("rf bodyless 205", !is_bodyless_status(205));
    c.truth("rf bodyless 304", is_bodyless_status(304));

    let f200_get = decide_response_framing(200, 42, false, ResponseMode::Fixed);
    c.truth("rf 200 get", f200_get.status == 200 && f200_get.status_valid && f200_get.emit_content_length && f200_get.content_length == 42 && f200_get.emit_body);
    let f200_head = decide_response_framing(200, 42, true, ResponseMode::Fixed);
    c.truth("rf 200 head", f200_head.status == 200 && f200_head.status_valid && f200_head.emit_content_length && f200_head.content_length == 42 && !f200_head.emit_body);
    let f204_get = decide_response_framing(204, 17, false, ResponseMode::Fixed);
    c.truth("rf 204 fixed get", f204_get.status == 204 && f204_get.status_valid && !f204_get.emit_content_length && f204_get.content_length == 0 && !f204_get.emit_body);
    let f204_head = decide_response_framing(204, 17, true, ResponseMode::Fixed);
    c.truth("rf 204 fixed head", f204_head.status == 204 && f204_head.status_valid && !f204_head.emit_content_length && f204_head.content_length == 0 && !f204_head.emit_body);
    let f204_stream = decide_response_framing(204, 17, false, ResponseMode::Stream);
    c.truth("rf 204 stream", f204_stream.status == 204 && f204_stream.status_valid && !f204_stream.emit_content_length && f204_stream.content_length == 0 && !f204_stream.emit_body);
    let f205_fixed_get = decide_response_framing(205, 17, false, ResponseMode::Fixed);
    c.truth("rf 205 fixed get", f205_fixed_get.status == 205 && f205_fixed_get.status_valid && f205_fixed_get.emit_content_length && f205_fixed_get.content_length == 0 && !f205_fixed_get.emit_body);
    let f205_fixed_head = decide_response_framing(205, 17, true, ResponseMode::Fixed);
    c.truth("rf 205 fixed head", f205_fixed_head.status == 205 && f205_fixed_head.status_valid && f205_fixed_head.emit_content_length && f205_fixed_head.content_length == 0 && !f205_fixed_head.emit_body);
    let f205_stream = decide_response_framing(205, 17, false, ResponseMode::Stream);
    c.truth("rf 205 stream", f205_stream.status == 205 && f205_stream.status_valid && !f205_stream.emit_content_length && f205_stream.content_length == 0 && !f205_stream.emit_body);
    let f304_get = decide_response_framing(304, 17, false, ResponseMode::Fixed);
    c.truth("rf 304 fixed get", f304_get.status == 304 && f304_get.status_valid && !f304_get.emit_content_length && f304_get.content_length == 0 && !f304_get.emit_body);
    let f304_head = decide_response_framing(304, 17, true, ResponseMode::Fixed);
    c.truth("rf 304 fixed head", f304_head.status == 304 && f304_head.status_valid && !f304_head.emit_content_length && f304_head.content_length == 0 && !f304_head.emit_body);
    let f304_stream = decide_response_framing(304, 17, false, ResponseMode::Stream);
    c.truth("rf 304 stream", f304_stream.status == 304 && f304_stream.status_valid && !f304_stream.emit_content_length && f304_stream.content_length == 0 && !f304_stream.emit_body);

    let invalid_statuses: [u16; 6] = [0, 99, 100, 101, 600, 1000];
    let mut inv_i = 0;
    while inv_i < invalid_statuses.len() {
        let st = invalid_statuses[inv_i];
        let ff_get = decide_response_framing(st, 9, false, ResponseMode::Fixed);
        c.truth("rf invalid fixed get", ff_get.status == 500 && !ff_get.status_valid && ff_get.emit_content_length && ff_get.content_length == 0 && !ff_get.emit_body);
        let ff_head = decide_response_framing(st, 9, true, ResponseMode::Fixed);
        c.truth("rf invalid fixed head", ff_head.status == 500 && !ff_head.status_valid && ff_head.emit_content_length && ff_head.content_length == 0 && !ff_head.emit_body);
        let fs_get = decide_response_framing(st, 9, false, ResponseMode::Stream);
        c.truth("rf invalid stream get", fs_get.status == 500 && !fs_get.status_valid && !fs_get.emit_content_length && fs_get.content_length == 0 && !fs_get.emit_body);
        let fs_head = decide_response_framing(st, 9, true, ResponseMode::Stream);
        c.truth("rf invalid stream head", fs_head.status == 500 && !fs_head.status_valid && !fs_head.emit_content_length && fs_head.content_length == 0 && !fs_head.emit_body);
        inv_i += 1;
    }

    let fsse_get = decide_response_framing(200, 42, false, ResponseMode::Stream);
    c.truth("rf sse get", fsse_get.status == 200 && fsse_get.status_valid && !fsse_get.emit_content_length && fsse_get.content_length == 0 && fsse_get.emit_body);
    let fsse_head = decide_response_framing(200, 42, true, ResponseMode::Stream);
    c.truth("rf sse head", fsse_head.status == 200 && fsse_head.status_valid && !fsse_head.emit_content_length && fsse_head.content_length == 0 && !fsse_head.emit_body);

    // Slice 3: bytes_equal_ignore_case, is_valid_header_name, is_reserved_response_header, classify_response_header_name.
    c.truth("eq_ic_slice empty", bytes_equal_ignore_case(b"", b""));
    c.truth("eq_ic_slice mixed", bytes_equal_ignore_case(b"cOnTeNt-LeNgTh", b"content-length"));
    c.truth("eq_ic_slice len ne", !bytes_equal_ignore_case(b"content-length", b"content-length2"));
    c.truth("eq_ic_slice mismatch", !bytes_equal_ignore_case(b"content-length", b"content-lengtx"));
    c.truth("eq_ic_slice non-alpha [/{", !bytes_equal_ignore_case(b"[", b"{"));
    c.truth("eq_ic_slice non-alpha @/`", !bytes_equal_ignore_case(b"@", b"`"));
    c.truth("eq_ic_slice azAZ", bytes_equal_ignore_case(b"azAZ", b"AZaz"));

    c.truth("vhn ok", is_valid_header_name(b"X-Custom_1!#$%&'*+-.^_`|~"));
    c.truth("vhn empty", !is_valid_header_name(b""));
    c.truth("vhn space", !is_valid_header_name(b"X Bad"));
    c.truth("vhn tab", !is_valid_header_name(b"X\tBad"));
    c.truth("vhn colon", !is_valid_header_name(b"X:Y"));
    c.truth("vhn paren", !is_valid_header_name(b"X(Bad)"));
    c.truth("vhn cr", !is_valid_header_name(b"X\rY"));
    c.truth("vhn lf", !is_valid_header_name(b"X\nY"));
    c.truth("vhn del", !is_valid_header_name(b"X\x7fY"));
    c.truth("vhn high", !is_valid_header_name(b"X\x80Y"));
    let mut hi = 0;
    while hi < seps.len() {
        c.truth("vhn separator", !is_valid_header_name(&seps[hi..hi + 1]));
        hi += 1;
    }

    let reserved_names: [&[u8]; 8] = [
        b"Content-Length",
        b"cOnTeNt-LeNgTh",
        b"Transfer-Encoding",
        b"Connection",
        b"Upgrade",
        b"Trailer",
        b"Set-Cookie",
        b"sEt-CoOkIe",
    ];
    let mut ri = 0;
    while ri < reserved_names.len() {
        c.truth("reserved true", is_reserved_response_header(reserved_names[ri]));
        c.truth("classify reserved", classify_response_header_name(reserved_names[ri]) == ResponseHeaderClass::Reserved);
        ri += 1;
    }

    let invalid_names: [&[u8]; 4] = [b"", b"X Bad", b"X(Bad)", b"X:Y"];
    let mut ni = 0;
    while ni < invalid_names.len() {
        c.truth("classify invalid", classify_response_header_name(invalid_names[ni]) == ResponseHeaderClass::InvalidName);
        ni += 1;
    }

    let allowed_names: [&[u8]; 5] = [
        b"Retry-After",
        b"Strict-Transport-Security",
        b"Vary",
        b"Link",
        b"X-Cascabel-Stale",
    ];
    let mut ai = 0;
    while ai < allowed_names.len() {
        c.truth("reserved false", !is_reserved_response_header(allowed_names[ai]));
        c.truth("classify allowed", classify_response_header_name(allowed_names[ai]) == ResponseHeaderClass::Allowed);
        ai += 1;
    }

    let typed_names: [HeaderName; 10] = [
        HeaderName::ContentType,
        HeaderName::Location,
        HeaderName::CacheControl,
        HeaderName::Allow,
        HeaderName::Vary,
        HeaderName::XContentTypeOptions,
        HeaderName::ContentSecurityPolicy,
        HeaderName::ReferrerPolicy,
        HeaderName::XFrameOptions,
        HeaderName::CascabelLocation,
    ];
    let mut ti = 0;
    while ti < typed_names.len() {
        c.truth("typed HeaderName allowed", classify_response_header_name(header_name(typed_names[ti])) == ResponseHeaderClass::Allowed);
        ti += 1;
    }

    // Slice 4: FixedLengthError & FixedLengthFold direct checks.
    c.truth("flf err malformed status", FixedLengthError::MalformedContentLength.status() == 400);
    c.truth("flf err conflicting status", FixedLengthError::ConflictingContentLength.status() == 400);
    c.truth("flf err too large status", FixedLengthError::TooLarge.status() == 413);
    c.truth("flf err te status", FixedLengthError::TransferEncodingNotSupported.status() == 501);
    c.truth("flf absent limit 0", FixedLengthFold::new().finish(0) == Ok(0));
    let flf_other = FixedLengthFold::new().step(b"Host", b"example.com");
    c.truth("flf ignores non-framing header", flf_other == Ok(FixedLengthFold::new()));
    let flf_one = FixedLengthFold::new().step(b"Content-Length", b"05");
    c.truth("flf valid cl 05", matches!(flf_one, Ok(_)));
    if let Ok(f) = flf_one {
        c.truth("flf dup numeric 05+5", matches!(f.step(b"content-length", b"5"), Ok(_)));
        if let Ok(f2) = f.step(b"content-length", b"5") {
            c.truth("flf dup finish exact limit", f2.finish(5) == Ok(5));
            c.truth("flf dup finish too large", f2.finish(4) == Err(FixedLengthError::TooLarge));
        }
        c.truth("flf conflict 05+6", f.step(b"Content-Length", b"6") == Err(FixedLengthError::ConflictingContentLength));
        c.truth("flf te after cl", f.step(b"tRaNsFeR-eNcOdInG", b"chunked") == Err(FixedLengthError::TransferEncodingNotSupported));
    }
    c.truth("flf malformed abc", FixedLengthFold::new().step(b"content-length", b"abc") == Err(FixedLengthError::MalformedContentLength));
    c.truth("flf malformed empty", FixedLengthFold::new().step(b"content-length", b"") == Err(FixedLengthError::MalformedContentLength));
    c.truth("flf malformed +5", FixedLengthFold::new().step(b"content-length", b"+5") == Err(FixedLengthError::MalformedContentLength));
    c.truth("flf malformed comma", FixedLengthFold::new().step(b"content-length", b"5, 5") == Err(FixedLengthError::MalformedContentLength));
    c.truth("flf malformed 16 digits", FixedLengthFold::new().step(b"content-length", b"1234567890123456") == Err(FixedLengthError::MalformedContentLength));
    if let Ok(f15) = FixedLengthFold::new().step(b"content-length", b"999999999999999") {
        c.truth("flf 15 digits exact", f15.finish(999999999999999) == Ok(999999999999999));
        c.truth("flf 15 digits over", f15.finish(999999999999998) == Err(FixedLengthError::TooLarge));
    } else {
        c.truth("flf 15 digits step", false);
    }

    // Reserve Slice 10: push_decimal_u64, push_status_line, push_extra_header,
    // all_normalized_header_pairs, serialize_fixed_response.
    let dec_cases: [(u64, &[u8]); 9] = [
        (0, b"0"),
        (1, b"1"),
        (9, b"9"),
        (10, b"10"),
        (99, b"99"),
        (200, b"200"),
        (599, b"599"),
        (999_999_999_999_999, b"999999999999999"),
        (u64::MAX, b"18446744073709551615"),
    ];
    let mut di = 0;
    while di < dec_cases.len() {
        let (num, want) = dec_cases[di];
        let mut buf = Vec::new();
        push_all(&mut buf, b"pre:");
        push_decimal_u64(&mut buf, num);
        let mut expected = Vec::new();
        expected.extend_from_slice(b"pre:");
        expected.extend_from_slice(want);
        c.bytes("s10 push_decimal_u64", buf.as_slice(), expected.as_slice());
        if num < 1_000_000_000_000_000 {
            c.truth("s10 decimal roundtrip", parse_decimal(want) == Some(num));
        }
        di += 1;
    }

    // push_status_line valid & fail-closed
    let mut sl_buf = Vec::new();
    c.truth("s10 push_status_line 200 ok", push_status_line(&mut sl_buf, 200, b"OK"));
    c.bytes("s10 push_status_line 200 bytes", sl_buf.as_slice(), b"HTTP/1.1 200 OK\r\n");
    c.truth("s10 push_status_line 599 ok", push_status_line(&mut sl_buf, 599, b"Custom"));
    c.bytes("s10 push_status_line 599 bytes", sl_buf.as_slice(), b"HTTP/1.1 200 OK\r\nHTTP/1.1 599 Custom\r\n");
    let sl_saved = sl_buf.clone();
    c.truth("s10 push_status_line 100 fail", !push_status_line(&mut sl_buf, 100, b"Continue"));
    c.truth("s10 push_status_line 199 fail", !push_status_line(&mut sl_buf, 199, b"Info"));
    c.truth("s10 push_status_line 600 fail", !push_status_line(&mut sl_buf, 600, b"Bad"));
    c.truth("s10 push_status_line CR fail", !push_status_line(&mut sl_buf, 200, b"O\rK"));
    c.truth("s10 push_status_line LF fail", !push_status_line(&mut sl_buf, 200, b"O\nK"));
    c.bytes("s10 push_status_line unchanged on fail", sl_buf.as_slice(), sl_saved.as_slice());

    // push_extra_header valid & fail-closed
    let mut eh_buf = Vec::new();
    c.truth("s10 push_extra_header allowed", push_extra_header(&mut eh_buf, b"X-Request-Id", b"abc-1"));
    c.bytes("s10 push_extra_header bytes", eh_buf.as_slice(), b"X-Request-Id: abc-1\r\n");
    let eh_saved = eh_buf.clone();
    let bad_hdrs: [(&[u8], &[u8]); 9] = [
        (b"Content-Length", b"5"),
        (b"cOnTeNt-LeNgTh", b"5"),
        (b"Transfer-Encoding", b"chunked"),
        (b"Connection", b"keep-alive"),
        (b"Upgrade", b"h2c"),
        (b"Trailer", b"X-T"),
        (b"Set-Cookie", b"a=b"),
        (b"Bad Name", b"v"),
        (b"X-Ok", b"bad\r\nInjected: 1"),
    ];
    let mut bhi = 0;
    while bhi < bad_hdrs.len() {
        c.truth("s10 push_extra_header reject", !push_extra_header(&mut eh_buf, bad_hdrs[bhi].0, bad_hdrs[bhi].1));
        bhi += 1;
    }
    c.bytes("s10 push_extra_header unchanged on fail", eh_buf.as_slice(), eh_saved.as_slice());

    // serialize_fixed_response whole wire structure, including body containing `\r\n\r\n`
    let pack_pairs = |items: &[(&[u8], &[u8])]| -> (Vec<u8>, Vec<Pair>) {
        let mut hbuf = Vec::new();
        let mut pairs = Vec::new();
        let mut k = 0;
        while k < items.len() {
            let ks = hbuf.len();
            hbuf.extend_from_slice(items[k].0);
            let ke = hbuf.len();
            let vs = hbuf.len();
            hbuf.extend_from_slice(items[k].1);
            let ve = hbuf.len();
            pairs.push(Pair {
                key: Span { start: ks, end: ke },
                value: Span { start: vs, end: ve },
            });
            k += 1;
        }
        (hbuf, pairs)
    };

    let (hb1, hp1) = pack_pairs(&[(b"Content-Type", b"text/plain"), (b"X-Request-Id", b"r1")]);
    c.truth("s10 all_normalized_header_pairs ok", all_normalized_header_pairs(hb1.as_slice(), hp1.as_slice()));
    let crlfcrlf_body = b"a\r\n\r\nb";
    let w200 = serialize_fixed_response(200, b"OK", hb1.as_slice(), hp1.as_slice(), false, crlfcrlf_body);
    c.truth("s10 w200 some", matches!(w200, Some(_)));
    if let Some(wire) = w200 {
        let want = b"HTTP/1.1 200 OK\r\nContent-Type: text/plain\r\nX-Request-Id: r1\r\nX-Content-Type-Options: nosniff\r\nContent-Length: 6\r\nConnection: close\r\n\r\na\r\n\r\nb";
        c.bytes("s10 w200 exact wire", wire.as_slice(), want);
        let boundary = find_head_end(wire.as_slice());
        c.truth("s10 w200 head boundary exact", boundary == Some(want.len() - crlfcrlf_body.len()));
        if let Some(end) = boundary {
            c.bytes("s10 w200 body slice exact", &wire[end..], crlfcrlf_body);
            let lines = split_lines(&wire[..end - 2]);
            c.truth("s10 w200 line count == 6", lines.len() == 6);
            c.bytes("s10 w200 line 0", span_bytes(wire.as_slice(), lines[0]), b"HTTP/1.1 200 OK");
            c.bytes("s10 w200 line 1", span_bytes(wire.as_slice(), lines[1]), b"Content-Type: text/plain");
            c.bytes("s10 w200 line 2", span_bytes(wire.as_slice(), lines[2]), b"X-Request-Id: r1");
            c.bytes("s10 w200 line 3", span_bytes(wire.as_slice(), lines[3]), b"X-Content-Type-Options: nosniff");
            c.bytes("s10 w200 line 4", span_bytes(wire.as_slice(), lines[4]), b"Content-Length: 6");
            c.bytes("s10 w200 line 5", span_bytes(wire.as_slice(), lines[5]), b"Connection: close");
        }
    }
    let w200_head = serialize_fixed_response(200, b"OK", hb1.as_slice(), hp1.as_slice(), true, b"hello");
    c.truth(
        "s10 w200 HEAD exact",
        w200_head.as_deref()
            == Some(b"HTTP/1.1 200 OK\r\nContent-Type: text/plain\r\nX-Request-Id: r1\r\nX-Content-Type-Options: nosniff\r\nContent-Length: 5\r\nConnection: close\r\n\r\n".as_slice()),
    );
    let w204 = serialize_fixed_response(204, b"No Content", b"", &[], false, b"ignored");
    c.truth(
        "s10 w204 exact",
        w204.as_deref()
            == Some(b"HTTP/1.1 204 No Content\r\nX-Content-Type-Options: nosniff\r\nConnection: close\r\n\r\n".as_slice()),
    );
    let w205 = serialize_fixed_response(205, b"Reset Content", b"", &[], false, b"ignored");
    c.truth(
        "s10 w205 exact",
        w205.as_deref()
            == Some(b"HTTP/1.1 205 Reset Content\r\nX-Content-Type-Options: nosniff\r\nContent-Length: 0\r\nConnection: close\r\n\r\n".as_slice()),
    );
    let w304 = serialize_fixed_response(304, b"Not Modified", b"", &[], false, b"ignored");
    c.truth(
        "s10 w304 exact",
        w304.as_deref()
            == Some(b"HTTP/1.1 304 Not Modified\r\nX-Content-Type-Options: nosniff\r\nConnection: close\r\n\r\n".as_slice()),
    );
    // Fail-closed cases for serialize_fixed_response
    let (hb_res, hp_res) = pack_pairs(&[(b"Content-Length", b"1")]);
    c.truth("s10 all_normalized_header_pairs rejects reserved", !all_normalized_header_pairs(hb_res.as_slice(), hp_res.as_slice()));
    c.truth("s10 serialize_fixed_response rejects reserved", serialize_fixed_response(200, b"OK", hb_res.as_slice(), hp_res.as_slice(), false, b"").is_none());
    c.truth("s10 serialize_fixed_response rejects 100", serialize_fixed_response(100, b"Continue", b"", &[], false, b"").is_none());
    c.truth("s10 serialize_fixed_response rejects 600", serialize_fixed_response(600, b"Bad", b"", &[], false, b"").is_none());
    c.truth("s10 serialize_fixed_response rejects CRLF reason", serialize_fixed_response(200, b"O\r\nK", b"", &[], false, b"").is_none());
    let oob_pair = [Pair { key: Span { start: 0, end: 5 }, value: Span { start: 0, end: 0 } }];
    c.truth("s10 all_normalized_header_pairs rejects oob", !all_normalized_header_pairs(b"ab", &oob_pair));
    c.truth("s10 serialize_fixed_response rejects oob", serialize_fixed_response(200, b"OK", b"ab", &oob_pair, false, b"").is_none());

    run_fast_oracles(&mut c);
    if exhaustive {
        run_exhaustive_oracles(&mut c, seed);
        std::println!("cascabel_core self-check (exhaustive, seed=0x{:x}): {} checks, {} failed", seed, c.run, c.failed);
    } else {
        std::println!("cascabel_core self-check: {} checks, {} failed", c.run, c.failed);
    }
    if c.failed > 0 {
        std::process::exit(1);
    }
}
