// gen_wtraces OUTDIR [SEED] — WASM-DESIGN.md §10.1. Rust dialect test binary.
//
// For each island it writes NAME.wasm (`client_wasm::compile`, fine patches),
// NAME.rebuild.wasm (`compile_rebuild`, the §6.3 escape hatch) and
// NAME.wtrace.json. Step 0 mounts the model blob; every later step writes the
// bytes in "in" and calls `step`. The expected `model` (hex of encode_model),
// `html` (client_expr::render, no slots), `subs` (active_subs) and `effects`
// (effect_json) come from client_expr applied to `decode_message` of those
// same bytes, so malformed bytes are covered too. "dispatches" lists the
// DISPATCH tags the stream must carry (on_mount at mount).
//
// Islands: counter, stopwatch (client_expr::examples) and `lists`, built
// here, with strings, both list types, When (toggling both ways, one inside an
// Each body) and Each (growing and shrinking), a flag in the middle of an
// attribute list, and an input binding; and `numtext`, built here, with the
// text operators `Utf8Len`, `IsInt` and `ToInt` on a message argument, a
// field and an Each item (numtext.wtrace.json, numtext-random.wtrace.json).
//
// Extra files (keys beyond §10.1 marked by "expect"):
//   counter-saturate.wtrace.json   MAX_INT then inc, dec; and -MAX_INT then dec
//   counter-invalid.wtrace.json    blobs that must be refused ("expect":"invalid"), then a valid mount
//   stopwatch-invalid.wtrace.json  a Bool byte of 2, then a valid mount
//   lists-tiny.wasm + lists-tiny.wtrace.json   Limits so small that one step must trap
//                                  ("expect":"trap"): the snapshot after it is the old model.
//   lists-random, stopwatch-random, counter-random   pseudo-random walks (600/300/300 inputs)
//                                  from a fixed LCG; `gen_wtraces OUTDIR SEED` reseeds them.

use cascabel_core::{push_json_string, AttrName, Flag, Href, Tag, UrlAttr, VoidTag};
use client_expr::wire::{Bound, ChanSig, FieldShape, ProcKind, ProcSig, Shape};
use client_expr::{
    active_listens, active_subs, effect_json, examples, render, step, Arg, Builder, Checked, EffectSpec, ErrArg,
    IssueText, Key, Message, Model, Name, Payload, Ty, Value, MAX_INT,
};
use client_wasm::{compile, compile_rebuild, decode_message, encode_message, encode_model, push_hex, CompileError, Construct, Limits, Wasm};

fn name(s: &str) -> Name {
    Name::new(s.as_bytes()).expect("valid name")
}

fn msg(tag: u32, arg: Arg, now: i64) -> Message {
    Message { tag, arg, now }
}

/// One input of a trace: a message to encode, or raw bytes.
enum In {
    M(Message),
    Raw(Vec<u8>),
    /// A message whose step must trap (tiny limits).
    Trap(Message),
}

fn hex(bytes: &[u8]) -> String {
    let mut out = Vec::new();
    push_hex(&mut out, bytes);
    String::from_utf8(out).expect("hex is ascii")
}

fn err_name(e: CompileError) -> &'static str {
    match e {
        CompileError::BadLimits => "BadLimits",
        CompileError::TooLarge => "TooLarge",
        CompileError::Unsupported => "Unsupported",
        CompileError::Refused(_) => "Refused",
    }
}

fn compiled(c: &Checked, limits: Limits, rebuild: bool) -> Wasm {
    let r = if rebuild { compile_rebuild(c, limits) } else { compile(c, limits) };
    match r {
        Ok(w) => w,
        Err(e) => panic!("compile failed: {}", err_name(e)),
    }
}

fn put_u32(out: &mut Vec<u8>, v: u32) {
    out.extend_from_slice(&v.to_le_bytes());
}

fn put_i64(out: &mut Vec<u8>, v: i64) {
    out.extend_from_slice(&v.to_le_bytes());
}

fn put_str(out: &mut Vec<u8>, s: &[u8]) {
    put_u32(out, s.len() as u32);
    out.extend_from_slice(s);
}

fn values_blob(vs: &[Value]) -> Vec<u8> {
    let mut out = Vec::new();
    for v in vs {
        match v {
            Value::Int(n) => put_i64(&mut out, *n),
            Value::Bool(b) => out.push(if *b { 1 } else { 0 }),
            Value::Str(s) => put_str(&mut out, s),
            Value::Ints(xs) => {
                put_u32(&mut out, xs.len() as u32);
                for &x in xs {
                    put_i64(&mut out, x);
                }
            }
            Value::Strs(xs) => {
                put_u32(&mut out, xs.len() as u32);
                for s in xs {
                    put_str(&mut out, s);
                }
            }
        }
    }
    out
}

fn ty_str(t: Ty) -> &'static str {
    match t {
        Ty::Int => "int",
        Ty::Bool => "bool",
        Ty::Str => "str",
        Ty::Ints => "ints",
        Ty::Strs => "strs",
    }
}

fn bound_ty_str(b: Bound) -> &'static str {
    match b {
        Bound::Int { .. } => "int",
        Bound::Bool => "bool",
        Bound::Str { .. } => "str",
        Bound::Ints { .. } => "ints",
        Bound::Strs { .. } => "strs",
    }
}

fn push_jstr(out: &mut String, bytes: &[u8]) {
    let mut h = Vec::new();
    push_json_string(&mut h, bytes);
    out.push_str(&String::from_utf8(h).expect("json is utf-8"));
}

fn push_state(out: &mut String, c: &Checked, m: &Model) {
    out.push_str(",\"model\":\"");
    out.push_str(&hex(&encode_model(c, m)));
    out.push_str("\",\"html\":");
    push_jstr(out, render(c, m, Vec::new()).as_bytes());
    out.push_str(",\"subs\":[");
    let subs = active_subs(c, m);
    for (i, b) in subs.iter().enumerate() {
        if i > 0 {
            out.push(',');
        }
        out.push_str(if *b { "true" } else { "false" });
    }
    out.push(']');
    out.push_str(",\"listens\":[");
    let listens = active_listens(c, m);
    for (i, b) in listens.iter().enumerate() {
        if i > 0 {
            out.push(',');
        }
        out.push_str(if *b { "true" } else { "false" });
    }
    out.push(']');
}

fn layout_json(w: &Wasm) -> String {
    let l = w.layout();
    format!("{{\"pages\":{},\"in_ptr\":{},\"in_cap\":{},\"out_ptr\":{},\"out_cap\":{}}}", l.pages, l.in_ptr, l.in_cap, l.out_ptr, l.out_cap)
}

fn push_listen_specs(out: &mut String, c: &Checked) {
    out.push_str(",\"listen_specs\":[");
    for (i, ls) in c.listens().iter().enumerate() {
        if i > 0 {
            out.push(',');
        }
        out.push('[');
        push_jstr(out, &c.chans()[ls.chan as usize].key());
        out.push_str(&format!(",{},{}]", ls.msg, ls.resync));
    }
    out.push(']');
}

fn push_meta(out: &mut String, c: &Checked) {
    out.push_str(",\"meta\":{\"procs\":[");
    for (i, p) in c.procs().iter().enumerate() {
        if i > 0 {
            out.push(',');
        }
        out.push_str("{\"path\":");
        push_jstr(out, &p.path());
        out.push_str(",\"hash\":");
        push_jstr(out, p.hash());
        out.push_str(",\"args\":[");
        for (j, f) in p.args().fields().iter().enumerate() {
            if j > 0 {
                out.push(',');
            }
            out.push_str("{\"name\":");
            push_jstr(out, f.name.as_bytes());
            out.push_str(&format!(",\"ty\":\"{}\"}}", bound_ty_str(f.bound)));
        }
        out.push_str("]}");
    }
    out.push_str("],\"msgs\":[");
    for (i, m) in c.msgs().iter().enumerate() {
        if i > 0 {
            out.push(',');
        }
        match m.payload {
            Payload::None => out.push_str("{\"payload\":\"none\"}"),
            Payload::Int => out.push_str("{\"payload\":\"int\"}"),
            Payload::Str => out.push_str("{\"payload\":\"str\"}"),
            Payload::Err => out.push_str("{\"payload\":\"err\"}"),
            Payload::Rec(s) => {
                out.push_str("{\"payload\":\"rec\",\"fields\":[");
                for (j, f) in c.shapes()[s as usize].fields().iter().enumerate() {
                    if j > 0 {
                        out.push(',');
                    }
                    out.push_str("{\"name\":");
                    push_jstr(out, f.name.as_bytes());
                    out.push_str(&format!(",\"ty\":\"{}\"}}", bound_ty_str(f.bound)));
                }
                out.push_str("]}");
            }
        }
    }
    out.push_str("],\"fields\":[");
    for (i, f) in c.fields().iter().enumerate() {
        if i > 0 {
            out.push(',');
        }
        out.push_str(&format!("\"{}\"", ty_str(f.ty)));
    }
    out.push_str("]}");
}

/// The trace: mount `initial` (after the refused `bad_blobs`), then each input.
fn trace(c: &Checked, w: &Wasm, wasm_file: &str, bad_blobs: &[Vec<u8>], initial: Model, inputs: Vec<In>) -> String {
    let mut out = String::new();
    out.push_str("{\"island\":\"");
    out.push_str(std::str::from_utf8(c.name().as_bytes()).expect("name"));
    out.push_str("\",\"wasm\":\"");
    out.push_str(wasm_file);
    out.push_str("\",\"layout\":");
    out.push_str(&layout_json(w));
    push_listen_specs(&mut out, c);
    push_meta(&mut out, c);
    out.push_str(",\"steps\":[\n");
    for b in bad_blobs {
        out.push_str(&format!(" {{\"in\":\"{}\",\"call\":\"mount\",\"expect\":\"invalid\"}},\n", hex(b)));
    }
    out.push_str(&format!(" {{\"in\":\"{}\",\"call\":\"mount\"", hex(&encode_model(c, &initial))));
    push_state(&mut out, c, &initial);
    out.push_str(",\"effects\":[],\"dispatches\":[");
    if c.mount() >= 0 {
        out.push_str(&c.mount().to_string());
    }
    out.push_str("]}");
    let mut model = initial;
    for input in inputs {
        let (bytes, trap) = match input {
            In::M(m) => (encode_message(c, &m), false),
            In::Raw(b) => (b, false),
            In::Trap(m) => (encode_message(c, &m), true),
        };
        out.push_str(",\n {\"in\":\"");
        out.push_str(&hex(&bytes));
        out.push_str("\",\"call\":\"step\"");
        if trap {
            // The step must trap and leave the old model: expected state is the OLD one.
            out.push_str(",\"expect\":\"trap\"");
            push_state(&mut out, c, &model);
            out.push_str(",\"effects\":[],\"dispatches\":[]}");
            continue;
        }
        let decoded = decode_message(c, &bytes);
        let s = step(c, &model, &decoded);
        model = s.model;
        push_state(&mut out, c, &model);
        out.push_str(",\"effects\":[");
        let mut call_ix = 0usize;
        for (i, e) in s.effects.iter().enumerate() {
            if i > 0 {
                out.push(',');
            }
            match *e {
                EffectSpec::Call { call, ok, fail } => {
                    let proc = &c.procs()[c.calls()[call as usize].proc as usize];
                    let blob = values_blob(&s.call_args[call_ix]);
                    call_ix += 1;
                    out.push_str("[\"call\",");
                    push_jstr(&mut out, &proc.path());
                    out.push(',');
                    push_jstr(&mut out, proc.hash());
                    out.push_str(&format!(",\"{}\",{},{}]", hex(&blob), ok, fail));
                }
                other => out.push_str(&String::from_utf8(effect_json(c, other)).expect("json")),
            }
        }
        out.push_str("],\"dispatches\":[]}");
    }
    out.push_str("\n]}\n");
    out
}

fn write(dir: &str, file: &str, bytes: &[u8]) {
    let path = format!("{}/{}", dir, file);
    std::fs::write(&path, bytes).expect("write");
    println!("wrote {} ({} bytes)", path, bytes.len());
}

fn emit(dir: &str, file: &str, c: &Checked, bad: &[Vec<u8>], initial: Model, inputs: Vec<In>, limits: Limits, wasm_name: &str) {
    let w = compiled(c, limits, false);
    let t = trace(c, &w, wasm_name, bad, initial, inputs);
    write(dir, file, t.as_bytes());
}

fn write_modules(dir: &str, base: &str, c: &Checked, limits: Limits) {
    write(dir, &format!("{}.wasm", base), compiled(c, limits, false).as_bytes());
    write(dir, &format!("{}.rebuild.wasm", base), compiled(c, limits, true).as_bytes());
}

// Distinct stable record IDs. A row has an uncontrolled edit and a command.
fn identity() -> Checked {
    let mut b = Builder::new(name("identity"));
    let records = b.field_strs(name("records"));
    let rows = b.get_strs(records);
    let rotate = b.msg(name("rotate"));
    let delete = b.msg(name("delete"));
    let save = b.msg(name("save"));
    let form = name("editor");
    let preview = name("preview");
    let zero = b.int(0);
    let first = b.nth_str(rows, zero);
    let tail = b.remove_str(rows, zero);
    let moved = b.push_str(tail, first);
    let reorder = b.set_strs(records, moved);
    b.on(rotate.tag(), vec![reorder], vec![]);
    let remove = b.set_strs(records, tail);
    b.on(delete.tag(), vec![remove], vec![]);
    let refresh = b.refresh(&form, &preview, None, None);
    b.on(save.tag(), vec![], vec![refresh]);
    let id = b.item_str();
    let attrs = vec![b.attr_dyn(AttrName::Value, id), b.attr(AttrName::Name, b"record")];
    let input = b.void(VoidTag::Input, attrs);
    let attrs = vec![b.on_click(save), b.attr(AttrName::Type, b"button")];
    let label = b.text(id);
    let button = b.el(Tag::Button, attrs, vec![label]);
    let attrs = vec![b.attr_dyn(AttrName::Title, id)];
    let row = b.el(Tag::Div, attrs, vec![input, button]);
    let each = b.each_str(rows, Key::Item, row);
    let attrs = vec![b.id(&form), b.attr(AttrName::Method, b"post"), b.url(UrlAttr::Action, &Href::root())];
    let editor = b.el(Tag::Form, attrs, vec![each]);
    let attrs = vec![b.id(&preview)];
    let slot = b.slot(Tag::Div, attrs);
    let root = b.el(Tag::Div, vec![], vec![editor, slot]);
    b.finish(root).ok().unwrap()
}

/// strings, lists, When and Each.
pub fn lists() -> Checked {
    let mut b = Builder::new(name("lists"));
    let draft = b.field_str(name("draft"));
    let items = b.field_strs(name("items"));
    let nums = b.field_ints(name("nums"));
    let show = b.field_bool(name("show"));
    let picked = b.field_int(name("picked"));
    let edit = b.msg_str(name("edit"));
    let add = b.msg(name("add"));
    let drop_first = b.msg(name("drop_first"));
    let pick = b.msg_int(name("pick"));
    let toggle = b.msg(name("toggle"));
    let push_num = b.msg_int(name("push_num"));
    let remove_num = b.msg_int(name("remove_num"));

    let g_draft = b.get_str(draft);
    let g_items = b.get_strs(items);
    let g_nums = b.get_ints(nums);
    let g_show = b.get_bool(show);
    let g_picked = b.get_int(picked);

    let typed = b.arg_str(edit);
    let s = b.set_str(draft, typed);
    b.on(edit.tag(), vec![s], vec![]);
    let pushed = b.push_str(g_items, g_draft);
    let empty = b.str(b"");
    let s1 = b.set_strs(items, pushed);
    let s2 = b.set_str(draft, empty);
    b.on(add.tag(), vec![s1, s2], vec![]);
    let zero = b.int(0);
    let removed = b.remove_str(g_items, zero);
    let s = b.set_strs(items, removed);
    b.on(drop_first.tag(), vec![s], vec![]);
    let n = b.arg_int(pick);
    let s = b.set_int(picked, n);
    b.on(pick.tag(), vec![s], vec![]);
    let not_show = b.not(g_show);
    let s = b.set_bool(show, not_show);
    b.on(toggle.tag(), vec![s], vec![]);
    let n2 = b.arg_int(push_num);
    let pn = b.push_int(g_nums, n2);
    let s = b.set_ints(nums, pn);
    b.on(push_num.tag(), vec![s], vec![]);
    let n3 = b.arg_int(remove_num);
    let rn = b.remove_int(g_nums, n3);
    let s = b.set_ints(nums, rn);
    b.on(remove_num.tag(), vec![s], vec![]);

    let draft_empty = b.is_empty(g_draft);
    let typing = b.not(draft_empty);
    let count = b.len_strs(g_items);
    let count_s = b.show(count);
    let chosen = b.nth_str(g_items, g_picked);
    let label = b.str(b"Picked: ");
    let chosen_line = b.concat(label, chosen);
    let item = b.item_str();
    let index = b.index();
    let one = b.int(1);
    let pos = b.add(index, one);
    let pos_s = b.show(pos);
    let sep = b.str(b". ");
    let line0 = b.concat(pos_s, sep);
    let line = b.concat(line0, item);
    let is_picked = b.eq_int(index, g_picked);
    let inum = b.item_int();
    let two = b.int(2);
    let doubled = b.mul(inum, two);
    let doubled_s = b.pad2(doubled);
    let ten = b.int(10);
    let big = b.gt(inum, ten);
    let total = b.len_ints(g_nums);
    let total_s = b.show(total);

    let a = vec![b.attr(AttrName::Type, b"text"), b.attr_dyn(AttrName::Value, g_draft), b.on_input(edit)];
    let input = b.void(VoidTag::Input, a);
    let a = vec![b.on_click(add), b.flag(Flag::Disabled, draft_empty), b.attr(AttrName::Class, b"add")];
    let t = b.str(b"Add <it> & \"save\"");
    let t = b.text(t);
    let button = b.el(Tag::Button, a, vec![t]);
    let a = vec![b.attr(AttrName::Class, b"typing")];
    let t = b.str(b"typing\xE2\x80\xA6");
    let t = b.text(t);
    let hint = b.el(Tag::SpanElement, a, vec![t]);
    let hint = b.when(typing, vec![hint]);
    let a = vec![b.attr(AttrName::Class, b"count")];
    let t = b.text(count_s);
    let counter = b.el(Tag::P, a, vec![t]);
    // A flag between two text attributes: toggling it must keep the server's order.
    let a = vec![b.attr_dyn(AttrName::Title, item), b.flag(Flag::Selected, is_picked), b.attr(AttrName::Class, b"row")];
    let t = b.text(line);
    let li = b.el(Tag::Li, a, vec![t]);
    let each = b.each_str(g_items, Key::Item, li);
    let ul = b.el(Tag::Ul, vec![], vec![each]);
    let t = b.text(doubled_s);
    let bigt = b.str(b"big");
    let bigt = b.text(bigt);
    let strong = b.el(Tag::Strong, vec![], vec![bigt]);
    let strong = b.when(big, vec![strong]);
    let li2 = b.el(Tag::Li, vec![], vec![t, strong]);
    let each2 = b.each_int(g_nums, Key::Index, li2);
    let ol = b.el(Tag::Ol, vec![], vec![each2]);
    let t = b.text(total_s);
    let small = b.el(Tag::Small, vec![], vec![t]);
    // a When inside a When, holding a void element and text
    let dl = b.str(b"draft: ");
    let dline = b.concat(dl, g_draft);
    let dt = b.text(dline);
    let br = b.void(VoidTag::Br, vec![]);
    let em = b.el(Tag::Em, vec![], vec![dt]);
    let inner = b.when(typing, vec![br, em]);
    let shown = b.when(g_show, vec![ol, small, inner]);
    let a = vec![b.on_click(toggle)];
    let t = b.str(b"toggle");
    let t = b.text(t);
    let tbtn = b.el(Tag::Button, a, vec![t]);
    let t = b.text(chosen_line);
    let picked_p = b.el(Tag::P, vec![], vec![t]);
    let a = vec![b.attr(AttrName::Class, b"lists")];
    let root = b.el(Tag::Div, a, vec![input, button, hint, counter, ul, shown, tbtn, picked_p]);
    match b.finish(root) {
        Ok(c) => c,
        Err(_) => panic!("lists island does not check"),
    }
}

/// The text operators: `edit` (0, Str) sets `text`, `n` = to_int, `ok` =
/// is_int, `len` = utf8_len of the argument; `keep` (1) pushes `text` onto
/// `items`. The view reads the same operators of the field and of each item.
pub fn numtext() -> Checked {
    let mut b = Builder::new(name("numtext"));
    let text = b.field_str(name("text"));
    let n = b.field_int(name("n"));
    let ok = b.field_bool(name("ok"));
    let len = b.field_int(name("len"));
    let items = b.field_strs(name("items"));
    let edit = b.msg_str(name("edit"));
    let keep = b.msg(name("keep"));

    let a = b.arg_str(edit);
    let s1 = b.set_str(text, a);
    let v = b.to_int(a);
    let s2 = b.set_int(n, v);
    let v = b.is_int(a);
    let s3 = b.set_bool(ok, v);
    let v = b.utf8_len(a);
    let s4 = b.set_int(len, v);
    b.on(edit.tag(), vec![s1, s2, s3, s4], vec![]);
    let g_text = b.get_str(text);
    let g_items = b.get_strs(items);
    let pushed = b.push_str(g_items, g_text);
    let s = b.set_strs(items, pushed);
    b.on(keep.tag(), vec![s], vec![]);

    let g_n = b.get_int(n);
    let g_ok = b.get_bool(ok);
    let g_len = b.get_int(len);
    // the field again, through the operators, against the stored results
    let fv = b.to_int(g_text);
    let fv_s = b.show(fv);
    let fl = b.utf8_len(g_text);
    let fl_s = b.show(fl);
    let fok = b.is_int(g_text);
    let same = b.eq_int(fv, g_n);
    let n_s = b.show(g_n);
    let len_s = b.show(g_len);
    let one = b.int(1);
    let next = b.add(fv, one);
    let next_s = b.show(next);

    let a = vec![b.attr(AttrName::Type, b"text"), b.attr_dyn(AttrName::Value, g_text), b.on_input(edit)];
    let input = b.void(VoidTag::Input, a);
    let a = vec![b.on_click(keep)];
    let t = b.str(b"keep");
    let t = b.text(t);
    let kbtn = b.el(Tag::Button, a, vec![t]);
    let a = vec![b.attr(AttrName::Class, b"n"), b.flag(Flag::Hidden, g_ok)];
    let t1 = b.text(n_s);
    let sep = b.str(b" / ");
    let t2 = b.text(sep);
    let t3 = b.text(fv_s);
    let t4 = b.text(next_s);
    let p1 = b.el(Tag::P, a, vec![t1, t2, t3, t4]);
    let a = vec![b.attr(AttrName::Class, b"len"), b.flag(Flag::Disabled, fok)];
    let t1 = b.text(len_s);
    let t2 = b.text(fl_s);
    let p2 = b.el(Tag::P, a, vec![t1, t2]);
    let yes = b.str(b"same");
    let yes = b.text(yes);
    let em = b.el(Tag::Em, vec![], vec![yes]);
    let w = b.when(same, vec![em]);
    let item = b.item_str();
    let iv = b.to_int(item);
    let iv_s = b.show(iv);
    let il = b.utf8_len(item);
    let il_s = b.show(il);
    let iok = b.is_int(item);
    let a = vec![b.attr_dyn(AttrName::Title, item), b.flag(Flag::Selected, iok)];
    let t1 = b.text(iv_s);
    let t2 = b.text(il_s);
    let li = b.el(Tag::Li, a, vec![t1, t2]);
    let each = b.each_str(g_items, Key::Index, li);
    let ul = b.el(Tag::Ul, vec![], vec![each]);
    let root = b.el(Tag::Div, vec![], vec![input, kbtn, p1, p2, w, ul]);
    match b.finish(root) {
        Ok(c) => c,
        Err(_) => panic!("numtext island does not check"),
    }
}

fn shape(fields: Vec<(&str, Bound)>) -> Shape {
    let mut out = Vec::new();
    for (n, bound) in fields {
        out.push(FieldShape { name: name(n), bound });
    }
    Shape::new(out).expect("shape")
}

fn err(code: i64, issues: &[(&str, &str, &str)]) -> Arg {
    Arg::Err(ErrArg {
        code,
        issues: issues
            .iter()
            .map(|(f, c, m)| IssueText { field: f.as_bytes().to_vec(), code: c.as_bytes().to_vec(), message: m.as_bytes().to_vec() })
            .collect(),
    })
}

fn raw_msg(tag: u32, kind: u32, now: i64, payload: &[u8]) -> Vec<u8> {
    let mut out = Vec::new();
    put_u32(&mut out, tag);
    put_u32(&mut out, kind);
    put_i64(&mut out, now);
    out.extend_from_slice(payload);
    out
}

fn bump_sig() -> ProcSig {
    ProcSig::new(
        name("bump"),
        ProcKind::Write,
        shape(vec![
            ("by", Bound::Int { min: -5, max: 5 }),
            ("note", Bound::Str { max_bytes: 8 }),
            ("ok", Bound::Bool),
            ("xs", Bound::Ints { max_len: 3, min: 0, max: 9 }),
            ("ys", Bound::Strs { max_len: 2, max_bytes: 4 }),
        ]),
        shape(vec![("n", Bound::Int { min: -MAX_INT, max: MAX_INT }), ("constructor", Bound::Str { max_bytes: 6 })]),
    )
}

fn nop_sig() -> ProcSig {
    ProcSig::new(name("nop"), ProcKind::Read, Shape::empty(), Shape::empty())
}

fn ticks_sig() -> ChanSig {
    ChanSig::new(
        name("ticks"),
        shape(vec![
            ("n", Bound::Int { min: 0, max: MAX_INT }),
            ("tags", Bound::Strs { max_len: 4, max_bytes: 16 }),
            ("ids", Bound::Ints { max_len: 8, min: -5, max: 5 }),
            ("flag", Bound::Bool),
            ("label", Bound::Str { max_bytes: 10 }),
        ]),
    )
}

fn pings_sig() -> ChanSig {
    ChanSig::new(name("pings"), Shape::empty())
}

/// `feed`: every Rec*/Err* read, empty shapes, guarded calls, reloads, two toggling listens.
pub fn feed() -> Checked {
    let bump = bump_sig();
    let nop = nop_sig();
    let ticks = ticks_sig();
    let pings = pings_sig();
    let list = name("list");
    let feed_href = Href::from_static(b"/feed").expect("href");
    let mut b = Builder::new(name("feed"));
    let on = b.field_bool(name("on"));
    let text = b.field_str(name("text"));
    let count = b.field_int(name("count"));
    let tags = b.field_strs(name("tags"));
    let last = b.field_int(name("last"));
    let note = b.field_str(name("note"));
    let ids = b.field_ints(name("ids"));
    let toggle = b.msg(name("toggle"));
    let typed = b.msg_str(name("typed"));
    let tick_ev = b.msg_rec(name("tick_ev"), ticks.event());
    let ping_ev = b.msg_rec(name("ping_ev"), pings.event());
    let resync = b.msg(name("resync"));
    let go = b.msg(name("go"));
    let done = b.msg_rec(name("done"), nop.result());
    let bumped = b.msg_rec(name("bumped"), bump.result());
    let failed = b.msg_err(name("failed"));

    let g_on = b.get_bool(on);
    let g_text = b.get_str(text);
    let g_tags = b.get_strs(tags);
    let g_count = b.get_int(count);
    let off = b.not(g_on);
    let s = b.set_bool(on, off);
    b.on(toggle.tag(), vec![s], vec![]);
    let t = b.arg_str(typed);
    let s = b.set_str(text, t);
    b.on(typed.tag(), vec![s], vec![]);

    let n = b.rec_int(tick_ev, b"n");
    let r_tags = b.rec_strs(tick_ev, b"tags");
    let r_ids = b.rec_ints(tick_ev, b"ids");
    let r_flag = b.rec_bool(tick_ev, b"flag");
    let r_label = b.rec_str(tick_ev, b"label");
    let s1 = b.set_int(last, n);
    let s2 = b.set_strs(tags, r_tags);
    let s3 = b.set_ints(ids, r_ids);
    let s4 = b.set_bool(on, r_flag);
    let s5 = b.set_str(note, r_label);
    let fx = b.reload(&list, &feed_href, Some(resync.tag()), Some(toggle.tag()));
    b.on(tick_ev.tag(), vec![s1, s2, s3, s4, s5], vec![fx]);

    let one = b.int(1);
    let inc = b.add(g_count, one);
    let s = b.set_int(count, inc);
    let fx = b.reload(&list, &feed_href, None, None);
    b.on(ping_ev.tag(), vec![s], vec![fx]);
    let zero = b.int(0);
    let s = b.set_int(count, zero);
    b.on(resync.tag(), vec![s], vec![]);

    let num = b.to_int(g_text);
    let is_num = b.is_int(g_text);
    let empty_ints = b.empty_ints();
    let len = b.utf8_len(g_text);
    let xs = b.push_int(empty_ints, len);
    let a_ys = b.with_strs(b"ys", g_tags);
    let a_ok = b.with_bool(b"ok", is_num);
    let a_xs = b.with_ints(b"xs", xs);
    let a_by = b.with_int(b"by", num);
    let a_note = b.with_str(b"note", g_text);
    let fx1 = b.call(&bump, g_on, vec![a_ys, a_ok, a_xs, a_by, a_note], bumped, failed);
    let blank = b.is_empty(g_text);
    let fx2 = b.call(&nop, blank, vec![], done, failed);
    b.on(go.tag(), vec![], vec![fx1, fx2]);
    let s = b.set_int(count, g_count);
    b.on(done.tag(), vec![s], vec![]);
    let r_n = b.rec_int(bumped, b"n");
    let r_c = b.rec_str(bumped, b"constructor");
    let s1 = b.set_int(last, r_n);
    let s2 = b.set_str(note, r_c);
    b.on(bumped.tag(), vec![s1, s2], vec![]);
    let code = b.err_code(failed);
    let e_note = b.err_issue(failed, b"note");
    let e_base = b.err_issue(failed, b"");
    let bar = b.str(b"|");
    let both = b.concat(e_note, bar);
    let both = b.concat(both, e_base);
    let s1 = b.set_int(last, code);
    let s2 = b.set_str(note, both);
    b.on(failed.tag(), vec![s1, s2], vec![]);

    b.listen(&ticks, g_on, tick_ev, Some(resync));
    b.listen(&pings, off, ping_ev, None);

    let a = vec![b.attr(AttrName::Type, b"text"), b.attr_dyn(AttrName::Value, g_text), b.on_input(typed)];
    let input = b.void(VoidTag::Input, a);
    let a = vec![b.on_click(toggle)];
    let t = b.str(b"toggle");
    let t = b.text(t);
    let v_toggle = b.el(Tag::Button, a, vec![t]);
    let a = vec![b.on_click(go)];
    let t = b.str(b"go");
    let t = b.text(t);
    let v_go = b.el(Tag::Button, a, vec![t]);
    let len_s = b.show(len);
    let num_s = b.show(num);
    let yes = b.str(b"int");
    let no = b.str(b"text");
    let kind = b.if_str(is_num, yes, no);
    let sp = b.str(b" ");
    let line = b.concat(len_s, sp);
    let line = b.concat(line, kind);
    let line = b.concat(line, sp);
    let line = b.concat(line, num_s);
    let t = b.text(line);
    let v_ops = b.el(Tag::P, vec![], vec![t]);
    let g_last = b.get_int(last);
    let g_note = b.get_str(note);
    let last_s = b.show(g_last);
    let count_s = b.show(g_count);
    let line = b.concat(last_s, sp);
    let line = b.concat(line, count_s);
    let line = b.concat(line, sp);
    let line = b.concat(line, g_note);
    let t = b.text(line);
    let v_last = b.el(Tag::P, vec![], vec![t]);
    let g_ids = b.get_ints(ids);
    let item = b.item_int();
    let item_s = b.show(item);
    let t = b.text(item_s);
    let li = b.el(Tag::Li, vec![], vec![t]);
    let each = b.each_int(g_ids, Key::Index, li);
    let v_ids = b.el(Tag::Ol, vec![], vec![each]);
    let tag_item = b.item_str();
    let t = b.text(tag_item);
    let li = b.el(Tag::Li, vec![], vec![t]);
    let each = b.each_str(g_tags, Key::Index, li);
    let v_tags = b.el(Tag::Ul, vec![], vec![each]);
    let a = vec![b.id(&list)];
    let v_slot = b.slot(Tag::Ul, a);
    let a = vec![b.attr(AttrName::Class, b"feed")];
    let root = b.el(Tag::Div, a, vec![input, v_toggle, v_go, v_ops, v_last, v_ids, v_tags, v_slot]);
    match b.finish(root) {
        Ok(c) => c,
        Err(_) => panic!("feed island does not check"),
    }
}

fn default_model(c: &Checked) -> Model {
    let vs = c.fields().iter().map(|f| match f.ty {
        Ty::Int => Value::Int(0),
        Ty::Bool => Value::Bool(false),
        Ty::Str => Value::Str(Vec::new()),
        Ty::Ints => Value::Ints(Vec::new()),
        Ty::Strs => Value::Strs(Vec::new()),
    }).collect();
    c.model(vs).expect("default model")
}

fn tag_of(c: &Checked, n: &str) -> u32 {
    c.msgs().iter().position(|m| m.name.as_bytes() == n.as_bytes()).expect("msg") as u32
}

fn emit_rpc_traces(dir: &str, start_seed: u64) {
    let d = Limits::DEFAULT;

    // 1. stopwatch_laps
    let stop = Href::from_static(b"/timer/stop").expect("href");
    let laps = Href::from_static(b"/laps").expect("href");
    let c = examples::stopwatch_laps(&stop, &laps);
    write_modules(dir, "stopwatch_laps", &c, d);
    let t = |n: &str| tag_of(&c, n);
    let mut bad_trail = encode_message(&c, &msg(t("lap_saved"), Arg::Rec(vec![Value::Int(1)]), 1));
    bad_trail.push(0);
    let mut bad_trunc = encode_message(&c, &msg(t("lap_saved"), Arg::Rec(vec![Value::Int(1)]), 1));
    bad_trunc.truncate(20);
    let inputs = vec![
        In::M(msg(t("mounted"), Arg::None, 0)),
        In::M(msg(t("start"), Arg::None, 1000)),
        In::M(msg(t("tick"), Arg::None, 61500)),
        In::M(msg(t("lap"), Arg::None, 61600)),
        In::M(msg(t("lap_saved"), Arg::Rec(vec![Value::Int(1)]), 61700)),
        In::M(msg(t("lap_event"), Arg::Rec(vec![Value::Int(2)]), 61800)),
        In::M(msg(t("lap_saved"), Arg::Rec(vec![Value::Str(b"3".to_vec())]), 1)),
        In::M(msg(t("lap_saved"), Arg::Rec(vec![Value::Int(-1)]), 2)),
        In::Raw(bad_trail),
        In::Raw(bad_trunc),
        In::M(msg(t("lap_event"), Arg::Rec(vec![Value::Int(MAX_INT)]), 3)),
        In::M(msg(t("lap_resync"), Arg::None, 4)),
        In::M(msg(t("lap_failed"), err(5, &[]), 5)),
        In::M(msg(t("lap_saved"), err(1, &[("count", "too_large", "too large")]), 6)),
        In::M(msg(t("lap_event"), Arg::None, 7)),
        In::M(msg(t("stop"), Arg::None, 70000)),
        In::M(msg(t("lap"), Arg::Int(9), 70001)),
    ];
    emit(dir, "stopwatch_laps.wtrace.json", &c, &[], default_model(&c), inputs, d, "stopwatch_laps.wasm");

    // 2. echo_form
    let c = examples::echo_form();
    write_modules(dir, "echo_form", &c, d);
    let t = |n: &str| tag_of(&c, n);
    let s = |x: &str| Arg::Str(x.as_bytes().to_vec());
    let mut err_trunc = encode_message(&c, &msg(t("failed"), err(1, &[("name", "c", "m")]), 50));
    err_trunc.pop();
    let mut err_trail = encode_message(&c, &msg(t("failed"), err(1, &[("name", "c", "m")]), 51));
    err_trail.push(99);
    let mut err_short = Vec::new();
    put_i64(&mut err_short, 7);
    let mut err_huge_count = Vec::new();
    put_i64(&mut err_huge_count, 7);
    put_u32(&mut err_huge_count, 0xFFFF_FFFF);
    let inputs = vec![
        In::M(msg(t("submit"), Arg::None, 1)),
        In::M(msg(t("in_name"), s("alice"), 2)),
        In::M(msg(t("in_age"), s("30"), 3)),
        In::M(msg(t("submit"), Arg::None, 4)),
        In::M(msg(t("submit"), Arg::None, 5)),
        In::M(msg(t("failed"), err(1, &[("name", "bad", "bad name"), ("", "check", "base err"), ("name", "x", "later")]), 6)),
        In::M(msg(t("submit"), Arg::None, 7)),
        In::M(msg(t("ok"), Arg::Rec(vec![Value::Int(77)]), 8)),
        In::M(msg(t("ok"), Arg::Rec(vec![Value::Int(0)]), 9)),
        In::M(msg(t("ok"), err(2, &[]), 10)),
        In::M(msg(t("failed"), Arg::Int(3), 11)),
        In::Raw(err_trunc),
        In::Raw(err_trail),
        In::Raw(raw_msg(t("failed"), 4, 12, &err_short)),
        In::Raw(raw_msg(t("failed"), 4, 13, &err_huge_count)),
        In::M(msg(t("failed"), err(MAX_INT + 5, &[("", "c", "clamped")]), 14)),
    ];
    emit(dir, "echo_form.wtrace.json", &c, &[], default_model(&c), inputs, d, "echo_form.wasm");

    // 3. feed (every Rec*/Err* read, two calls, two reloads, two toggling listens, malformed kind-3/4)
    let c = feed();
    write_modules(dir, "feed", &c, d);
    let t = |n: &str| tag_of(&c, n);
    let tick = |n: i64, tags: &[&str], ids: &[i64], flag: bool, label: &str| {
        Arg::Rec(vec![
            Value::Int(n),
            Value::Strs(tags.iter().map(|x| x.as_bytes().to_vec()).collect()),
            Value::Ints(ids.to_vec()),
            Value::Bool(flag),
            Value::Str(label.as_bytes().to_vec()),
        ])
    };
    let good_tick = encode_message(&c, &msg(t("tick_ev"), tick(10, &["a"], &[1], true, "ok"), 100));
    let mut tick_trail = good_tick.clone();
    tick_trail.push(0);
    let mut tick_trunc = good_tick.clone();
    tick_trunc.truncate(22);
    let mut bool2 = encode_message(&c, &msg(t("tick_ev"), tick(1, &[], &[], true, "b"), 101));
    bool2[32] = 2;
    let inputs = vec![
        In::M(msg(t("go"), Arg::None, 1)),
        In::M(msg(t("ping_ev"), Arg::Rec(vec![]), 2)),
        In::Raw(raw_msg(t("ping_ev"), 3, 2, &[0])),
        In::M(msg(t("toggle"), Arg::None, 3)),
        In::M(msg(t("typed"), Arg::Str(b"-4".to_vec()), 4)),
        In::M(msg(t("go"), Arg::None, 5)),
        In::M(msg(t("tick_ev"), tick(7, &["a", "\u{E9}t\u{E9}"], &[-5, 0, 5], true, "lbl <x>"), 6)),
        In::M(msg(t("typed"), Arg::Str("\u{1F600}x".as_bytes().to_vec()), 7)),
        In::M(msg(t("go"), Arg::None, 8)),
        In::M(msg(t("bumped"), Arg::Rec(vec![Value::Int(-MAX_INT), Value::Str(b"proto".to_vec())]), 9)),
        In::M(msg(t("bumped"), Arg::Rec(vec![Value::Bool(true), Value::Int(1)]), 10)),
        In::M(msg(t("failed"), err(1, &[("note", "too_long", "Note too long"), ("", "c", "base"), ("note", "x", "later")]), 11)),
        In::M(msg(t("failed"), err(-MAX_INT, &[("by", "c", "not note")]), 12)),
        In::M(msg(t("tick_ev"), tick(-1, &[], &[], true, "bad-int"), 13)),
        In::M(msg(t("tick_ev"), tick(5, &[], &[6], true, "bad-ints"), 14)),
        In::M(msg(t("tick_ev"), tick(5, &[], &[0; 9], true, "long-ints"), 15)),
        In::M(msg(t("tick_ev"), tick(5, &["a", "b", "c", "d", "e"], &[], true, "x"), 16)),
        In::M(msg(t("tick_ev"), tick(5, &["12345678901234567"], &[], true, "x"), 17)),
        In::M(msg(t("tick_ev"), tick(5, &[], &[], true, "0123456789a"), 18)),
        In::M(msg(t("tick_ev"), Arg::Rec(vec![Value::Int(5), Value::Strs(vec![]), Value::Ints(vec![]), Value::Bool(true), Value::Str(vec![0xFF])]), 19)),
        In::M(msg(t("tick_ev"), Arg::Rec(vec![Value::Int(5), Value::Strs(vec![vec![0xED, 0xA0, 0x80]]), Value::Ints(vec![]), Value::Bool(true), Value::Str(b"ok".to_vec())]), 20)),
        In::Raw(tick_trail),
        In::Raw(tick_trunc),
        In::Raw(bool2),
        In::M(msg(t("tick_ev"), tick(9, &["z"], &[-1, 2], true, "restored"), 21)),
        In::M(msg(t("tick_ev"), tick(0, &[], &[], false, ""), 22)),
        In::M(msg(t("resync"), Arg::None, 23)),
        In::M(msg(t("done"), Arg::Rec(vec![]), 24)),
        In::M(msg(t("failed"), Arg::Str(b"oops".to_vec()), 25)),
        In::M(msg(42, Arg::None, 26)),
    ];
    emit(dir, "feed.wtrace.json", &c, &[], default_model(&c), inputs, d, "feed.wasm");

    // 4. Random walk on feed (valid/invalid records, errors, and truncated/corrupted raw bytes)
    let mut seed: u64 = start_seed;
    let mut rnd = move |n: u64| -> u64 {
        seed = seed.wrapping_mul(6364136223846793005).wrapping_add(1442695040888963407);
        (seed >> 33) % n
    };
    let mut inputs = Vec::new();
    for k in 0..250 {
        let tag = rnd(11) as u32;
        let arg = match rnd(6) {
            0 => Arg::None,
            1 => Arg::Str(vec![b'0' + (k % 10) as u8; (k % 6) as usize]),
            2 => tick((k as i64) - 5, &["a", "b"], &[-5, 0, 5, (k as i64) % 12 - 3], (k & 1) == 0, "lbl"),
            3 => Arg::Rec(vec![Value::Int(k as i64), Value::Str(b"proto".to_vec())]),
            4 => err(1 + (k as i64 % 5), &[("note", "e", "msg"), ("", "b", "base")]),
            _ => Arg::Rec(vec![]),
        };
        let mut bytes = encode_message(&c, &msg(tag, arg, k as i64));
        if rnd(12) == 0 && bytes.len() > 0 {
            let cut = rnd(bytes.len() as u64) as usize;
            bytes.truncate(cut);
        } else if rnd(12) == 0 {
            bytes.push(0xFF);
        }
        inputs.push(In::Raw(bytes));
    }
    emit(dir, "feed-random.wtrace.json", &c, &[], default_model(&c), inputs, d, "feed.wasm");
}

fn main() {
    let args: Vec<String> = std::env::args().collect();
    let mut rpc = false;
    let mut rest: Vec<&str> = Vec::new();
    for a in &args[1..] {
        if a == "--rpc" {
            rpc = true;
        } else {
            rest.push(a.as_str());
        }
    }
    if rest.len() != 1 && rest.len() != 2 {
        eprintln!("usage: gen_wtraces [--rpc] OUTDIR [SEED]");
        std::process::exit(2);
    }
    let dir = rest[0];
    // SEED (decimal) changes only the pseudo-random walks; the default keeps the files stable.
    let start_seed: u64 = if rest.len() == 2 {
        match rest[1].parse::<u64>() {
            Ok(v) => v,
            Err(_) => {
                eprintln!("SEED must be a decimal u64");
                std::process::exit(2);
            }
        }
    } else {
        0x5EED_CA5C_ABE1
    };
    if rpc {
        emit_rpc_traces(dir, start_seed);
        return;
    }
    let d = Limits::DEFAULT;

    // counter: inc (0), dec (1), reset (2)
    let c = examples::counter();
    write_modules(dir, "counter", &c, d);
    let m = |n: i64| c.model(vec![Value::Int(n)]).expect("model");
    let mut trunc = encode_message(&c, &msg(0, Arg::None, 5));
    trunc.truncate(15);
    let inputs = vec![
        In::M(msg(0, Arg::None, 1000)),
        In::M(msg(0, Arg::None, 1001)),
        In::M(msg(1, Arg::None, 1002)),
        In::M(msg(1, Arg::None, -5)),
        In::M(msg(1, Arg::None, -9007199254740993)),
        In::M(msg(7, Arg::Str(b"x".to_vec()), 0)),
        In::M(msg(0xFFFF_FFFF, Arg::None, 0)),
        In::Raw(trunc),
        In::Raw(Vec::new()),
        In::M(msg(0, Arg::Int(5), 0)),
        In::M(msg(2, Arg::None, 0)),
        In::M(msg(0, Arg::None, 1)),
    ];
    emit(dir, "counter.wtrace.json", &c, &[], m(0), inputs, d, "counter.wasm");
    let inputs = vec![
        In::M(msg(0, Arg::None, 1)),
        In::M(msg(0, Arg::None, 2)),
        In::M(msg(1, Arg::None, 3)),
        In::M(msg(2, Arg::None, 3)),
        In::M(msg(1, Arg::None, 4)),
    ];
    emit(dir, "counter-saturate.wtrace.json", &c, &[], m(MAX_INT), inputs, d, "counter.wasm");
    // -MAX_INT, then a blob above MAX_INT (clamped on mount)
    let inputs = vec![In::M(msg(1, Arg::None, 1)), In::M(msg(1, Arg::None, 2)), In::M(msg(0, Arg::None, 3))];
    emit(dir, "counter-saturate-low.wtrace.json", &c, &[], m(-MAX_INT), inputs, d, "counter.wasm");
    let bad = vec![Vec::new(), vec![1, 2, 3, 4, 5, 6, 7], vec![0; 9]];
    emit(dir, "counter-invalid.wtrace.json", &c, &bad, m(41), vec![In::M(msg(0, Arg::None, 0))], d, "counter.wasm");

    // stopwatch: mounted (0), tick (1), start (2), stop (3), reset (4)
    let c = examples::stopwatch();
    write_modules(dir, "stopwatch", &c, d);
    let initial = c
        .model(vec![Value::Bool(false), Value::Int(0), Value::Int(0), Value::Int(0), Value::Int(0)])
        .expect("model");
    let inputs = vec![
        In::M(msg(0, Arg::None, 0)),
        In::M(msg(2, Arg::None, 1000)),
        In::M(msg(1, Arg::None, 3723500)),
        In::M(msg(3, Arg::None, 3724000)),
        In::M(msg(2, Arg::None, 4000000)),
        In::M(msg(1, Arg::None, 3999000)),
        In::M(msg(9, Arg::None, 5)),
        In::M(msg(4, Arg::None, -7)),
        In::M(msg(1, Arg::None, MAX_INT)),
        In::M(msg(1, Arg::None, i64::MIN)),
        In::M(msg(3, Arg::Int(3), MAX_INT)),
    ];
    emit(dir, "stopwatch.wtrace.json", &c, &[], initial.clone(), inputs, d, "stopwatch.wasm");
    let mut bool_two = encode_model(&c, &initial);
    bool_two[0] = 2;
    let mut long = encode_model(&c, &initial);
    long.push(0);
    emit(dir, "stopwatch-invalid.wtrace.json", &c, &[bool_two, long], initial, vec![In::M(msg(2, Arg::None, 10))], d, "stopwatch.wasm");

    let c = identity();
    write_modules(dir, "identity", &c, d);
    let initial = c.model(vec![Value::Strs(vec![b"A".to_vec(), b"B".to_vec(), b"C".to_vec()])]).expect("model");
    let events = vec![In::M(msg(2, Arg::None, 1)), In::M(msg(0, Arg::None, 2)),
        In::M(msg(1, Arg::None, 3)), In::M(msg(2, Arg::None, 4))];
    emit(dir, "identity.wtrace.json", &c, &[], initial, events, d, "identity.wasm");

    // lists: edit (0), add (1), drop_first (2), pick (3), toggle (4), push_num (5), remove_num (6)
    let c = lists();
    write_modules(dir, "lists", &c, d);
    let initial = c
        .model(vec![Value::Str(Vec::new()), Value::Strs(Vec::new()), Value::Ints(vec![7]), Value::Bool(false), Value::Int(0)])
        .expect("model");
    let mut overrun = encode_message(&c, &msg(0, Arg::Str(b"abcdef".to_vec()), 1));
    overrun.truncate(overrun.len() - 2);
    let inputs = vec![
        In::M(msg(0, Arg::Str(b"<b>\"hi\" & 'bye'</b>".to_vec()), 1)),
        In::M(msg(1, Arg::None, 2)),
        In::M(msg(0, Arg::Str("caf\u{e9} \u{2028} \\ \u{1F600}".as_bytes().to_vec()), 3)),
        In::M(msg(1, Arg::None, 4)),
        In::M(msg(0, Arg::Str(b"third".to_vec()), 5)),
        In::M(msg(1, Arg::None, 6)),
        In::M(msg(3, Arg::Int(1), 7)),
        In::M(msg(4, Arg::None, 8)),
        In::M(msg(5, Arg::Int(12), 9)),
        In::M(msg(5, Arg::Int(-3), 10)),
        In::M(msg(5, Arg::Int(MAX_INT), 10)),
        In::M(msg(3, Arg::Str(b"2".to_vec()), 11)),
        In::M(msg(3, Arg::Int(2), 12)),
        In::M(msg(6, Arg::Int(0), 13)),
        In::M(msg(2, Arg::None, 14)),
        In::M(msg(6, Arg::Int(99), 15)),
        In::M(msg(4, Arg::None, 16)),
        In::M(msg(5, Arg::Int(20), 17)),
        In::M(msg(4, Arg::None, 18)),
        In::M(msg(0, Arg::Int(42), 19)),
        In::Raw(overrun),
        In::M(msg(2, Arg::None, 20)),
        In::M(msg(2, Arg::None, 21)),
        In::M(msg(2, Arg::None, 22)),
        In::M(msg(6, Arg::Int(-1), 23)),
        In::M(msg(6, Arg::Int(1), 24)),
        In::M(msg(99, Arg::None, 25)),
        In::M(msg(0, Arg::Str(b"x".to_vec()), 26)),
        In::M(msg(0, Arg::Str(Vec::new()), 27)),
    ];
    emit(dir, "lists.wtrace.json", &c, &[], initial.clone(), inputs, d, "lists.wasm");

    // tiny limits: a 5000-byte draft cannot fit a 4096-byte model region
    let tiny = Limits { in_cap: 8192, out_cap: 24 * 200, model_cap: 4096, scratch_cap: 65536 };
    write(dir, "lists-tiny.wasm", compiled(&c, tiny, false).as_bytes());
    let inputs = vec![
        In::M(msg(0, Arg::Str(b"small".to_vec()), 1)),
        In::Trap(msg(0, Arg::Str(vec![b'z'; 5000]), 2)),
    ];
    emit(dir, "lists-tiny.wtrace.json", &c, &[], initial, inputs, tiny, "lists-tiny.wasm");

    // pseudo-random walks (a fixed LCG, so the files are reproducible)
    let mut seed: u64 = start_seed;
    let mut rnd = move |n: u64| -> u64 {
        seed = seed.wrapping_mul(6364136223846793005).wrapping_add(1442695040888963407);
        (seed >> 33) % n
    };
    let strs: Vec<Vec<u8>> = vec![b"".to_vec(), b"a".to_vec(), b"<&>\"'".to_vec(), "\u{e9}\u{1F600}".as_bytes().to_vec(), b"longer text here".to_vec()];
    let ints: Vec<i64> = vec![0, 1, -1, 2, 11, -12, 1000, MAX_INT, -MAX_INT, i64::MAX, i64::MIN, 4503599627370496];
    let mut inputs = Vec::new();
    for k in 0..600 {
        let tag = if rnd(20) == 0 { 7 + rnd(3) as u32 } else { rnd(7) as u32 };
        let arg = match rnd(4) {
            0 => Arg::None,
            1 | 2 => if tag == 0 { Arg::Str(strs[rnd(strs.len() as u64) as usize].clone()) } else { Arg::Int(ints[rnd(ints.len() as u64) as usize]) },
            _ => Arg::Str(strs[rnd(strs.len() as u64) as usize].clone()),
        };
        let mut bytes = encode_message(&c, &msg(tag, arg, ints[rnd(ints.len() as u64) as usize]));
        if rnd(25) == 0 {
            let cut = rnd(bytes.len() as u64) as usize;
            bytes.truncate(cut);
        }
        let _ = k;
        inputs.push(In::Raw(bytes));
    }
    emit(dir, "lists-random.wtrace.json", &c, &[], c.model(vec![Value::Str(Vec::new()), Value::Strs(Vec::new()), Value::Ints(Vec::new()), Value::Bool(true), Value::Int(0)]).expect("model"), inputs, d, "lists.wasm");
    let sw = examples::stopwatch();
    let mut inputs = Vec::new();
    for _ in 0..300 {
        let tag = rnd(6) as u32;
        let now = if rnd(3) == 0 { ints[rnd(ints.len() as u64) as usize] } else { rnd(10_000_000) as i64 };
        inputs.push(In::M(msg(tag, Arg::None, now)));
    }
    let initial = sw.model(vec![Value::Bool(true), Value::Int(5), Value::Int(-7), Value::Int(MAX_INT), Value::Int(3)]).expect("model");
    emit(dir, "stopwatch-random.wtrace.json", &sw, &[], initial, inputs, d, "stopwatch.wasm");
    let ct = examples::counter();
    let mut inputs = Vec::new();
    for _ in 0..300 {
        let tag = rnd(3) as u32;
        inputs.push(In::M(msg(tag, Arg::None, rnd(1000) as i64)));
    }
    let mut start = ints[rnd(ints.len() as u64) as usize];
    if start > MAX_INT {
        start = MAX_INT;
    }
    if start < -MAX_INT {
        start = -MAX_INT;
    }
    let initial = ct.model(vec![Value::Int(start)]).expect("model");
    emit(dir, "counter-random.wtrace.json", &ct, &[], initial, inputs, d, "counter.wasm");

    // numtext: edit (0, Str), keep (1)
    let c = numtext();
    write_modules(dir, "numtext", &c, d);
    let initial = c
        .model(vec![Value::Str(Vec::new()), Value::Int(0), Value::Bool(false), Value::Int(0), Value::Strs(Vec::new())])
        .expect("model");
    let texts: Vec<Vec<u8>> = vec![
        b"".to_vec(), b"-".to_vec(), b"0".to_vec(), b"-0".to_vec(), b"007".to_vec(), b"42".to_vec(), b"-42".to_vec(),
        b"123456789012345".to_vec(), b"999999999999999".to_vec(), b"-999999999999999".to_vec(),
        b"1234567890123456".to_vec(), b"-1234567890123456".to_vec(), b"000000000000000".to_vec(),
        b"0000000000000000".to_vec(), b"12a".to_vec(), b" 1".to_vec(), b"1 ".to_vec(), b"+1".to_vec(),
        b"--1".to_vec(), b"1-".to_vec(), b"/".to_vec(), b":".to_vec(), b"9/".to_vec(), b"-:".to_vec(),
        "\u{e9}".as_bytes().to_vec(), "1\u{1F600}".as_bytes().to_vec(), "\u{661}".as_bytes().to_vec(),
        vec![b'7'; 300],
    ];
    let mut inputs = Vec::new();
    for (k, t) in texts.iter().enumerate() {
        inputs.push(In::M(msg(0, Arg::Str(t.clone()), k as i64)));
        inputs.push(In::M(msg(1, Arg::None, k as i64)));
    }
    inputs.push(In::M(msg(0, Arg::Int(5), 99)));
    inputs.push(In::M(msg(1, Arg::None, 100)));
    emit(dir, "numtext.wtrace.json", &c, &[], initial.clone(), inputs, d, "numtext.wasm");
    // random texts over digits, '-', and near misses ('/', ':', ' ', '+'), lengths 0..18
    let alphabet: &[u8] = b"0123456789--/: +a";
    let mut inputs = Vec::new();
    for _ in 0..300 {
        if rnd(5) == 0 {
            inputs.push(In::M(msg(1, Arg::None, 0)));
            continue;
        }
        let n = rnd(19) as usize;
        let mut t = Vec::new();
        for _ in 0..n {
            t.push(if rnd(3) == 0 { alphabet[rnd(alphabet.len() as u64) as usize] } else { b'0' + rnd(10) as u8 });
        }
        inputs.push(In::M(msg(0, Arg::Str(t), 0)));
    }
    emit(dir, "numtext-random.wtrace.json", &c, &[], initial, inputs, d, "numtext.wasm");

    // topic_form (client/DESIGN.md §12.1): a label, a select (an Each of options inside it)
    // and a textarea; picks move the `selected` flags, typing changes the textarea's text.
    let c = examples::topic_form();
    write_modules(dir, "topic_form", &c, d);
    let strs = |xs: &[&str]| Value::Strs(xs.iter().map(|x| x.as_bytes().to_vec()).collect());
    let s = |x: &str| Arg::Str(x.as_bytes().to_vec());
    for (file, topics, names) in [
        ("topic_form.wtrace.json", strs(&["", "a", "b", "x y", "<&\"'>"]), strs(&["(none)", "Alpha", "B<&>", "caf\u{e9}"])),
        ("topic_form-empty.wtrace.json", strs(&[]), strs(&[])),
    ] {
        let initial = c
            .model(vec![Value::Str(b"b".to_vec()), topics, names, Value::Str(b"first\nline <b>&amp;</b>".to_vec()), Value::Bool(false), Value::Str(Vec::new())])
            .expect("model");
        let inputs = vec![
            In::M(msg(0, s("a"), 1)),
            In::M(msg(0, s("x y"), 2)),
            In::M(msg(0, s("zzz"), 3)),
            In::M(msg(0, s(""), 4)),
            In::M(msg(1, s("typed <i>&</i> \"q\""), 5)),
            In::M(msg(1, s(""), 6)),
            In::M(msg(2, Arg::None, 7)),
            In::M(msg(1, s("\u{1F600}"), 8)),
            In::M(msg(3, Arg::None, 9)),
            In::M(msg(4, Arg::None, 10)),
            In::M(msg(5, Arg::None, 10)),
            In::M(msg(0, s("<&\"'>"), 11)),
        ];
        emit(dir, file, &c, &[], initial, inputs, d, "topic_form.wasm");
    }
    match compile(&examples::topic_notes(), d) {
        Err(CompileError::Refused(Construct::ReloadAt)) => println!("ok: topic_notes refused as Refused(ReloadAt)"),
        _ => panic!("topic_notes (ReloadAt) was not refused"),
    }

    // compile errors
    let bad_limits = Limits { in_cap: 8, out_cap: 24, model_cap: 64, scratch_cap: 64 };
    match compile(&c, bad_limits) {
        Err(CompileError::BadLimits) => println!("ok: in_cap 8 refused as BadLimits"),
        _ => panic!("in_cap 8 was not refused"),
    }
}
