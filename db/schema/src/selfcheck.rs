//! db_schema's self-check: checks with expected values (DESIGN 8, "Minimum self-check coverage").
//! Rust dialect. `self_check()` returns one line per FAILED check; `self_check_run()` also
//! returns how many checks ran, for the result line of `check/src/main.rs`.

use std::sync::Arc;

use crate::changeset::Changeset;
use crate::check::{check_eval, check_holds, conforms, field_conforms, Check, CmpOp, Operand};
use crate::def::*;
use crate::example::*;
use crate::form::{form_fields, parse_field, row_to_form, show_field, InputKind};
use crate::json::{parse_object, row_to_json, valid_from_json, JsonValue, MAX_JSON_BYTES, MAX_JSON_KEYS};
use crate::row::{row_check, row_eq, Issue, IssueCode, Row, Target};
use crate::value::*;

struct Checker {
    total: usize,
    failures: Vec<String>,
}

impl Checker {
    fn ok(&mut self, name: &str, cond: bool) {
        self.total += 1;
        if !cond {
            self.failures.push(name.to_string());
        }
    }
    fn eq_str(&mut self, name: &str, got: &str, want: &str) {
        self.total += 1;
        if got != want {
            self.failures.push(format!("{name}: got {got:?}, want {want:?}"));
        }
    }
}

pub fn self_check() -> Vec<String> {
    self_check_run().1
}

pub fn self_check_run() -> (usize, Vec<String>) {
    let mut c = Checker { total: 0, failures: Vec::new() };
    values(&mut c);
    wellformed(&mut c);
    field_table(&mut c);
    three_valued(&mut c);
    rows(&mut c);
    changesets(&mut c);
    forms(&mut c);
    json(&mut c);
    encoding(&mut c);
    accessors(&mut c);
    concurrency(&mut c);
    (c.total, c.failures)
}

// ---- helpers --------------------------------------------------------------------------------

fn t(s: &str) -> Value {
    Value::Text(s.to_string())
}

fn fd(name: &str, ty: FieldType, nullable: bool) -> FieldDef {
    FieldDef { name: name.to_string(), ty, nullable, default: None }
}

fn ent(name: &str, fields: Vec<FieldDef>) -> EntityDef {
    EntityDef { name: name.to_string(), fields, uniques: Vec::new(), checks: Vec::new() }
}

fn note_def() -> Arc<EntityDef> {
    schema().entity(NOTE).unwrap().clone()
}

/// A valid note's values: title, body, priority, pinned, status, created, due, author.
fn note_values(title: &str, due: Value) -> Vec<Value> {
    vec![t(title), t(""), Value::Int(3), Value::Int(0), t("draft"), Value::Int(10), due, Value::Null]
}

fn has(issues: &[Issue], target: Target, code: IssueCode) -> bool {
    issues.iter().any(|i| i.target == target && i.code == code)
}

fn rejects(entities: Vec<EntityDef>, needle: &str) -> bool {
    match Schema::new(entities) {
        Ok(_) => false,
        Err(issues) => issues.iter().any(|i| i.message.contains(needle)),
    }
}

fn show(v: &Value) -> String {
    match v {
        Value::Null => "Null".into(),
        Value::Int(i) => format!("Int({i})"),
        Value::Real(x) => format!("Real({x})"),
        Value::Text(s) => format!("Text({s:?})"),
        Value::Blob(b) => format!("Blob({})", hex_text(b)),
    }
}

// ---- values ---------------------------------------------------------------------------------

fn values(c: &mut Checker) {
    c.ok("value_eq null", value_eq(&Value::Null, &Value::Null));
    c.ok("value_eq int", value_eq(&Value::Int(4), &Value::Int(4)) && !value_eq(&Value::Int(4), &Value::Int(5)));
    c.ok("value_eq nan by bits", value_eq(&Value::Real(f64::NAN), &Value::Real(f64::NAN)));
    c.ok("value_eq +0 -0 differ", !value_eq(&Value::Real(0.0), &Value::Real(-0.0)));
    c.ok("value_eq class", !value_eq(&Value::Int(1), &t("1")) && !value_eq(&Value::Null, &Value::Int(0)));
    c.ok("values_eq len", !values_eq(&[Value::Null], &[]));
    c.ok("value_type", value_type(&Value::Null).is_none() && value_type(&Value::Blob(vec![])) == Some(ColumnType::Blob));
    for v in [0i64, 1, -1, 9, 10, -10, 1234567, i64::MAX, i64::MIN, MIN_INT] {
        let s = int_text(v);
        c.ok(&format!("int round trip {v}"), parse_int(s.as_bytes()) == Ok(v) && s == v.to_string());
    }
    c.ok("parse_int overflow +", parse_int(b"9223372036854775808") == Err(IntError::TooLarge));
    c.ok("parse_int overflow -", parse_int(b"-9223372036854775809") == Err(IntError::TooSmall));
    c.ok("parse_int huge", parse_int(b"99999999999999999999999") == Err(IntError::TooLarge));
    c.ok("parse_int bad", parse_int(b"") == Err(IntError::Malformed) && parse_int(b"-") == Err(IntError::Malformed) && parse_int(b"1a") == Err(IntError::Malformed) && parse_int(b"+1") == Err(IntError::Malformed));
    c.eq_str("hex", &hex_text(&[0, 15, 16, 255]), "000f10ff");
    c.ok("hex round trip", parse_hex(b"000f10ff") == Some(vec![0, 15, 16, 255]));
    c.ok("hex rejects upper/odd/bad", parse_hex(b"0F").is_none() && parse_hex(b"abc").is_none() && parse_hex(b"zz").is_none());
    c.ok("hex empty", parse_hex(b"") == Some(vec![]));
    // Regression (found by proof): usize_text printed u64::MAX for every usize >= 2^63.
    c.eq_str("usize_text 2^63", &usize_text(9223372036854775808), "9223372036854775808");
    c.eq_str("usize_text max", &usize_text(usize::MAX), "18446744073709551615");
    c.eq_str("usize_text 0", &usize_text(0), "0");
}

// ---- well-formedness ------------------------------------------------------------------------

fn wellformed(c: &mut Checker) {
    let s = schema();
    c.ok("example schema has 3 entities", s.len() == 3);
    c.ok("example find", s.find("note") == Some(NOTE) && s.find("nope").is_none());
    c.ok("example ref_target", s.ref_target(NOTE_TAG, NOTE_TAG_NOTE) == Some(NOTE) && s.ref_target(NOTE_TAG, NOTE_TAG_TAG) == Some(TAG) && s.ref_target(NOTE, NOTE_TITLE).is_none() && s.ref_target(9, 0).is_none());
    c.ok("example ok via new", Schema::new(entities()).is_ok());
    c.ok("empty schema", Schema::empty().len() == 0 && Schema::new(vec![]).is_ok());

    c.ok("is_identifier", is_identifier("a") && is_identifier("note_tag2") && !is_identifier("") && !is_identifier("2a") && !is_identifier("A") && !is_identifier("a-b") && !is_identifier("_a") && !is_identifier("a\"b"));
    c.ok("is_identifier 48/49", is_identifier(&"a".repeat(48)) && !is_identifier(&"a".repeat(49)));
    c.ok("is_safe_text", is_safe_text("") && is_safe_text("Hello World_1.2-3") && !is_safe_text("it's") && !is_safe_text("a\nb") && !is_safe_text("é"));

    let d = note_def();
    c.eq_str("field_check_name", &field_check_name(&d, NOTE_TITLE), "cf_note_title");
    c.eq_str("entity_check_name", &entity_check_name(&d, 0), "ck_note_due_after_created");
    c.eq_str("unique_index_name", &unique_index_name(&d, 0), "uq_note_title");
    c.eq_str("ref_index_name", &ref_index_name(&s.entity(NOTE_TAG).unwrap(), 0), "ix_note_tag_note");
    c.eq_str("name out of range", &field_check_name(&d, 99), "");
    c.ok("column_type", column_type(&FieldType::Bool) == ColumnType::Integer && column_type(&FieldType::Enum { names: vec![] }) == ColumnType::Text);
    c.ok("field_index", field_index(&d, "due_day") == Some(NOTE_DUE_DAY) && field_index(&d, "id").is_none());

    let int = |min, max| FieldType::Int { min, max };
    let one = |f: FieldDef| vec![ent("e", vec![f])];
    c.ok("reject bad entity name", rejects(vec![ent("Bad", vec![fd("a", FieldType::Bool, false)])], "entity name is not an identifier"));
    c.ok("reject sqlite_ prefix", rejects(vec![ent("sqlite_x", vec![fd("a", FieldType::Bool, false)])], "reserved prefix"));
    c.ok("reject dup entity", rejects(vec![ent("e", vec![fd("a", FieldType::Bool, false)]), ent("e", vec![fd("a", FieldType::Bool, false)])], "entity names repeat"));
    c.ok("reject no fields", rejects(vec![ent("e", vec![])], "1..=64 fields"));
    let many: Vec<FieldDef> = (0..65).map(|i| fd(&format!("f{i}"), FieldType::Bool, false)).collect();
    c.ok("reject 65 fields", rejects(vec![ent("e", many)], "1..=64 fields"));
    let sixty_four: Vec<FieldDef> = (0..64).map(|i| fd(&format!("f{i}"), FieldType::Bool, false)).collect();
    c.ok("accept 64 fields", Schema::new(vec![ent("e", sixty_four)]).is_ok());
    c.ok("reject field id", rejects(one(fd("id", FieldType::Bool, false)), "named id"));
    c.ok("reject dup field", rejects(vec![ent("e", vec![fd("a", FieldType::Bool, false), fd("a", FieldType::Bool, false)])], "field names repeat"));
    c.ok("reject int min > max", rejects(one(fd("a", int(5, 4), false)), "min is above max"));
    c.ok("reject i64::MIN", rejects(one(fd("a", int(i64::MIN, 0), false)), "below MIN_INT"));
    c.ok("accept MIN_INT", Schema::new(one(fd("a", int(MIN_INT, i64::MAX), false))).is_ok());
    c.ok("reject text min > max", rejects(one(fd("a", FieldType::Text { min_len: 3, max_len: 2 }, false)), "min_len is above max_len"));
    c.ok("reject empty enum", rejects(one(fd("a", FieldType::Enum { names: vec![] }, false)), "1..=64 names"));
    c.ok("reject dup enum", rejects(one(fd("a", FieldType::Enum { names: vec!["x".into(), "x".into()] }, false)), "Enum names repeat"));
    c.ok("reject bad enum name", rejects(one(fd("a", FieldType::Enum { names: vec!["X y".into()] }, false)), "Enum name is not an identifier"));
    c.ok("reject dangling ref", rejects(one(fd("a", FieldType::Ref { entity: "zz".into(), on_delete: OnDelete::Restrict }, false)), "names no entity"));
    c.ok("accept self ref", Schema::new(one(fd("a", FieldType::Ref { entity: "e".into(), on_delete: OnDelete::SetNull }, true))).is_ok());
    c.ok("reject setnull non-null", rejects(one(fd("a", FieldType::Ref { entity: "e".into(), on_delete: OnDelete::SetNull }, false)), "SetNull requires"));
    let with_default = |ty, v| FieldDef { name: "a".into(), ty, nullable: true, default: Some(v) };
    c.ok("reject null default", rejects(one(with_default(int(0, 9), Value::Null)), "may not be Null"));
    c.ok("reject real default", rejects(one(with_default(FieldType::Real, Value::Real(1.0))), "may not be Null, Real or Blob"));
    c.ok("reject blob default", rejects(one(with_default(FieldType::Blob { max_len: 4 }, Value::Blob(vec![1]))), "may not be Null, Real or Blob"));
    c.ok("reject default out of range", rejects(one(with_default(int(0, 9), Value::Int(10))), "does not conform"));
    c.ok("reject unsafe text default", rejects(one(with_default(FieldType::Text { min_len: 0, max_len: 9 }, t("it's"))), "not safe text"));
    c.ok("reject enum default not in enum", rejects(one(with_default(FieldType::Enum { names: vec!["x".into()] }, t("y"))), "does not conform"));
    let mut u = ent("e", vec![fd("a", int(0, 9), false), fd("b", int(0, 9), true), fd("r", FieldType::Real, false)]);
    u.uniques = vec![UniqueDef { name: "u".into(), fields: vec![] }];
    c.ok("reject empty unique", rejects(vec![u.clone()], "1..=8 fields"));
    u.uniques = vec![UniqueDef { name: "u".into(), fields: vec![0, 0] }];
    c.ok("reject repeated unique field", rejects(vec![u.clone()], "names a field twice"));
    u.uniques = vec![UniqueDef { name: "u".into(), fields: vec![1] }];
    c.ok("reject nullable unique", rejects(vec![u.clone()], "may not be nullable"));
    u.uniques = vec![UniqueDef { name: "u".into(), fields: vec![2] }];
    c.ok("reject real unique", rejects(vec![u.clone()], "may not be Real or Blob"));
    u.uniques = vec![UniqueDef { name: "u".into(), fields: vec![7] }];
    c.ok("reject unique out of range", rejects(vec![u.clone()], "out of range"));
    u.uniques = vec![UniqueDef { name: "u".into(), fields: vec![0] }, UniqueDef { name: "u".into(), fields: vec![0] }];
    c.ok("reject dup unique names", rejects(vec![u.clone()], "unique names repeat"));
    u.uniques = vec![];
    let named = |check| NamedCheck { name: "k".into(), check };
    u.checks = vec![named(Check::Cmp { left: Operand::Field(2), op: CmpOp::Eq, right: Operand::Int(0) })];
    c.ok("reject check on Real", rejects(vec![u.clone()], "Field operand"));
    u.checks = vec![named(Check::Cmp { left: Operand::Len(0), op: CmpOp::Eq, right: Operand::Int(0) })];
    c.ok("reject Len on Int", rejects(vec![u.clone()], "Len operand"));
    u.checks = vec![named(Check::IsNull(9))];
    c.ok("reject IsNull out of range", rejects(vec![u.clone()], "out of range"));
    u.checks = vec![named(Check::Cmp { left: Operand::Field(0), op: CmpOp::Eq, right: Operand::Int(i64::MIN) })];
    c.ok("reject check literal i64::MIN", rejects(vec![u.clone()], "below MIN_INT"));
    let mut deep = Check::IsNull(0);
    for _ in 0..7 {
        deep = Check::Not(Box::new(deep));
    }
    u.checks = vec![named(deep.clone())];
    c.ok("accept depth 8", Schema::new(vec![u.clone()]).is_ok());
    u.checks = vec![named(Check::Not(Box::new(deep)))];
    c.ok("reject depth 9", rejects(vec![u.clone()], "deeper than 8"));
    u.checks = (0..65).map(|i| NamedCheck { name: format!("k{i}"), check: Check::IsNull(0) }).collect();
    c.ok("reject 65 checks", rejects(vec![u.clone()], "more than 64 checks"));
    u.checks = vec![];
    u.uniques = (0..65).map(|i| UniqueDef { name: format!("u{i}"), fields: vec![0] }).collect();
    c.ok("reject 65 uniques", rejects(vec![u.clone()], "more than 64 uniques"));
    u.uniques = vec![];
    // Index names share SQLite's namespace with tables.
    let mut a = ent("a_b", vec![fd("c", int(0, 1), false)]);
    a.uniques = vec![UniqueDef { name: "c".into(), fields: vec![0] }];
    let mut b = ent("a", vec![fd("b_c", int(0, 1), false)]);
    b.uniques = vec![UniqueDef { name: "b_c".into(), fields: vec![0] }];
    c.ok("reject colliding index names", rejects(vec![a, b], "collide"));
    // Every violation is reported, not just the first.
    match Schema::new(vec![ent("Bad", vec![fd("id", int(3, 2), false)])]) {
        Ok(_) => c.ok("reports all issues", false),
        Err(issues) => c.ok("reports all issues", issues.len() >= 3),
    }
}

// ---- table 4.3 ------------------------------------------------------------------------------

fn field_table(c: &mut Checker) {
    let cases: Vec<(&str, FieldDef, Vec<(Value, bool)>)> = vec![
        ("int", fd("a", FieldType::Int { min: -5, max: 5 }, false), vec![(Value::Int(-5), true), (Value::Int(5), true), (Value::Int(-6), false), (Value::Int(6), false), (Value::Null, false), (t("1"), false), (Value::Real(1.0), false)]),
        ("int full range", fd("a", FieldType::Int { min: MIN_INT, max: i64::MAX }, false), vec![(Value::Int(MIN_INT), true), (Value::Int(i64::MAX), true), (Value::Int(i64::MIN), false)]),
        ("bool", fd("a", FieldType::Bool, false), vec![(Value::Int(0), true), (Value::Int(1), true), (Value::Int(2), false), (Value::Int(-1), false), (t("true"), false)]),
        ("real", fd("a", FieldType::Real, false), vec![(Value::Real(1.5), true), (Value::Real(f64::INFINITY), true), (Value::Real(f64::NAN), false), (Value::Int(1), false)]),
        ("text", fd("a", FieldType::Text { min_len: 2, max_len: 4 }, false), vec![(t("ab"), true), (t("abcd"), true), (t("a"), false), (t("abcde"), false), (t("éé"), true), (t("ééé"), false), (Value::Blob(vec![1, 2]), false)]),
        ("blob", fd("a", FieldType::Blob { max_len: 2 }, false), vec![(Value::Blob(vec![]), true), (Value::Blob(vec![1, 2]), true), (Value::Blob(vec![1, 2, 3]), false), (t("ab"), false)]),
        ("enum", fd("a", FieldType::Enum { names: vec!["x".into(), "yy".into()] }, false), vec![(t("x"), true), (t("yy"), true), (t("y"), false), (t("X"), false), (Value::Int(0), false)]),
        ("ref", fd("a", FieldType::Ref { entity: "e".into(), on_delete: OnDelete::Restrict }, false), vec![(Value::Int(1), true), (Value::Int(i64::MAX), true), (Value::Int(0), false), (Value::Int(-1), false)]),
        ("nullable", fd("a", FieldType::Int { min: 0, max: 1 }, true), vec![(Value::Null, true), (Value::Int(2), false)]),
    ];
    for (name, field, samples) in cases {
        for (v, want) in samples {
            c.ok(&format!("table 4.3 {name} {}", show(&v)), field_conforms(&field, &v) == want);
        }
    }
    let f = fd("a", FieldType::Int { min: 0, max: 9 }, false);
    c.ok("issue codes int", field_issue_is(&f, Value::Int(-1), IssueCode::TooSmall) && field_issue_is(&f, Value::Int(10), IssueCode::TooLarge) && field_issue_is(&f, Value::Null, IssueCode::Required) && field_issue_is(&f, t("x"), IssueCode::WrongType));
    let f = fd("a", FieldType::Text { min_len: 1, max_len: 2 }, false);
    c.ok("issue codes text", field_issue_is(&f, t(""), IssueCode::TooShort) && field_issue_is(&f, t("abc"), IssueCode::TooLong));
    c.ok("issue code enum", field_issue_is(&fd("a", FieldType::Enum { names: vec!["x".into()] }, false), t("y"), IssueCode::NotInEnum));
    c.ok("issue code nan", field_issue_is(&fd("a", FieldType::Real, false), Value::Real(f64::NAN), IssueCode::NotANumber));
}

fn field_issue_is(f: &FieldDef, v: Value, code: IssueCode) -> bool {
    crate::check::field_issue(f, &v) == Some(code)
}

// ---- three-valued checks --------------------------------------------------------------------

fn three_valued(c: &mut Checker) {
    let d = note_def();
    let due = &d.checks[0].check;
    c.ok("due null is unknown", check_eval(due, &note_values("a", Value::Null)).is_none());
    c.ok("due null holds", check_holds(due, &note_values("a", Value::Null)));
    c.ok("due equal holds", check_eval(due, &note_values("a", Value::Int(10))) == Some(true));
    c.ok("due before created fails", check_eval(due, &note_values("a", Value::Int(9))) == Some(false) && !check_holds(due, &note_values("a", Value::Int(9))));
    c.ok("conforms with null due", conforms(&d, &note_values("a", Value::Null)));
    c.ok("not conforms early due", !conforms(&d, &note_values("a", Value::Int(1))));
    c.ok("not conforms short", !conforms(&d, &note_values("a", Value::Null)[..7]));

    let vals = vec![Value::Int(1), Value::Null, t("abc")];
    let cmp = |l, op, r| Check::Cmp { left: l, op, right: r };
    let tru = cmp(Operand::Int(1), CmpOp::Eq, Operand::Int(1));
    let fal = cmp(Operand::Int(1), CmpOp::Ne, Operand::Int(1));
    let unk = cmp(Operand::Field(1), CmpOp::Eq, Operand::Int(1));
    let not = |x: &Check| Check::Not(Box::new(x.clone()));
    c.ok("and empty true", check_eval(&Check::And(vec![]), &vals) == Some(true));
    c.ok("or empty false", check_eval(&Check::Or(vec![]), &vals) == Some(false));
    c.ok("and false wins", check_eval(&Check::And(vec![unk.clone(), fal.clone()]), &vals) == Some(false));
    c.ok("and unknown", check_eval(&Check::And(vec![tru.clone(), unk.clone()]), &vals).is_none());
    c.ok("or true wins", check_eval(&Check::Or(vec![unk.clone(), tru.clone()]), &vals) == Some(true));
    c.ok("or unknown", check_eval(&Check::Or(vec![fal.clone(), unk.clone()]), &vals).is_none());
    c.ok("not keeps unknown", check_eval(&not(&unk), &vals).is_none());
    c.ok("not flips", check_eval(&not(&tru), &vals) == Some(false));
    c.ok("isnull never unknown", check_eval(&Check::IsNull(1), &vals) == Some(true) && check_eval(&Check::IsNull(0), &vals) == Some(false));
    c.ok("len bytes", check_eval(&cmp(Operand::Len(2), CmpOp::Eq, Operand::Int(3)), &vals) == Some(true));
    c.ok("len of null unknown", check_eval(&cmp(Operand::Len(1), CmpOp::Eq, Operand::Int(0)), &vals).is_none());
    for (op, want) in [(CmpOp::Eq, false), (CmpOp::Ne, true), (CmpOp::Lt, true), (CmpOp::Le, true), (CmpOp::Gt, false), (CmpOp::Ge, false)] {
        c.ok("cmp ops", check_eval(&cmp(Operand::Int(1), op, Operand::Int(2)), &vals) == Some(want));
    }
}

// ---- rows -----------------------------------------------------------------------------------

fn rows(c: &mut Checker) {
    let d = note_def();
    let r = row_check(&d, 7, note_values("hello", Value::Int(12)));
    c.ok("row_check ok", r.is_ok());
    let r = r.ok().unwrap();
    c.ok("row fields", r.id() == 7 && r.text(NOTE_TITLE) == "hello" && r.int(NOTE_PRIORITY) == 3 && !r.boolean(NOTE_PINNED) && r.opt_int(NOTE_DUE_DAY) == Some(12) && r.opt_blob(NOTE_AUTHOR).is_none() && r.is_null(NOTE_AUTHOR));
    c.ok("row mismatched reads are neutral", r.text(NOTE_PRIORITY) == "" && r.int(NOTE_TITLE) == 0 && r.blob(NOTE_TITLE).is_empty() && r.real(NOTE_TITLE) == 0.0 && !r.boolean(NOTE_PRIORITY) && r.text(99) == "" && r.opt_text(NOTE_AUTHOR).is_none());
    c.ok("row_eq", row_eq(&r, &r.clone()) && !row_eq(&r, &row_check(&d, 8, note_values("hello", Value::Int(12))).ok().unwrap()));
    match row_check(&d, 0, note_values("hello", Value::Null)) {
        Ok(_) => c.ok("row_check id 0", false),
        Err(i) => c.ok("row_check id 0", has(&i, Target::Base, IssueCode::TooSmall)),
    }
    match row_check(&d, 1, note_values("", Value::Int(1))) {
        Ok(_) => c.ok("row_check reports all", false),
        Err(i) => c.ok("row_check reports all", has(&i, Target::Field(NOTE_TITLE), IssueCode::TooShort) && i.iter().any(|x| x.code == IssueCode::CheckFailed && x.detail == "due_after_created")),
    }
    match row_check(&d, 1, vec![t("x")]) {
        Ok(_) => c.ok("row_check short", false),
        Err(i) => c.ok("row_check short", has(&i, Target::Base, IssueCode::Malformed)),
    }
}

// ---- changesets -----------------------------------------------------------------------------

fn changesets(c: &mut Checker) {
    let d = note_def();
    // Insert with defaults.
    let mut cs = Changeset::for_insert(&d);
    cs.put(NOTE_TITLE, t("first"));
    cs.put(NOTE_CREATED_DAY, Value::Int(100));
    match cs.validate() {
        Ok(v) => c.ok("insert defaults", v.id().is_none() && values_eq(v.values(), &[t("first"), t(""), Value::Int(3), Value::Int(0), t("draft"), Value::Int(100), Value::Null, Value::Null]) && v.def().name == "note"),
        Err(_) => c.ok("insert defaults", false),
    }
    // Missing required, out of range, check failure: all reported.
    let mut cs = Changeset::for_insert(&d);
    cs.put(NOTE_PRIORITY, Value::Int(9));
    cs.put(NOTE_CREATED_DAY, Value::Int(5));
    cs.put(NOTE_DUE_DAY, Value::Int(4));
    cs.put(42, Value::Int(1));
    match cs.validate() {
        Ok(_) => c.ok("insert issues", false),
        Err(i) => {
            c.ok("insert issue title required", has(&i, Target::Field(NOTE_TITLE), IssueCode::Required));
            c.ok("insert issue priority", has(&i, Target::Field(NOTE_PRIORITY), IssueCode::TooLarge));
            c.ok("insert issue check", i.iter().any(|x| x.code == IssueCode::CheckFailed && x.detail == "due_after_created"));
            c.ok("insert issue unknown field", has(&i, Target::Field(42), IssueCode::UnknownField));
        }
    }
    // Update keeps the base row.
    let row = row_check(&d, 5, note_values("orig", Value::Null)).ok().unwrap();
    let mut cs = Changeset::for_update(&row);
    cs.put(NOTE_PINNED, Value::Int(1));
    match cs.validate() {
        Ok(v) => c.ok("update", v.id() == Some(5) && values_eq(v.values(), &[t("orig"), t(""), Value::Int(3), Value::Int(1), t("draft"), Value::Int(10), Value::Null, Value::Null])),
        Err(_) => c.ok("update", false),
    }
    // cast_form: allowed, not allowed, unknown, parse failure, duplicate.
    let pairs: Vec<(String, String)> = [("title", "from form"), ("priority", "4"), ("pinned", "on"), ("created_day", "7"), ("due_day", ""), ("author", "00ff")]
        .iter().map(|(a, b)| (a.to_string(), b.to_string())).collect();
    let all: Vec<usize> = (0..8).collect();
    let mut cs = Changeset::for_insert(&d);
    cs.cast_form(&pairs, &all);
    match cs.validate() {
        Ok(v) => c.ok("cast_form ok", values_eq(v.values(), &[t("from form"), t(""), Value::Int(4), Value::Int(1), t("draft"), Value::Int(7), Value::Null, Value::Blob(vec![0, 255])])),
        Err(_) => c.ok("cast_form ok", false),
    }
    let mut cs = Changeset::for_insert(&d);
    cs.cast_form(&pairs, &[NOTE_TITLE, NOTE_CREATED_DAY]);
    c.ok("cast_form not allowed", has(cs.issues(), Target::Field(NOTE_PRIORITY), IssueCode::NotAllowed) && has(cs.issues(), Target::Field(NOTE_AUTHOR), IssueCode::NotAllowed));
    let bad: Vec<(String, String)> = [("title", "x"), ("nope", "1"), ("priority", "abc"), ("title", "y")].iter().map(|(a, b)| (a.to_string(), b.to_string())).collect();
    let mut cs = Changeset::for_insert(&d);
    cs.cast_form(&bad, &all);
    c.ok("cast_form unknown", cs.issues().iter().any(|i| i.target == Target::Base && i.code == IssueCode::UnknownField && i.detail == "nope"));
    c.ok("cast_form parse", has(cs.issues(), Target::Field(NOTE_PRIORITY), IssueCode::WrongType));
    c.ok("cast_form duplicate", has(cs.issues(), Target::Field(NOTE_TITLE), IssueCode::Duplicate));
    match cs.validate() {
        Ok(_) => c.ok("cast_form issues kept", false),
        Err(i) => c.ok("cast_form issues kept, not doubled", i.iter().filter(|x| x.target == Target::Field(NOTE_PRIORITY)).count() == 1 && has(&i, Target::Field(NOTE_CREATED_DAY), IssueCode::Required)),
    }
}

// ---- forms ----------------------------------------------------------------------------------

fn forms(c: &mut Checker) {
    let d = note_def();
    let ff = form_fields(&d);
    c.ok("form_fields", ff.len() == 8 && ff[NOTE_TITLE].kind == InputKind::Text && ff[NOTE_TITLE].min == Some(1) && ff[NOTE_TITLE].max == Some(120) && ff[NOTE_TITLE].required && ff[NOTE_PINNED].kind == InputKind::Checkbox && ff[NOTE_STATUS].options.len() == 3 && ff[NOTE_AUTHOR].kind == InputKind::Hex && !ff[NOTE_AUTHOR].required && ff[NOTE_PRIORITY].kind == InputKind::Number && ff[NOTE_PRIORITY].max == Some(5));
    let f = |ty, nullable| fd("a", ty, nullable);
    let int = f(FieldType::Int { min: MIN_INT, max: i64::MAX }, false);
    c.ok("parse int", matches!(parse_field(&int, "-42"), Ok(Value::Int(-42))) && matches!(parse_field(&int, "007"), Ok(Value::Int(7))));
    c.ok("parse int errors", parse_field(&int, "4.2") .err() == Some(IssueCode::WrongType) && parse_field(&int, "") .err() == Some(IssueCode::Required) && parse_field(&int, "9223372036854775808") .err() == Some(IssueCode::TooLarge) && parse_field(&int, "-9223372036854775809") .err() == Some(IssueCode::TooSmall));
    let b = f(FieldType::Bool, false);
    c.ok("parse bool", ["true", "on", "1"].iter().all(|s| matches!(parse_field(&b, s), Ok(Value::Int(1)))) && ["false", "off", "0"].iter().all(|s| matches!(parse_field(&b, s), Ok(Value::Int(0)))) && parse_field(&b, "yes") .err() == Some(IssueCode::WrongType));
    c.ok("parse real unsupported", parse_field(&f(FieldType::Real, true), "1.0") .err() == Some(IssueCode::Unsupported));
    c.ok("parse blob", matches!(parse_field(&f(FieldType::Blob { max_len: 9 }, false), "0aff"), Ok(Value::Blob(ref v)) if v == &vec![10, 255]) && parse_field(&f(FieldType::Blob { max_len: 9 }, false), "0AFF") .err() == Some(IssueCode::Malformed));
    c.ok("parse nullable empty", matches!(parse_field(&f(FieldType::Int { min: 0, max: 1 }, true), ""), Ok(Value::Null)));
    // Regression (found by proof of S5): "" in a non-null Blob field was Required, so an empty
    // blob did not survive show_field then parse_field.
    c.ok("parse non-null blob empty", matches!(parse_field(&f(FieldType::Blob { max_len: 9 }, false), ""), Ok(Value::Blob(ref v)) if v.is_empty()));
    c.ok("parse non-null text empty", matches!(parse_field(&f(FieldType::Text { min_len: 0, max_len: 1 }, false), ""), Ok(Value::Text(ref s)) if s.is_empty()));
    // S5 on samples: parse(show(v)) == v for conforming non-Real values.
    let samples: Vec<(FieldDef, Value)> = vec![
        (int.clone(), Value::Int(i64::MAX)), (int.clone(), Value::Int(MIN_INT)), (int.clone(), Value::Int(0)),
        (b.clone(), Value::Int(1)), (b.clone(), Value::Int(0)),
        (f(FieldType::Text { min_len: 0, max_len: 99 }, false), t("")), (f(FieldType::Text { min_len: 0, max_len: 99 }, true), t("x y")),
        (f(FieldType::Blob { max_len: 9 }, true), Value::Blob(vec![])), (f(FieldType::Blob { max_len: 9 }, false), Value::Blob(vec![0, 1, 254])), (f(FieldType::Blob { max_len: 9 }, false), Value::Blob(vec![])),
        (f(FieldType::Enum { names: vec!["x".into()] }, false), t("x")),
        (f(FieldType::Ref { entity: "e".into(), on_delete: OnDelete::Cascade }, true), Value::Int(3)),
        (f(FieldType::Int { min: 0, max: 1 }, true), Value::Null),
    ];
    for (field, v) in &samples {
        // Nullable empty Blob shows as "", which parses as Null: the same exception as Text.
        let exception = field.nullable && matches!(v, Value::Blob(b) if b.is_empty());
        let back = parse_field(field, &show_field(field, v));
        let good = match back {
            Ok(w) => value_eq(&w, v),
            Err(_) => false,
        };
        c.ok(&format!("S5 {}", show(v)), good != exception);
    }
    c.eq_str("show bool", &show_field(&b, &Value::Int(1)), "true");
    c.eq_str("show blob", &show_field(&f(FieldType::Blob { max_len: 9 }, false), &Value::Blob(vec![171])), "ab");
    let row = row_check(&d, 3, note_values("t", Value::Int(11))).ok().unwrap();
    let form = row_to_form(&row);
    c.ok("row_to_form", form.len() == 8 && form[NOTE_PINNED] == ("pinned".to_string(), "false".to_string()) && form[NOTE_DUE_DAY].1 == "11");
    let mut cs = Changeset::for_insert(&d);
    cs.cast_form(&form, &(0..8).collect::<Vec<_>>());
    match cs.validate() {
        Ok(v) => c.ok("form round trip", values_eq(v.values(), row.values())),
        Err(_) => c.ok("form round trip", false),
    }
}

// ---- JSON -----------------------------------------------------------------------------------

fn json_issue(def: &Arc<EntityDef>, text: &[u8]) -> Option<IssueCode> {
    match valid_from_json(def, text) {
        Ok(_) => None,
        Err(i) => i.first().map(|x| x.code),
    }
}

fn json(c: &mut Checker) {
    let d = note_def();
    let row = row_check(&d, 7, vec![t("Q\"uo\\te\n\u{1}é"), t(""), Value::Int(2), Value::Int(1), t("published"), Value::Int(3), Value::Null, Value::Blob(vec![1, 171])]).ok().unwrap();
    let mut out = Vec::new();
    row_to_json(&row, &mut out);
    let text = String::from_utf8(out.clone()).unwrap();
    c.eq_str("row_to_json", &text, "{\"id\":7,\"title\":\"Q\\\"uo\\\\te\\u000a\\u0001é\",\"body\":\"\",\"priority\":2,\"pinned\":true,\"status\":\"published\",\"created_day\":3,\"due_day\":null,\"author\":\"01ab\"}");
    match valid_from_json(&d, &out) {
        Ok(v) => c.ok("json round trip (S6)", values_eq(v.values(), row.values()) && v.id().is_none()),
        Err(i) => c.ok(&format!("json round trip (S6): {:?}", i.iter().map(|x| x.code as u8).collect::<Vec<_>>()), false),
    }
    // Shape and value checks.
    let ok = br#" { "title" : "a" , "created_day" : 0 , "due_day": null, "pinned": false, "author": "ff" } "#;
    c.ok("json whitespace ok", valid_from_json(&d, ok).is_ok());
    c.ok("json escapes", matches!(parse_object(br#"{"a":"\"\\\/\b\f\n\r\t\u0041\u00e9\ud83d\ude00"}"#), Ok(ref m) if m[0].1 == JsonValue::Str("\"\\/\u{8}\u{c}\n\r\tAé😀".into())));
    c.ok("json empty object", matches!(parse_object(b"{}"), Ok(ref m) if m.is_empty()));
    c.ok("json i64 bounds", matches!(parse_object(b"{\"a\":-9223372036854775808,\"b\":9223372036854775807}"), Ok(ref m) if m[0].1 == JsonValue::Int(i64::MIN) && m[1].1 == JsonValue::Int(i64::MAX)));
    let malformed: Vec<(&str, &[u8])> = vec![
        ("nested object", br#"{"a":{}}"#), ("nested array", br#"{"a":[1]}"#), ("top array", b"[]"),
        ("fraction", br#"{"a":1.5}"#), ("exponent", br#"{"a":1e3}"#), ("exponent upper", br#"{"a":1E3}"#),
        ("overflow", br#"{"a":9223372036854775808}"#), ("underflow", br#"{"a":-9223372036854775809}"#),
        ("leading zero", br#"{"a":01}"#), ("bare minus", br#"{"a":-}"#), ("plus", br#"{"a":+1}"#),
        ("bad escape", br#"{"a":"\x"}"#), ("short unicode", br#"{"a":"\u12"}"#),
        ("lone high", br#"{"a":"\ud83d"}"#), ("lone high then text", br#"{"a":"\ud83dx"}"#),
        ("high then non-low", br#"{"a":"\ud83d\u0041"}"#), ("lone low", br#"{"a":"\ude00"}"#),
        ("raw control", b"{\"a\":\"x\x01\"}"), ("invalid utf8", b"{\"a\":\"\xff\"}"),
        ("trailing bytes", br#"{"a":1} x"#), ("trailing object", br#"{}{}"#), ("trailing comma", br#"{"a":1,}"#),
        ("missing colon", br#"{"a" 1}"#), ("unterminated", br#"{"a":1"#), ("unterminated string", br#"{"a":"x}"#),
        ("bad literal", br#"{"a":tru}"#), ("single quotes", br#"{'a':1}"#), ("empty", b""), ("key not string", br#"{a:1}"#),
    ];
    for (name, text) in malformed {
        c.ok(&format!("json malformed: {name}"), parse_object(text) == Err(IssueCode::Malformed) && json_issue(&d, text) == Some(IssueCode::Malformed));
    }
    c.ok("json duplicate key", parse_object(br#"{"a":1,"a":2}"#) == Err(IssueCode::Duplicate));
    c.ok("json duplicate after escape", parse_object(br#"{"a":1,"\u0061":2}"#) == Err(IssueCode::Duplicate));
    let mut big = b"{\"title\":\"".to_vec();
    big.extend(std::iter::repeat(b'a').take(MAX_JSON_BYTES));
    big.extend(b"\"}");
    c.ok("json size cap", parse_object(&big) == Err(IssueCode::Malformed));
    let mut many = String::from("{");
    for i in 0..=MAX_JSON_KEYS {
        if i > 0 {
            many.push(',');
        }
        many.push_str(&format!("\"k{i}\":1"));
    }
    many.push('}');
    c.ok("json key cap", parse_object(many.as_bytes()) == Err(IssueCode::Malformed));
    let deep = "[".repeat(100000);
    c.ok("json deep nesting is flat Malformed", parse_object(format!("{{\"a\":{deep}").as_bytes()) == Err(IssueCode::Malformed));
    // Field-level mapping.
    match valid_from_json(&d, br#"{"id":99,"title":5,"created_day":"3","pinned":1,"author":"XY","nope":1}"#) {
        Ok(_) => c.ok("json field issues", false),
        Err(i) => {
            c.ok("json wrong type text", has(&i, Target::Field(NOTE_TITLE), IssueCode::WrongType));
            c.ok("json wrong type int", has(&i, Target::Field(NOTE_CREATED_DAY), IssueCode::WrongType));
            c.ok("json wrong type bool", has(&i, Target::Field(NOTE_PINNED), IssueCode::WrongType));
            c.ok("json bad hex", has(&i, Target::Field(NOTE_AUTHOR), IssueCode::Malformed));
            c.ok("json unknown key", i.iter().any(|x| x.target == Target::Base && x.code == IssueCode::UnknownField && x.detail == "nope"));
            c.ok("json id ignored", !i.iter().any(|x| x.detail == "id"));
        }
    }
    let mut cs = Changeset::for_insert(&d);
    cs.cast_json(br#"{"title":"x","created_day":1}"#, &[NOTE_TITLE]);
    c.ok("json not allowed", has(cs.issues(), Target::Field(NOTE_CREATED_DAY), IssueCode::NotAllowed));
    let real = Arc::new(ent("r", vec![fd("x", FieldType::Real, true)]));
    c.ok("json real unsupported", json_issue(&real, br#"{"x":1}"#) == Some(IssueCode::Unsupported) && json_issue(&real, br#"{"x":null}"#).is_none());
}

// ---- encode / decode ------------------------------------------------------------------------

fn encoding(c: &mut Checker) {
    let s = schema();
    let text = s.encode();
    let want = "cascabel-schema 1\n\
entity tag\nfield name text 1 40 notnull -\nunique name 1 0\nend\n\
entity note\nfield title text 1 120 notnull -\nfield body text 0 10000 notnull t\nfield priority int 1 5 notnull i3\n\
field pinned bool notnull i0\nfield status enum 3 draft published archived notnull t6472616674\n\
field created_day int 0 100000 notnull -\nfield due_day int 0 100000 null -\nfield author blob 64 null -\n\
unique title 1 0\ncheck due_after_created cmp f6 ge f5\nend\n\
entity note_tag\nfield note ref note cascade notnull -\nfield tag ref tag restrict notnull -\nunique pair 2 0 1\nend\n";
    c.eq_str("encode golden", &text, want);
    match Schema::decode(&text) {
        Ok(d) => c.ok("decode(encode) == s (S7)", schema_eq(&d, &s) && d.encode() == text),
        Err(i) => c.ok(&format!("decode(encode): {}", i[0].message), false),
    }
    // A schema with every type, default kind and check form.
    let mut e = ent("all", vec![
        FieldDef { name: "i".into(), ty: FieldType::Int { min: MIN_INT, max: i64::MAX }, nullable: false, default: Some(Value::Int(-7)) },
        fd("b", FieldType::Bool, true),
        fd("r", FieldType::Real, true),
        FieldDef { name: "s".into(), ty: FieldType::Text { min_len: 0, max_len: 30 }, nullable: false, default: Some(t("A b_c.d-e")) },
        fd("x", FieldType::Blob { max_len: 0 }, true),
        fd("p", FieldType::Ref { entity: "all".into(), on_delete: OnDelete::SetNull }, true),
    ]);
    e.uniques = vec![UniqueDef { name: "u".into(), fields: vec![3, 0] }];
    let cmp = |l, op, r| Check::Cmp { left: l, op, right: r };
    e.checks = vec![NamedCheck {
        name: "k".into(),
        check: Check::Or(vec![
            Check::And(vec![]),
            Check::Not(Box::new(Check::IsNull(1))),
            Check::And(vec![cmp(Operand::Len(3), CmpOp::Le, Operand::Int(MIN_INT)), cmp(Operand::Field(0), CmpOp::Ne, Operand::Len(4)), cmp(Operand::Field(5), CmpOp::Lt, Operand::Int(0)), cmp(Operand::Field(1), CmpOp::Gt, Operand::Int(1)), cmp(Operand::Field(1), CmpOp::Eq, Operand::Int(1))]),
        ]),
    }];
    let all = Schema::new(vec![e]).ok().unwrap();
    let text2 = all.encode();
    match Schema::decode(&text2) {
        Ok(d) => c.ok("decode(encode) all kinds", schema_eq(&d, &all) && d.encode() == text2),
        Err(i) => c.ok(&format!("decode(encode) all kinds: {}", i[0].message), false),
    }
    c.ok("empty schema round trip", Schema::decode(&Schema::empty().encode()).map(|d| d.len() == 0).unwrap_or(false));
    // Non-canonical or bad text is refused.
    let refused = [
        ("no newline", text.trim_end().to_string()),
        ("extra newline", format!("{text}\n")),
        ("double space", text.replacen("field name text", "field  name text", 1)),
        ("leading zero", text.replacen("text 1 40", "text 01 40", 1)),
        ("bad header", text.replacen("cascabel-schema 1", "cascabel-schema 2", 1)),
        ("missing end", text.replacen("unique pair 2 0 1\nend\n", "unique pair 2 0 1\n", 1)),
        ("not well-formed", text.replacen("text 1 40", "text 41 40", 1)),
        ("unknown type", text.replacen("blob 64", "blub 64", 1)),
        ("uppercase hex default", text.replacen("t6472616674", "t647261667A", 1)),
        ("lowercase hex but not in enum", text.replacen("t6472616674", "t647261667a", 1)),
        ("trailing token", text.replacen("cmp f6 ge f5", "cmp f6 ge f5 f1", 1)),
        ("empty", String::new()),
    ];
    for (name, bad) in refused {
        c.ok(&format!("decode refuses: {name}"), Schema::decode(&bad).is_err());
    }
    let mut deep = String::from("cascabel-schema 1\nentity e\nfield a bool notnull -\ncheck k");
    for _ in 0..1000 {
        deep.push_str(" not");
    }
    deep.push_str(" isnull 0\nend\n");
    c.ok("decode refuses deep check without deep recursion", Schema::decode(&deep).is_err());
}

// ---- typed accessors ------------------------------------------------------------------------

fn accessors(c: &mut Checker) {
    let d = note_def();
    let row = row_check(&d, 4, vec![t("n"), t("b"), Value::Int(5), Value::Int(1), t("archived"), Value::Int(1), Value::Int(2), Value::Blob(vec![9])]).ok().unwrap();
    match Note::from_row(row.clone()) {
        Some(n) => c.ok("Note accessors", n.id() == 4 && n.title() == "n" && n.body() == "b" && n.priority() == 5 && n.pinned() && n.status() == "archived" && n.created_day() == 1 && n.due_day() == Some(2) && n.author() == Some(&[9u8][..]) && row_eq(n.row(), &row)),
        None => c.ok("Note accessors", false),
    }
    let tag = row_check(&schema().entity(TAG).unwrap(), 1, vec![t("x")]).ok().unwrap();
    c.ok("Note::from_row refuses a tag", Note::from_row(tag).is_none());
    // A different entity that happens to be called "note" is refused too.
    let other = Arc::new(ent("note", vec![fd("title", FieldType::Int { min: 0, max: 9 }, false)]));
    let impostor = row_check(&other, 1, vec![Value::Int(1)]).ok().unwrap();
    c.ok("Note::from_row refuses an impostor", Note::from_row(impostor).is_none());
}

// ---- concurrency ----------------------------------------------------------------------------

/// Schemas and rows are shared across threads (Arc<EntityDef>): 8 threads validate, encode and
/// decode concurrently against one schema, and every result must match the single-threaded one.
fn concurrency(c: &mut Checker) {
    let s = Arc::new(schema());
    let expected = s.encode();
    let mut handles = Vec::new();
    for worker in 0..8i64 {
        let s = Arc::clone(&s);
        let expected = expected.clone();
        handles.push(std::thread::spawn(move || {
            let d = s.entity(NOTE).unwrap().clone();
            let mut accepted = 0u32;
            let mut rejected = 0u32;
            let mut bad = 0u32;
            for i in 0..2000i64 {
                let mut cs = Changeset::for_insert(&d);
                cs.put(NOTE_TITLE, Value::Text(format!("w{worker}-{i}")));
                cs.put(NOTE_PRIORITY, Value::Int(i % 7));
                cs.put(NOTE_CREATED_DAY, Value::Int(i));
                match cs.validate() {
                    Ok(v) => {
                        accepted += 1;
                        if row_check(&d, i + 1, v.values().to_vec()).is_err() {
                            bad += 1;
                        }
                    }
                    Err(_) => rejected += 1,
                }
                if i % 200 == 0 && Schema::decode(&expected).map(|x| x.encode() != expected).unwrap_or(true) {
                    bad += 1;
                }
            }
            (accepted, rejected, bad)
        }));
    }
    let mut ok = true;
    for h in handles {
        match h.join() {
            // priority i % 7 is valid exactly in 1..=5.
            Ok((a, r, b)) => {
                let want = (0..2000i64).filter(|i| (1..=5).contains(&(i % 7))).count() as u32;
                ok &= a == want && r == 2000 - want && b == 0;
            }
            Err(_) => ok = false,
        }
    }
    c.ok("concurrent validation, 8 threads x 2000", ok);
}
