//! Self-check of shed_media_type (Rust dialect; built as `media_type_check`).
//!
//!   media_type_check                runs all fixed, negative, boundary and policy checks
//!   media_type_check --batch FILE   evaluates tab-separated oracle vectors from FILE and
//!                                   prints one result line per case (checked by scripts/oracle.py)

use shed_media_type::{
    is_tchar, parse_qvalue, select_header, to_ascii_lower, Accept, Choice, ContentType, Error,
    MediaType, Quality, Selection, Specificity, MAX_HEADER_BYTES, MAX_OFFERS, MAX_PARAM_VALUE_BYTES,
    MAX_QUALITY, MAX_RANGES, MAX_TOKEN_BYTES,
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
            if self.failed <= 40 {
                println!("FAIL {}", what);
            }
        }
    }
}

fn ok<T>(r: Result<T, Error>, what: &str) -> T {
    match r {
        Ok(v) => v,
        Err(e) => {
            println!("unexpected error ({}) at {}", e.code(), what);
            std::process::exit(2);
        }
    }
}

fn mt(s: &str) -> MediaType {
    ok(MediaType::parse(s.as_bytes()), s)
}

fn offers(items: &[&str]) -> Vec<MediaType> {
    let mut out: Vec<MediaType> = Vec::new();
    for s in items {
        out.push(mt(s));
    }
    out
}

fn fmt_selection(res: Result<Selection, Error>) -> String {
    match res {
        Ok(Selection::Selected(Choice { index, quality })) => {
            format!("SELECTED:{}:{}", index, quality.thousandths())
        }
        Ok(Selection::NotAcceptable) => "NOT_ACCEPTABLE".to_string(),
        Ok(Selection::NoOffers) => "NO_OFFERS".to_string(),
        Err(e) => format!("ERR:{}", e.code()),
    }
}

fn fmt_content_type(res: Result<Option<ContentType>, Error>) -> String {
    match res {
        Ok(None) => "ABSENT".to_string(),
        Ok(Some(ct)) => {
            let t = String::from_utf8_lossy(ct.type_name());
            let s = String::from_utf8_lossy(ct.subtype());
            let cs = match ct.charset() {
                Some(b) => String::from_utf8_lossy(b).to_string(),
                None => "-".to_string(),
            };
            let bd = match ct.boundary() {
                Some(b) => String::from_utf8_lossy(b).to_string(),
                None => "-".to_string(),
            };
            format!("OK:{}/{}:{}:{}", t, s, cs, bd)
        }
        Err(e) => format!("ERR:{}", e.code()),
    }
}

fn fmt_media_type(res: Result<MediaType, Error>) -> String {
    match res {
        Ok(m) => {
            let t = String::from_utf8_lossy(m.type_name());
            let s = String::from_utf8_lossy(m.subtype());
            format!("OK:{}/{}", t, s)
        }
        Err(e) => format!("ERR:{}", e.code()),
    }
}

fn fmt_qvalue(res: Result<Quality, Error>) -> String {
    match res {
        Ok(q) => format!("OK:{}", q.thousandths()),
        Err(e) => format!("ERR:{}", e.code()),
    }
}

fn decode_hex(s: &str) -> Vec<u8> {
    let bytes = s.as_bytes();
    if bytes.len() % 2 != 0 {
        println!("odd hex length: {}", s);
        std::process::exit(2);
    }
    let mut out: Vec<u8> = Vec::new();
    let mut i = 0;
    while i < bytes.len() {
        let hi = match bytes[i] {
            b'0'..=b'9' => bytes[i] - b'0',
            b'a'..=b'f' => bytes[i] - b'a' + 10,
            b'A'..=b'F' => bytes[i] - b'A' + 10,
            _ => {
                println!("bad hex digit in {}", s);
                std::process::exit(2);
            }
        };
        let lo = match bytes[i + 1] {
            b'0'..=b'9' => bytes[i + 1] - b'0',
            b'a'..=b'f' => bytes[i + 1] - b'a' + 10,
            b'A'..=b'F' => bytes[i + 1] - b'A' + 10,
            _ => {
                println!("bad hex digit in {}", s);
                std::process::exit(2);
            }
        };
        out.push((hi << 4) | lo);
        i += 2;
    }
    out
}

fn run_batch(path: &str) {
    let raw = match std::fs::read_to_string(path) {
        Ok(s) => s,
        Err(e) => {
            println!("failed to read batch file {}: {}", path, e);
            std::process::exit(2);
        }
    };
    for line in raw.lines() {
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        let parts: Vec<&str> = line.split('\t').collect();
        if parts.is_empty() {
            continue;
        }
        if parts[0] == "SELECT" && parts.len() >= 3 {
            let decoded: Option<Vec<u8>> = if parts[1] == "<ABSENT>" {
                None
            } else if parts[1] == "<EMPTY>" {
                Some(Vec::new())
            } else {
                Some(decode_hex(parts[1]))
            };
            let hdr: Option<&[u8]> = match &decoded {
                Some(v) => Some(v.as_slice()),
                None => None,
            };
            let mut offs: Vec<MediaType> = Vec::new();
            if !parts[2].is_empty() && parts[2] != "<EMPTY>" {
                for tok in parts[2].split('|') {
                    offs.push(mt(tok));
                }
            }
            println!("SELECT\t{}", fmt_selection(select_header(hdr, offs.as_slice())));
        } else if parts[0] == "CT" && parts.len() >= 2 {
            let decoded: Option<Vec<u8>> = if parts[1] == "<ABSENT>" {
                None
            } else if parts[1] == "<EMPTY>" {
                Some(Vec::new())
            } else {
                Some(decode_hex(parts[1]))
            };
            let hdr: Option<&[u8]> = match &decoded {
                Some(v) => Some(v.as_slice()),
                None => None,
            };
            println!("CT\t{}", fmt_content_type(ContentType::parse_header(hdr)));
        } else if parts[0] == "MT" && parts.len() >= 2 {
            let decoded: Vec<u8> = if parts[1] == "<EMPTY>" {
                Vec::new()
            } else {
                decode_hex(parts[1])
            };
            println!("MT\t{}", fmt_media_type(MediaType::parse(decoded.as_slice())));
        } else if parts[0] == "Q" && parts.len() >= 2 {
            let decoded: Vec<u8> = if parts[1] == "<EMPTY>" {
                Vec::new()
            } else {
                decode_hex(parts[1])
            };
            println!("Q\t{}", fmt_qvalue(parse_qvalue(decoded.as_slice())));
        } else {
            println!("BAD_ROW\t{}", line);
        }
    }
}

fn main() {
    let args: Vec<String> = std::env::args().collect();
    if args.len() == 3 && args[1] == "--batch" {
        run_batch(&args[2]);
        return;
    }

    let mut c = Checks { passed: 0, failed: 0 };

    // 1. Quality construction & parse_qvalue (RFC 9110 § 12.4.2)
    c.check(Quality::zero().thousandths() == 0 && !Quality::zero().is_acceptable(), "Quality::zero");
    c.check(Quality::one().thousandths() == 1000 && Quality::one().is_acceptable(), "Quality::one");
    c.check(Quality::new(0).is_ok(), "Quality::new(0)");
    c.check(Quality::new(1000).is_ok(), "Quality::new(1000)");
    c.check(Quality::new(1001) == Err(Error::InvalidQuality), "Quality::new(1001) refused");
    c.check(MAX_QUALITY == 1000, "MAX_QUALITY");

    let valid_q: [(&str, u16); 13] = [
        ("0", 0),
        ("0.", 0),
        ("0.0", 0),
        ("0.00", 0),
        ("0.000", 0),
        ("0.5", 500),
        ("0.05", 50),
        ("0.005", 5),
        ("0.123", 123),
        ("1", 1000),
        ("1.", 1000),
        ("1.0", 1000),
        ("1.000", 1000),
    ];
    for &(txt, expected) in &valid_q {
        match parse_qvalue(txt.as_bytes()) {
            Ok(q) => c.check(q.thousandths() == expected, txt),
            Err(_) => c.check(false, txt),
        }
    }

    let bad_q: [&str; 12] = [
        "", "1.001", "1.1", "1.0000", "0.1234", "2", "-0.5", ".5", "01", "00.5", "abc", "0.5a",
    ];
    for &txt in &bad_q {
        c.check(parse_qvalue(txt.as_bytes()) == Err(Error::InvalidQuality), txt);
    }

    // 2. Concrete MediaType & tchar / case normalization (RFC 9110 § 8.3.1)
    c.check(is_tchar(b'a') && is_tchar(b'Z') && is_tchar(b'0') && is_tchar(b'+') && is_tchar(b'.') && is_tchar(b'-'), "tchar valid");
    c.check(!is_tchar(b'/') && !is_tchar(b';') && !is_tchar(b',') && !is_tchar(b' ') && !is_tchar(b'"') && !is_tchar(0) && !is_tchar(128), "tchar invalid");
    c.check(to_ascii_lower(b'A') == b'a' && to_ascii_lower(b'Z') == b'z' && to_ascii_lower(b'0') == b'0', "to_ascii_lower");

    let json = mt("Application/JSON");
    c.check(json.type_name() == b"application" && json.subtype() == b"json", "MediaType case normalization");
    c.check(json.equals(&mt("application/json")), "MediaType equals");
    c.check(json.matches_ascii(b"APPLICATION", b"Json"), "MediaType matches_ascii");

    let rec = mt("Application/Vnd.Cascabel.Record");
    c.check(rec.type_name() == b"application" && rec.subtype() == b"vnd.cascabel.record", "vendor media type");

    c.check(MediaType::parse(b"").err() == Some(Error::EmptyInput), "MediaType empty");
    c.check(MediaType::parse(b"   \t ").err() == Some(Error::EmptyInput), "MediaType whitespace");
    c.check(MediaType::parse(b"text").err() == Some(Error::MalformedMediaType), "MediaType missing slash");
    c.check(MediaType::parse(b"text/html/extra").err() == Some(Error::MalformedMediaType), "MediaType extra slash");
    c.check(MediaType::parse(b"text / html").err() == Some(Error::MalformedMediaType), "MediaType OWS around slash");
    c.check(MediaType::parse(b"text/html; charset=utf-8").err() == Some(Error::MalformedMediaType), "MediaType rejects params");
    c.check(MediaType::parse(b"*/*").err() == Some(Error::WildcardNotAllowed), "MediaType rejects */*");
    c.check(MediaType::parse(b"text/*").err() == Some(Error::WildcardNotAllowed), "MediaType rejects text/*");
    c.check(MediaType::parse(b"*/html").err() == Some(Error::WildcardNotAllowed), "MediaType rejects */html");
    // Wildcard-adjacent tchar tokens (not bare "*")
    let adj1 = ok(MediaType::parse(b"text/*foo"), "MediaType text/*foo");
    c.check(adj1.type_name() == b"text" && adj1.subtype() == b"*foo", "MediaType text/*foo normalized");
    let adj2 = ok(MediaType::parse(b"a*b/c"), "MediaType a*b/c");
    c.check(adj2.type_name() == b"a*b" && adj2.subtype() == b"c", "MediaType a*b/c normalized");

    // Token length bound (RFC 6838 § 4.2: 127 octets)
    let mut tok127: Vec<u8> = Vec::new();
    for _ in 0..MAX_TOKEN_BYTES {
        tok127.push(b'a');
    }
    let mut ok127 = tok127.clone();
    ok127.push(b'/');
    ok127.extend_from_slice(tok127.as_slice());
    c.check(MediaType::parse(ok127.as_slice()).is_ok(), "MediaType 127/127 accepted");
    let mut bad128 = ok127.clone();
    bad128.push(b'a');
    c.check(MediaType::parse(bad128.as_slice()).err() == Some(Error::MalformedMediaType), "MediaType 128 rejected");

    // 3. Request Content-Type (distinct from Accept; preserves form/JSON/RPC policy)
    c.check(ok(ContentType::parse_header(None), "ct absent").is_none(), "ContentType absent");
    c.check(ContentType::parse(b"").err() == Some(Error::EmptyInput), "ContentType empty");
    c.check(ContentType::parse(b"*/*").err() == Some(Error::WildcardNotAllowed), "ContentType rejects wildcard");
    c.check(ContentType::parse(b"text/*").err() == Some(Error::WildcardNotAllowed), "ContentType rejects type wildcard");

    let ct_json = ok(ContentType::parse(b"Application/JSON; Charset=UTF-8"), "ct_json");
    c.check(ct_json.is_essence(b"application", b"json"), "ContentType json essence");
    c.check(ct_json.has_charset_ignore_case(b"utf-8"), "ContentType json charset");
    c.check(ct_json.boundary().is_none(), "ContentType json no boundary");

    let ct_mp = ok(ContentType::parse(b"multipart/form-data; boundary=\"---AbC123\\\"x\""), "ct_mp");
    c.check(ct_mp.is_essence(b"multipart", b"form-data"), "ContentType multipart essence");
    c.check(ct_mp.boundary() == Some(b"---AbC123\"x".as_slice()), "ContentType quoted boundary unescaped + case preserved");

    let ct_rpc = ok(ContentType::parse(b"Application/Vnd.Cascabel.Record; charset=binary"), "ct_rpc");
    c.check(ct_rpc.is_essence(b"application", b"vnd.cascabel.record"), "ContentType binary RPC essence");
    c.check(ct_rpc.has_charset_ignore_case(b"binary"), "ContentType binary RPC charset");

    let ct_form = ok(ContentType::parse(b"application/x-www-form-urlencoded; charset=\"utf-8\""), "ct_form");
    c.check(ct_form.is_essence(b"application", b"x-www-form-urlencoded") && ct_form.has_charset_ignore_case(b"utf-8"), "ContentType form quoted charset");

    // Unsupported, duplicate and malformed Content-Type parameters
    c.check(ContentType::parse(b"application/json; version=2").err() == Some(Error::UnsupportedParameter), "ContentType unsupported param rejected");
    c.check(ContentType::parse(b"application/json; q=0.5").err() == Some(Error::UnsupportedParameter), "ContentType rejects q param");
    c.check(ContentType::parse(b"text/plain; charset=utf-8; CHARSET=latin1").err() == Some(Error::DuplicateParameter), "ContentType duplicate charset");
    c.check(ContentType::parse(b"multipart/form-data; boundary=a; boundary=b").err() == Some(Error::DuplicateParameter), "ContentType duplicate boundary");
    c.check(ContentType::parse(b"application/json;").err() == Some(Error::MalformedParameter), "ContentType trailing semicolon");
    c.check(ContentType::parse(b"application/json; charset = utf-8").err() == Some(Error::MalformedParameter), "ContentType OWS around =");
    c.check(ContentType::parse(b"application/json; charset=\"unterminated").err() == Some(Error::MalformedParameter), "ContentType unterminated quote");
    c.check(ContentType::parse(b"application/json; charset=\"\"").err() == Some(Error::MalformedParameter), "ContentType empty quoted value");
    c.check(ContentType::parse(b"application/json; charset=utf-8 junk").err() == Some(Error::MalformedParameter), "ContentType trailing junk");

    // Generic parameter bound vs RFC 2046 § 5.1.1 multipart boundary rules:
    // the generic parser accepts 70-byte, 71-byte, and quoted trailing-space boundaries.
    let mut bd70 = b"multipart/form-data; boundary=".to_vec();
    for _ in 0..70 {
        bd70.push(b'b');
    }
    let ct_bd70 = ok(ContentType::parse(bd70.as_slice()), "ContentType boundary 70");
    c.check(
        match ct_bd70.boundary() {
            Some(v) => v.len() == 70,
            None => false,
        },
        "ContentType boundary 70 accepted (within RFC 2046 length)",
    );
    let mut bd71 = b"multipart/form-data; boundary=".to_vec();
    for _ in 0..71 {
        bd71.push(b'b');
    }
    let ct_bd71 = ok(ContentType::parse(bd71.as_slice()), "ContentType boundary 71");
    c.check(
        match ct_bd71.boundary() {
            Some(v) => v.len() == 71,
            None => false,
        },
        "ContentType boundary 71 accepted (generic bound, no RFC 2046 70-byte cap)",
    );
    let ct_bd_sp = ok(
        ContentType::parse(b"multipart/form-data; boundary=\"abc \""),
        "ContentType quoted trailing-space boundary",
    );
    c.check(
        ct_bd_sp.boundary() == Some(b"abc ".as_slice()),
        "ContentType quoted trailing-space boundary preserved (no RFC 2046 no-final-space rule)",
    );

    let mut long_bd = b"multipart/form-data; boundary=".to_vec();
    for _ in 0..(MAX_PARAM_VALUE_BYTES + 1) {
        long_bd.push(b'b');
    }
    c.check(ContentType::parse(long_bd.as_slice()).err() == Some(Error::MalformedParameter), "ContentType param > 256 rejected");

    // Exact 256-byte decoded param value accepted (both plain token and with quoted-pair)
    let mut bd256 = b"multipart/form-data; boundary=".to_vec();
    for _ in 0..MAX_PARAM_VALUE_BYTES {
        bd256.push(b'b');
    }
    let ct_bd256 = ok(ContentType::parse(bd256.as_slice()), "ContentType boundary 256");
    c.check(
        match ct_bd256.boundary() {
            Some(v) => v.len() == MAX_PARAM_VALUE_BYTES,
            None => false,
        },
        "ContentType boundary exact 256 accepted",
    );
    let mut bd256_q = b"multipart/form-data; boundary=\"".to_vec();
    bd256_q.extend_from_slice(b"\\\"");
    for _ in 0..(MAX_PARAM_VALUE_BYTES - 1) {
        bd256_q.push(b'b');
    }
    bd256_q.push(b'"');
    let ct_bd256_q = ok(ContentType::parse(bd256_q.as_slice()), "ContentType quoted boundary 256 decoded");
    c.check(
        match ct_bd256_q.boundary() {
            Some(v) => v.len() == MAX_PARAM_VALUE_BYTES && v[0] == b'"',
            None => false,
        },
        "ContentType quoted boundary 256 decoded accepted",
    );

    // quoted-pair & control/obs-text edge cases
    let ct_bs = ok(ContentType::parse(b"application/json; charset=\"a\\\\b\""), "ct escaped backslash");
    c.check(ct_bs.charset() == Some(b"a\\b".as_slice()), "ContentType quoted-pair escaped backslash");
    c.check(ContentType::parse(b"application/json; charset=\"a\\").err() == Some(Error::MalformedParameter), "ContentType trailing backslash");
    c.check(ContentType::parse(b"application/json; charset=\"a\\\\").err() == Some(Error::MalformedParameter), "ContentType trailing escaped backslash unterminated");
    c.check(ContentType::parse(b"application/json; charset=\"a\rb\"").err() == Some(Error::MalformedParameter), "ContentType quote rejects CR");
    c.check(ContentType::parse(b"application/json; charset=\"a\x00b\"").err() == Some(Error::MalformedParameter), "ContentType quote rejects NUL");
    c.check(ContentType::parse(b"application/json; charset=\"a\x7fb\"").err() == Some(Error::MalformedParameter), "ContentType quote rejects DEL");
    c.check(ContentType::parse(b"application/json; charset=\"a\x80b\"").err() == Some(Error::MalformedParameter), "ContentType quote rejects 0x80");
    c.check(ContentType::parse(b"application/json; charset=\"a\x0bb\"").err() == Some(Error::MalformedParameter), "ContentType quote rejects VT");
    c.check(ContentType::parse(b"application/json; charset=\"a\x0cb\"").err() == Some(Error::MalformedParameter), "ContentType quote rejects FF");
    c.check(ContentType::parse(b"application/json; charset=\"a\\\x7f\"").err() == Some(Error::MalformedParameter), "ContentType quoted-pair rejects DEL");
    c.check(ContentType::parse(b"application/json; charset=\"a\\\x80\"").err() == Some(Error::MalformedParameter), "ContentType quoted-pair rejects 0x80");

    // 127- vs 128-byte param name
    let mut pname127 = b"application/json; ".to_vec();
    for _ in 0..MAX_TOKEN_BYTES {
        pname127.push(b'x');
    }
    pname127.extend_from_slice(b"=1");
    c.check(ContentType::parse(pname127.as_slice()).err() == Some(Error::UnsupportedParameter), "ContentType 127-byte param name -> UnsupportedParameter");
    let mut pname128 = b"application/json; ".to_vec();
    for _ in 0..(MAX_TOKEN_BYTES + 1) {
        pname128.push(b'x');
    }
    pname128.extend_from_slice(b"=1");
    c.check(ContentType::parse(pname128.as_slice()).err() == Some(Error::MalformedParameter), "ContentType 128-byte param name -> MalformedParameter");

    // 4. Response Accept parsing & negative cases (RFC 9110 §§ 12.4.2, 12.5.1)
    let a_empty = ok(Accept::parse(b""), "a_empty");
    c.check(a_empty.is_empty() && a_empty.len() == 0, "Accept empty");
    let a_commas = ok(Accept::parse(b" , \t , "), "a_commas");
    c.check(a_commas.is_empty(), "Accept empty comma elements");

    let a_mix = ok(Accept::parse(b"TEXT/HTML; Q=0.9, text/*;q=0.5, */*;q=0.1"), "a_mix");
    c.check(a_mix.len() == 3, "Accept parsed 3 ranges");
    c.check(a_mix.ranges()[0].specificity() == Specificity::Exact && a_mix.ranges()[0].quality().thousandths() == 900, "Accept range 0 exact 900");
    c.check(a_mix.ranges()[1].specificity() == Specificity::TypeWildcard && a_mix.ranges()[1].quality().thousandths() == 500, "Accept range 1 type wildcard 500");
    c.check(a_mix.ranges()[2].specificity() == Specificity::Any && a_mix.ranges()[2].quality().thousandths() == 100, "Accept range 2 any 100");

    c.check(Accept::parse(b"*/html").err() == Some(Error::MalformedMediaRange), "Accept rejects */html");
    c.check(Accept::parse(b"text").err() == Some(Error::MalformedMediaRange), "Accept rejects bare token");
    c.check(Accept::parse(b"text / html").err() == Some(Error::MalformedMediaRange), "Accept rejects OWS around /");
    c.check(Accept::parse(b"text/html; level=1").err() == Some(Error::UnsupportedParameter), "Accept rejects level param");
    c.check(Accept::parse(b"application/json; charset=utf-8").err() == Some(Error::UnsupportedParameter), "Accept rejects charset param");
    c.check(Accept::parse(b"text/html; q=0.8; ext=1").err() == Some(Error::UnsupportedParameter), "Accept rejects accept-ext");
    c.check(Accept::parse(b"text/html; foo=\"a;b\"").err() == Some(Error::UnsupportedParameter), "Accept rejects quoted unsupported param with ;");
    // H1: Quote-aware comma scanning
    c.check(Accept::parse(b"text/html; foo=\"a,b\"").err() == Some(Error::UnsupportedParameter), "Accept rejects quoted comma param");
    c.check(Accept::parse(b"text/html; foo=\"a,b\", application/json").err() == Some(Error::UnsupportedParameter), "Accept rejects quoted comma before next range");
    c.check(Accept::parse(b"text/html; foo=\"a,b\"; q=0.5").err() == Some(Error::UnsupportedParameter), "Accept rejects quoted comma before q");
    c.check(Accept::parse(b"text/html; foo=\"a\\\",b\"").err() == Some(Error::UnsupportedParameter), "Accept rejects escaped quote + comma param");
    c.check(Accept::parse(b"text/html; foo=\"unterminated, application/json").err() == Some(Error::MalformedParameter), "Accept rejects unterminated quote containing comma");
    // M2: Bare RFC 9110 § 12.5.1 accept-ext tokens
    c.check(Accept::parse(b"text/html; q=0.8; ext").err() == Some(Error::UnsupportedParameter), "Accept rejects bare accept-ext after q");
    c.check(Accept::parse(b"text/html; ext; q=0.8").err() == Some(Error::UnsupportedParameter), "Accept rejects bare accept-ext before q");
    c.check(Accept::parse(b"text/html; q").err() == Some(Error::MalformedParameter), "Accept rejects bare q without =");
    c.check(Accept::parse(b"text/html; Q").err() == Some(Error::MalformedParameter), "Accept rejects bare Q without =");
    c.check(Accept::parse(b"text/html; q=; ext").err() == Some(Error::InvalidQuality), "Accept rejects empty q= before ;ext");
    // Wildcard-adjacent tokens in Accept
    let a_adj = ok(Accept::parse(b"text/*foo, a*b/c"), "Accept wildcard-adjacent");
    c.check(a_adj.len() == 2 && a_adj.ranges()[0].specificity() == Specificity::Exact && a_adj.ranges()[1].specificity() == Specificity::Exact, "Accept wildcard-adjacent treated as Exact");
    c.check(Accept::parse(b"text/html; q=0.5; Q=0.8").err() == Some(Error::DuplicateParameter), "Accept rejects duplicate q");
    c.check(Accept::parse(b"text/html; q=1.5").err() == Some(Error::InvalidQuality), "Accept rejects q=1.5");
    c.check(Accept::parse(b"text/html; q=0.1234").err() == Some(Error::InvalidQuality), "Accept rejects 4-digit q");
    c.check(Accept::parse(b"text/html; q = 0.5").err() == Some(Error::MalformedParameter), "Accept rejects OWS around =");
    c.check(Accept::parse(b"text/html;").err() == Some(Error::MalformedParameter), "Accept rejects trailing ;");

    // Bounds: > MAX_HEADER_BYTES, > MAX_RANGES, > MAX_OFFERS
    let mut over_hdr: Vec<u8> = Vec::new();
    for _ in 0..(MAX_HEADER_BYTES + 1) {
        over_hdr.push(b' ');
    }
    c.check(Accept::parse(over_hdr.as_slice()).err() == Some(Error::InputTooLong), "Accept > 4096 rejected");
    c.check(ContentType::parse(over_hdr.as_slice()).err() == Some(Error::InputTooLong), "ContentType > 4096 rejected");
    c.check(MediaType::parse(over_hdr.as_slice()).err() == Some(Error::InputTooLong), "MediaType > 4096 rejected");

    // Exact 4096-byte headers accepted
    let mut exact_4096_accept = b"text/html".to_vec();
    while exact_4096_accept.len() < MAX_HEADER_BYTES {
        exact_4096_accept.push(b' ');
    }
    c.check(ok(Accept::parse(exact_4096_accept.as_slice()), "Accept 4096").len() == 1, "Accept exact 4096 accepted");
    c.check(ok(ContentType::parse(exact_4096_accept.as_slice()), "ContentType 4096").is_essence(b"text", b"html"), "ContentType exact 4096 accepted");

    let mut sixty_five_ranges = String::new();
    for i in 0..(MAX_RANGES + 1) {
        if i > 0 {
            sixty_five_ranges.push(',');
        }
        sixty_five_ranges.push_str("a/b");
    }
    c.check(Accept::parse(sixty_five_ranges.as_bytes()).err() == Some(Error::TooManyRanges), "Accept > 64 ranges rejected");

    let mut sixty_four_ranges = String::new();
    for i in 0..MAX_RANGES {
        if i > 0 {
            sixty_four_ranges.push(',');
        }
        sixty_four_ranges.push_str("a/b");
    }
    c.check(ok(Accept::parse(sixty_four_ranges.as_bytes()), "64 ranges").len() == MAX_RANGES, "Accept 64 ranges accepted");

    let mut sixty_five_offers: Vec<MediaType> = Vec::new();
    for _ in 0..(MAX_OFFERS + 1) {
        sixty_five_offers.push(mt("text/plain"));
    }
    c.check(select_header(None, sixty_five_offers.as_slice()).err() == Some(Error::TooManyOffers), "select_header > 64 offers rejected");
    c.check(
        select_header(None, &sixty_five_offers.as_slice()[0..MAX_OFFERS])
            == Ok(Selection::Selected(Choice { index: 0, quality: Quality::one() })),
        "select_header exact 64 offers accepted",
    );

    // 5. Critical RFC 9110 § 12.5.1 negotiation vectors (including Django & Phoenix contrasts)
    let html_json = offers(&["text/html", "application/json"]);
    let json_html = offers(&["application/json", "text/html"]);
    let json_only = offers(&["application/json"]);

    // Explicit q=0 MUST beat */*;q=1 (in BOTH orders!)
    c.check(
        select_header(Some(b"application/json;q=0, */*;q=1"), json_only.as_slice())
            == Ok(Selection::NotAcceptable),
        "application/json;q=0 beats */*;q=1 (json only -> NotAcceptable)",
    );
    c.check(
        select_header(Some(b"*/*;q=1, application/json;q=0"), json_only.as_slice())
            == Ok(Selection::NotAcceptable),
        "*/*;q=1, application/json;q=0 -> NotAcceptable",
    );
    c.check(
        select_header(Some(b"application/json;q=0, */*;q=1"), json_html.as_slice())
            == Ok(Selection::Selected(Choice { index: 1, quality: Quality::one() })),
        "application/json;q=0, */*;q=1 skips json and selects html",
    );

    // Exact q=0 beats type wildcard; type wildcard q=0 beats */*; exact positive beats type wildcard q=0
    let html_plain = offers(&["text/html", "text/plain"]);
    c.check(
        select_header(Some(b"text/html;q=0, text/*;q=0.9"), html_plain.as_slice())
            == Ok(Selection::Selected(Choice { index: 1, quality: ok(Quality::new(900), "q900") })),
        "text/html;q=0 beats text/*;q=0.9",
    );
    c.check(
        select_header(Some(b"text/*;q=0, */*;q=1"), html_json.as_slice())
            == Ok(Selection::Selected(Choice { index: 1, quality: Quality::one() })),
        "text/*;q=0 beats */*;q=1 for text/html",
    );
    c.check(
        select_header(Some(b"text/html;q=0.75, text/*;q=0"), html_plain.as_slice())
            == Ok(Selection::Selected(Choice { index: 0, quality: ok(Quality::new(750), "q750") })),
        "text/html;q=0.75 beats text/*;q=0",
    );

    // Phoenix short-circuit contrast: `text/html;q=0, application/json;q=1, */*;q=0.1`
    c.check(
        select_header(Some(b"text/html;q=0, application/json;q=1, */*;q=0.1"), html_json.as_slice())
            == Ok(Selection::Selected(Choice { index: 1, quality: Quality::one() })),
        "Phoenix contrast: */* does not force html when html;q=0",
    );

    // Specificity tie-break on equal q: `application/json, */*` prefers json even when html is offer 0
    c.check(
        select_header(Some(b"application/json, */*"), html_json.as_slice())
            == Ok(Selection::Selected(Choice { index: 1, quality: Quality::one() })),
        "equal q=1 prefers exact application/json over */* text/html",
    );

    // Deterministic offer-order tie-break when both q and specificity tie
    c.check(
        select_header(Some(b"application/json;q=0.8, text/html;q=0.8"), html_json.as_slice())
            == Ok(Selection::Selected(Choice { index: 0, quality: ok(Quality::new(800), "q800") })),
        "equal q and specificity picks earlier offer (html)",
    );
    c.check(
        select_header(Some(b"application/json;q=0.8, text/html;q=0.8"), json_html.as_slice())
            == Ok(Selection::Selected(Choice { index: 0, quality: ok(Quality::new(800), "q800") })),
        "equal q and specificity picks earlier offer (json)",
    );

    // Absent vs empty vs no offers
    c.check(
        select_header(None, html_json.as_slice())
            == Ok(Selection::Selected(Choice { index: 0, quality: Quality::one() })),
        "absent Accept picks offer 0 at q=1000",
    );
    c.check(
        select_header(Some(b""), html_json.as_slice()) == Ok(Selection::NotAcceptable),
        "empty Accept yields NotAcceptable",
    );
    c.check(
        select_header(Some(b"   , , "), html_json.as_slice()) == Ok(Selection::NotAcceptable),
        "whitespace/comma-only Accept yields NotAcceptable",
    );
    c.check(
        select_header(None, &[]) == Ok(Selection::NoOffers),
        "absent Accept with empty offers -> NoOffers",
    );
    c.check(
        select_header(Some(b"*/*"), &[]) == Ok(Selection::NoOffers),
        "present valid Accept with empty offers -> NoOffers",
    );
    c.check(
        select_header(Some(b"not-a-range"), &[]).err() == Some(Error::MalformedMediaRange),
        "malformed Accept still errors even with empty offers",
    );

    // Duplicate ranges at the same specificity
    c.check(
        select_header(Some(b"application/json;q=0.2, application/json;q=0.8"), json_only.as_slice())
            == Ok(Selection::Selected(Choice { index: 0, quality: ok(Quality::new(800), "q800") })),
        "duplicate positive exact takes max q=800",
    );
    c.check(
        select_header(Some(b"application/json;q=0.8, application/json;q=0"), json_only.as_slice())
            == Ok(Selection::NotAcceptable),
        "duplicate exact with q=0 second excludes offer",
    );
    c.check(
        select_header(Some(b"application/json;q=0, application/json;q=0.8"), json_only.as_slice())
            == Ok(Selection::NotAcceptable),
        "duplicate exact with q=0 first excludes offer",
    );

    // Browser Accept header & router error-format / binary RPC scenarios
    let browser = b"text/html,application/xhtml+xml,application/xml;q=0.9,*/*;q=0.8";
    c.check(
        select_header(Some(browser), html_json.as_slice())
            == Ok(Selection::Selected(Choice { index: 0, quality: Quality::one() })),
        "browser Accept selects text/html at q=1000",
    );
    c.check(
        select_header(Some(browser), json_only.as_slice())
            == Ok(Selection::Selected(Choice { index: 0, quality: ok(Quality::new(800), "q800") })),
        "browser Accept falls back to json via */*;q=0.8",
    );

    let rpc_offers = offers(&["application/vnd.cascabel.record", "application/json"]);
    c.check(
        select_header(Some(b"application/vnd.cascabel.record, application/json;q=0.5"), rpc_offers.as_slice())
            == Ok(Selection::Selected(Choice { index: 0, quality: Quality::one() })),
        "RPC Accept selects binary record",
    );
    c.check(
        select_header(Some(b"application/vnd.cascabel.record;q=0, application/json"), rpc_offers.as_slice())
            == Ok(Selection::Selected(Choice { index: 1, quality: Quality::one() })),
        "RPC Accept with binary q=0 selects json",
    );

    println!("media_type_check: {} checks, {} failed", c.passed + c.failed, c.failed);
    if c.failed != 0 {
        std::process::exit(1);
    }
}
