// wasm_self_check — client_wasm's unit checks on its public API, Rust dialect.
// Prints one line per group and exits 1 on the first failure.
//
//   1. module shape (§3.3): magic, section ids exactly 1 3 5 6 7 10 11, no
//      import section, memory min = max, the four exports, the header (§2.3)
//   2. blobs (§5.1): round trip, clamping, every refusal
//   3. messages (§5.2): encode / decode_message, malformed bytes read as tag NONE
//   4. read_stream (§6): refusals (unknown or reserved op, non-zero unused word,
//      string out of memory, entries out of memory)
//   5. dom::Dom: impossible commands are refused
//   6. compile errors: BadLimits, TooLarge, Unsupported (duplicate attribute name)
//   7. refusals: an island with a call, reload, listen, record or error payload, or a
//      record / error read is Refused(construct), by compile and compile_rebuild, even
//      with limits that are also bad (decided first); islands without them compile to
//      the same bytes as before the merge of client_expr's calls (pinned FNV-1a 64)

use cascabel_core::{AttrName, Href, Tag};
use client_expr::wire::Bound;
use client_expr::{examples, Arg, Builder, Checked, ErrArg, IssueText, Message, Name, Value, MAX_INT};
use client_wasm::dom::Dom;
use client_wasm::{compile, compile_rebuild, decode_message, decode_model, encode_message, encode_model, push_hex, read_stream, refused, Cmd, CompileError, Limits, NONE};

fn check(ok: bool, what: &str) {
    if !ok {
        eprintln!("FAIL: {}", what);
        std::process::exit(1);
    }
}

fn leb(b: &[u8], at: &mut usize) -> u32 {
    let mut v: u32 = 0;
    let mut shift = 0;
    loop {
        let x = b[*at];
        *at += 1;
        v |= ((x & 127) as u32) << shift;
        if x & 128 == 0 {
            return v;
        }
        shift += 7;
    }
}

fn u32le(b: &[u8], at: usize) -> u32 {
    u32::from_le_bytes([b[at], b[at + 1], b[at + 2], b[at + 3]])
}

fn module_shape(bytes: &[u8], label: &str) {
    check(bytes.len() > 8 && &bytes[0..8] == b"\0asm\x01\0\0\0", "magic and version 1");
    let mut at = 8;
    let mut ids = Vec::new();
    let mut header_ok = false;
    while at < bytes.len() {
        let id = bytes[at];
        at += 1;
        let size = leb(bytes, &mut at) as usize;
        let body = &bytes[at..at + size];
        ids.push(id);
        if id == 5 {
            let mut p = 0;
            check(leb(body, &mut p) == 1 && body[p] == 1, "one memory with a maximum");
            p += 1;
            let min = leb(body, &mut p);
            let max = leb(body, &mut p);
            check(min == max && min > 0, "memory min = max");
        }
        if id == 7 {
            let mut p = 0;
            let n = leb(body, &mut p);
            let mut names = Vec::new();
            for _ in 0..n {
                let l = leb(body, &mut p) as usize;
                names.push(String::from_utf8(body[p..p + l].to_vec()).unwrap());
                p += l;
                let kind = body[p];
                p += 1;
                let _ = leb(body, &mut p);
                check((kind == 2) == (names.last().unwrap() == "memory"), "export kinds");
            }
            check(names == ["memory", "mount", "step", "snapshot"], "exactly the four exports");
        }
        if id == 11 {
            // first segment: offset 0, the header
            let mut p = 0;
            let _n = leb(body, &mut p);
            check(body[p] == 0 && body[p + 1] == 0x41 && body[p + 2] == 0 && body[p + 3] == 0x0B, "header segment at 0");
            p += 4;
            let len = leb(body, &mut p) as usize;
            let h = &body[p..p + len];
            header_ok = len == 64 && u32le(h, 0) == 0x31425343 && u32le(h, 4) == 1 && u32le(h, 8) % 8 == 0 && u32le(h, 16) % 8 == 0
                && (32..64).all(|i| h[i] == 0);
        }
        at += size;
    }
    check(ids == [1, 3, 5, 6, 7, 10, 11], "sections exactly 1 3 5 6 7 10 11 (no import section)");
    check(header_ok, "header: CSB1, ABI 1, aligned in_ptr/out_ptr, reserved zeros");
    println!("ok module shape: {} ({} bytes)", label, bytes.len());
}

/// FNV-1a 64 of `bytes`.
fn fnv(bytes: &[u8]) -> u64 {
    let mut h: u64 = 0xcbf2_9ce4_8422_2325;
    for &b in bytes {
        h ^= b as u64;
        h = h.wrapping_mul(0x0000_0100_0000_01b3);
    }
    h
}

fn n(s: &str) -> Name {
    Name::new(s.as_bytes()).unwrap()
}

fn ok_both(c: &Checked, label: &str) {
    check(refused(c).is_none(), label);
    check(compile(c, Limits::DEFAULT).is_ok(), label);
    check(compile_rebuild(c, Limits::DEFAULT).is_ok(), label);
}

fn main() {
    // 1
    let counter = examples::counter();
    let stopwatch = examples::stopwatch();
    let stop = Href::from_static(b"/timer/stop").unwrap();
    let laps = Href::from_static(b"/timer/laps").unwrap();
    let sw_laps = examples::stopwatch_laps(&stop, &laps);
    let echo = examples::echo_form();
    for (c, label) in [(&counter, "counter"), (&stopwatch, "stopwatch"), (&sw_laps, "stopwatch_laps"), (&echo, "echo_form")] {
        match compile(c, Limits::DEFAULT) {
            Ok(w) => {
                module_shape(w.as_bytes(), label);
                let l = w.layout();
                check(l.in_cap == 65536 && l.out_cap == 262144 && l.in_ptr % 8 == 0, "layout");
            }
            Err(_) => check(false, "compile"),
        }
    }

    // 2
    let m = stopwatch.model(vec![Value::Bool(true), Value::Int(-5), Value::Int(MAX_INT), Value::Int(0), Value::Int(7)]).unwrap();
    let blob = encode_model(&stopwatch, &m);
    check(blob.len() == 1 + 4 * 8, "stopwatch blob length");
    match decode_model(&stopwatch, &blob) {
        Some(back) => check(encode_model(&stopwatch, &back) == blob, "round trip"),
        None => check(false, "round trip decodes"),
    }
    let mut big = encode_model(&counter, &counter.model(vec![Value::Int(0)]).unwrap());
    big.copy_from_slice(&i64::MAX.to_le_bytes());
    match decode_model(&counter, &big) {
        Some(x) => check(encode_model(&counter, &x) == MAX_INT.to_le_bytes(), "ints clamp on decode"),
        None => check(false, "big int decodes"),
    }
    check(decode_model(&counter, &[0; 7]).is_none(), "short blob refused");
    check(decode_model(&counter, &[0; 9]).is_none(), "long blob refused");
    let mut b2 = blob.clone();
    b2[0] = 2;
    check(decode_model(&stopwatch, &b2).is_none(), "Bool byte 2 refused");
    let mut b = Builder::new(n("strs"));
    let f = b.field_strs(n("xs"));
    let g = b.get_strs(f);
    let len = b.len_strs(g);
    let t = b.show(len);
    let t = b.text(t);
    let root = b.el(Tag::Div, vec![], vec![t]);
    let strs = b.finish(root).ok().unwrap();
    let sm = strs.model(vec![Value::Strs(vec![b"a".to_vec(), "\u{e9}".as_bytes().to_vec()])]).unwrap();
    let sb = encode_model(&strs, &sm);
    check(sb == [2, 0, 0, 0, 1, 0, 0, 0, b'a', 2, 0, 0, 0, 0xC3, 0xA9], "Strs blob bytes");
    check(decode_model(&strs, &sb).is_some(), "Strs decodes");
    check(decode_model(&strs, &[0xFF, 0xFF, 0xFF, 0xFF]).is_none(), "huge count refused");
    check(decode_model(&strs, &[1, 0, 0, 0, 9, 0, 0, 0, b'a']).is_none(), "string overrun refused");
    let mut hex = Vec::new();
    push_hex(&mut hex, &[0x00, 0xAB, 0x7F]);
    check(hex == b"00ab7f", "push_hex lower case");
    println!("ok blobs");

    // 3
    let bytes = encode_message(&counter, &Message { tag: 1, arg: Arg::None, now: -2 });
    check(bytes == [1, 0, 0, 0, 0, 0, 0, 0, 0xFE, 0xFF, 0xFF, 0xFF, 0xFF, 0xFF, 0xFF, 0xFF], "message bytes");
    check(decode_message(&counter, &bytes).tag == 1, "decodes");
    check(decode_message(&counter, &bytes[..15]).tag == NONE, "short message is tag NONE");
    check(decode_message(&counter, &encode_message(&counter, &Message { tag: 3, arg: Arg::None, now: 0 })).tag == NONE, "unknown tag");
    let int_on_none = encode_message(&counter, &Message { tag: 0, arg: Arg::Int(5), now: 0 });
    check(matches!(decode_message(&counter, &int_on_none).arg, Arg::None), "kind that does not fit reads as no argument");
    check(decode_message(&counter, &int_on_none[..20]).tag == NONE, "Int payload overrun");
    let mut s = encode_message(&counter, &Message { tag: 0, arg: Arg::Str(b"abc".to_vec()), now: 0 });
    s.pop();
    check(decode_message(&counter, &s).tag == NONE, "Str payload overrun");
    let mut k3 = bytes.clone();
    k3[4] = 3;
    check(decode_message(&counter, &k3).tag == 1 && matches!(decode_message(&counter, &k3).arg, Arg::None), "kind 3 on non-rec reads as no argument");
    // kind 3 (record) & kind 4 (error) on echo_form: ok = tag 3 (id: 1..=MAX_INT), failed = tag 4
    let rec_ok = encode_message(&echo, &Message { tag: 3, arg: Arg::Rec(vec![Value::Int(42)]), now: 10 });
    check(matches!(decode_message(&echo, &rec_ok).arg, Arg::Rec(ref vs) if vs.len() == 1 && matches!(vs[0], Value::Int(42))), "kind 3 round trip");
    let mut rec_bad_bound = encode_message(&echo, &Message { tag: 3, arg: Arg::Rec(vec![Value::Int(0)]), now: 10 });
    let d_bb = decode_message(&echo, &rec_bad_bound);
    check(d_bb.tag == 3 && matches!(d_bb.arg, Arg::None), "kind 3 out-of-range reads as no argument");
    rec_bad_bound.truncate(20);
    let d_tr = decode_message(&echo, &rec_bad_bound);
    check(d_tr.tag == 3 && matches!(d_tr.arg, Arg::None), "kind 3 truncated reads as no argument");
    let mut rec_trail = rec_ok.clone();
    rec_trail.push(0);
    let d_trl = decode_message(&echo, &rec_trail);
    check(d_trl.tag == 3 && matches!(d_trl.arg, Arg::None), "kind 3 trailing byte reads as no argument");
    let err_ok = encode_message(&echo, &Message {
        tag: 4,
        arg: Arg::Err(ErrArg {
            code: 1,
            issues: vec![IssueText { field: b"name".to_vec(), code: b"required".to_vec(), message: b"need name".to_vec() }],
        }),
        now: 11,
    });
    check(matches!(decode_message(&echo, &err_ok).arg, Arg::Err(ref e) if e.code == 1 && e.issues.len() == 1 && e.issues[0].message == b"need name"), "kind 4 round trip");
    let mut err_trunc = err_ok.clone();
    err_trunc.pop();
    let d_et = decode_message(&echo, &err_trunc);
    check(d_et.tag == 4 && matches!(d_et.arg, Arg::None), "kind 4 truncated reads as no argument");
    let mut err_trail = err_ok.clone();
    err_trail.push(0);
    let d_etrl = decode_message(&echo, &err_trail);
    check(d_etrl.tag == 4 && matches!(d_etrl.arg, Arg::None), "kind 4 trailing byte reads as no argument");
    // Str UTF-8 check in kind 3
    let mut bf = Builder::new(n("utf8chk"));
    let sf = bf.field_str(n("s"));
    let sshape = client_expr::wire::Shape::new(vec![client_expr::wire::FieldShape { name: n("s"), bound: Bound::Str { max_bytes: 8 } }]).unwrap();
    let smsg = bf.msg_rec(n("m"), &sshape);
    let sv = bf.rec_str(smsg, b"s");
    let sset = bf.set_str(sf, sv);
    bf.on(smsg.tag(), vec![sset], vec![]);
    let sg = bf.get_str(sf);
    let st = bf.text(sg);
    let sroot = bf.el(Tag::P, vec![], vec![st]);
    let u8chk = bf.finish(sroot).ok().unwrap();
    let bad_u8 = encode_message(&u8chk, &Message { tag: 0, arg: Arg::Rec(vec![Value::Str(vec![0xFF])]), now: 0 });
    check(matches!(decode_message(&u8chk, &bad_u8).arg, Arg::None), "kind 3 invalid utf8 reads as no argument");
    println!("ok messages");

    // 4
    let mut mem = vec![0u8; 320];
    let w = |m: &mut Vec<u8>, at: usize, v: u32| m[at..at + 4].copy_from_slice(&v.to_le_bytes());
    w(&mut mem, 100, 3);
    mem[104..107].copy_from_slice(b"div");
    w(&mut mem, 0, 1);
    w(&mut mem, 4, 7);
    w(&mut mem, 8, 100);
    match read_stream(&mem, 0, 1) {
        Some(v) => check(matches!(&v[0], Cmd::Elem { node: 7, tag, slot: false } if tag.as_slice() == b"div"), "ELEM read"),
        None => check(false, "ELEM read"),
    }
    w(&mut mem, 20, 1);
    check(read_stream(&mem, 0, 1).is_none(), "non-zero unused word refused");
    w(&mut mem, 20, 0);
    w(&mut mem, 8, 318);
    check(read_stream(&mem, 0, 1).is_none(), "string out of memory refused");
    w(&mut mem, 8, 100);
    w(&mut mem, 0, 22);
    check(read_stream(&mem, 0, 1).is_none(), "unknown op 22 refused");
    // ops 18..21
    w(&mut mem, 120, 4); mem[124..128].copy_from_slice(b"/rpc");
    w(&mut mem, 140, 2); mem[144..146].copy_from_slice(b"ab");
    w(&mut mem, 160, 1); mem[164] = 9;
    w(&mut mem, 0, 18); w(&mut mem, 4, 120); w(&mut mem, 8, 140); w(&mut mem, 12, 160); w(&mut mem, 16, 3); w(&mut mem, 20, 4);
    match read_stream(&mem, 0, 1) {
        Some(v) => check(matches!(&v[0], Cmd::Call { path, hash, body, ok: 3, fail: 4 } if path == b"/rpc" && hash == b"ab" && body == &[9]), "CALL read"),
        None => check(false, "CALL read"),
    }
    w(&mut mem, 0, 19); w(&mut mem, 4, 100); w(&mut mem, 8, 120); w(&mut mem, 12, 5); w(&mut mem, 16, NONE); w(&mut mem, 20, 0);
    match read_stream(&mem, 0, 1) {
        Some(v) => check(matches!(&v[0], Cmd::Reload { target, href, ok: 5, fail } if target == b"div" && href == b"/rpc" && *fail == NONE), "RELOAD read"),
        None => check(false, "RELOAD read"),
    }
    w(&mut mem, 0, 20); w(&mut mem, 4, 0); w(&mut mem, 8, 140); w(&mut mem, 12, 2); w(&mut mem, 16, NONE); w(&mut mem, 20, 0);
    match read_stream(&mem, 0, 1) {
        Some(v) => check(matches!(&v[0], Cmd::Listen { index: 0, key, msg: 2, resync } if key == b"ab" && *resync == NONE), "LISTEN read"),
        None => check(false, "LISTEN read"),
    }
    w(&mut mem, 0, 21); w(&mut mem, 4, 0); w(&mut mem, 8, 0); w(&mut mem, 12, 0); w(&mut mem, 16, 0); w(&mut mem, 20, 0);
    match read_stream(&mem, 0, 1) {
        Some(v) => check(matches!(&v[0], Cmd::Unlisten { index: 0 }), "UNLISTEN read"),
        None => check(false, "UNLISTEN read"),
    }
    w(&mut mem, 20, 1);
    check(read_stream(&mem, 0, 1).is_none(), "UNLISTEN non-zero unused word refused");
    w(&mut mem, 20, 0);
    w(&mut mem, 0, 1); w(&mut mem, 4, 7); w(&mut mem, 8, 100); w(&mut mem, 12, 0); w(&mut mem, 16, 0); w(&mut mem, 20, 0);
    check(read_stream(&mem, 304, 1).is_none(), "entry out of memory refused");
    check(read_stream(&mem, 0, 0xFFFF_FFFF).is_none(), "huge count refused");
    println!("ok read_stream");

    // 5
    let mut d = Dom::new();
    check(d.apply(&Cmd::Elem { node: 5, tag: b"p".to_vec(), slot: false }), "ELEM");
    check(!d.apply(&Cmd::Elem { node: 4096 + 5, tag: b"p".to_vec(), slot: false }), "ELEM in a missing instance refused");
    check(d.apply(&Cmd::InstIns { lo: 5, hi: 6, k: 0 }), "INST_INS");
    check(d.apply(&Cmd::Elem { node: 4096 + 5, tag: b"p".to_vec(), slot: false }), "ELEM in instance 0");
    check(!d.apply(&Cmd::InstIns { lo: 5, hi: 6, k: 5 }), "INST_INS past the end refused");
    check(d.apply(&Cmd::Text { node: 6, text: b"x".to_vec() }), "TEXT");
    check(!d.apply(&Cmd::SetText { node: 5, text: b"y".to_vec() }), "SETTEXT on an element refused");
    check(!d.apply(&Cmd::Append { parent: 6, node: 5 }), "APPEND to a text node refused");
    check(d.apply(&Cmd::Append { parent: 5, node: 6 }), "APPEND");
    check(!d.apply(&Cmd::Append { parent: 6, node: 6 }), "cycle refused");
    check(d.apply(&Cmd::Root { node: 5 }), "ROOT");
    check(d.apply(&Cmd::Flag { node: 5, name: b"hidden".to_vec(), on: true }), "FLAG");
    check(d.apply(&Cmd::Attr { node: 5, name: b"class".to_vec(), value: b"<\"'&>".to_vec() }), "ATTR");
    check(d.html() == b"<p hidden class=\"&lt;&quot;&#39;&amp;&gt;\">x</p>", "html");
    check(!d.apply(&Cmd::Remove { node: 77 }), "REMOVE of nothing refused");
    check(d.apply(&Cmd::Listen { index: 1, key: b"ch.0123456789abcdef".to_vec(), msg: 2, resync: NONE }), "LISTEN");
    check(d.listens() == [false, true], "listens after LISTEN");
    check(d.apply(&Cmd::Unlisten { index: 1 }), "UNLISTEN");
    check(d.listens() == [false, false], "listens after UNLISTEN");
    check(d.apply(&Cmd::Call { path: b"/_cascabel/rpc/x".to_vec(), hash: b"0".to_vec(), body: vec![], ok: 1, fail: 2 }), "CALL");
    check(d.apply(&Cmd::Reload { target: b"slot".to_vec(), href: b"/x".to_vec(), ok: NONE, fail: NONE }), "RELOAD");
    check(d.take_effects().len() == 2, "effects recorded CALL and RELOAD");
    println!("ok dom");

    // 6
    let bad = [
        Limits { in_cap: 16, ..Limits::DEFAULT },
        Limits { out_cap: 0, ..Limits::DEFAULT },
        Limits { model_cap: 7, ..Limits::DEFAULT },
        Limits { scratch_cap: (1 << 28) + 1, ..Limits::DEFAULT },
    ];
    for l in bad {
        check(matches!(compile(&counter, l), Err(CompileError::BadLimits)), "BadLimits");
    }
    let huge = Limits { in_cap: 1 << 28, out_cap: 1 << 28, model_cap: 1 << 28, scratch_cap: 1 << 28 };
    check(matches!(compile(&counter, huge), Err(CompileError::TooLarge)), "TooLarge above 1 GiB");
    let mut b = Builder::new(n("dup"));
    let a1 = b.attr(AttrName::Class, b"a");
    let a2 = b.attr(AttrName::Class, b"b");
    let root = b.el(Tag::Div, vec![a1, a2], vec![]);
    let dup = b.finish(root).ok().unwrap();
    check(matches!(compile(&dup, Limits::DEFAULT), Err(CompileError::Unsupported)), "duplicate attribute name is Unsupported");
    println!("ok compile errors");

    // 7
    ok_both(&echo, "echo_form compiles");
    ok_both(&sw_laps, "stopwatch_laps compiles");
    // reload only
    let mut b = Builder::new(n("reloads"));
    let go = b.msg(n("go"));
    let list = n("list");
    let fx = b.reload(&list, &laps, None, None);
    b.on(go.tag(), vec![], vec![fx]);
    let a = b.on_click(go);
    let t = b.str(b"go");
    let t = b.text(t);
    let btn = b.el(Tag::Button, vec![a], vec![t]);
    let o = b.id(&list);
    let slot = b.slot(Tag::Ol, vec![o]);
    let root = b.el(Tag::Div, vec![], vec![btn, slot]);
    ok_both(&b.finish(root).ok().unwrap(), "reload compiles");
    // listen only
    let mut b = Builder::new(n("listens"));
    let chan = examples::laps_sig();
    let ev = b.msg_rec(n("ev"), chan.event());
    let yes = b.bool(true);
    b.listen(&chan, yes, ev, None);
    let t = b.str(b"x");
    let t = b.text(t);
    let root = b.el(Tag::P, vec![], vec![t]);
    ok_both(&b.finish(root).ok().unwrap(), "listen compiles");
    // a record payload, then the same with a read of it
    for read in [false, true] {
        let mut b = Builder::new(n("records"));
        let count = b.field_int(n("count"));
        let ev = b.msg_rec(n("ev"), examples::laps_sig().event());
        if read {
            let v = b.rec_int(ev, b"count");
            let s = b.set_int(count, v);
            b.on(ev.tag(), vec![s], vec![]);
        }
        let g = b.get_int(count);
        let t = b.show(g);
        let t = b.text(t);
        let root = b.el(Tag::P, vec![], vec![t]);
        let c = b.finish(root).ok().unwrap();
        ok_both(&c, "record payload/read compiles");
    }
    // an error payload, then the same with a read of it
    for read in [false, true] {
        let mut b = Builder::new(n("errors"));
        let code = b.field_int(n("code"));
        let f = b.msg_err(n("failed"));
        if read {
            let v = b.err_code(f);
            let s = b.set_int(code, v);
            b.on(f.tag(), vec![s], vec![]);
        }
        let g = b.get_int(code);
        let t = b.show(g);
        let t = b.text(t);
        let root = b.el(Tag::P, vec![], vec![t]);
        let c = b.finish(root).ok().unwrap();
        ok_both(&c, "error payload/read compiles");
    }
    // Pinned FNV-1a 64 hashes & sizes for Stage 1B (updated for 12-arg eval, u32 payloads, helpers 28..31).
    for (c, label, want, len) in [(&counter, "counter", 0x8496_d9bf_4ef2_bea4u64, 5036usize), (&stopwatch, "stopwatch", 0xa3da_5058_c82b_9886u64, 6559usize)] {
        let w = compile(c, Limits::DEFAULT).ok().unwrap();
        check(w.as_bytes().len() == len && fnv(w.as_bytes()) == want, label);
    }
    println!("ok accepted (previously refused constructs) and module checks");
    println!("wasm_self_check: all passed");
}
