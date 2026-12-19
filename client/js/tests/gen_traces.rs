// gen_traces OUTDIR — DESIGN.md §9, step 1. Rust dialect test binary.
//
// For each island it writes `NAME.js` (`client_js::compile`) and one or more
// `*.trace.json` files: step 0 is the initial model, every later step applies
// `msg` to the previous model with `client_expr::step`. `model` is
// `model_json`, `html` is `render` with no slots, `subs` is `active_subs`,
// `effects` is a list of `effect_json`.
//
// Islands: `counter` and `stopwatch` (client_expr::examples, §8) and `notes`,
// built here through the public builder, which exercises strings (with
// `<`, `"`, `&`, `\`, a control byte and non-ASCII), `Each`, `When`,
// `on_input` and lists — neither §8 example has a string field.
//
// Trace files:
//   counter.trace.json            every message, an unknown tag, a negative `now`
//   counter-saturate.trace.json   count = MAX_INT, then inc, dec
//   counter-saturate-low.trace.json count = -MAX_INT, then dec, inc
//   stopwatch.trace.json          mount, start, ticks, stop (refresh effect), reset, unknown tag, negative now
//   notes.trace.json              typed strings, add, remove, unknown tag, wrong argument types
//
// DESIGN-SERVER-CALLS.md §11 additions (written only for islands that have procedures or
// channels, so the six files above stay byte-identical):
//   stopwatch_laps.js / .trace.json  examples::stopwatch_laps: the lap call, record replies
//                                    (also mistyped), an error reply, channel events, resync
//   echo_form.js / .trace.json       examples::echo_form: guarded calls that fire and that do not,
//                                    error replies with issues, is_int/to_int/utf8_len inputs
//   feed.js / .trace.json            built here: every Rec*/Err* read, all five validator kinds,
//                                    an empty shape, a read procedure, two calls in one arm,
//                                    reload with tags, two listens whose `active` changes
//   NAME.dec.json                    reply/event validator cases: a JSON value and whether
//                                    `wire::Record::new` accepts it (proxy/dec_check.js)
// A step of such a trace gains `"listens":[bool,...]` (`active_listens`) when the island
// listens; `msg.arg` is the record's JSON object (`Arg::Rec`) or `{"e":CODE,"i":[...]}`
// (`Arg::Err`); `effects` is `effects_json` (a call that did not fire is absent).
// The `.rs` extension alone selects the Rust dialect: real Rattle refuses an
// explicit `#![dialect(Rust)]` here ("a `.rs` file's name already picks its dialect").

use cascabel_core::push_json_string;
use client_expr::{
    active_listens, active_subs, effects_json_at, examples, model_json, render, step, Arg, Builder, Checked, ErrArg,
    IssueText, Key, Message, Model, Name, Payload, Ty, Value, MAX_INT,
};
use client_expr::wire::{Bound, ChanSig, FieldShape, ProcKind, ProcSig, Record, Shape};
use cascabel_core::{AttrName, Href, Tag, VoidTag};

fn name(s: &str) -> Name {
    Name::new(s.as_bytes()).expect("valid name")
}

fn push_str(out: &mut Vec<u8>, s: &str) {
    out.extend_from_slice(s.as_bytes());
}

fn push_int(out: &mut Vec<u8>, n: i64) {
    push_str(out, &n.to_string());
}

fn msg(tag: u32, arg: Arg, now: i64) -> Message {
    Message { tag, arg, now }
}

/// One step's JSON object.
fn push_step(out: &mut Vec<u8>, c: &Checked, m: &Model, message: Option<&Message>, effects: &[Vec<u8>]) {
    push_str(out, " {\"msg\":");
    match message {
        None => push_str(out, "null"),
        Some(x) => {
            push_str(out, "{\"tag\":");
            push_int(out, x.tag as i64);
            push_str(out, ",\"arg\":");
            match &x.arg {
                Arg::None => push_str(out, "null"),
                Arg::Int(n) => push_int(out, *n),
                Arg::Str(s) => push_json_string(out, s),
                Arg::Rec(values) => match msg_shape(c, x.tag) {
                    Some(sh) => push_record(out, sh, values),
                    None => panic!("a record argument for a message without a record payload"),
                },
                Arg::Err(e) => push_err(out, e),
            }
            push_str(out, ",\"now\":");
            push_int(out, x.now);
            push_str(out, "}");
        }
    }
    push_str(out, ",\"model\":");
    out.extend_from_slice(&model_json(c, m));
    push_str(out, ",\"html\":");
    let html = render(c, m, Vec::new());
    push_json_string(out, html.as_bytes());
    push_str(out, ",\"subs\":[");
    let subs = active_subs(c, m);
    for (i, b) in subs.iter().enumerate() {
        if i > 0 {
            push_str(out, ",");
        }
        push_str(out, if *b { "true" } else { "false" });
    }
    if c.listens().len() > 0 {
        push_str(out, "],\"listens\":[");
        for (i, b) in active_listens(c, m).iter().enumerate() {
            if i > 0 {
                push_str(out, ",");
            }
            push_str(out, if *b { "true" } else { "false" });
        }
    }
    push_str(out, "],\"effects\":[");
    for (i, e) in effects.iter().enumerate() {
        if i > 0 {
            push_str(out, ",");
        }
        out.extend_from_slice(e);
    }
    push_str(out, "]}");
}

fn trace(c: &Checked, initial: Model, messages: &[Message]) -> Vec<u8> {
    let mut out = Vec::new();
    push_str(&mut out, "{\"island\":");
    push_json_string(&mut out, c.name().as_bytes());
    push_str(&mut out, ",\"steps\":[\n");
    push_step(&mut out, c, &initial, None, &[]);
    let mut model = initial;
    for m in messages {
        let s = step(c, &model, m);
        let effects: Vec<Vec<u8>> = effects_json_at(c, &model, m, &s);
        model = s.model;
        push_str(&mut out, ",\n");
        push_step(&mut out, c, &model, Some(m), &effects);
    }
    push_str(&mut out, "\n]}\n");
    out
}

/// The shape of message `tag`'s record payload.
fn msg_shape(c: &Checked, tag: u32) -> Option<&Shape> {
    match c.msgs().get(tag as usize).map(|m| m.payload) {
        Some(Payload::Rec(s)) => c.shapes().get(s as usize),
        _ => None,
    }
}

fn push_value(out: &mut Vec<u8>, v: &Value) {
    match v {
        Value::Int(n) => push_int(out, *n),
        Value::Bool(b) => push_str(out, if *b { "true" } else { "false" }),
        Value::Str(s) => push_json_string(out, s),
        Value::Ints(xs) => {
            push_str(out, "[");
            for (i, x) in xs.iter().enumerate() {
                if i > 0 {
                    push_str(out, ",");
                }
                push_int(out, *x);
            }
            push_str(out, "]");
        }
        Value::Strs(xs) => {
            push_str(out, "[");
            for (i, x) in xs.iter().enumerate() {
                if i > 0 {
                    push_str(out, ",");
                }
                push_json_string(out, x);
            }
            push_str(out, "]");
        }
    }
}

/// `{"name":value,...}` in shape order: `record_json`'s format, also for values that do not
/// conform (a mistyped reply must still be written).
fn push_record(out: &mut Vec<u8>, shape: &Shape, values: &[Value]) {
    push_str(out, "{");
    for (i, f) in shape.fields().iter().enumerate() {
        if i >= values.len() {
            break;
        }
        if i > 0 {
            push_str(out, ",");
        }
        push_json_string(out, f.name.as_bytes());
        push_str(out, ":");
        push_value(out, &values[i]);
    }
    push_str(out, "}");
}

fn push_err(out: &mut Vec<u8>, e: &ErrArg) {
    push_str(out, "{\"e\":");
    push_int(out, e.code);
    push_str(out, ",\"i\":[");
    for (i, t) in e.issues.iter().enumerate() {
        if i > 0 {
            push_str(out, ",");
        }
        push_str(out, "[");
        push_json_string(out, &t.field);
        push_str(out, ",");
        push_json_string(out, &t.code);
        push_str(out, ",");
        push_json_string(out, &t.message);
        push_str(out, "]");
    }
    push_str(out, "]}");
}

fn write(dir: &str, file: &str, bytes: &[u8]) {
    let path = format!("{}/{}", dir, file);
    std::fs::write(&path, bytes).expect("write");
    println!("wrote {}", path);
}

/// An island with strings, a list, `Each`, `When` and an input binding.
pub fn notes() -> Checked {
    let mut b = Builder::new(name("notes"));
    let draft = b.field_str(name("draft"));
    let items = b.field_strs(name("items"));
    let edit = b.msg_str(name("edit"));
    let add = b.msg(name("add"));
    let drop_first = b.msg(name("drop_first"));
    let pick = b.msg_int(name("pick"));
    let picked = b.field_int(name("picked"));

    let g_draft = b.get_str(draft);
    let g_items = b.get_strs(items);
    let g_picked = b.get_int(picked);
    let typed = b.arg_str(edit);
    let s1 = b.set_str(draft, typed);
    b.on(edit.tag(), vec![s1], vec![]);
    let pushed = b.push_str(g_items, g_draft);
    let empty = b.str(b"");
    let s1 = b.set_strs(items, pushed);
    let s2 = b.set_str(draft, empty);
    b.on(add.tag(), vec![s1, s2], vec![]);
    let zero = b.int(0);
    let removed = b.remove_str(g_items, zero);
    let s1 = b.set_strs(items, removed);
    b.on(drop_first.tag(), vec![s1], vec![]);
    let n = b.arg_int(pick);
    let s1 = b.set_int(picked, n);
    b.on(pick.tag(), vec![s1], vec![]);

    let count = b.len_strs(g_items);
    let count_s = b.show(count);
    let nonempty = b.is_empty(g_draft);
    let typing = b.not(nonempty);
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
    let first = b.eq_int(index, zero);

    let a = vec![b.attr(AttrName::Type, b"text"), b.attr_dyn(AttrName::Value, g_draft), b.on_input(edit)];
    let input = b.void(VoidTag::Input, a);
    let a = vec![b.on_click(add), b.flag(cascabel_core::Flag::Disabled, nonempty)];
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
    let a = vec![b.attr_dyn(AttrName::Title, item), b.flag(cascabel_core::Flag::Selected, first)];
    let t = b.text(line);
    let li = b.el(Tag::Li, a, vec![t]);
    let each = b.each_str(g_items, Key::Index, li);
    let list = b.el(Tag::Ul, vec![], vec![each]);
    let t = b.text(chosen_line);
    let picked_p = b.el(Tag::P, vec![], vec![t]);
    let a = vec![b.attr(AttrName::Class, b"notes")];
    let root = b.el(Tag::Div, a, vec![input, button, hint, counter, list, picked_p]);
    match b.finish(root) {
        Ok(c) => c,
        Err(_) => panic!("notes island does not check"),
    }
}


// ---------------------------------------------------------------------------
// DESIGN-SERVER-CALLS.md additions
// ---------------------------------------------------------------------------

fn shape(fields: Vec<(&str, Bound)>) -> Shape {
    let fields = fields.into_iter().map(|(n, bound)| FieldShape { name: name(n), bound }).collect();
    Shape::new(fields).expect("valid shape")
}

/// The tag of the message called `n`.
fn tag_of(c: &Checked, n: &str) -> u32 {
    for (i, m) in c.msgs().iter().enumerate() {
        if m.name.as_bytes() == n.as_bytes() {
            return i as u32;
        }
    }
    panic!("no message {}", n)
}

/// The first message with this kind of payload ("none", "str", "rec", "err"), skipping `skip` of them.
fn tag_by_payload(c: &Checked, kind: &str, skip: usize) -> u32 {
    let mut left = skip;
    for (i, m) in c.msgs().iter().enumerate() {
        let k = match m.payload {
            Payload::None => "none",
            Payload::Int => "int",
            Payload::Str => "str",
            Payload::Rec(_) => "rec",
            Payload::Err => "err",
        };
        if k == kind {
            if left == 0 {
                return i as u32;
            }
            left -= 1;
        }
    }
    panic!("no {} message number {}", kind, skip)
}

/// A model of the island's field types' defaults.
fn default_model(c: &Checked) -> Model {
    let values = c
        .fields()
        .iter()
        .map(|f| match f.ty {
            Ty::Int => Value::Int(0),
            Ty::Bool => Value::Bool(false),
            Ty::Str => Value::Str(Vec::new()),
            Ty::Ints => Value::Ints(Vec::new()),
            Ty::Strs => Value::Strs(Vec::new()),
        })
        .collect();
    c.model(values).expect("default model")
}

/// A conforming value for each field: 0 or the bound nearest to it, "ok" cut to fit, small lists.
fn typical(shape: &Shape) -> Vec<Value> {
    shape
        .fields()
        .iter()
        .map(|f| match f.bound {
            Bound::Int { min, max } => Value::Int(if min > 1 { min } else if max < 1 { max } else { 1 }),
            Bound::Bool => Value::Bool(true),
            Bound::Str { max_bytes } => Value::Str(b"ok"[..std::cmp::min(2, max_bytes as usize)].to_vec()),
            Bound::Ints { max_len, min, max: _ } => Value::Ints(if max_len > 0 { vec![min] } else { vec![] }),
            Bound::Strs { max_len, max_bytes: _ } => Value::Strs(if max_len > 0 { vec![Vec::new()] } else { vec![] }),
        })
        .collect()
}

/// UTF-8 text of exactly `n` bytes, mixing 1-, 2-, 3- and 4-byte characters.
fn text_of(n: usize) -> Vec<u8> {
    let mut out = Vec::new();
    let parts: [&[u8]; 4] = ["\u{1F600}".as_bytes(), "\u{20AC}".as_bytes(), "\u{E9}".as_bytes(), b"a"];
    let mut k = 0;
    while out.len() < n {
        let p = parts[k % 4];
        if out.len() + p.len() <= n {
            out.extend_from_slice(p);
        } else {
            out.push(b'a');
        }
        k += 1;
    }
    out
}

/// Validator cases for one shape: per field, edge values in and out of bounds and a wrong type,
/// the others typical. `ok` is whether `wire::Record::new` accepts the values.
fn dec_cases(out: &mut Vec<u8>, kind: &str, index: usize, shape: &Shape, first: &mut bool) {
    let base = typical(shape);
    let mut variants: Vec<Vec<Value>> = vec![base.clone()];
    for (i, f) in shape.fields().iter().enumerate() {
        let mut vs: Vec<Value> = Vec::new();
        match f.bound {
            Bound::Int { min, max } => {
                vs.extend([Value::Int(min), Value::Int(max), Value::Int(min - 1), Value::Int(max + 1), Value::Str(b"1".to_vec()), Value::Bool(true)]);
            }
            Bound::Bool => vs.extend([Value::Bool(false), Value::Int(1), Value::Str(b"true".to_vec())]),
            Bound::Str { max_bytes } => {
                let m = max_bytes as usize;
                vs.push(Value::Str(Vec::new()));
                if m <= 64 {
                    vs.push(Value::Str(text_of(m)));
                    vs.push(Value::Str(text_of(m + 1)));
                    vs.push(Value::Str("\u{FFFD}".repeat(m / 3 + 1).into_bytes()));
                }
                vs.push(Value::Int(0));
            }
            Bound::Ints { max_len, min, max } => {
                let m = max_len as usize;
                vs.push(Value::Ints(Vec::new()));
                if m <= 64 {
                    vs.push(Value::Ints(vec![max; m]));
                    vs.push(Value::Ints(vec![min; m + 1]));
                }
                vs.push(Value::Ints(vec![min - 1]));
                vs.push(Value::Ints(vec![max + 1]));
                vs.push(Value::Strs(vec![b"1".to_vec()]));
                vs.push(Value::Int(0));
            }
            Bound::Strs { max_len, max_bytes } => {
                let m = max_len as usize;
                vs.push(Value::Strs(Vec::new()));
                if m <= 64 && max_bytes <= 64 {
                    vs.push(Value::Strs(vec![text_of(max_bytes as usize); m]));
                    vs.push(Value::Strs(vec![Vec::new(); m + 1]));
                    vs.push(Value::Strs(vec![text_of(max_bytes as usize + 1)]));
                }
                vs.push(Value::Ints(vec![1]));
                vs.push(Value::Str(Vec::new()));
            }
        }
        for v in vs {
            let mut values = base.clone();
            values[i] = v;
            variants.push(values);
        }
    }
    for values in variants {
        let ok = Record::new(shape, values.clone()).is_ok();
        if !*first {
            push_str(out, ",\n");
        }
        *first = false;
        push_str(out, " {\"k\":\"");
        push_str(out, kind);
        push_str(out, "\",\"i\":");
        push_int(out, index as i64);
        push_str(out, ",\"v\":");
        push_record(out, shape, &values);
        push_str(out, ",\"ok\":");
        push_str(out, if ok { "true" } else { "false" });
        push_str(out, "}");
    }
}

/// `NAME.dec.json`: `{"island":NAME,"procs":[...],"chans":[...],"listens":[...],"model":M,"cases":[...]}`:
/// the tables the island file must carry (`procs`: `[name, path, w, hash]`, `chans`:
/// `[name, hash]`, `listens`: `[chan, msg, resync]`, from `Checked`; `model` is a default model
/// to evaluate `listens` on), then validator cases
/// over every procedure result and channel event.
fn dec_file(c: &Checked) -> Vec<u8> {
    let mut out = Vec::new();
    push_str(&mut out, "{\"island\":");
    push_json_string(&mut out, c.name().as_bytes());
    push_str(&mut out, ",\"procs\":[");
    for (k, p) in c.procs().iter().enumerate() {
        push_str(&mut out, if k > 0 { ",[" } else { "[" });
        push_json_string(&mut out, p.name().as_bytes());
        push_str(&mut out, ",");
        push_json_string(&mut out, &p.path());
        push_str(&mut out, match p.kind() {
            ProcKind::Read => ",0,",
            ProcKind::Write => ",1,",
        });
        push_json_string(&mut out, p.hash());
        push_str(&mut out, "]");
    }
    push_str(&mut out, "],\"chans\":[");
    for (k, ch) in c.chans().iter().enumerate() {
        push_str(&mut out, if k > 0 { ",[" } else { "[" });
        push_json_string(&mut out, ch.name().as_bytes());
        push_str(&mut out, ",");
        push_json_string(&mut out, ch.hash());
        push_str(&mut out, "]");
    }
    push_str(&mut out, "],\"listens\":[");
    for (k, l) in c.listens().iter().enumerate() {
        push_str(&mut out, if k > 0 { ",[" } else { "[" });
        push_int(&mut out, l.chan as i64);
        push_str(&mut out, ",");
        push_int(&mut out, l.msg as i64);
        push_str(&mut out, ",");
        push_int(&mut out, l.resync as i64);
        push_str(&mut out, "]");
    }
    push_str(&mut out, "],\"model\":");
    out.extend_from_slice(&model_json(c, &default_model(c)));
    push_str(&mut out, ",\"cases\":[\n");
    let mut first = true;
    for (k, p) in c.procs().iter().enumerate() {
        dec_cases(&mut out, "proc", k, p.result(), &mut first);
    }
    for (k, ch) in c.chans().iter().enumerate() {
        dec_cases(&mut out, "chan", k, ch.event(), &mut first);
    }
    push_str(&mut out, "\n]}\n");
    out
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

/// `feed`: every record and error read, both list validators, an empty shape, a read
/// procedure, two guarded calls in one arm, reloads with tags, and two listens whose
/// `active` follows the model. Messages: `toggle` (0), `typed` (1), `tick_ev` (2),
/// `ping_ev` (3), `resync` (4), `go` (5), `done` (6), `bumped` (7), `failed` (8).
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

    // tick_ev: every field read; reload the list, `resync` on success.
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
    // ping_ev: count + 1, reload without tags.
    let one = b.int(1);
    let inc = b.add(g_count, one);
    let s = b.set_int(count, inc);
    let fx = b.reload(&list, &feed_href, None, None);
    b.on(ping_ev.tag(), vec![s], vec![fx]);
    let zero = b.int(0);
    let s = b.set_int(count, zero);
    b.on(resync.tag(), vec![s], vec![]);

    // go: bump when on (arguments given out of shape order), nop when the text is empty.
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

    // view: the operators on the typed text, the record fields, a slot.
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

fn main() {
    let args: Vec<String> = std::env::args().collect();
    if args.len() != 2 {
        eprintln!("usage: gen_traces OUTDIR");
        std::process::exit(2);
    }
    let dir = args[1].as_str();

    // counter
    let c = examples::counter();
    write(dir, "counter.js", client_js::compile(&c).as_bytes());
    let m = |n: i64| c.model(vec![Value::Int(n)]).expect("model");
    let msgs = [
        msg(0, Arg::None, 1000),
        msg(0, Arg::None, 1001),
        msg(1, Arg::None, 1002),
        msg(1, Arg::None, -5),
        msg(1, Arg::None, -9007199254740993),
        msg(7, Arg::Str(b"x".to_vec()), 0),
        msg(0, Arg::Int(5), 0),
        msg(2, Arg::None, 0),
    ];
    write(dir, "counter.trace.json", &trace(&c, m(0), &msgs));
    let msgs = [msg(0, Arg::None, 1), msg(0, Arg::None, 2), msg(1, Arg::None, 3)];
    write(dir, "counter-saturate.trace.json", &trace(&c, m(MAX_INT), &msgs));
    let msgs = [msg(1, Arg::None, 1), msg(1, Arg::None, 2), msg(0, Arg::None, 3)];
    write(dir, "counter-saturate-low.trace.json", &trace(&c, m(-MAX_INT), &msgs));

    // stopwatch: model {running, started_at, banked, now, skew}
    let c = examples::stopwatch();
    write(dir, "stopwatch.js", client_js::compile(&c).as_bytes());
    let initial = c
        .model(vec![Value::Bool(false), Value::Int(0), Value::Int(0), Value::Int(0), Value::Int(0)])
        .expect("model");
    let msgs = [
        msg(0, Arg::None, 0),        // mounted: skew = 0
        msg(2, Arg::None, 1000),     // start
        msg(1, Arg::None, 3723500),  // tick: 01:02:02
        msg(3, Arg::None, 3724000),  // stop: refresh effect
        msg(2, Arg::None, 4000000),  // start again
        msg(1, Arg::None, 3999000),  // a tick from the past: max(0, ...)
        msg(9, Arg::None, 5),        // unknown tag
        msg(4, Arg::None, -7),       // reset at negative now
        msg(1, Arg::None, MAX_INT),  // tick near the top
        msg(3, Arg::Int(3), MAX_INT),
    ];
    write(dir, "stopwatch.trace.json", &trace(&c, initial, &msgs));
    let skewed = c
        .model(vec![Value::Bool(false), Value::Int(0), Value::Int(0), Value::Int(500000), Value::Int(0)])
        .expect("model");
    let msgs = [msg(0, Arg::None, 1500000), msg(2, Arg::None, 1600000), msg(1, Arg::None, 1661000), msg(3, Arg::None, 1700000)];
    write(dir, "stopwatch-skew.trace.json", &trace(&c, skewed, &msgs));

    // notes
    let c = notes();
    write(dir, "notes.js", client_js::compile(&c).as_bytes());
    let initial = c.model(vec![Value::Str(Vec::new()), Value::Strs(Vec::new()), Value::Int(0)]).expect("model");
    let msgs = [
        msg(0, Arg::Str(b"<b>\"hi\" & 'bye'</b>".to_vec()), 1),
        msg(1, Arg::None, 2),
        msg(0, Arg::Str("caf\u{e9} \u{2028} \\ \u{1F600}".as_bytes().to_vec()), 3),
        msg(1, Arg::None, 4),
        msg(0, Arg::Str(b"</script><!--\x01".to_vec()), 5),
        msg(1, Arg::None, 6),
        msg(3, Arg::Int(1), 7),
        msg(3, Arg::Str(b"2".to_vec()), 8),
        msg(3, Arg::Int(-1), 9),
        msg(0, Arg::Int(42), 10),
        msg(2, Arg::None, 11),
        msg(3, Arg::Int(0), 12),
        msg(99, Arg::None, 13),
    ];
    write(dir, "notes.trace.json", &trace(&c, initial, &msgs));

    // topic_notes (client/DESIGN.md §12): select, textarea, labels, and reload_text, whose
    // filled paths (effects_json_at, by `hole::fill`) must equal runtime.js's `P.path`.
    let c = examples::topic_notes();
    write(dir, "topic_notes.js", client_js::compile(&c).as_bytes());
    let strs = |xs: &[&str]| Value::Strs(xs.iter().map(|x| x.as_bytes().to_vec()).collect());
    let initial = c
        .model(vec![
            Value::Str(b"b".to_vec()),
            strs(&["", "a", "b", "x y", "<&\"'>"]),
            strs(&["(none)", "Alpha", "B<&>", "caf\u{e9}"]),
            Value::Str(b"first\nline <b>&amp;</b>".to_vec()),
            Value::Bool(false),
            Value::Str(Vec::new()),
        ])
        .expect("model");
    let mut msgs = vec![msg(2, Arg::None, 1), msg(3, Arg::None, 2), msg(4, Arg::None, 3)];
    let picks = [
        "a", "x y", "", ".", "..", "a/b", "a\\b", "...", ".a", "!'()*", "~-._", "%2F", "?#&=+",
        "caf\u{e9}", "\u{65e5}\u{672c}", "\u{1F600}", "<\">", "<&\"'>", " ", "\u{7f}\u{1}",
    ];
    let mut k = 10;
    for p in picks.iter() {
        msgs.push(msg(0, Arg::Str(p.as_bytes().to_vec()), k));
        msgs.push(msg(2, Arg::None, k + 1));
        k += 2;
    }
    msgs.push(msg(1, Arg::Str(b"typed <i>&</i> \"q\"".to_vec()), 100));
    msgs.push(msg(1, Arg::Str(Vec::new()), 101));
    msgs.push(msg(5, Arg::None, 102));
    msgs.push(msg(0, Arg::Int(7), 102));
    msgs.push(msg(99, Arg::None, 103));
    write(dir, "topic_notes.trace.json", &trace(&c, initial, &msgs));

    // ---- DESIGN-SERVER-CALLS.md §11: procedures, channels, payload reads ----

    // stopwatch_laps (§9.2): the stopwatch plus the lap call, its replies and the laps channel.
    let stop = Href::from_static(b"/timer/stop").expect("href");
    let laps_href = Href::from_static(b"/laps").expect("href");
    let c = examples::stopwatch_laps(&stop, &laps_href);
    write(dir, "stopwatch_laps.js", client_js::compile(&c).as_bytes());
    write(dir, "stopwatch_laps.dec.json", &dec_file(&c));
    let t = |n: &str| tag_of(&c, n);
    let msgs = [
        msg(t("mounted"), Arg::None, 0),
        msg(t("start"), Arg::None, 1000),
        msg(t("tick"), Arg::None, 61500),
        msg(t("lap"), Arg::None, 61600),                                  // call fires: elapsed_ms = 60500
        msg(t("lap_saved"), Arg::Rec(vec![Value::Int(1)]), 61700),
        msg(t("lap_event"), Arg::Rec(vec![Value::Int(2)]), 61800),        // laps = 2, reload
        msg(t("lap_saved"), Arg::Rec(vec![Value::Str(b"3".to_vec())]), 1), // mistyped: reads 0
        msg(t("lap_event"), Arg::Rec(vec![Value::Int(MAX_INT)]), 2),
        msg(t("lap_resync"), Arg::None, 3),
        msg(t("lap_failed"), err(5, &[]), 4),
        msg(t("lap_saved"), err(1, &[("count", "too_large", "too large")]), 5), // an error where a record is due
        msg(t("lap_event"), Arg::None, 6),                                   // no payload: reads 0
        msg(t("stop"), Arg::None, 70000),
        msg(t("lap"), Arg::Int(9), 70001),
    ];
    write(dir, "stopwatch_laps.trace.json", &trace(&c, default_model(&c), &msgs));

    // echo_form (§3.6): guarded calls that fire and that do not; error replies.
    let c = examples::echo_form();
    write(dir, "echo_form.js", client_js::compile(&c).as_bytes());
    write(dir, "echo_form.dec.json", &dec_file(&c));
    let in_a = tag_by_payload(&c, "str", 0);
    let in_b = tag_by_payload(&c, "str", 1);
    let submit = tag_by_payload(&c, "none", 0);
    let ok = tag_by_payload(&c, "rec", 0);
    let failed = tag_by_payload(&c, "err", 0);
    let ok_shape = msg_shape(&c, ok).expect("ok shape").clone();
    let s = |x: &str| Arg::Str(x.as_bytes().to_vec());
    let mut msgs = vec![msg(submit, Arg::None, 1)]; // empty inputs
    let a_inputs = [
        "42", "-0", "007", "999999999999999", "-999999999999999", "1000000000000000", " 1", "1 ", "+1", "-", "", "12a",
        "\u{FF11}", "0x1",
    ];
    let b_inputs = [
        "hi", "", "\u{E9}\u{E9}", "\u{20AC}", "\u{1F600}", "\u{FFFD}", "aaaaaaaaaaaa", "aaaaaaaaaaaaa",
        "\u{20AC}\u{20AC}\u{20AC}\u{20AC}", "\u{20AC}\u{20AC}\u{20AC}\u{20AC}a", "\u{1F600}\u{1F600}\u{1F600}", "<b>&\"'\\",
        "\u{2028}\u{1}", "x",
    ];
    // Each pair goes in both ways round, so whichever input is the number and whichever the
    // text, some submits fire and some do not. A reply after each submit clears a `busy` guard.
    for (i, (a, bb)) in a_inputs.iter().zip(b_inputs.iter()).enumerate() {
        let now = 10 + 8 * i as i64;
        msgs.push(msg(in_a, s(a), now));
        msgs.push(msg(in_b, s(bb), now + 1));
        msgs.push(msg(submit, Arg::None, now + 2));
        msgs.push(msg(failed, err(1, &[("", "invalid", "Try again.")]), now + 3));
        msgs.push(msg(in_a, s(bb), now + 4));
        msgs.push(msg(in_b, s(a), now + 5));
        msgs.push(msg(submit, Arg::None, now + 6));
        msgs.push(msg(ok, Arg::Rec(typical(&ok_shape)), now + 7));
    }
    msgs.push(msg(ok, Arg::Rec(typical(&ok_shape)), 100));
    msgs.push(msg(failed, err(1, &[("text", "too_long", "Too long."), ("", "check_failed", "Base <message> & \"more\""), ("text", "x", "second")]), 101));
    msgs.push(msg(failed, err(4, &[]), 102));
    msgs.push(msg(failed, err(MAX_INT, &[("num", "required", "")]), 103));
    msgs.push(msg(failed, Arg::Int(3), 104)); // not an error payload: code 0, no issues
    msgs.push(msg(ok, err(2, &[]), 105));     // an error where a record is due
    write(dir, "echo_form.trace.json", &trace(&c, default_model(&c), &msgs));

    // feed: every read, both list validators, an empty shape, two calls, two listens.
    let c = feed();
    write(dir, "feed.js", client_js::compile(&c).as_bytes());
    write(dir, "feed.dec.json", &dec_file(&c));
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
    let msgs = [
        msg(t("go"), Arg::None, 1),                                    // off, text "": only nop fires
        msg(t("ping_ev"), Arg::Rec(vec![]), 2),                        // listens: pings active
        msg(t("toggle"), Arg::None, 3),                                // on: ticks active, pings not
        msg(t("typed"), Arg::Str(b"-4".to_vec()), 4),
        msg(t("go"), Arg::None, 5),                                    // bump fires, nop does not
        msg(t("tick_ev"), tick(7, &["a", "\u{E9}t\u{E9}"], &[-5, 0, 5], true, "lbl <x>"), 6),
        msg(t("typed"), Arg::Str("\u{1F600}x".as_bytes().to_vec()), 7),
        msg(t("go"), Arg::None, 8),                                    // bump fires with a non-int text
        msg(t("bumped"), Arg::Rec(vec![Value::Int(-MAX_INT), Value::Str(b"proto".to_vec())]), 9),
        msg(t("bumped"), Arg::Rec(vec![Value::Bool(true), Value::Int(1)]), 10), // both mistyped
        msg(t("failed"), err(1, &[("note", "too_long", "Note too long"), ("", "c", "base"), ("note", "x", "later")]), 11),
        msg(t("failed"), err(-MAX_INT, &[("by", "c", "not note")]), 12),
        msg(t("tick_ev"), tick(0, &[], &[], false, ""), 13),           // flag false: listens swap
        msg(t("resync"), Arg::None, 14),
        msg(t("done"), Arg::Rec(vec![]), 15),
        // Mistyped fields. A list field holding a non-list reads [] on both sides; a list of the
        // wrong element type is left out: `P.fints`/`P.fstrs` (§4) test only "an array", the
        // server tests the type, and only `dec` (which runs first in the browser) closes that gap.
        msg(t("tick_ev"), Arg::Rec(vec![Value::Str(b"1".to_vec()), Value::Str(b"x".to_vec()), Value::Strs(vec![]), Value::Int(1), Value::Bool(true)]), 16),
        msg(t("tick_ev"), Arg::None, 17),
        msg(t("failed"), Arg::Str(b"oops".to_vec()), 18),         // not an error payload
        msg(42, Arg::None, 19),
    ];
    write(dir, "feed.trace.json", &trace(&c, default_model(&c), &msgs));
}
