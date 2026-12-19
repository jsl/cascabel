//! `shim_self_check`: checks of crate `client_shim` without a socket.
//!
//!   shim_self_check                  run the checks; exit 1 on a failure
//!   shim_self_check --sha-cases N    print N lines `HEX_INPUT SHA256_HEX BASE64_OF_DIGEST` for
//!                                    test/sha_diff.js, which recomputes them with Node's crypto
//!
//! SHA-256 is checked on the FIPS 180-2 / NIST CSRC example vectors ("abc", the empty string,
//! the 448-bit two-block message and one million 'a'); base64 on the RFC 4648 §10 vectors.

use client_expr::{examples, Value, MAX_INT};
use client_shim::{allow_wasm, base64, cursor_meta, embed, scripts, sha256, AddError, LinkProblem, WasmIslands, SHIM_JS, WASM_HTML_CSP};
use cascabel::{codec, Channel, Cx, HeaderName, Href, Outbox, ProcError, Procedure, Response, Router};

fn hex(bytes: &[u8]) -> String {
    let mut s = String::new();
    for b in bytes.iter() {
        s.push_str(&format!("{:02x}", b));
    }
    s
}

fn header(r: &Response, name: HeaderName) -> String {
    r.header_value(name).unwrap_or_default()
}

fn self_check() -> Vec<String> {
    let mut failures = Vec::new();
    let mut check = |ok: bool, what: &str| {
        if !ok {
            failures.push(what.to_string());
        }
    };
    // FIPS 180-4 example vectors (NIST CSRC "SHA256.pdf"; also FIPS 180-2 appendix B).
    check(hex(&sha256(b"abc")) == "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad", "sha256(abc)");
    check(hex(&sha256(b"")) == "e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855", "sha256(empty)");
    check(
        hex(&sha256(b"abcdbcdecdefdefgefghfghighijhijkijkljklmklmnlmnomnopnopq"))
            == "248d6a61d20638b8e5c026930c3e6039a33ce45964ff2167f6ecedd419db06c1",
        "sha256(448-bit message, two blocks)",
    );
    let million = vec![b'a'; 1_000_000];
    check(hex(&sha256(&million)) == "cdc76e5c9914fb9281a1c7e284d73e67f1809a48a497200e046d39ccc7112cd0", "sha256(one million a)");
    let mut edge = true;
    for n in [55usize, 56, 57, 63, 64, 65, 119, 120] {
        // Lengths around the padding boundary must at least differ from each other.
        let a = sha256(&vec![b'x'; n]);
        let b = sha256(&vec![b'x'; n + 1]);
        edge = edge && a != b;
    }
    check(edge, "sha256: lengths around the padding boundary");
    // RFC 4648 §10.
    for (input, want) in [("", ""), ("f", "Zg=="), ("fo", "Zm8="), ("foo", "Zm9v"), ("foob", "Zm9vYg=="), ("fooba", "Zm9vYmE="), ("foobar", "Zm9vYmFy")] {
        check(base64(input.as_bytes()) == want, &format!("base64({:?})", input));
    }
    check(base64(&[0xfb, 0xff, 0xbf]) == "+/+/", "base64 uses + and /");

    // WasmIslands: add, duplicate, unsupported, respond, file names, integrity.
    let counter = examples::counter();
    let stopwatch = examples::stopwatch();
    let mut islands = WasmIslands::new();
    check(islands.try_add(&counter).is_ok(), "try_add counter");
    check(islands.try_add(&stopwatch).is_ok(), "try_add stopwatch");
    check(matches!(islands.try_add(&examples::counter()), Err(AddError::Duplicate(_))), "try_add refuses a duplicate");
    let file = islands.file_name(counter.name()).unwrap_or_default();
    check(file.starts_with("counter.") && file.ends_with(".wasm") && file.len() == "counter.".len() + 16 + 5, &format!("file_name: {}", file));
    let r = islands.respond(&file);
    check(r.is_ok(), "respond: the module");
    if let Ok(r) = r {
        check(r.status == 200, "respond: 200");
        check(header(&r, HeaderName::ContentType) == "application/wasm", "respond: Content-Type is bare application/wasm");
        check(header(&r, HeaderName::CacheControl) == "public, max-age=31536000, immutable", "respond: immutable cache");
        check(header(&r, HeaderName::ContentSecurityPolicy) == "default-src 'none'; sandbox", "respond: static sandbox CSP");
        check(r.body.len() > 8 && &r.body[..4] == b"\0asm", "respond: body is a Wasm module");
        let digest = sha256(&r.body);
        check(file.contains(&hex(&digest[..8])), "file name carries the first 16 hex digits of the module's SHA-256");
        check(islands.integrity(counter.name()) == Some(format!("sha256-{}", base64(&digest))), "integrity is sha256-BASE64 of the module");
        let wire = String::from_utf8_lossy(&r.to_bytes(false)).to_string();
        check(wire.contains("X-Content-Type-Options: nosniff\r\n"), "respond: nosniff on the wire");
    }
    let wrong_hash = file.replacen(".", ".0", 1);
    for bad in [wrong_hash.as_str(), "counter.wasm", "nope.0123456789abcdef.wasm", "counter", "", ".wasm", "../counter.wasm", "shim.js"] {
        check(islands.respond(bad).is_err(), &format!("respond {:?}: 404", bad));
    }

    // embed: §5.3 markup.
    let model = match counter.model(vec![Value::Int(42)]) {
        Some(m) => m,
        None => return vec!["counter model".to_string()],
    };
    let html = match embed(&islands, &counter, &model, vec![]) {
        Some(h) => String::from_utf8_lossy(&h.into_bytes()).to_string(),
        None => String::new(),
    };
    let sri = islands.integrity(counter.name()).unwrap_or_default();
    let want = format!(
        concat!(
            "<div class=\"cascabel-wasm\"><input type=\"hidden\" name=\"cascabel-wasm\" value=\"{}\" autocomplete=\"off\">",
            "<input type=\"hidden\" name=\"cascabel-sri\" value=\"{}\" autocomplete=\"off\">",
            "<input type=\"hidden\" name=\"cascabel-model\" value=\"2a00000000000000\" autocomplete=\"off\">",
            "<div class=\"counter\"><button>-</button><span class=\"count\">42</span><button>+</button><button>reset</button></div></div>"
        ),
        file.trim_end_matches(".wasm"),
        sri
    );
    check(html == want, &format!("embed: §5.3 markup\n  got  {}\n  want {}", html, want));
    let other = WasmIslands::new();
    check(embed(&other, &counter, &model, vec![]).is_none(), "embed: None for an island that was not added");

    // allow_wasm: replaces exactly the CSP header.
    let page = Response::html(scripts());
    let csp_before = header(&page, HeaderName::ContentSecurityPolicy);
    let page = allow_wasm(page);
    let n_csp = page.headers.iter().filter(|(n, _)| cascabel::pure::header_name(*n) == b"Content-Security-Policy").count();
    check(!csp_before.contains("wasm-unsafe-eval"), "HTML_CSP has no wasm-unsafe-eval (the follow-up is not made)");
    check(n_csp == 1 && header(&page, HeaderName::ContentSecurityPolicy) == WASM_HTML_CSP, "allow_wasm: one CSP, WASM_HTML_CSP");
    check(header(&page, HeaderName::ContentType) == "text/html; charset=utf-8" && header(&page, HeaderName::XFrameOptions) == "DENY", "allow_wasm keeps the other headers");
    check(String::from_utf8_lossy(&page.body) == "<script src=\"/_cascabel/shim.js\" defer></script>", "scripts(): one deferred same-origin script");
    check(WASM_HTML_CSP == cascabel::http::HTML_CSP.replace("script-src 'self';", "script-src 'self' 'wasm-unsafe-eval';"), "WASM_HTML_CSP is HTML_CSP plus 'wasm-unsafe-eval'");
    // allow_wasm keeps session cookies and extra headers.
    let key = cascabel::cascabel_authz::Hmac::new(b"shim_self_check_key_32_bytes!!!!");
    let access = cascabel::Access::new(cascabel::PolicyDecl::new().roles(&["member"]), cascabel::SessionConfig::new(key, 60)).expect("access");
    fn login_page(cx: &Cx, _: &()) -> Result<Response, cascabel::Error> {
        let cookie = cx.start_session(1, 1, "member")?;
        let r = Response::html(scripts())
            .extra_header("X-Test-Extra", cascabel::HeaderValue::new(b"1").expect("hv"))
            .with_session(cookie);
        Ok(allow_wasm(r))
    }
    let sec_router: Router<()> = Router::secure(access).public_post_read("/login", login_page).build().expect("secure router");
    let login_res = sec_router.handle(cascabel::Request::new(cascabel::Method::Post, "/login"), &std::sync::RwLock::new(()));
    check(
        login_res.status == 200
            && header(&login_res, HeaderName::ContentSecurityPolicy) == WASM_HTML_CSP
            && login_res.set_cookie().is_some()
            && login_res.header_named("X-Test-Extra").as_deref() == Some("1"),
        "allow_wasm preserves session cookie and extra headers",
    );

    // The embedded shim: what the check script also enforces on the file.
    check(SHIM_JS.starts_with("// Cascabel Wasm shim") && SHIM_JS.contains("\"use strict\";"), "SHIM_JS is shim.js");
    check(SHIM_JS.lines().count() <= 200, "SHIM_JS: at most 200 lines");
    check(SHIM_JS.lines().all(|l| l.chars().count() <= 100), "SHIM_JS: lines of at most 100 columns");

    // cursor_meta and WasmIslands::link.
    let meta = String::from_utf8_lossy(&cursor_meta("100.42").into_bytes()).to_string();
    check(meta == "<meta name=\"cascabel-cursor\" content=\"100.42\">", &format!("cursor_meta: {}", meta));
    let stop = Href::from_static(b"/timer/stop").expect("href");
    let laps_href = Href::from_static(b"/laps").expect("href");
    let sw_laps = examples::stopwatch_laps(&stop, &laps_href);
    let mut rpc_islands = WasmIslands::new();
    check(rpc_islands.try_add(&sw_laps).is_ok(), "try_add stopwatch_laps");
    let empty_router: Router<()> = Router::public().build().expect("empty router");
    match rpc_islands.link(&empty_router) {
        Err(errs) => check(
            errs.len() == 2
                && errs.iter().any(|e| e.name == "save_lap" && e.problem == LinkProblem::UnknownProcedure)
                && errs.iter().any(|e| e.name == "laps" && e.problem == LinkProblem::UnknownChannel),
            &format!("link against empty router: {:?}", errs),
        ),
        Ok(()) => check(false, "link against empty router must fail"),
    }
    fn save_ok(_: &Cx, _: &mut (), _: i64, _: &mut Outbox) -> Result<i64, ProcError> { Ok(1) }
    fn allow_ok(_: &Cx, _: &()) -> Result<(), ProcError> { Ok(()) }
    let good_proc = Procedure::write("save_lap", codec::int("elapsed_ms", 0, 31_536_000_000), codec::int("count", 0, MAX_INT));
    let good_chan = Channel::new("laps", codec::int("count", 0, MAX_INT));
    let good_router: Router<()> = Router::public().public_procedure_mut(&good_proc, save_ok).public_channel(&good_chan, allow_ok).build().expect("good router");
    check(rpc_islands.link(&good_router).is_ok(), "link against matching router succeeds");
    let bad_proc = Procedure::write("save_lap", codec::int("elapsed_ms", 0, 100), codec::int("count", 0, MAX_INT));
    let bad_chan = Channel::new("laps", codec::int("count", 0, 100));
    let bad_router: Router<()> = Router::public().public_procedure_mut(&bad_proc, save_ok).public_channel(&bad_chan, allow_ok).build().expect("bad router");
    match rpc_islands.link(&bad_router) {
        Err(errs) => check(
            errs.len() == 2
                && errs.iter().any(|e| e.name == "save_lap" && e.problem == LinkProblem::ProcedureChanged)
                && errs.iter().any(|e| e.name == "laps" && e.problem == LinkProblem::ChannelChanged),
            &format!("link against changed router: {:?}", errs),
        ),
        Ok(()) => check(false, "link against changed router must fail"),
    }
    drop(check);
    failures
}

/// Deterministic pseudo-random inputs (xorshift), every length 0..=200 and some long ones.
fn sha_cases(n: usize) {
    let mut x: u64 = 0x9e3779b97f4a7c15;
    let mut next = || {
        x ^= x << 13;
        x ^= x >> 7;
        x ^= x << 17;
        x
    };
    for i in 0..n {
        let len = if i <= 200 { i } else { (next() % 5000) as usize };
        let mut input = Vec::new();
        for _ in 0..len {
            input.push((next() & 255) as u8);
        }
        let d = sha256(&input);
        println!("{} {} {}", hex(&input), hex(&d), base64(&d));
    }
}

fn main() {
    let args: Vec<String> = std::env::args().collect();
    if args.len() == 3 && args[1] == "--sha-cases" {
        sha_cases(args[2].parse().unwrap_or(0));
        return;
    }
    let failures = self_check();
    if failures.is_empty() {
        println!("shim_self_check: all passed");
    } else {
        for f in failures.iter() {
            println!("FAIL {}", f);
        }
        std::process::exit(1);
    }
}
