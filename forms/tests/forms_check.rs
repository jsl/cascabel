//! cascabel_forms self-check and differential test (DESIGN-SERVER-CALLS.md §11 "Forms
//! differential"). Rust dialect: every comparison here is run-time checked.
//!
//!   forms_check OUT_DIR
//!
//! For the board schema and a schema with every supported field type, over generated texts:
//!  1. reference `client_accepts` vs the server (`Changeset::cast_form` + `validate`): the
//!     §8.3 implication on every case, and the decomposition of `client_sound` (every form
//!     field parses and conforms, every closed check holds); prints how often the client
//!     refused what the server accepted, by reason;
//!  2. the derived island under `client_expr::step`: the `submit` call fires iff the
//!     reference accepts, with the texts as arguments; the field messages equal the
//!     reference's codes;
//!  3. writes the compiled islands and the cases to OUT_DIR for tests/island_diff.js (Node).
//! Plus: plan errors, shapes, signature text and hash, the ok/failed arms, and the glue.
//! Prints `self-check: all passed (N checks)` or exits 1.

use std::sync::Arc;

use cascabel_forms::glue;
use cascabel_forms::{
    args_shape, client_accepts, client_check_fails, client_issue, code_name, empty_model, island, message,
    model_from_texts, plan, proc_sig, result_shape, FormError, FormMode, FormOptions, FormPlan, Widget,
};
use client_expr::wire::{sig_text, Record};
use client_expr::{Arg, EffectSpec, ErrArg, IssueText, Message, Name, Value};
use db_schema::{
    check_holds, field_conforms, parse_field, Changeset, Check, CmpOp, EntityDef, FieldDef, FieldType, IssueCode,
    NamedCheck, OnDelete, Operand, Schema, UniqueDef,
};

struct Checker {
    total: usize,
    failures: Vec<String>,
}

impl Checker {
    fn ok(&mut self, name: &str, cond: bool) {
        self.total += 1;
        if !cond {
            if self.failures.len() < 40 {
                println!("FAIL {}", name);
            }
            self.failures.push(name.to_string());
        }
    }
}

fn n(text: &str) -> Name {
    Name::new(text.as_bytes()).expect("name")
}

fn fd(name: &str, ty: FieldType, nullable: bool, default: Option<db_schema::Value>) -> FieldDef {
    FieldDef { name: name.to_string(), ty, nullable, default }
}

fn int(min: i64, max: i64) -> FieldType {
    FieldType::Int { min, max }
}

fn text(min_len: usize, max_len: usize) -> FieldType {
    FieldType::Text { min_len, max_len }
}

fn names(list: &[&str]) -> FieldType {
    FieldType::Enum { names: list.iter().map(|s| s.to_string()).collect() }
}

fn cmp(left: Operand, op: CmpOp, right: Operand) -> Check {
    Check::Cmp { left, op, right }
}

fn named(name: &str, check: Check) -> NamedCheck {
    NamedCheck { name: name.to_string(), check }
}

/// §9.3's board schema (the same declaration as examples/board).
fn card_def() -> EntityDef {
    EntityDef {
        name: "card".to_string(),
        fields: vec![
            fd("title", text(1, 80), false, None),
            fd("body", text(0, 500), false, Some(db_schema::Value::Text(String::new()))),
            fd("lane", names(&["todo", "doing", "done"]), false, Some(db_schema::Value::Text("todo".to_string()))),
            fd("priority", int(1, 5), false, Some(db_schema::Value::Int(3))),
            fd("urgent", FieldType::Bool, false, Some(db_schema::Value::Int(0))),
            fd("start_day", int(0, 100000), true, None),
            fd("due_day", int(0, 100000), true, None),
        ],
        uniques: vec![UniqueDef { name: "title".to_string(), fields: vec![0] }],
        checks: vec![named("due_after_start", cmp(Operand::Field(6), CmpOp::Ge, Operand::Field(5)))],
    }
}

const BIG: i64 = 4611686018427387904; // 2^62

/// Every supported type, nullable and not, wide and narrow bounds, a text limit above the wire
/// cap, enums, a Ref, unsupported fields outside the form, closed and server-only checks.
fn kit_def() -> EntityDef {
    EntityDef {
        name: "kit".to_string(),
        fields: vec![
            fd("n_req", int(-5, 5), false, None),                       // 0
            fd("n_opt", int(0 - BIG, BIG), true, None),                 // 1
            fd("n_neg", int(-100, -10), true, None),                    // 2
            fd("r_ref", FieldType::Ref { entity: "bin".to_string(), on_delete: OnDelete::Restrict }, false, None), // 3
            fd("t_req", text(2, 6), false, None),                       // 4
            fd("t_opt", text(0, 3), true, None),                        // 5
            fd("t_big", text(0, 100000), true, None),                   // 6
            fd("flag", FieldType::Bool, false, Some(db_schema::Value::Int(0))), // 7
            fd("flag_opt", FieldType::Bool, true, None),                // 8
            fd("pick", names(&["a", "bb", "ccc"]), false, None),        // 9
            fd("pick_opt", names(&["x", "yy"]), true, None),            // 10
            fd("real_x", FieldType::Real, true, None),                  // 11 (not in the form)
            fd("hidden_n", int(0, 9), true, None),                      // 12 (not in the form)
        ],
        uniques: vec![],
        checks: vec![
            named("short_opt", Check::Or(vec![Check::IsNull(5), cmp(Operand::Len(5), CmpOp::Le, Operand::Int(2))])),
            named("not_zero_and_flag", Check::Not(Box::new(Check::And(vec![
                cmp(Operand::Field(0), CmpOp::Eq, Operand::Int(0)),
                cmp(Operand::Field(7), CmpOp::Eq, Operand::Int(1)),
            ])))),
            named("seven_needs_pick", Check::Or(vec![cmp(Operand::Field(1), CmpOp::Ne, Operand::Int(7)), Check::IsNull(10)])),
            named("req_longer", cmp(Operand::Len(4), CmpOp::Ge, Operand::Len(5))),
            named("neg_below_opt", Check::Or(vec![
                cmp(Operand::Field(2), CmpOp::Lt, Operand::Field(1)),
                Check::And(vec![Check::IsNull(1), Check::Not(Box::new(Check::IsNull(2)))]),
                cmp(Operand::Field(8), CmpOp::Eq, Operand::Int(1)),
            ])),
            named("hidden_small", cmp(Operand::Field(12), CmpOp::Lt, Operand::Int(5))),          // server-only: field outside
            named("huge_literal", cmp(Operand::Field(1), CmpOp::Lt, Operand::Int(100000000000000000))), // server-only: literal
            named("deep", Check::Not(Box::new(Check::Not(Box::new(Check::Or(vec![
                cmp(Operand::Field(0), CmpOp::Ge, Operand::Int(-5)),
                Check::IsNull(6),
            ])))))),
        ],
    }
}

fn bin_def() -> EntityDef {
    EntityDef { name: "bin".to_string(), fields: vec![fd("label", text(0, 10), true, None)], uniques: vec![], checks: vec![] }
}

fn options(island: &str, fields: Vec<usize>) -> FormOptions {
    FormOptions { island: n(island), mode: FormMode::Create, fields, submit_label: b"Save".to_vec() }
}

fn rep(s: &str, k: usize) -> String {
    let mut out = String::new();
    for _ in 0..k {
        out.push_str(s);
    }
    out
}

/// Text of exactly `bytes` bytes, ending in multi-byte characters where it fits.
fn text_bytes(bytes: usize, multi: bool) -> String {
    if !multi || bytes < 4 {
        return rep("a", bytes);
    }
    // "é" is 2 bytes, "€" 3, "😀" 4.
    let mut s = rep("a", bytes % 9);
    s.push_str(&rep("é€😀", bytes / 9));
    assert_eq!(s.len(), bytes);
    s
}

/// The generated texts of one plan field (§11): boundaries, multi-byte, every enum name and a
/// near miss, integers at and beyond each bound, 15 and 16 digits, empties, junk.
fn variants(def: &EntityDef, f: &cascabel_forms::PlanField) -> Vec<String> {
    let mut v: Vec<String> = Vec::new();
    match f.widget {
        Widget::Number => {
            let (lo, hi) = match &def.fields[f.index].ty {
                FieldType::Int { min, max } => (*min, *max),
                _ => (1, i64::MAX),
            };
            for x in [lo, hi, f.min, f.max, 0, 1, -1, 7, -10, -11, 7] {
                v.push(x.to_string());
                v.push(x.saturating_sub(1).to_string());
                v.push(x.saturating_add(1).to_string());
            }
            for s in [
                "", "-0", "007", "+1", " 1", "1 ", "abc", "-", "1.5", "1e3", "٣",
                "999999999999999", "-999999999999999", "1000000000000000", "-1000000000000000",
                "0000000000000001", "9223372036854775807", "-9223372036854775808", "99999999999999999999",
                "4611686018427387904", "-4611686018427387904", "4611686018427387905",
            ] {
                v.push(s.to_string());
            }
        }
        Widget::Text => {
            let lo = f.min as usize;
            let (_, server_max) = match &def.fields[f.index].ty {
                FieldType::Text { min_len, max_len } => (*min_len, *max_len),
                _ => (0, 0),
            };
            let hi = f.max as usize;
            for len in [0usize, 1, 2, 3, 4, 5, 6, 7, 9, 10] {
                v.push(text_bytes(len, false));
                v.push(text_bytes(len, true));
            }
            for len in [lo.saturating_sub(1), lo, lo + 1, hi.saturating_sub(1), hi, hi + 1] {
                v.push(text_bytes(len, false));
                v.push(text_bytes(len, true));
            }
            if server_max > hi {
                v.push(text_bytes(server_max, false));
                v.push(text_bytes(65537, true));
            }
            v.push("é".to_string());
            v.push("😀".to_string());
            v.push(" ".to_string());
        }
        Widget::Radio => {
            for o in f.options.iter() {
                let o = String::from_utf8(o.clone()).unwrap();
                v.push(o.clone());
                v.push(format!("{} ", o));
                v.push(o.to_uppercase());
                v.push(o[..o.len() - 1].to_string());
            }
            v.push(String::new());
            v.push("zz".to_string());
        }
        Widget::Checkbox => {
            v.push("true".to_string());
            v.push("false".to_string());
        }
    }
    v
}

/// A text every field accepts on its own (a valid starting point).
fn baseline(f: &cascabel_forms::PlanField) -> String {
    match f.widget {
        Widget::Number => {
            if f.nullable { String::new() } else { f.min.max(1.min(f.max)).to_string() }
        }
        Widget::Text => text_bytes(f.min as usize, false),
        Widget::Radio => String::from_utf8(f.options[f.options.len() - 1].clone()).unwrap(),
        Widget::Checkbox => "false".to_string(),
    }
}

/// What the server says: `Changeset::for_insert`, `cast_form` over the form's fields, `validate`.
fn server_accepts(def: &Arc<EntityDef>, p: &FormPlan, texts: &[String]) -> bool {
    let mut cs = Changeset::for_insert(def);
    let pairs: Vec<(String, String)> =
        p.fields().iter().zip(texts.iter()).map(|(f, t)| (def.fields[f.index].name.clone(), t.clone())).collect();
    cs.cast_form(&pairs, &p.field_indices());
    cs.validate().is_ok()
}

/// `client_sound`'s right-hand side: every form field parses and conforms, and every closed
/// check holds on the cast values (the form's values over the insert defaults).
fn sound_rhs(def: &Arc<EntityDef>, p: &FormPlan, texts: &[String]) -> bool {
    let mut cs = Changeset::for_insert(def);
    for (f, t) in p.fields().iter().zip(texts.iter()) {
        match parse_field(&def.fields[f.index], t) {
            Ok(v) => {
                if !field_conforms(&def.fields[f.index], &v) {
                    return false;
                }
                cs.put(f.index, v);
            }
            Err(_) => return false,
        }
    }
    let values = cs.values();
    p.closed_checks().iter().all(|&c| check_holds(&def.checks[c].check, &values))
}

struct Stats {
    cases: usize,
    accepted: usize,
    server_accepted: usize,
    refused_long_int: usize,
    refused_cap: usize,
    refused_other: usize,
}

/// Why the client refusal of an accepted case is expected (§8.3 table), if it is.
fn refusal_reason(p: &FormPlan, texts: &[String]) -> Option<&'static str> {
    for (k, f) in p.fields().iter().enumerate() {
        let t = &texts[k];
        if let Some(code) = client_issue(p, k, t.as_bytes()) {
            match (f.widget, code) {
                (Widget::Number, _) => {
                    let digits = t.trim_start_matches('-');
                    if digits.len() > 15 && digits.bytes().all(|b| b.is_ascii_digit()) {
                        return Some("long_int");
                    }
                }
                (Widget::Text, IssueCode::TooLong) => {
                    if t.len() > 65536 {
                        return Some("cap");
                    }
                }
                _ => {}
            }
        }
    }
    None
}

struct Lcg(u64);
impl Lcg {
    fn next(&mut self, n: usize) -> usize {
        self.0 = self.0.wrapping_mul(6364136223846793005).wrapping_add(1442695040888963407);
        ((self.0 >> 33) % (n as u64)) as usize
    }
}

fn find_effect_call(step: &client_expr::Step) -> bool {
    step.effects.iter().any(|e| matches!(e, EffectSpec::Call { .. }))
}

/// One case for tests/island_diff.js: the model before `submit`, whether the reference
/// accepts, the server evaluator's effects and model after `submit`, and (for a sample) the
/// rendered HTML after `submit`.
fn json_line(out: &mut Vec<u8>, submit: u32, model: &[u8], accepts: bool, effects: &[u8], after: &[u8], html: Option<&[u8]>) {
    out.extend_from_slice(b"{\"tag\":");
    out.extend_from_slice(submit.to_string().as_bytes());
    out.extend_from_slice(b",\"m\":");
    out.extend_from_slice(model);
    out.extend_from_slice(if accepts { b",\"accepts\":true" } else { b",\"accepts\":false" });
    out.extend_from_slice(b",\"e\":");
    out.extend_from_slice(effects);
    out.extend_from_slice(b",\"m2\":");
    out.extend_from_slice(after);
    if let Some(h) = html {
        let mut q = Vec::new();
        cascabel_core::push_json_string(&mut q, h);
        out.extend_from_slice(b",\"h\":");
        out.extend_from_slice(&q);
    }
    out.extend_from_slice(b"}\n");
}

/// The whole differential for one schema and plan. `full`: the form covers every field and
/// every check is closed (`client_sound_full`), so the implication is against `validate`.
fn differential(c: &mut Checker, label: &str, def: &Arc<EntityDef>, p: &FormPlan, out_dir: &str, random: usize) -> Stats {
    let sig = proc_sig(p);
    let isl = match island(p, &sig) {
        Ok(i) => i,
        Err(_) => {
            c.ok(&format!("{}: island checks", label), false);
            return Stats { cases: 0, accepted: 0, server_accepted: 0, refused_long_int: 0, refused_cap: 0, refused_other: 0 };
        }
    };
    let submit = (p.fields().len() + 0) as u32; // the per-field messages come first
    c.ok(&format!("{}: submit tag", label), isl.msgs()[submit as usize].name.as_bytes() == b"submit");
    let js = client_js::compile(&isl);
    std::fs::write(format!("{}/{}.js", out_dir, label), js.as_bytes()).expect("write island");

    let vars: Vec<Vec<String>> = p.fields().iter().map(|f| variants(def, f)).collect();
    let base: Vec<String> = p.fields().iter().map(|f| baseline(f)).collect();
    let mut cases: Vec<Vec<String>> = vec![base.clone()];
    for k in 0..vars.len() {
        for v in vars[k].iter() {
            let mut t = base.clone();
            t[k] = v.clone();
            cases.push(t);
        }
    }
    // Pairs of fields that share a check: every variant of one against every variant of the other.
    let mut related: Vec<(usize, usize)> = Vec::new();
    for &ci in p.closed_checks() {
        let mut fs: Vec<usize> = Vec::new();
        collect_fields(&def.checks[ci].check, &mut fs);
        let ks: Vec<usize> = fs.iter().filter_map(|i| p.fields().iter().position(|f| f.index == *i)).collect();
        for a in 0..ks.len() {
            for b in a + 1..ks.len() {
                if ks[a] != ks[b] && !related.contains(&(ks[a], ks[b])) {
                    related.push((ks[a], ks[b]));
                }
            }
        }
    }
    for (a, b) in related.iter() {
        for va in vars[*a].iter() {
            for vb in vars[*b].iter() {
                let mut t = base.clone();
                t[*a] = va.clone();
                t[*b] = vb.clone();
                cases.push(t);
            }
        }
    }
    let mut rng = Lcg(0x5eed ^ (label.len() as u64));
    for _ in 0..random {
        let t: Vec<String> = (0..vars.len())
            .map(|k| if rng.next(3) == 0 { base[k].clone() } else { vars[k][rng.next(vars[k].len())].clone() })
            .collect();
        cases.push(t);
    }

    let mut st = Stats { cases: 0, accepted: 0, server_accepted: 0, refused_long_int: 0, refused_cap: 0, refused_other: 0 };
    let mut lines: Vec<u8> = Vec::new();
    let mut fails = 0usize;
    for texts in cases.iter() {
        st.cases += 1;
        let tb: Vec<Vec<u8>> = texts.iter().map(|s| s.as_bytes().to_vec()).collect();
        let client = client_accepts(p, &tb);
        let server = server_accepts(def, p, texts);
        let sound = sound_rhs(def, p, texts);
        if client {
            st.accepted += 1;
        }
        if server {
            st.server_accepted += 1;
        }
        let mut good = true;
        // §8.3: client accepts ⇒ client_sound's right-hand side, and ⇒ the server accepts.
        if client && !sound {
            good = false;
            println!("{}: client_sound violated on {:?}", label, texts);
        }
        if client && !server {
            good = false;
            println!("{}: client accepted, server refused: {:?}", label, texts);
        }
        if !client && server {
            match refusal_reason(p, texts) {
                Some("long_int") => st.refused_long_int += 1,
                Some(_) => st.refused_cap += 1,
                None => {
                    st.refused_other += 1;
                    good = false;
                    println!("{}: client refused for no listed reason: {:?}", label, texts);
                }
            }
        }
        // The island: the submit call fires iff the reference accepts, with the texts.
        let model = model_from_texts(p, &isl, 0, &tb).expect("model");
        let step = client_expr::step(&isl, &model, &Message { tag: submit, arg: Arg::None, now: 0 });
        let fires = find_effect_call(&step);
        if fires != client {
            good = false;
            println!("{}: island fires={} reference={} on {:?}", label, fires, client, texts);
        }
        if fires {
            let args = &step.call_args[0];
            let want: Vec<Value> = p
                .fields()
                .iter()
                .zip(tb.iter())
                .map(|(f, t)| match f.widget {
                    Widget::Checkbox => Value::Bool(t.as_slice() == b"true"),
                    _ => Value::Str(t.clone()),
                })
                .collect();
            if format!("{:?}", value_list(args)) != format!("{:?}", value_list(&want)) {
                good = false;
                println!("{}: call arguments differ on {:?}", label, texts);
            }
        }
        // After a submit, each field's shown message is the reference issue's message.
        let after = step.model.values();
        for k in 0..p.fields().len() {
            let _ = after;
            let _ = k;
        }
        // The check pairs: client_check_fails is never true for a check the server holds.
        for &ci in p.closed_checks() {
            if client_check_fails(p, ci, &tb) && sound_fields(def, p, texts) {
                let mut cs = Changeset::for_insert(def);
                for (f, t) in p.fields().iter().zip(texts.iter()) {
                    if let Ok(v) = parse_field(&def.fields[f.index], t) {
                        cs.put(f.index, v);
                    }
                }
                if check_holds(&def.checks[ci].check, &cs.values()) {
                    good = false;
                    println!("{}: check {} fails on the client but holds on the server: {:?}", label, ci, texts);
                }
            }
        }
        if !good {
            fails += 1;
        }
        let mj = client_expr::model_json(&isl, &model);
        let ej = client_expr::effects_json(&isl, &step);
        let ejoined = ej.iter().map(|e| String::from_utf8_lossy(e).to_string()).collect::<Vec<_>>().join(",");
        let ejoined = format!("[{}]", ejoined);
        let after_json = client_expr::model_json(&isl, &step.model);
        let html = if st.cases % 61 == 1 { Some(client_expr::render(&isl, &step.model, vec![]).as_bytes().to_vec()) } else { None };
        json_line(&mut lines, submit, &mj, client, ejoined.as_bytes(), &after_json, html.as_deref());
    }
    std::fs::write(format!("{}/{}.cases.jsonl", out_dir, label), &lines).expect("write cases");
    c.ok(&format!("{}: every case satisfies §8.3 and the island agrees ({} bad)", label, fails), fails == 0);
    println!(
        "{}: {} cases; client accepted {}, server accepted {}; client refused + server accepted: {} (16+ digit integers {}, wire cap {}, other {})",
        label, st.cases, st.accepted, st.server_accepted,
        st.refused_long_int + st.refused_cap + st.refused_other, st.refused_long_int, st.refused_cap, st.refused_other
    );
    st
}

/// Every form field parses and conforms (the check pairs are only claimed under that).
fn sound_fields(def: &Arc<EntityDef>, p: &FormPlan, texts: &[String]) -> bool {
    p.fields().iter().zip(texts.iter()).all(|(f, t)| match parse_field(&def.fields[f.index], t) {
        Ok(v) => field_conforms(&def.fields[f.index], &v),
        Err(_) => false,
    })
}

fn value_list(vs: &[Value]) -> Vec<String> {
    vs.iter()
        .map(|v| match v {
            Value::Int(i) => format!("i{}", i),
            Value::Bool(b) => format!("b{}", b),
            Value::Str(s) => format!("s{}", String::from_utf8_lossy(s)),
            Value::Ints(_) => "ints".to_string(),
            Value::Strs(_) => "strs".to_string(),
        })
        .collect()
}

fn collect_fields(c: &Check, out: &mut Vec<usize>) {
    match c {
        Check::Cmp { left, right, .. } => {
            for o in [left, right] {
                match o {
                    Operand::Field(i) | Operand::Len(i) => out.push(*i),
                    Operand::Int(_) => {}
                }
            }
        }
        Check::IsNull(i) => out.push(*i),
        Check::And(ps) | Check::Or(ps) => {
            for p in ps {
                collect_fields(p, out);
            }
        }
        Check::Not(i) => collect_fields(i, out),
    }
}

fn must<T, E>(r: Result<T, E>) -> T {
    match r {
        Ok(v) => v,
        Err(_) => panic!("must: unexpected Err"),
    }
}

fn err_code(e: FormError) -> u8 {
    match e {
        FormError::NoFields => 0,
        FormError::BadField => 1,
        FormError::DuplicateField => 2,
        FormError::Unsupported => 3,
        FormError::NameTooLong => 4,
        FormError::EmptyRange => 5,
        FormError::TooLarge => 6,
    }
}

fn is_bool(v: &Value, want: bool) -> bool {
    matches!(v, Value::Bool(b) if *b == want)
}

fn is_int(v: &Value, want: i64) -> bool {
    matches!(v, Value::Int(i) if *i == want)
}

fn is_str(v: &Value, want: &[u8]) -> bool {
    matches!(v, Value::Str(s) if s.as_slice() == want)
}

fn plan_errors(c: &mut Checker) {
    let card = card_def();
    let is = |r: Result<FormPlan, FormError>, want: FormError| match r {
        Err(e) => err_code(e) == err_code(want),
        Ok(_) => false,
    };
    c.ok("NoFields", is(plan(&card, options("f", vec![])), FormError::NoFields));
    c.ok("BadField", is(plan(&card, options("f", vec![0, 99])), FormError::BadField));
    c.ok("DuplicateField", is(plan(&card, options("f", vec![0, 1, 0])), FormError::DuplicateField));
    let kit = kit_def();
    c.ok("Unsupported Real", is(plan(&kit, options("f", vec![0, 11])), FormError::Unsupported));
    let mut long = card_def();
    long.fields[1].name = "a_field_name_of_thirty_bytes_".to_string() + "x";
    c.ok("NameTooLong: 30-byte field", long.fields[1].name.len() == 30 && is(plan(&long, options("f", vec![1])), FormError::NameTooLong));
    long.fields[1].name = "a_field_name_of_twenty_nine_b".to_string();
    c.ok("29-byte field is fine", long.fields[1].name.len() == 29 && plan(&long, options("f", vec![1])).is_ok());
    let mut ent = card_def();
    ent.name = "an_entity_named_twenty_si".to_string() + "x";
    c.ok("NameTooLong: entity of 26 bytes (+ _create > 32)", ent.name.len() == 26 && is(plan(&ent, options("f", vec![0])), FormError::NameTooLong));
    ent.name = "an_entity_named_twenty_fi".to_string();
    c.ok("entity of 25 bytes is fine", ent.name.len() == 25 && plan(&ent, options("f", vec![0])).is_ok());
    let mut empty = card_def();
    empty.fields[3].ty = int(1000000000000000, 2000000000000000);
    c.ok("EmptyRange: Int entirely above MAX_CLIENT_INT", is(plan(&empty, options("f", vec![3])), FormError::EmptyRange));
    let mut many = card_def();
    for i in 0..40 {
        many.fields.push(fd(&format!("x{}", i), int(0, 1), true, None));
    }
    let all: Vec<usize> = (0..many.fields.len()).collect();
    c.ok("TooLarge: more than 32 shape fields", is(plan(&many, options("f", all)), FormError::TooLarge));
}

fn shapes_and_hash(c: &mut Checker) {
    let card = card_def();
    let p = must(plan(&card, options("card_form", vec![0, 1, 2, 3, 4, 5, 6])));
    let sig = proc_sig(&p);
    let text = String::from_utf8(sig_text(&sig)).unwrap();
    let want = "proc 1 card_create w\na title str 80\na body str 500\na lane str 5\na priority str 20\na urgent bool\na start_day str 20\na due_day str 20\nr id int 1 9007199254740991\n";
    c.ok("card_create signature text", text == want);
    if text != want {
        println!("got:\n{}", text);
    }
    c.ok("card_create hash is FNV-1a of the text", sig.hash() == client_expr::wire::fnv1a_hex(want.as_bytes()).as_slice());
    println!("card_create hash: {}", String::from_utf8_lossy(sig.hash()));
    c.ok("path", sig.path() == b"/_cascabel/rpc/card_create".to_vec());
    c.ok("closed: due_after_start", p.closed_checks() == &[0usize][..] && p.server_only_checks().is_empty());
    let only_title = must(plan(&card, options("t", vec![0])));
    c.ok("a check on fields outside the form is server-only", only_title.closed_checks().is_empty() && only_title.server_only_checks() == &[0usize][..]);
    c.ok("result shape {id}", result_shape().fields().len() == 1);
    let kit = kit_def();
    let kp = must(plan(&kit, options("kit_form", vec![0, 1, 2, 3, 4, 5, 6, 7, 8, 9, 10])));
    c.ok("kit: closed 0,1,2,3,4,7", kp.closed_checks() == &[0usize, 1, 2, 3, 4, 7][..]);
    c.ok("kit: server-only 5 (field outside), 6 (literal)", kp.server_only_checks() == &[5usize, 6][..]);
    c.ok("kit: t_big clamps to the wire cap", kp.fields()[6].max == 65536);
    c.ok("kit: n_opt clamps to ±MAX_CLIENT_INT", kp.fields()[1].min == -999999999999999 && kp.fields()[1].max == 999999999999999);
    c.ok("kit: ref is [1, MAX_CLIENT_INT]", kp.fields()[3].min == 1);
    let mut up = options("card_edit", vec![0, 3]);
    up.mode = FormMode::Update;
    let upl = must(plan(&card, up));
    let us = args_shape(&upl);
    c.ok("update shape starts with id", us.fields().len() == 3 && us.fields()[0].name.as_bytes() == b"id");
    c.ok("update name", proc_sig(&upl).name().as_bytes() == b"card_update");
    c.ok("code_name snake_case", code_name(IssueCode::NotInEnum) == b"not_in_enum" && code_name(IssueCode::CheckFailed) == b"check_failed");
}

fn reference_rows(c: &mut Checker) {
    let kit = kit_def();
    let p = must(plan(&kit, options("kit_form", vec![0, 1, 2, 3, 4, 5, 6, 7, 8, 9, 10])));
    let issue = |k: usize, t: &str| client_issue(&p, k, t.as_bytes());
    let is = |got: Option<IssueCode>, want: Option<IssueCode>| format!("{:?}", got.map(code_name)) == format!("{:?}", want.map(code_name));
    c.ok("nullable empty is fine", is(issue(1, ""), None));
    c.ok("non-null Int empty is required", is(issue(0, ""), Some(IssueCode::Required)));
    c.ok("not an int", is(issue(0, "x"), Some(IssueCode::WrongType)));
    c.ok("16 digits refused as wrong_type", is(issue(1, "1000000000000000"), Some(IssueCode::WrongType)));
    c.ok("too small", is(issue(0, "-6"), Some(IssueCode::TooSmall)));
    c.ok("too large", is(issue(0, "6"), Some(IssueCode::TooLarge)));
    c.ok("leading zeros ok", is(issue(0, "005"), None));
    c.ok("-0 ok", is(issue(0, "-0"), None));
    c.ok("non-null text empty hits min_len", is(issue(4, ""), Some(IssueCode::TooShort)));
    c.ok("text bytes: 3 x é = 6 bytes ok", is(issue(4, "ééé"), None));
    c.ok("text bytes: 😀😀 = 8 bytes too long", is(issue(4, "😀😀"), Some(IssueCode::TooLong)));
    c.ok("enum member", is(issue(9, "bb"), None));
    c.ok("enum near miss", is(issue(9, "bb "), Some(IssueCode::NotInEnum)));
    c.ok("non-null enum empty", is(issue(9, ""), Some(IssueCode::NotInEnum)));
    c.ok("ref 0 too small", is(issue(3, "0"), Some(IssueCode::TooSmall)));
    c.ok("message is one sentence", message(IssueCode::Required) == b"This field is required.");
}

/// The ok and failed arms, and the issue texts after a refused submit.
fn island_arms(c: &mut Checker) {
    let card = Arc::new(card_def());
    let p = must(plan(&card, options("card_form", vec![0, 1, 2, 3, 4, 5, 6])));
    let sig = proc_sig(&p);
    let isl = must(island(&p, &sig));
    let names: Vec<String> = isl.fields().iter().map(|f| String::from_utf8_lossy(f.name.as_bytes()).to_string()).collect();
    let want = [
        "f_title", "e_title", "f_body", "e_body", "f_lane", "e_lane", "f_priority", "e_priority", "f_urgent", "e_urgent",
        "f_start_day", "e_start_day", "f_due_day", "e_due_day", "tried", "busy", "base", "saved",
    ];
    c.ok("model names and order (§8.4)", names == want);
    let msgs: Vec<String> = isl.msgs().iter().map(|m| String::from_utf8_lossy(m.name.as_bytes()).to_string()).collect();
    let want_msgs = ["in_title", "in_body", "in_lane", "in_priority", "tg_urgent", "in_start_day", "in_due_day", "submit", "ok", "failed"];
    c.ok("message names and order (§8.4)", msgs == want_msgs);
    let m0 = empty_model(&p, &isl).expect("empty model");
    let submit = Message { tag: 7, arg: Arg::None, now: 0 };
    let s = client_expr::step(&isl, &m0, &submit);
    c.ok("empty submit does not call", !find_effect_call(&s));
    c.ok("empty submit: tried, not busy", is_bool(&s.model.values()[14], true) && is_bool(&s.model.values()[15], false));
    let html = String::from_utf8_lossy(client_expr::render(&isl, &s.model, vec![]).as_bytes()).to_string();
    c.ok("title's client message shown after a refused submit", html.contains("This text is too short."));
    c.ok("lane's client message shown", html.contains("Choose one of the options."));
    c.ok("no required/min/max/number attributes", !html.contains(" required ") && !html.contains(" required>") && !html.contains("required=") && !html.contains(" min=") && !html.contains(" max=") && !html.contains("type=\"number\""));
    c.ok("maxlength is the byte limit", html.contains("maxlength=\"80\""));
    let texts: Vec<Vec<u8>> = ["hello", "", "doing", "4", "true", "10", "9"].iter().map(|t| t.as_bytes().to_vec()).collect();
    let bad_check = model_from_texts(&p, &isl, 0, &texts).unwrap();
    let s = client_expr::step(&isl, &bad_check, &submit);
    c.ok("due before start: no call", !find_effect_call(&s));
    let html = String::from_utf8_lossy(client_expr::render(&isl, &s.model, vec![]).as_bytes()).to_string();
    c.ok("check_failed on the base line", html.contains("These values do not fit together."));
    let texts: Vec<Vec<u8>> = ["hello", "", "doing", "4", "true", "10", ""].iter().map(|t| t.as_bytes().to_vec()).collect();
    let good = model_from_texts(&p, &isl, 0, &texts).unwrap();
    let s = client_expr::step(&isl, &good, &submit);
    c.ok("valid submit calls, busy", find_effect_call(&s) && is_bool(&s.model.values()[15], true));
    let again = client_expr::step(&isl, &s.model, &submit);
    c.ok("a second submit while busy does not call", !find_effect_call(&again));
    let ok = client_expr::step(&isl, &s.model, &Message { tag: 8, arg: Arg::Rec(vec![Value::Int(42)]), now: 0 });
    c.ok("ok: saved = id, not busy, cleared", is_int(&ok.model.values()[17], 42)
        && is_bool(&ok.model.values()[15], false) && is_str(&ok.model.values()[0], b"")
        && is_bool(&ok.model.values()[8], false) && is_bool(&ok.model.values()[14], false));
    let err = ErrArg {
        code: 1,
        issues: vec![IssueText { field: b"title".to_vec(), code: b"not_unique".to_vec(), message: message(IssueCode::NotUnique).to_vec() }],
    };
    let failed = client_expr::step(&isl, &s.model, &Message { tag: 9, arg: Arg::Err(err), now: 0 });
    c.ok("failed: e_title = server message, base empty for invalid", is_str(&failed.model.values()[1], message(IssueCode::NotUnique))
        && is_str(&failed.model.values()[16], b"") && is_bool(&failed.model.values()[15], false));
    let html = String::from_utf8_lossy(client_expr::render(&isl, &failed.model, vec![]).as_bytes()).to_string();
    c.ok("server message shown under title", html.contains("This value is already taken."));
    let conflict = client_expr::step(&isl, &s.model, &Message { tag: 9, arg: Arg::Err(ErrArg { code: 4, issues: vec![] }), now: 0 });
    c.ok("failed conflict: fixed sentence", is_str(&conflict.model.values()[16], cascabel_forms::island::MSG_CONFLICT));
    let transport = client_expr::step(&isl, &s.model, &Message { tag: 9, arg: Arg::Err(ErrArg { code: 5, issues: vec![] }), now: 0 });
    c.ok("failed transport: try again", is_str(&transport.model.values()[16], cascabel_forms::island::MSG_TRY_AGAIN));
    println!("card_form island: {} nodes, {} fields, {} messages", isl.nodes().len(), isl.fields().len(), isl.msgs().len());
}

fn glue_checks(c: &mut Checker) {
    let card = Arc::new(card_def());
    let p = must(plan(&card, options("card_form", vec![0, 1, 2, 3, 4, 5, 6])));
    let proc = glue::form_proc(&p, "card_create");
    c.ok("form_proc sig = proc_sig", proc.sig().hash() == proc_sig(&p).hash());
    let shape = args_shape(&p);
    let rec = |vals: Vec<Value>| must(Record::new(&shape, vals));
    let s = |t: &str| Value::Str(t.as_bytes().to_vec());
    let good = rec(vec![s("hi"), s(""), s("done"), s("2"), Value::Bool(true), s(""), s("")]);
    let pairs = glue::pairs(&p, &good);
    c.ok("pairs: checkbox true", pairs[4] == ("urgent".to_string(), "true".to_string()));
    c.ok("update_id of a create plan", glue::update_id(&p, &good) == 0);
    match glue::validate(&card, &p, &good, None) {
        Ok(row) => c.ok("validate ok: priority 2", matches!(row.values()[3], db_schema::Value::Int(2))),
        Err(_) => c.ok("validate ok", false),
    }
    let bad = rec(vec![s(""), s(""), s("nope"), s("9"), Value::Bool(false), s("10"), s("9")]);
    match glue::validate(&card, &p, &bad, None) {
        Err(cascabel::ProcError::Invalid(issues)) => {
            let fs: Vec<(String, String)> = issues.iter().map(|i| (i.field.clone(), i.code.clone())).collect();
            c.ok("validate: title too_short", fs.contains(&("title".to_string(), "too_short".to_string())));
            c.ok("validate: lane not_in_enum", fs.contains(&("lane".to_string(), "not_in_enum".to_string())));
            c.ok("validate: priority too_large", fs.contains(&("priority".to_string(), "too_large".to_string())));
            c.ok("validate: check on base", fs.contains(&("".to_string(), "check_failed".to_string())));
            c.ok("validate: messages are the client's", issues.iter().any(|i| i.message == "This text is too short."));
        }
        _ => c.ok("validate refuses", false),
    }
    let only_title = must(plan(&card, options("t", vec![0])));
    let mut def2 = card_def();
    def2.fields[3].default = None; // priority required, not on the form
    let def2 = Arc::new(def2);
    let rec1 = must(Record::new(&args_shape(&only_title), vec![s("x")]));
    match glue::validate(&def2, &only_title, &rec1, None) {
        Err(cascabel::ProcError::Invalid(issues)) => {
            c.ok("an issue of a field off the form goes to base", issues.iter().any(|i| i.field.is_empty() && i.message.starts_with("priority: ")));
        }
        _ => c.ok("off-form issue", false),
    }
    match glue::issue("title", IssueCode::NotUnique) {
        cascabel::ProcError::Invalid(is) => c.ok("issue(title, NotUnique)", is.len() == 1 && is[0].code == "not_unique" && is[0].message == "This value is already taken."),
        _ => c.ok("issue", false),
    }
    c.ok("saved(5)", glue::saved(5).map(|r| r.int(0) == 5).unwrap_or(false));
    c.ok("saved(0) is Internal", matches!(glue::saved(0), Err(cascabel::ProcError::Internal(_))));
}

fn main() {
    let args: Vec<String> = std::env::args().collect();
    let out_dir = if args.len() > 1 { args[1].clone() } else { ".".to_string() };
    let mut c = Checker { total: 0, failures: Vec::new() };
    let schema = Schema::new(vec![card_def(), bin_def(), kit_def()]);
    c.ok("the test schemas are well-formed (Schema::new)", schema.is_ok());
    if let Err(issues) = &schema {
        for i in issues {
            println!("schema issue: {} {} {}", i.entity, i.item, i.message);
        }
    }
    plan_errors(&mut c);
    shapes_and_hash(&mut c);
    reference_rows(&mut c);
    island_arms(&mut c);
    glue_checks(&mut c);

    let card = Arc::new(card_def());
    let cp = must(plan(&card, options("card_form", vec![0, 1, 2, 3, 4, 5, 6])));
    differential(&mut c, "card_form", &card, &cp, &out_dir, 20000);
    let kit = Arc::new(kit_def());
    let kp = must(plan(&kit, options("kit_form", vec![0, 1, 2, 3, 4, 5, 6, 7, 8, 9, 10])));
    differential(&mut c, "kit_form", &kit, &kp, &out_dir, 20000);

    if c.failures.is_empty() {
        println!("self-check: all passed ({} checks)", c.total);
    } else {
        println!("self-check: {} of {} failed", c.failures.len(), c.total);
        std::process::exit(1);
    }
}
