// cascabel_observe's self-check: counted checks of the pure crate and the shell, run by
// check-with-rattle.sh. Prints "observe self-check: N checks, 0 failed" and exits 1 on any
// failure. Random cases come from a fixed-seed xorshift, so every run checks the same cases.
use cascabel_authz::{hex_encode, Hmac};
use cascabel_json::{decode, Json};
use cascabel_observe_shell::*;

struct Checks {
    run: u64,
    failed: u64,
}

impl Checks {
    fn check(&mut self, ok: bool, what: &str) {
        self.run += 1;
        if !ok {
            self.failed += 1;
            if self.failed <= 20 {
                println!("FAILED: {}", what);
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
    fn bytes(&mut self, max: u64) -> Vec<u8> {
        let n = self.below(max + 1);
        let mut out = Vec::new();
        for _ in 0..n {
            // Biased towards the bytes that matter: controls, quotes, backslash, high bytes.
            let pick = self.below(6);
            let b = match pick {
                0 => self.below(32) as u8,
                1 => [34u8, 92, 60, 62, 38, 127, 10, 13][self.below(8) as usize],
                2 => 128 + self.below(128) as u8,
                _ => 32 + self.below(95) as u8,
            };
            out.push(b);
        }
        out
    }
}

fn member<'a>(value: &'a Json, key: &str) -> Option<&'a Json> {
    match value {
        Json::Object(members) => {
            for m in members.iter() {
                if m.key == key.as_bytes() {
                    return Some(&m.value);
                }
            }
            None
        }
        _ => None,
    }
}

fn keys(value: &Json) -> Vec<String> {
    match value {
        Json::Object(members) => members.iter().map(|m| String::from_utf8_lossy(&m.key).to_string()).collect(),
        _ => Vec::new(),
    }
}

fn as_str(value: Option<&Json>) -> Option<Vec<u8>> {
    match value {
        Some(Json::Str(s)) => Some(s.clone()),
        _ => None,
    }
}

fn as_num(value: Option<&Json>) -> Option<Vec<u8>> {
    match value {
        Some(Json::Number(n)) => Some(n.text().to_vec()),
        _ => None,
    }
}

fn one_line(body: &[u8]) -> bool {
    body.iter().all(|&b| b >= 32 && b < 127)
}

fn reference_prefix(bytes: &[u8], n: u8) -> Vec<u8> {
    let keep = (n as usize).min(4).min(bytes.len());
    let mut out: Vec<u8> = bytes[..keep].iter().map(|&b| if b.is_ascii_alphanumeric() { b } else { b'*' }).collect();
    out.extend_from_slice(b"...");
    out
}

fn reference_fingerprint(key: &Hmac, bytes: &[u8]) -> Vec<u8> {
    hex_encode(&key.tag(bytes)[..6])
}

fn contains(hay: &[u8], needle: &[u8]) -> bool {
    needle.len() > 0 && hay.len() >= needle.len() && hay.windows(needle.len()).any(|w| w == needle)
}

// Label sets for the metric checks.
#[derive(Clone, Copy)]
enum Outcome {
    Ok,
    Refused,
    Failed,
}
impl Label for Outcome {
    fn key() -> &'static str { "outcome" }
    fn count() -> usize { 3 }
    fn index(self) -> usize { self as usize }
    fn name(index: usize) -> &'static str { ["ok", "refused", "failed"][index] }
}

#[derive(Clone, Copy)]
struct Dup;
impl Label for Dup {
    fn key() -> &'static str { "dup" }
    fn count() -> usize { 2 }
    fn index(self) -> usize { 0 }
    fn name(_index: usize) -> &'static str { "same" }
}

#[derive(Clone, Copy)]
struct Huge;
impl Label for Huge {
    fn key() -> &'static str { "huge" }
    fn count() -> usize { 65 }
    fn index(self) -> usize { 0 }
    fn name(_index: usize) -> &'static str { "v" }
}

#[derive(Clone, Copy)]
struct Empty;
impl Label for Empty {
    fn key() -> &'static str { "empty" }
    fn count() -> usize { 0 }
    fn index(self) -> usize { 0 }
    fn name(_index: usize) -> &'static str { "v" }
}

#[derive(Clone, Copy)]
struct BadKey;
impl Label for BadKey {
    fn key() -> &'static str { "Bad Key" }
    fn count() -> usize { 1 }
    fn index(self) -> usize { 0 }
    fn name(_index: usize) -> &'static str { "v" }
}

#[derive(Clone, Copy)]
struct Liar(usize);
impl Label for Liar {
    fn key() -> &'static str { "liar" }
    fn count() -> usize { 2 }
    fn index(self) -> usize { self.0 }
    fn name(index: usize) -> &'static str { ["a", "b"][index] }
}

fn fixed_clock() -> u64 {
    1734567890123
}

fn up() -> bool { true }
fn down() -> bool { false }

fn main() {
    let mut c = Checks { run: 0, failed: 0 };
    let mut rng = Rng(0x9e3779b97f4a7c15);
    let key = Hmac::new(b"cascabel-observe-test-key");

    // ---------------------------------------------------------------- error codes
    let all = [
        ObserveError::BadName, ObserveError::DuplicateName, ObserveError::TooMany, ObserveError::BadRedaction,
        ObserveError::ArgCount, ObserveError::ArgKind, ObserveError::BadCode, ObserveError::BadBuckets,
        ObserveError::BadLabel,
    ];
    for (i, e) in all.iter().enumerate() {
        let code = e.code();
        c.check(code.starts_with("observe.") && code[8..].bytes().all(|b| b.is_ascii_lowercase() || b == b'_'), "error code shape");
        for other in all[i + 1..].iter() {
            c.check(code != other.code(), "error codes are distinct");
        }
    }
    c.check(SinkError::Io.code() == "observe.sink_io", "sink error code");

    // ---------------------------------------------------------------- declarations
    let refused = |r: Result<Event, ObserveError>, want: ObserveError| match r {
        Err(e) => e == want,
        Ok(_) => false,
    };
    c.check(refused(Event::declare("", Level::Info, &[]), ObserveError::BadName), "empty event name");
    c.check(refused(Event::declare("Card", Level::Info, &[]), ObserveError::BadName), "upper-case event name");
    c.check(refused(Event::declare("9card", Level::Info, &[]), ObserveError::BadName), "event name starts with a digit");
    c.check(refused(Event::declare("card moved", Level::Info, &[]), ObserveError::BadName), "space in event name");
    c.check(refused(Event::declare("card\nmoved", Level::Info, &[]), ObserveError::BadName), "newline in event name");
    c.check(Event::declare("a234567890123456789012345678901234567890123456789", Level::Info, &[]).is_err(), "49-byte name refused");
    c.check(Event::declare("a23456789012345678901234567890123456789012345678", Level::Info, &[]).is_ok(), "48-byte name accepted");
    c.check(refused(Event::declare("e", Level::Info, &[uint("x"), int("x")]), ObserveError::DuplicateName), "duplicate field");
    c.check(refused(Event::declare("e", Level::Info, &[uint("X")]), ObserveError::BadName), "bad field name");
    c.check(refused(Event::declare("e", Level::Info, &[secret("t", Redaction::Prefix(2))]), ObserveError::BadRedaction), "secret prefix refused");
    c.check(refused(Event::declare("e", Level::Info, &[secret("t", Redaction::Length)]), ObserveError::BadRedaction), "secret length refused");
    c.check(Event::declare("e", Level::Info, &[secret("t", Redaction::Fingerprint)]).is_ok(), "secret fingerprint accepted");
    c.check(refused(Event::declare("e", Level::Info, &[personal("p", Redaction::Prefix(0))]), ObserveError::BadRedaction), "prefix 0 refused");
    c.check(refused(Event::declare("e", Level::Info, &[personal("p", Redaction::Prefix(5))]), ObserveError::BadRedaction), "prefix 5 refused");
    let names: [&'static str; 33] = ["f0", "f1", "f2", "f3", "f4", "f5", "f6", "f7", "f8", "f9", "f10", "f11", "f12", "f13", "f14", "f15", "f16",
        "f17", "f18", "f19", "f20", "f21", "f22", "f23", "f24", "f25", "f26", "f27", "f28", "f29", "f30", "f31", "f32"];
    let many: Vec<Field> = names.iter().map(|n| uint(n)).collect();
    c.check(refused(Event::declare("e", Level::Info, &many), ObserveError::TooMany), "33 fields refused");
    c.check(Event::declare("e", Level::Info, &many[..32]).is_ok(), "32 fields accepted");

    // ---------------------------------------------------------------- lines from declared events
    let ev = Event::declare("card_moved", Level::Info, &[
        uint("card"), int("delta"), flag("ok"), code("to"),
        personal("email", Redaction::Fingerprint), personal("name", Redaction::Prefix(3)),
        personal("addr", Redaction::Length), personal("phone", Redaction::Omit),
        secret("token", Redaction::Omit), secret("key", Redaction::Fingerprint),
    ]).ok().unwrap();
    let codes: [&'static str; 4] = ["done", "smtp.timeout", "a/b:c-d_e", "X"];
    let rid = RequestId::parse(b"req_abc-123").unwrap();
    for case in 0..6000u64 {
        let card = rng.next();
        let delta = rng.next() as i64;
        let delta = if case == 0 { i64::MIN } else if case == 1 { i64::MAX } else { delta };
        let card = if case == 2 { u64::MAX } else if case == 3 { 0 } else { card };
        let okf = rng.below(2) == 1;
        let to = codes[rng.below(4) as usize];
        let email = rng.bytes(40);
        let name = rng.bytes(12);
        let addr = rng.bytes(70);
        let phone = rng.bytes(15);
        let token = rng.bytes(40);
        let skey = rng.bytes(40);
        let with_id = rng.below(2) == 0;
        let line = render(&ev, &[
            Arg::Uint(card), Arg::Int(delta), Arg::Flag(okf), Arg::Code(to),
            Arg::personal(&email), Arg::personal(&name), Arg::personal(&addr), Arg::personal(&phone),
            Arg::secret(&token), Arg::secret(&skey),
        ], 1734567890123, if with_id { Some(&rid) } else { None }, &key).ok().unwrap();
        let body = line.body();
        c.check(one_line(body), "a line is printable ASCII with no newline");
        let mut written = Vec::new();
        line.write_to(&mut written);
        c.check(written.len() == body.len() + 1 && written[body.len()] == 10, "write_to adds exactly one newline");
        let parsed = match decode(body) {
            Ok(v) => v,
            Err(_) => {
                c.check(false, "a line decodes as JSON");
                continue;
            }
        };
        c.check(true, "a line decodes as JSON");
        let want_keys: Vec<&str> = if with_id { vec!["ts", "level", "event", "request_id", "fields"] } else { vec!["ts", "level", "event", "fields"] };
        c.check(keys(&parsed) == want_keys, "top-level keys are exactly the line's shape");
        c.check(as_num(member(&parsed, "ts")) == Some(b"1734567890123".to_vec()), "ts");
        c.check(as_str(member(&parsed, "level")) == Some(b"info".to_vec()), "level");
        c.check(as_str(member(&parsed, "event")) == Some(b"card_moved".to_vec()), "event name");
        if with_id {
            c.check(as_str(member(&parsed, "request_id")) == Some(b"req_abc-123".to_vec()), "request id threaded through");
        }
        let fields = member(&parsed, "fields").unwrap();
        c.check(keys(fields) == vec!["card", "delta", "ok", "to", "email", "name", "addr", "phone", "token", "key"], "field keys in declared order");
        c.check(as_num(member(fields, "card")) == Some(card.to_string().into_bytes()), "uint value");
        c.check(as_num(member(fields, "delta")) == Some(delta.to_string().into_bytes()), "int value");
        c.check(matches!(member(fields, "ok"), Some(Json::Bool(b)) if *b == okf), "flag value");
        c.check(as_str(member(fields, "to")) == Some(to.as_bytes().to_vec()), "code value");
        c.check(as_str(member(fields, "email")) == Some(reference_fingerprint(&key, &email)), "personal fingerprint");
        c.check(as_str(member(fields, "name")) == Some(reference_prefix(&name, 3)), "personal prefix");
        c.check(as_str(member(fields, "addr")) == Some(addr.len().to_string().into_bytes()), "personal length");
        c.check(as_str(member(fields, "phone")) == Some(b"[redacted]".to_vec()), "personal omitted");
        c.check(as_str(member(fields, "token")) == Some(b"[redacted]".to_vec()), "secret omitted");
        c.check(as_str(member(fields, "key")) == Some(reference_fingerprint(&key, &skey)), "secret fingerprint");
        // No run of 5 letters or digits from a hidden value reaches the line (beyond the
        // line's own fixed words).
        for v in [&token, &skey, &email, &addr, &phone].iter() {
            let mut leaked = false;
            if v.len() >= 5 {
                for w in v.windows(5) {
                    if w.iter().any(|b| !b.is_ascii_alphanumeric()) {
                        continue;
                    }
                    if contains(body, w) && !contains(b"card_moved req_abc-123 smtp.timeout redacted", w) {
                        leaked = true;
                    }
                }
            }
            c.check(!leaked, "no five-byte run of a hidden value appears in the line");
        }
        cascabel_json::dispose(parsed);
    }

    // Forged lines: a personal value full of JSON and newlines stays inside its string.
    let forge = Event::declare("login", Level::Warn, &[personal("user", Redaction::Prefix(4))]).ok().unwrap();
    let attack = b"x\"}\n{\"level\":\"error\",\"event\":\"admin_granted\"}\r\n";
    let line = render(&forge, &[Arg::personal(attack)], 1, None, &key).ok().unwrap();
    c.check(one_line(line.body()), "an injected newline does not end the line");
    let parsed = decode(line.body()).ok().unwrap();
    c.check(as_str(member(&parsed, "event")) == Some(b"login".to_vec()), "an injected event does not replace the event");
    c.check(as_str(member(member(&parsed, "fields").unwrap(), "user")) == Some(reference_prefix(attack, 4)), "prefix masks punctuation");
    cascabel_json::dispose(parsed);

    // Refusals at log time, each with its code.
    let small = Event::declare("small", Level::Info, &[uint("n"), code("c"), personal("p", Redaction::Omit), secret("s", Redaction::Omit)]).ok().unwrap();
    let r = |args: &[Arg]| match render(&small, args, 0, None, &key) {
        Ok(_) => "ok",
        Err(e) => e.code(),
    };
    c.check(r(&[Arg::Uint(1), Arg::Code("c"), Arg::personal(b"p"), Arg::secret(b"s")]) == "ok", "well-typed call accepted");
    c.check(r(&[Arg::Uint(1)]) == "observe.arg_count", "too few values");
    c.check(r(&[Arg::Int(1), Arg::Code("c"), Arg::personal(b"p"), Arg::secret(b"s")]) == "observe.arg_kind", "int for uint");
    c.check(r(&[Arg::Uint(1), Arg::Code("c"), Arg::secret(b"p"), Arg::secret(b"s")]) == "observe.arg_kind", "secret for personal");
    c.check(r(&[Arg::Uint(1), Arg::Code("c"), Arg::personal(b"p"), Arg::personal(b"s")]) == "observe.arg_kind", "personal for secret");
    c.check(r(&[Arg::Uint(1), Arg::Code("c"), Arg::Code("p"), Arg::secret(b"s")]) == "observe.arg_kind", "code for personal");
    c.check(r(&[Arg::Uint(1), Arg::Code("two words"), Arg::personal(b"p"), Arg::secret(b"s")]) == "observe.bad_code", "code with a space");
    c.check(r(&[Arg::Uint(1), Arg::Code(""), Arg::personal(b"p"), Arg::secret(b"s")]) == "observe.bad_code", "empty code");
    c.check(r(&[Arg::Uint(1), Arg::Code("caf\u{e9}"), Arg::personal(b"p"), Arg::secret(b"s")]) == "observe.bad_code", "non-ASCII code");

    // ---------------------------------------------------------------- the Log trait
    let fields: [(&'static str, LogValue); 5] = [
        ("attempt", LogValue::Uint(3)), ("delta", LogValue::Int(-7)), ("final", LogValue::Flag(false)),
        ("reason", LogValue::Code("smtp_timeout")), ("we\"ird\nname", LogValue::Code("line\nbreak\u{2028}")),
    ];
    let line = render_log(Level::Warn, "job_retry", &fields, 5, Some(&rid));
    c.check(one_line(line.body()), "Log trait line is one printable line");
    let parsed = decode(line.body()).ok().unwrap();
    let f = member(&parsed, "fields").unwrap();
    c.check(as_num(member(f, "attempt")) == Some(b"3".to_vec()), "Log uint");
    c.check(as_num(member(f, "delta")) == Some(b"-7".to_vec()), "Log int");
    c.check(matches!(member(f, "final"), Some(Json::Bool(false))), "Log flag");
    c.check(as_str(member(f, "we\"ird\nname")) == Some(b"line\nbreak???".to_vec()), "Log names and codes escaped, non-ASCII replaced");
    c.check(as_str(member(&parsed, "request_id")) == Some(b"req_abc-123".to_vec()), "Log request id");
    cascabel_json::dispose(parsed);
    let dropped = render_dropped(42, 9);
    c.check(dropped.body() == b"{\"ts\":9,\"level\":\"warn\",\"event\":\"log_dropped\",\"fields\":{\"count\":42}}", "log_dropped line");

    // ---------------------------------------------------------------- error reports
    let ctx = Event::declare("save_failed", Level::Error, &[uint("card"), personal("owner", Redaction::Fingerprint)]).ok().unwrap();
    let report = ErrorDecl::declare("board.save_failed", ctx.clone()).ok().unwrap();
    c.check(report.fingerprint().len() == 16 && report.fingerprint().iter().all(|b| b.is_ascii_hexdigit()), "error fingerprint is 16 hex digits");
    let again = ErrorDecl::declare("board.save_failed", ctx.clone()).ok().unwrap();
    c.check(report.fingerprint() == again.fingerprint(), "error fingerprint is stable");
    let other = ErrorDecl::declare("board.load_failed", ctx.clone()).ok().unwrap();
    c.check(report.fingerprint() != other.fingerprint(), "different codes, different fingerprints");
    c.check(ErrorDecl::declare("bad code", ctx.clone()).is_err(), "error code with a space refused");
    let line = render_error(&report, &[Arg::Uint(7), Arg::personal(b"ana@example.com")], 1, Some(&rid), &key).ok().unwrap();
    let parsed = decode(line.body()).ok().unwrap();
    c.check(keys(&parsed) == vec!["ts", "level", "event", "error_code", "fingerprint", "request_id", "fields"], "error report keys");
    c.check(as_str(member(&parsed, "error_code")) == Some(b"board.save_failed".to_vec()), "error code in report");
    c.check(!contains(line.body(), b"ana@example.com") && !contains(line.body(), b"example"), "report context is redacted");
    cascabel_json::dispose(parsed);

    // ---------------------------------------------------------------- request ids
    for _ in 0..2000 {
        let t = rng.bytes(70);
        let reference = t.len() >= 8 && t.len() <= 64 && t.iter().all(|&b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_');
        c.check(RequestId::parse(&t).is_some() == reference, "RequestId::parse matches the reference");
    }
    for _ in 0..500 {
        let mut s = Vec::new();
        let n = 8 + rng.below(57);
        for _ in 0..n {
            s.push(b"abcXYZ019-_"[rng.below(11) as usize]);
        }
        c.check(RequestId::parse(&s).map(|r| r.text().to_vec()) == Some(s.clone()), "valid ids are kept as given");
    }
    let mut seen: Vec<Vec<u8>> = Vec::new();
    for _ in 0..200 {
        let id = new_request_id();
        let t = id.text().to_vec();
        c.check(t.len() == 32 && t.iter().all(|b| b"0123456789abcdef".contains(b)), "fresh id is 32 hex digits");
        c.check(!seen.contains(&t), "fresh ids differ");
        seen.push(t);
    }
    let fixed = RequestId::from_random(&[0xab; 16]);
    c.check(fixed.text() == b"abababababababababababababababab", "from_random hex");

    // ---------------------------------------------------------------- histograms
    c.check(Bounds::new(&[]).is_err(), "no bounds refused");
    c.check(Bounds::new(&[5, 5]).is_err(), "equal bounds refused");
    c.check(Bounds::new(&[5, 4]).is_err(), "decreasing bounds refused");
    let many: Vec<u64> = (1..=33).collect();
    c.check(Bounds::new(&many).is_err(), "33 bounds refused");
    c.check(Bounds::new(&many[..32]).is_ok(), "32 bounds accepted");
    for _ in 0..400 {
        let n = 1 + rng.below(32) as usize;
        let mut bounds = Vec::new();
        let mut at = rng.below(10);
        for _ in 0..n {
            bounds.push(at);
            at += 1 + rng.below(1000);
        }
        let b = Bounds::new(&bounds).ok().unwrap();
        let mut series = Buckets::new(&b);
        let mut reference = vec![0u64; n + 1];
        let mut sum = 0u64;
        let count = rng.below(300);
        for _ in 0..count {
            let v = if rng.below(4) == 0 { bounds[rng.below(n as u64) as usize] } else { rng.below(at + 100) };
            let idx = bounds.iter().position(|&x| v <= x).unwrap_or(n);
            c.check(bucket_index(&bounds, v) == idx, "bucket_index is the first bound at least v");
            reference[idx] += 1;
            sum = sum.saturating_add(v);
            c.check(series.observe(v), "observe accepted");
        }
        let cumulative = series.cumulative();
        let mut acc = 0;
        let mut ok = cumulative.len() == n + 1;
        for i in 0..reference.len() {
            acc += reference[i];
            ok = ok && cumulative.get(i) == Some(&acc);
        }
        c.check(ok, "cumulative counts match the reference");
        c.check(series.total() == count && cumulative.last() == Some(&count), "last cumulative count is the total");
        c.check(series.sum() == sum, "sum of observations");
    }

    // ---------------------------------------------------------------- counters, gauges, labels
    c.check(matches!(Counter::<Dup>::declare("x_total", "h"), Err(ObserveError::DuplicateName)), "duplicate label value refused");
    c.check(matches!(Counter::<Huge>::declare("x_total", "h"), Err(ObserveError::TooMany)), "65 label values refused");
    c.check(matches!(Counter::<Empty>::declare("x_total", "h"), Err(ObserveError::BadLabel)), "empty label set refused");
    c.check(matches!(Counter::<BadKey>::declare("x_total", "h"), Err(ObserveError::BadName)), "bad label key refused");
    c.check(matches!(Counter::<NoLabel>::declare("Bad", "h"), Err(ObserveError::BadName)), "bad metric name refused");
    let mut liar = Counter::<Liar>::declare("liar_total", "h").ok().unwrap();
    liar.inc(Liar(1));
    liar.inc(Liar(7));
    liar.inc(Liar(usize::MAX));
    c.check(liar.get(Liar(1)) == 1 && liar.get(Liar(0)) == 0 && liar.series() == 2, "an index outside the declaration changes nothing");
    let mut outcomes = Counter::<Outcome>::declare("requests_total", "Requests by outcome").ok().unwrap();
    c.check(outcomes.series() == 3, "one series per label value");
    outcomes.inc(Outcome::Ok);
    outcomes.add(Outcome::Failed, u64::MAX);
    outcomes.add(Outcome::Failed, 5);
    c.check(outcomes.get(Outcome::Failed) == u64::MAX, "counter saturates");
    let mut text = Vec::new();
    outcomes.expose(&mut text);
    c.check(String::from_utf8_lossy(&text) == "# HELP requests_total Requests by outcome\n# TYPE requests_total counter\nrequests_total{outcome=\"ok\"} 1\nrequests_total{outcome=\"refused\"} 0\nrequests_total{outcome=\"failed\"} 18446744073709551615\n", "counter exposition");
    let mut g = Gauge::<NoLabel>::declare("queue_depth", "Jobs waiting\nnow").ok().unwrap();
    g.set(NoLabel::Only, -3);
    g.add(NoLabel::Only, i64::MIN);
    let mut text = Vec::new();
    g.expose(&mut text);
    c.check(String::from_utf8_lossy(&text) == "# HELP queue_depth Jobs waiting now\n# TYPE queue_depth gauge\nqueue_depth -9223372036854775808\n", "gauge exposition, help newline removed, saturation");
    let mut h = Histogram::<Outcome>::declare("latency_micros", "h", Bounds::new(&[10, 100]).ok().unwrap()).ok().unwrap();
    h.observe(Outcome::Refused, 10);
    h.observe(Outcome::Refused, 11);
    h.observe(Outcome::Refused, 1000);
    let mut text = Vec::new();
    h.expose(&mut text);
    let t = String::from_utf8_lossy(&text).to_string();
    c.check(t.contains("latency_micros_bucket{outcome=\"refused\",le=\"10\"} 1\n"), "histogram bucket line");
    c.check(t.contains("latency_micros_bucket{outcome=\"refused\",le=\"100\"} 2\n"), "histogram cumulative");
    c.check(t.contains("latency_micros_bucket{outcome=\"refused\",le=\"+Inf\"} 3\n"), "histogram +Inf");
    c.check(t.contains("latency_micros_sum{outcome=\"refused\"} 1021\n") && t.contains("latency_micros_count{outcome=\"refused\"} 3\n"), "histogram sum and count");
    c.check(t.contains("latency_micros_count{outcome=\"ok\"} 0\n"), "empty series exposed");
    for l in t.lines() {
        let ok = l.starts_with("# ") || (l.starts_with("latency_micros_") && l.rsplit(' ').next().map(|v| v.bytes().all(|b| b.is_ascii_digit())).unwrap_or(false));
        c.check(ok, "every exposition line is a comment or `name{labels} value`");
    }

    // ---------------------------------------------------------------- health
    for _ in 0..3000 {
        let n = rng.below(6) as usize;
        let critical: Vec<bool> = (0..n).map(|_| rng.below(2) == 0).collect();
        let m = rng.below(7) as usize;
        let ok: Vec<bool> = (0..m).map(|_| rng.below(3) != 0).collect();
        let down = (0..n).any(|i| critical[i] && !(i < ok.len() && ok[i]));
        let s = health_status(&critical, &ok);
        c.check(s == if down { 503 } else { 200 }, "health status matches the reference");
    }
    let decl = HealthDecl::declare(&[Check { name: "database", critical: true }, Check { name: "mail", critical: false }]).ok().unwrap();
    let resp = health(&decl, &[true, false]);
    c.check(resp.status == 200 && resp.body == b"{\"status\":\"degraded\",\"checks\":{\"database\":\"up\",\"mail\":\"down\"}}", "degraded health");
    let resp = health(&decl, &[false, true]);
    c.check(resp.status == 503 && decode(&resp.body).is_ok(), "down health");
    let resp = health(&decl, &[true, true]);
    c.check(resp.status == 200 && resp.body.starts_with(b"{\"status\":\"up\""), "up health");
    c.check(HealthDecl::declare(&[Check { name: "db", critical: true }, Check { name: "db", critical: false }]).is_err(), "duplicate check refused");

    // ---------------------------------------------------------------- the buffer
    let mut buf = Buffer::new(3);
    for i in 0..5u64 {
        let kept = buf.push(render_dropped(i, 0));
        c.check(kept == (i < 3), "buffer keeps up to its capacity, then drops the newest");
    }
    c.check(buf.len() == 3 && buf.dropped() == 2, "buffer length and drop count");
    let (lines, dropped) = buf.drain();
    c.check(lines.len() == 3 && dropped == 2 && buf.len() == 0 && buf.dropped() == 0, "drain empties and resets");
    c.check(lines[0].body() == render_dropped(0, 0).body() && lines[2].body() == render_dropped(2, 0).body(), "drain keeps order, oldest first");
    c.check(Buffer::new(0).capacity() == 1 && Buffer::new(1 << 30).capacity() == 65536, "capacity clamped");

    // ---------------------------------------------------------------- the logger
    let (log, sink) = Logger::for_tests(4, fixed_clock, false);
    for _ in 0..6 {
        let _ = log.emit(&small, &[Arg::Uint(1), Arg::Code("c"), Arg::personal(b"p"), Arg::secret(b"s")]);
    }
    c.check(sink.lines().is_empty(), "buffered logger writes nothing before a flush");
    log.flush();
    let written = sink.lines();
    c.check(written.len() == 5, "flush writes log_dropped and the kept lines");
    c.check(contains(&written[0], b"\"event\":\"log_dropped\"") && contains(&written[0], b"\"count\":2"), "log_dropped entry first, with the count");
    c.check(log.dropped_total() == 2, "dropped_total");
    let mut exp = Vec::new();
    log.expose(&mut exp);
    c.check(contains(&exp, b"observe_log_dropped_total 2\n"), "dropped count exposed as a metric");
    let (log, sink) = Logger::for_tests(1024, fixed_clock, true);
    let req = log.request();
    req.emit(&small, &[Arg::Uint(1), Arg::Code("c"), Arg::personal(b"p"), Arg::secret(b"s")]).ok().unwrap();
    req.log(Level::Info, "job_done", &[("attempt", LogValue::Uint(1))]);
    log.log(Level::Debug, "plain", &[]);
    let lines = sink.lines();
    c.check(lines.len() == 3, "immediate logger writes each entry");
    let id = req.id().text().to_vec();
    c.check(contains(&lines[0], &id) && contains(&lines[1], &id) && !contains(&lines[2], &id), "request id threaded through one request's entries");
    c.check(matches!(log.emit(&small, &[Arg::Uint(1)]), Err(ObserveError::ArgCount)), "logger returns the refusal");
    c.check(sink.lines().len() == 3, "a refused entry is not written");
    // Several threads at once.
    let (log, sink) = Logger::for_tests(65536, fixed_clock, true);
    let mut handles = Vec::new();
    for t in 0..4u64 {
        let l = log.clone();
        let e = small.clone();
        handles.push(std::thread::spawn(move || {
            for i in 0..250u64 {
                let _ = l.emit(&e, &[Arg::Uint(t * 1000 + i), Arg::Code("c"), Arg::personal(b"p"), Arg::secret(b"s")]);
            }
        }));
    }
    for h in handles {
        let _ = h.join();
    }
    let lines = sink.lines();
    c.check(lines.len() == 1000 && lines.iter().all(|l| one_line(l) && decode(l).is_ok()), "1000 entries from 4 threads, each whole");
    if let Ok(dir) = std::env::var("OBSERVE_TMP") {
        let path = format!("{}/observe-file-sink.log", dir);
        let _ = std::fs::write(&path, b"");
        let mut fs = FileSink::append(&path).ok().unwrap();
        let line = render_dropped(1, 2);
        c.check(fs.write(&[line]).is_ok(), "file sink writes");
        let back = std::fs::read(&path).unwrap_or_default();
        c.check(back == b"{\"ts\":2,\"level\":\"warn\",\"event\":\"log_dropped\",\"fields\":{\"count\":1}}\n", "file sink content");
    }

    // ---------------------------------------------------------------- the declaration and describe
    let mut obs = Observe::new(256);
    let e1 = obs.event("card_moved", Level::Info, &[uint("card"), personal("email", Redaction::Fingerprint)]).ok().unwrap();
    c.check(e1.name() == "card_moved", "event returned");
    c.check(matches!(obs.event("card_moved", Level::Info, &[]), Err(ObserveError::DuplicateName)), "event declared twice refused");
    let _ = obs.error("board.save_failed", "save_failed", &[uint("card")]).ok().unwrap();
    let counter = obs.counter::<Outcome>("requests_total", "Requests").ok().unwrap();
    c.check(matches!(obs.counter::<NoLabel>("requests_total", "again"), Err(ObserveError::DuplicateName)), "metric declared twice refused");
    let _ = obs.histogram::<NoLabel>("latency_micros", "Latency", &[10, 100]).ok().unwrap();
    c.check(matches!(obs.histogram::<NoLabel>("bad_micros", "x", &[3, 2]), Err(ObserveError::BadBuckets)), "bad buckets refused");
    let hc = obs.health(&[(Check { name: "database", critical: true }, up), (Check { name: "mail", critical: false }, down)]).ok().unwrap();
    c.check(hc.respond().status == 200, "health from probes");
    counter.lock().unwrap().inc(Outcome::Refused);
    let exp = obs.exposition(None);
    c.check(exp.status == 200 && exp.content_type.starts_with("text/plain") && contains(&exp.body, b"requests_total{outcome=\"refused\"} 1\n"), "/metrics response");
    let md = obs.describe_markdown();
    c.check(md.contains("| `card_moved` | info | `email` | personal | personal | fingerprint |"), "describe lists a personal field and its redaction");
    c.check(md.contains("| `requests_total` | counter | outcome | ok, refused, failed (3) |"), "describe lists label values and the series count");
    c.check(md.contains("| `database` | yes (503) |"), "describe lists health checks");
    c.check(md.contains("drop newest"), "describe states the drop policy");
    let js = obs.describe_json();
    match decode(&js) {
        Ok(v) => {
            c.check(keys(&v) == vec!["events", "errors", "metrics", "health", "logger"], "describe_json sections");
            c.check(contains(&js, b"\"sensitivity\":\"personal\"") && contains(&js, b"\"shown_as\":\"fingerprint\""), "describe_json field sensitivity");
            c.check(contains(&js, b"\"buckets\":[10,100]"), "describe_json buckets");
            cascabel_json::dispose(v);
        }
        Err(_) => c.check(false, "describe_json decodes"),
    }

    println!("observe self-check: {} checks, {} failed", c.run, c.failed);
    if c.failed > 0 {
        std::process::exit(1);
    }
}
