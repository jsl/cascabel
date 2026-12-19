// interp_diff DIR TRACE.wtrace.json... — WASM-DESIGN.md §10.2. Rust dialect.
//
// Runs each trace's module (the "wasm" key, relative to DIR) under the
// REFERENCE INTERPRETER `wasm_spec::Instance` (fuel 10^9 per call), reads each
// call's stream back with `client_wasm::read_stream`, applies it to
// `client_wasm::dom::Dom`, and checks after every step: `snapshot` equals
// `model`, `Dom::html` equals `html`, `Dom::timers` equals `subs`, the effect
// commands equal `effects`, the DISPATCH tags equal `dispatches`; a step marked
// "expect":"invalid" must return NONE and one marked "trap" must trap with the
// snapshot unchanged. It writes NAME.interp.json beside each trace: the raw
// stream bytes of every step in hex (`{"steps":[{"ret":N,"stream":"…"},…]}`),
// which test/wrun.js compares byte for byte with what V8 produced.
//
// The JSON reader below handles exactly what gen_wtraces writes.

use client_wasm::dom::Dom;
use client_wasm::{read_stream, Cmd, NONE};
use wasm_spec::{decode, instantiate, Outcome, Val};

#[derive(Clone, Debug)]
enum J {
    Null,
    Bool(bool),
    Num(f64),
    Str(Vec<u8>),
    Arr(Vec<J>),
    Obj(Vec<(Vec<u8>, J)>),
}

struct P<'a> {
    b: &'a [u8],
    i: usize,
}

impl<'a> P<'a> {
    fn ws(&mut self) {
        while self.i < self.b.len() && (self.b[self.i] == b' ' || self.b[self.i] == b'\n' || self.b[self.i] == b'\r' || self.b[self.i] == b'\t') {
            self.i += 1;
        }
    }
    fn hex4(&mut self) -> u32 {
        let s = std::str::from_utf8(&self.b[self.i..self.i + 4]).expect("hex");
        self.i += 4;
        u32::from_str_radix(s, 16).expect("hex")
    }
    fn string(&mut self) -> Vec<u8> {
        assert_eq!(self.b[self.i], b'"');
        self.i += 1;
        let mut out = Vec::new();
        loop {
            let c = self.b[self.i];
            self.i += 1;
            match c {
                b'"' => return out,
                b'\\' => {
                    let e = self.b[self.i];
                    self.i += 1;
                    match e {
                        b'n' => out.push(b'\n'),
                        b't' => out.push(b'\t'),
                        b'r' => out.push(b'\r'),
                        b'b' => out.push(8),
                        b'f' => out.push(12),
                        b'u' => {
                            let mut cp = self.hex4();
                            if (0xD800..0xDC00).contains(&cp) {
                                self.i += 2;
                                let lo = self.hex4();
                                cp = 0x10000 + ((cp - 0xD800) << 10) + (lo - 0xDC00);
                            }
                            let ch = char::from_u32(cp).expect("code point");
                            let mut buf = [0u8; 4];
                            out.extend_from_slice(ch.encode_utf8(&mut buf).as_bytes());
                        }
                        x => out.push(x),
                    }
                }
                x => out.push(x),
            }
        }
    }
    fn value(&mut self) -> J {
        self.ws();
        let c = self.b[self.i];
        if c == b'{' {
            self.i += 1;
            let mut v = Vec::new();
            self.ws();
            if self.b[self.i] == b'}' {
                self.i += 1;
                return J::Obj(v);
            }
            loop {
                self.ws();
                let k = self.string();
                self.ws();
                self.i += 1; // ':'
                let x = self.value();
                v.push((k, x));
                self.ws();
                let d = self.b[self.i];
                self.i += 1;
                if d == b'}' {
                    return J::Obj(v);
                }
            }
        } else if c == b'[' {
            self.i += 1;
            let mut v = Vec::new();
            self.ws();
            if self.b[self.i] == b']' {
                self.i += 1;
                return J::Arr(v);
            }
            loop {
                v.push(self.value());
                self.ws();
                let d = self.b[self.i];
                self.i += 1;
                if d == b']' {
                    return J::Arr(v);
                }
            }
        } else if c == b'"' {
            J::Str(self.string())
        } else if self.b[self.i..].starts_with(b"true") {
            self.i += 4;
            J::Bool(true)
        } else if self.b[self.i..].starts_with(b"false") {
            self.i += 5;
            J::Bool(false)
        } else if self.b[self.i..].starts_with(b"null") {
            self.i += 4;
            J::Null
        } else {
            let s = self.i;
            while self.i < self.b.len() && (self.b[self.i] == b'-' || self.b[self.i].is_ascii_digit()) {
                self.i += 1;
            }
            J::Num(std::str::from_utf8(&self.b[s..self.i]).expect("num").parse::<f64>().expect("num"))
        }
    }
}

fn field<'a>(j: &'a J, k: &str) -> Option<&'a J> {
    match j {
        J::Obj(v) => v.iter().find(|(n, _)| n.as_slice() == k.as_bytes()).map(|(_, x)| x),
        _ => None,
    }
}

fn s<'a>(j: &'a J, k: &str) -> &'a [u8] {
    match field(j, k) {
        Some(J::Str(x)) => x,
        _ => panic!("no string {}", k),
    }
}

fn arr<'a>(j: &'a J, k: &str) -> &'a [J] {
    match field(j, k) {
        Some(J::Arr(x)) => x,
        _ => panic!("no array {}", k),
    }
}

fn unhex(h: &[u8]) -> Vec<u8> {
    (0..h.len() / 2).map(|i| u8::from_str_radix(std::str::from_utf8(&h[2 * i..2 * i + 2]).unwrap(), 16).unwrap()).collect()
}

fn hex(b: &[u8]) -> String {
    let mut out = Vec::new();
    client_wasm::push_hex(&mut out, b);
    String::from_utf8(out).unwrap()
}

fn effect_json(c: &Cmd) -> String {
    match c {
        Cmd::Refresh { form, target, ok, fail } => format!(
            "[\"refresh\",\"{}\",\"{}\",{},{}]",
            String::from_utf8_lossy(form),
            String::from_utf8_lossy(target),
            *ok as i32,
            *fail as i32
        ),
        Cmd::Call { path, hash, body, ok, fail } => format!(
            "[\"call\",\"{}\",\"{}\",\"{}\",{},{}]",
            String::from_utf8_lossy(path),
            String::from_utf8_lossy(hash),
            hex(body),
            *ok as i32,
            *fail as i32
        ),
        Cmd::Reload { target, href, ok, fail } => format!(
            "[\"reload\",\"{}\",\"{}\",{},{}]",
            String::from_utf8_lossy(target),
            String::from_utf8_lossy(href),
            *ok as i32,
            *fail as i32
        ),
        _ => "?".to_string(),
    }
}

fn json_of(j: &J) -> String {
    match j {
        J::Null => "null".into(),
        J::Bool(b) => b.to_string(),
        J::Num(n) => format!("{}", *n as i64),
        J::Str(x) => format!("\"{}\"", String::from_utf8_lossy(x)),
        J::Arr(v) => format!("[{}]", v.iter().map(json_of).collect::<Vec<_>>().join(",")),
        J::Obj(_) => "{}".into(),
    }
}

fn wasm_of(trace_file: &str) -> String {
    let text = std::fs::read(trace_file).expect("read trace");
    let t = P { b: &text, i: 0 }.value();
    String::from_utf8(s(&t, "wasm").to_vec()).unwrap()
}

fn run(dir: &str, trace_file: &str, wasm_name: &str) -> (usize, u64) {
    let text = std::fs::read(trace_file).expect("read trace");
    let t = P { b: &text, i: 0 }.value();
    let bytes = std::fs::read(format!("{}/{}", dir, wasm_name)).expect("read wasm");
    let module = match decode(&bytes) {
        Ok(m) => m,
        Err(e) => panic!("{}: decode: {:?}", wasm_name, e),
    };
    let mut inst = match instantiate(module) {
        Ok(i) => i,
        Err(e) => panic!("{}: instantiate: {:?}", wasm_name, e),
    };
    let mem = inst.memory();
    let word = |m: &[u8], a: usize| u32::from_le_bytes([m[a], m[a + 1], m[a + 2], m[a + 3]]);
    let (in_ptr, out_ptr) = (word(mem, 8), word(mem, 16));
    let mut dom = Dom::new();
    let mut interp = String::from("{\"steps\":[\n");
    let mut total_cmds = 0usize;
    for (i, st) in arr(&t, "steps").iter().enumerate() {
        let input = unhex(s(st, "in"));
        let call = String::from_utf8(s(st, "call").to_vec()).unwrap();
        let expect = field(st, "expect").map(|x| match x { J::Str(v) => String::from_utf8(v.clone()).unwrap(), _ => String::new() });
        assert!(inst.write(in_ptr, &input), "write input");
        let mut fuel: u64 = 1_000_000_000;
        let out = inst.invoke(&call, &[Val::I32(input.len() as u32)], &mut fuel);
        if i > 0 {
            interp.push_str(",\n");
        }
        let ret = match out {
            Outcome::Returned(v) => match v.as_slice() {
                [Val::I32(r)] => *r,
                _ => panic!("step {}: bad result {:?}", i, v),
            },
            Outcome::Trapped(trap) => {
                assert_eq!(expect.as_deref(), Some("trap"), "{} step {}: unexpected trap {:?}", trace_file, i, trap);
                interp.push_str("{\"ret\":\"trap\",\"stream\":\"\"}");
                NONE
            }
            other => panic!("{} step {}: {:?}", trace_file, i, other),
        };
        if expect.as_deref() == Some("invalid") {
            assert_eq!(ret, NONE, "{} step {}: invalid blob accepted", trace_file, i);
            interp.push_str("{\"ret\":4294967295,\"stream\":\"\"}");
            continue;
        }
        let trapped = expect.as_deref() == Some("trap");
        if !trapped {
            assert!(ret != NONE, "{} step {}: returned NONE", trace_file, i);
            let m = inst.memory();
            let raw = &m[out_ptr as usize..out_ptr as usize + 24 * ret as usize];
            interp.push_str(&format!("{{\"ret\":{},\"stream\":\"{}\"}}", ret, hex(raw)));
            let cmds = match read_stream(m, out_ptr, ret) {
                Some(c) => c,
                None => panic!("{} step {}: read_stream refused the stream", trace_file, i),
            };
            total_cmds += cmds.len();
            for (k, c) in cmds.iter().enumerate() {
                if let (Some(J::Arr(specs)), Cmd::Listen { index, key, msg, resync }) = (field(&t, "listen_specs"), c) {
                    let sp = match specs.get(*index as usize) {
                        Some(J::Arr(v)) => v,
                        _ => panic!("{} step {}: missing listen_spec {}", trace_file, i, index),
                    };
                    let want_key = match &sp[0] { J::Str(b) => b.as_slice(), _ => panic!("bad listen_spec key") };
                    let want_msg = match &sp[1] { J::Num(n) => *n as u32, _ => panic!("bad listen_spec msg") };
                    let want_resync = match &sp[2] { J::Num(n) => *n as i32, _ => panic!("bad listen_spec resync") };
                    assert_eq!(key.as_slice(), want_key, "{} step {}: listen key", trace_file, i);
                    assert_eq!(*msg, want_msg, "{} step {}: listen msg", trace_file, i);
                    assert_eq!(*resync as i32, want_resync, "{} step {}: listen resync", trace_file, i);
                }
                assert!(dom.apply(c), "{} step {}: command {} impossible", trace_file, i, k);
            }
        }
        let mut fuel: u64 = 1_000_000_000;
        let n = match inst.invoke("snapshot", &[], &mut fuel) {
            Outcome::Returned(v) => match v.as_slice() {
                [Val::I32(r)] => *r as usize,
                _ => panic!("snapshot result"),
            },
            other => panic!("snapshot: {:?}", other),
        };
        let snap = hex(&inst.memory()[out_ptr as usize..out_ptr as usize + n]);
        assert_eq!(snap.as_bytes(), s(st, "model"), "{} step {}: snapshot", trace_file, i);
        if trapped {
            continue;
        }
        let html = dom.html();
        assert!(html.as_slice() == s(st, "html"), "{} step {}: html\n got  {}\n want {}", trace_file, i, String::from_utf8_lossy(&html), String::from_utf8_lossy(s(st, "html")));
        let subs: Vec<bool> = arr(st, "subs").iter().map(|x| matches!(x, J::Bool(true))).collect();
        let mut timers = dom.timers();
        timers.resize(subs.len().max(timers.len()), false);
        assert_eq!(&timers[..subs.len()], subs.as_slice(), "{} step {}: timers", trace_file, i);
        assert!(timers[subs.len()..].iter().all(|b| !*b), "extra timers");
        if field(st, "listens").is_some() {
            let want_l: Vec<bool> = arr(st, "listens").iter().map(|x| matches!(x, J::Bool(true))).collect();
            let mut listens = dom.listens();
            listens.resize(want_l.len().max(listens.len()), false);
            assert_eq!(&listens[..want_l.len()], want_l.as_slice(), "{} step {}: listens", trace_file, i);
            assert!(listens[want_l.len()..].iter().all(|b| !*b), "extra listens");
        }
        let effects: Vec<String> = dom.take_effects().iter().map(effect_json).collect();
        let want: Vec<String> = arr(st, "effects").iter().map(json_of).collect();
        assert_eq!(effects, want, "{} step {}: effects", trace_file, i);
        let disp: Vec<u32> = dom.take_dispatches();
        // Traces converted from client_js's evaluator traces (test/old_traces.js) record no
        // dispatches; every gen_wtraces trace does.
        if field(st, "dispatches").is_some() {
            let want: Vec<u32> = arr(st, "dispatches").iter().map(|x| match x { J::Num(n) => *n as u32, _ => 0 }).collect();
            assert_eq!(disp, want, "{} step {}: dispatches", trace_file, i);
        }
    }
    interp.push_str("\n]}\n");
    let out = trace_file.replace(".wtrace.json", &format!(".{}.interp.json", wasm_name.trim_end_matches(".wasm")));
    std::fs::write(&out, interp).expect("write interp");
    (total_cmds, inst.executed())
}

fn main() {
    let args: Vec<String> = std::env::args().collect();
    if args.len() < 3 {
        eprintln!("usage: interp_diff DIR TRACE.wtrace.json...");
        std::process::exit(2);
    }
    for t in &args[2..] {
        let w = wasm_of(t);
        let r = w.replace(".wasm", ".rebuild.wasm");
        let mut names = vec![w];
        if std::path::Path::new(&format!("{}/{}", args[1], r)).exists() {
            names.push(r);
        }
        for w in names {
            let (cmds, executed) = run(&args[1], t, &w);
            println!("ok {} {}: {} commands applied to dom::Dom, {} Wasm instructions executed", w, t, cmds, executed);
        }
    }
}
