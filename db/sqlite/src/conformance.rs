//! The shared conformance suite (DESIGN.md 6.3), the differential cases that run one
//! statement sequence on two backends and compare, and a concurrency stress test.
//!
//! Everything here talks to a backend only through `Backend`/`Connection`, so the same
//! scenarios run unchanged against `MemBackend` and `SqliteBackend`.

use std::collections::BTreeMap;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering as AtomicOrdering};
use std::sync::Arc;
use std::thread;
use std::time::Duration;

use db_query::{
    describe, Backend, Col, ConstraintKind, Connection, DbError, Dir, Filter, OpenMode, Outcome,
    Select, Statement, TxMode,
};
use db_schema::example::{NOTE, NOTE_CREATED_DAY, NOTE_DUE_DAY, NOTE_PRIORITY, NOTE_TAG, NOTE_TITLE, TAG};
use db_schema::{
    value_eq, values_eq, Check, CmpOp, EntityDef, FieldDef, FieldType, NamedCheck, OnDelete,
    Operand, Schema, Value,
};

// ---------------------------------------------------------------------------------------------
// A tiny check recorder

/// Counts checks and keeps one line per failure.
pub struct Checks {
    pub count: usize,
    pub failures: Vec<String>,
    prefix: String,
}

impl Checks {
    pub fn new(prefix: &str) -> Checks {
        Checks { count: 0, failures: Vec::new(), prefix: prefix.to_string() }
    }
    pub fn ok(&mut self, cond: bool, label: &str) {
        self.count += 1;
        if !cond {
            self.failures.push(format!("{}: {}", self.prefix, label));
        }
    }
    pub fn fail(&mut self, label: String) {
        self.count += 1;
        self.failures.push(format!("{}: {}", self.prefix, label));
    }
    pub fn absorb(&mut self, other: Checks) {
        self.count += other.count;
        self.failures.extend(other.failures);
    }
}

// ---------------------------------------------------------------------------------------------
// Rendering values and results for failure lines (no Debug derives upstream)

pub fn show_value(v: &Value) -> String {
    match v {
        Value::Null => "NULL".to_string(),
        Value::Int(i) => i.to_string(),
        Value::Real(x) => format!("{}r", x),
        Value::Text(s) => format!("'{}'", s),
        Value::Blob(b) => format!("x{}", b.len()),
    }
}

pub fn show_rows(rows: &[Vec<Value>]) -> String {
    let mut out = String::from("[");
    for (i, row) in rows.iter().enumerate() {
        if i > 0 {
            out.push_str(", ");
        }
        out.push('(');
        for (j, v) in row.iter().enumerate() {
            if j > 0 {
                out.push(',');
            }
            out.push_str(&show_value(v));
        }
        out.push(')');
    }
    out.push(']');
    out
}

fn rows_eq(a: &[Vec<Value>], b: &[Vec<Value>]) -> bool {
    a.len() == b.len() && a.iter().zip(b).all(|(x, y)| values_eq(x, y))
}

fn is_constraint(r: &Result<Outcome, DbError>, kind: ConstraintKind, entity: &str, name: &str) -> bool {
    match r {
        Err(DbError::Constraint { kind: k, entity: e, name: n }) => *k == kind && e == entity && n == name,
        _ => false,
    }
}

fn show_outcome(r: &Result<Outcome, DbError>) -> String {
    match r {
        Ok(o) => format!("ok(changed {}, last_id {})", o.changed, o.last_id),
        Err(e) => describe(e),
    }
}

fn is_busy<T>(r: &Result<T, DbError>) -> bool {
    matches!(r, Err(DbError::Busy))
}
fn is_misuse<T>(r: &Result<T, DbError>) -> bool {
    matches!(r, Err(DbError::Misuse(_)))
}
fn is_io<T>(r: &Result<T, DbError>) -> bool {
    matches!(r, Err(DbError::Io(_)))
}

// ---------------------------------------------------------------------------------------------
// Statement helpers on the example schema

fn text(s: &str) -> Value {
    Value::Text(s.to_string())
}

fn tag_row(name: &str) -> Vec<Value> {
    vec![text(name)]
}

/// [title, body, priority, pinned, status, created_day, due_day, author]
fn note_row(title: &str, priority: i64, pinned: i64, created: i64, due: Option<i64>) -> Vec<Value> {
    vec![
        text(title),
        text(""),
        Value::Int(priority),
        Value::Int(pinned),
        text("draft"),
        Value::Int(created),
        match due {
            Some(d) => Value::Int(d),
            None => Value::Null,
        },
        Value::Null,
    ]
}

fn insert(entity: usize, values: Vec<Value>) -> Statement {
    Statement::Insert { entity, values }
}

fn select(entity: usize, filter: Filter, order: Vec<(Col, Dir)>, limit: Option<u64>, offset: u64) -> Select {
    Select { entity, filter, order, limit, offset }
}

fn cmp(col: Col, op: CmpOp, value: Value) -> Filter {
    Filter::Cmp { col, op, value }
}

fn ids_of(rows: &[Vec<Value>]) -> Vec<i64> {
    rows.iter()
        .map(|r| match r.first() {
            Some(Value::Int(i)) => *i,
            _ => -1,
        })
        .collect()
}

fn count<C: Connection>(conn: &mut C, schema: &Schema, entity: usize, filter: Filter) -> i64 {
    match conn.query(schema, &Statement::Count { entity, filter }) {
        Ok(rows) => match rows.first().and_then(|r| r.first()) {
            Some(Value::Int(n)) => *n,
            _ => -1,
        },
        Err(_) => -2,
    }
}

fn query_ids<C: Connection>(conn: &mut C, schema: &Schema, s: Select) -> Result<Vec<i64>, String> {
    match conn.query(schema, &Statement::Select(s)) {
        Ok(rows) => Ok(ids_of(&rows)),
        Err(e) => Err(describe(&e)),
    }
}

/// The DDL that `db_query::migrate` would run for a fresh database of `schema`: every table,
/// then every unique, then an index per reference field.
pub fn create_all<C: Connection>(conn: &mut C, schema: &Schema) -> Result<(), DbError> {
    conn.execute(schema, &Statement::MetaInit)?;
    for e in 0..schema.len() {
        conn.execute(schema, &Statement::CreateTable { entity: e })?;
    }
    for e in 0..schema.len() {
        let def = match schema.entity(e) {
            Some(d) => d.clone(),
            None => continue,
        };
        for u in 0..def.uniques.len() {
            conn.execute(schema, &Statement::CreateUnique { entity: e, unique: u })?;
        }
        for (f, field) in def.fields.iter().enumerate() {
            if let FieldType::Ref { .. } = field.ty {
                conn.execute(schema, &Statement::CreateRefIndex { entity: e, field: f })?;
            }
        }
    }
    Ok(())
}

// ---------------------------------------------------------------------------------------------
// A second schema: self-references, SET NULL, and an appended column

fn field(name: &str, ty: FieldType, nullable: bool, default: Option<Value>) -> FieldDef {
    FieldDef { name: name.to_string(), ty, nullable, default }
}

const NODE: usize = 0;
const KEEPER: usize = 1;

/// node(label, parent -> node CASCADE, guard -> node RESTRICT); keeper(node -> node SET NULL,
/// note). With `with_extra`, node gains appended columns `weight` (default 7) and `memo`
/// (nullable).
fn graph_schema(with_extra: bool) -> Schema {
    let mut node_fields = vec![
        field("label", FieldType::Text { min_len: 1, max_len: 20 }, false, None),
        field("parent", FieldType::Ref { entity: "node".to_string(), on_delete: OnDelete::Cascade }, true, None),
        field("guard", FieldType::Ref { entity: "node".to_string(), on_delete: OnDelete::Restrict }, true, None),
    ];
    if with_extra {
        node_fields.push(field("weight", FieldType::Int { min: 0, max: 100 }, false, Some(Value::Int(7))));
        node_fields.push(field("memo", FieldType::Text { min_len: 0, max_len: 10 }, true, None));
    }
    let node = EntityDef { name: "node".to_string(), fields: node_fields, uniques: Vec::new(), checks: Vec::new() };
    let keeper = EntityDef {
        name: "keeper".to_string(),
        fields: vec![
            field("node", FieldType::Ref { entity: "node".to_string(), on_delete: OnDelete::SetNull }, true, None),
            field("must_have", FieldType::Bool, false, None),
        ],
        uniques: Vec::new(),
        // must_have = 1 requires node to be set: NOT (must_have = 1 AND node IS NULL)
        checks: vec![NamedCheck {
            name: "kept".to_string(),
            check: Check::Not(Box::new(Check::And(vec![
                Check::Cmp { left: Operand::Field(1), op: CmpOp::Eq, right: Operand::Int(1) },
                Check::IsNull(0),
            ]))),
        }],
    };
    match Schema::new(vec![node, keeper]) {
        Ok(s) => s,
        Err(_) => Schema::empty(),
    }
}

fn node_row(label: &str, parent: Option<i64>, guard: Option<i64>) -> Vec<Value> {
    let r = |o: Option<i64>| match o {
        Some(v) => Value::Int(v),
        None => Value::Null,
    };
    vec![text(label), r(parent), r(guard)]
}

// ---------------------------------------------------------------------------------------------
// The conformance suite

/// Runs the same scenarios against any backend. One line per failure.
pub fn conformance<B: Backend>(backend: &B) -> Vec<String> {
    conformance_counted(backend, "conformance").failures
}

/// `conformance`, also returning how many checks ran. `backend` must be a fresh database.
pub fn conformance_counted<B: Backend>(backend: &B, prefix: &str) -> Checks {
    let mut c = Checks::new(prefix);
    let mut a = match backend.connect(OpenMode::ReadWrite) {
        Ok(conn) => conn,
        Err(e) => {
            c.fail(format!("connect ReadWrite: {}", describe(&e)));
            return c;
        }
    };
    let s = db_schema::example::schema();
    meta_and_ddl(&mut c, &mut a, &s);
    rows_and_constraints(&mut c, &mut a, &s);
    filters_and_order(&mut c, &mut a, &s);
    transactions(&mut c, backend, &mut a, &s);
    misuse_cases(&mut c, backend, &mut a, &s);
    graph(&mut c, &mut a);
    c
}

fn meta_and_ddl<C: Connection>(c: &mut Checks, a: &mut C, s: &Schema) {
    match a.query(s, &Statement::MetaGet) {
        Ok(rows) => c.ok(rows.is_empty(), "MetaGet before MetaInit gives zero rows"),
        Err(e) => c.fail(format!("MetaGet before MetaInit: {}", describe(&e))),
    }
    let r = a.execute(s, &Statement::MetaPut { body: "x".to_string() });
    c.ok(is_io(&r), &format!("MetaPut before MetaInit is Io, got {}", show_outcome(&r)));
    match create_all(a, s) {
        Ok(()) => c.ok(true, "create the example schema"),
        Err(e) => {
            c.fail(format!("create the example schema: {}", describe(&e)));
            return;
        }
    }
    let r = a.execute(s, &Statement::MetaInit);
    c.ok(r.is_ok(), "MetaInit is idempotent");
    let r = a.execute(s, &Statement::CreateTable { entity: TAG });
    c.ok(is_io(&r), &format!("CreateTable twice is Io, got {}", show_outcome(&r)));
    match a.query(s, &Statement::MetaGet) {
        Ok(rows) => c.ok(rows.is_empty(), "MetaGet after MetaInit, before MetaPut, gives zero rows"),
        Err(e) => c.fail(format!("MetaGet after MetaInit: {}", describe(&e))),
    }
    for body in ["v1", "v2 with 'quote' and \"dq\""] {
        let r = a.execute(s, &Statement::MetaPut { body: body.to_string() });
        c.ok(r.is_ok(), &format!("MetaPut {}: {}", body, show_outcome(&r)));
        match a.query(s, &Statement::MetaGet) {
            Ok(rows) => c.ok(rows_eq(&rows, &[vec![text(body)]]), &format!("MetaGet gives {}: {}", body, show_rows(&rows))),
            Err(e) => c.fail(format!("MetaGet: {}", describe(&e))),
        }
    }
}

fn rows_and_constraints<C: Connection>(c: &mut Checks, a: &mut C, s: &Schema) {
    // tags 1, 2
    for (k, name) in ["alpha", "beta"].iter().enumerate() {
        match a.execute(s, &insert(TAG, tag_row(name))) {
            Ok(o) => c.ok(o.changed == 1 && o.last_id == (k as i64) + 1, &format!("insert tag {}: last_id {}", name, o.last_id)),
            Err(e) => c.fail(format!("insert tag {}: {}", name, describe(&e))),
        }
    }
    // notes 1, 2
    let r = a.execute(s, &insert(NOTE, note_row("first", 3, 0, 5, None)));
    c.ok(matches!(r, Ok(o) if o.last_id == 1), &format!("insert note 1: {}", show_outcome(&r)));
    let r = a.execute(s, &insert(NOTE, note_row("second", 5, 1, 5, Some(5))));
    c.ok(matches!(r, Ok(o) if o.last_id == 2), &format!("insert note 2 (due == created): {}", show_outcome(&r)));
    match a.query(s, &Statement::Select(db_query::by_id(NOTE, 2))) {
        Ok(rows) => {
            let mut want = vec![Value::Int(2)];
            want.extend(note_row("second", 5, 1, 5, Some(5)));
            c.ok(rows_eq(&rows, &[want]), &format!("get note 2: {}", show_rows(&rows)));
        }
        Err(e) => c.fail(format!("get note 2: {}", describe(&e))),
    }

    // One violation per write, each constraint kind.
    let mut bad = note_row("x", 3, 0, 5, None);
    bad[NOTE_TITLE] = Value::Null;
    let r = a.execute(s, &insert(NOTE, bad));
    c.ok(is_constraint(&r, ConstraintKind::NotNull, "note", "title"), &format!("null title: {}", show_outcome(&r)));
    let cases: Vec<(&str, usize, Value, &str)> = vec![
        ("priority 0", NOTE_PRIORITY, Value::Int(0), "cf_note_priority"),
        ("priority 6", NOTE_PRIORITY, Value::Int(6), "cf_note_priority"),
        ("pinned 2", 3, Value::Int(2), "cf_note_pinned"),
        ("status bogus", 4, text("bogus"), "cf_note_status"),
        ("empty title", NOTE_TITLE, text(""), "cf_note_title"),
        ("title 121 bytes", NOTE_TITLE, text(&"t".repeat(121)), "cf_note_title"),
        ("title 61 two-byte chars", NOTE_TITLE, text(&"é".repeat(61)), "cf_note_title"),
        ("author 65 bytes", 7, Value::Blob(vec![7u8; 65]), "cf_note_author"),
        ("created_day -1", NOTE_CREATED_DAY, Value::Int(-1), "cf_note_created_day"),
        ("due before created", NOTE_DUE_DAY, Value::Int(4), "ck_note_due_after_created"),
    ];
    for (label, f, v, name) in cases {
        let mut row = note_row("fresh title", 3, 0, 5, None);
        row[f] = v;
        let r = a.execute(s, &insert(NOTE, row));
        c.ok(is_constraint(&r, ConstraintKind::Check, "note", name), &format!("{}: want check {}, got {}", label, name, show_outcome(&r)));
    }
    let edge: Vec<(&str, usize, Value)> = vec![
        ("title 120 bytes", NOTE_TITLE, text(&"t".repeat(120))),
        ("title 60 two-byte chars", NOTE_TITLE, text(&"é".repeat(60))),
        ("author 64 bytes", 7, Value::Blob(vec![0u8; 64])),
        ("author empty blob", 7, Value::Blob(Vec::new())),
    ];
    for (label, f, v) in edge {
        let mut row = note_row("edge", 3, 0, 5, None);
        row[f] = v.clone();
        if f != NOTE_TITLE {
            row[NOTE_TITLE] = text(label);
        }
        let r = a.execute(s, &insert(NOTE, row));
        match r {
            Ok(o) => match a.query(s, &Statement::Select(db_query::by_id(NOTE, o.last_id))) {
                Ok(rows) => c.ok(rows.len() == 1 && value_eq(&rows[0][f + 1], &v), &format!("{} round-trips: {}", label, show_rows(&rows))),
                Err(e) => c.fail(format!("{} read: {}", label, describe(&e))),
            },
            Err(e) => c.fail(format!("{} at the bound: {}", label, describe(&e))),
        }
    }
    let r = a.execute(s, &insert(NOTE, note_row("first", 3, 0, 5, None)));
    c.ok(is_constraint(&r, ConstraintKind::Unique, "note", "uq_note_title"), &format!("duplicate title: {}", show_outcome(&r)));
    let r = a.execute(s, &insert(TAG, tag_row("alpha")));
    c.ok(is_constraint(&r, ConstraintKind::Unique, "tag", "uq_tag_name"), &format!("duplicate tag: {}", show_outcome(&r)));

    // note_tag: (1,1), (1,2), (2,1)
    for (n, t) in [(1, 1), (1, 2), (2, 1)] {
        let r = a.execute(s, &insert(NOTE_TAG, vec![Value::Int(n), Value::Int(t)]));
        c.ok(r.is_ok(), &format!("link note {} tag {}: {}", n, t, show_outcome(&r)));
    }
    let r = a.execute(s, &insert(NOTE_TAG, vec![Value::Int(1), Value::Int(2)]));
    c.ok(is_constraint(&r, ConstraintKind::Unique, "note_tag", "uq_note_tag_pair"), &format!("duplicate pair: {}", show_outcome(&r)));
    let r = a.execute(s, &insert(NOTE_TAG, vec![Value::Int(99), Value::Int(1)]));
    c.ok(is_constraint(&r, ConstraintKind::ForeignKey, "note_tag", ""), &format!("missing note: {}", show_outcome(&r)));
    let r = a.execute(s, &insert(NOTE_TAG, vec![Value::Int(0), Value::Int(1)]));
    c.ok(is_constraint(&r, ConstraintKind::Check, "note_tag", "cf_note_tag_note"), &format!("ref 0: {}", show_outcome(&r)));

    // Restrict: tag 2 is used by (1,2).
    let r = a.execute(s, &Statement::Delete { entity: TAG, filter: cmp(Col::Id, CmpOp::Eq, Value::Int(2)) });
    c.ok(is_constraint(&r, ConstraintKind::ForeignKey, "tag", ""), &format!("delete a referenced tag (RESTRICT): {}", show_outcome(&r)));
    c.ok(count(a, s, TAG, Filter::All) == 2, "a refused delete removes nothing");

    // Update.
    let r = a.execute(s, &Statement::Update { entity: NOTE, id: 1, values: note_row("first", 4, 1, 5, Some(9)) });
    c.ok(matches!(r, Ok(o) if o.changed == 1), &format!("update note 1: {}", show_outcome(&r)));
    let r = a.execute(s, &Statement::Update { entity: NOTE, id: 1000, values: note_row("nobody", 4, 1, 5, None) });
    c.ok(matches!(r, Ok(o) if o.changed == 0), &format!("update a missing id changes nothing: {}", show_outcome(&r)));
    let r = a.execute(s, &Statement::Update { entity: NOTE, id: 1, values: note_row("second", 4, 1, 5, None) });
    c.ok(is_constraint(&r, ConstraintKind::Unique, "note", "uq_note_title"), &format!("update to a taken title: {}", show_outcome(&r)));
    let r = a.execute(s, &Statement::Update { entity: NOTE, id: 1, values: note_row("first", 4, 1, 5, Some(1)) });
    c.ok(is_constraint(&r, ConstraintKind::Check, "note", "ck_note_due_after_created"), &format!("update breaking the entity check: {}", show_outcome(&r)));
    match a.query(s, &Statement::Select(db_query::by_id(NOTE, 1))) {
        Ok(rows) => c.ok(rows.len() == 1 && value_eq(&rows[0][1 + NOTE_DUE_DAY], &Value::Int(9)), &format!("failed updates left note 1 alone: {}", show_rows(&rows))),
        Err(e) => c.fail(format!("read note 1: {}", describe(&e))),
    }

    // Cascade: deleting note 1 removes its two links, and changed counts only the note.
    let r = a.execute(s, &Statement::Delete { entity: NOTE, filter: cmp(Col::Id, CmpOp::Eq, Value::Int(1)) });
    c.ok(matches!(r, Ok(o) if o.changed == 1), &format!("delete note 1: {}", show_outcome(&r)));
    c.ok(count(a, s, NOTE_TAG, Filter::All) == 1, "cascade removed note 1's links");
    // Now tag 2 is free.
    let r = a.execute(s, &Statement::Delete { entity: TAG, filter: cmp(Col::Id, CmpOp::Eq, Value::Int(2)) });
    c.ok(matches!(r, Ok(o) if o.changed == 1), &format!("delete the freed tag: {}", show_outcome(&r)));

    // Monotonic ids: a deleted, committed id is never reused (strictly greater than the deleted id 2).
    match a.execute(s, &insert(TAG, tag_row("gamma"))) {
        Ok(o) => c.ok(o.last_id > 2, &format!("ids are not reused after delete: got {}", o.last_id)),
        Err(e) => c.fail(format!("insert gamma: {}", describe(&e))),
    }
}

fn filters_and_order<C: Connection>(c: &mut Checks, a: &mut C, s: &Schema) {
    // A fresh set of notes for filtering: due_day in {null, 10, 20, null, 30}.
    let _ = a.execute(s, &Statement::Delete { entity: NOTE, filter: Filter::All });
    let mut ids = Vec::new();
    let dues = [None, Some(10), Some(20), None, Some(30)];
    let titles = ["b", "B", "a", "ab", "\u{e9}"];
    for (k, due_value) in dues.iter().enumerate() {
        match a.execute(s, &insert(NOTE, note_row(titles[k], (k as i64) % 5 + 1, 0, 0, *due_value))) {
            Ok(o) => ids.push(o.last_id),
            Err(e) => c.fail(format!("insert filter note {}: {}", k, describe(&e))),
        }
    }
    if ids.len() != 5 {
        return;
    }
    let id = |k: usize| ids[k];
    let due = || Col::Field(NOTE_DUE_DAY);
    let cases: Vec<(&str, Filter, Vec<i64>)> = vec![
        ("All", Filter::All, vec![id(0), id(1), id(2), id(3), id(4)]),
        ("due > 15", cmp(due(), CmpOp::Gt, Value::Int(15)), vec![id(2), id(4)]),
        ("NOT due > 15 excludes nulls", Filter::Not(Box::new(cmp(due(), CmpOp::Gt, Value::Int(15)))), vec![id(1)]),
        ("due <> 10 excludes nulls", cmp(due(), CmpOp::Ne, Value::Int(10)), vec![id(2), id(4)]),
        ("IS NULL", Filter::IsNull(due()), vec![id(0), id(3)]),
        ("IS NOT NULL", Filter::NotNull(due()), vec![id(1), id(2), id(4)]),
        ("IN (10, 30, 99)", Filter::In { col: due(), values: vec![Value::Int(10), Value::Int(30), Value::Int(99)] }, vec![id(1), id(4)]),
        ("NOT IN excludes nulls", Filter::Not(Box::new(Filter::In { col: due(), values: vec![Value::Int(10)] })), vec![id(2), id(4)]),
        ("OR with unknown", Filter::Or(vec![cmp(due(), CmpOp::Eq, Value::Int(20)), Filter::IsNull(due())]), vec![id(0), id(2), id(3)]),
        ("NOT (unknown AND false) is true", Filter::Not(Box::new(Filter::And(vec![cmp(due(), CmpOp::Eq, Value::Int(1)), cmp(Col::Id, CmpOp::Lt, Value::Int(0))]))), vec![id(0), id(1), id(2), id(3), id(4)]),
        ("NOT (unknown OR false) is unknown", Filter::Not(Box::new(Filter::Or(vec![cmp(due(), CmpOp::Eq, Value::Int(1)), cmp(Col::Id, CmpOp::Lt, Value::Int(0))]))), vec![id(1), id(2), id(4)]),
        ("empty And", Filter::And(Vec::new()), vec![id(0), id(1), id(2), id(3), id(4)]),
        ("empty Or", Filter::Or(Vec::new()), vec![]),
        ("text is bytewise: title < 'a'", cmp(Col::Field(NOTE_TITLE), CmpOp::Lt, text("a")), vec![id(1)]),
        ("text above 'b' includes non-ASCII", cmp(Col::Field(NOTE_TITLE), CmpOp::Gt, text("b")), vec![id(4)]),
        ("id >= third", cmp(Col::Id, CmpOp::Ge, Value::Int(id(2))), vec![id(2), id(3), id(4)]),
    ];
    for (label, filter, want) in cases {
        match query_ids(a, s, select(NOTE, filter.clone(), Vec::new(), None, 0)) {
            Ok(got) => c.ok(got == want, &format!("filter {}: want {:?}, got {:?}", label, want, got)),
            Err(e) => c.fail(format!("filter {}: {}", label, e)),
        }
        let n = count(a, s, NOTE, filter);
        c.ok(n == want.len() as i64, &format!("count {}: {}", label, n));
    }
    let orders: Vec<(&str, Vec<(Col, Dir)>, Option<u64>, u64, Vec<i64>)> = vec![
        ("due asc: nulls first", vec![(due(), Dir::Asc)], None, 0, vec![id(0), id(3), id(1), id(2), id(4)]),
        ("due desc: nulls last", vec![(due(), Dir::Desc)], None, 0, vec![id(4), id(2), id(1), id(0), id(3)]),
        ("title asc bytewise", vec![(Col::Field(NOTE_TITLE), Dir::Asc)], None, 0, vec![id(1), id(2), id(3), id(0), id(4)]),
        ("id desc", vec![(Col::Id, Dir::Desc)], None, 0, vec![id(4), id(3), id(2), id(1), id(0)]),
        ("limit 2 offset 1", vec![(due(), Dir::Asc)], Some(2), 1, vec![id(3), id(1)]),
        ("offset only", Vec::new(), None, 3, vec![id(3), id(4)]),
        ("limit 0", Vec::new(), Some(0), 0, vec![]),
        ("offset past the end", Vec::new(), Some(10), 10, vec![]),
    ];
    for (label, order, limit, offset, want) in orders {
        match query_ids(a, s, select(NOTE, Filter::All, order, limit, offset)) {
            Ok(got) => c.ok(got == want, &format!("order {}: want {:?}, got {:?}", label, want, got)),
            Err(e) => c.fail(format!("order {}: {}", label, e)),
        }
    }
    // Delete with a three-valued filter: NOT (due > 15) deletes only due = 10.
    let r = a.execute(s, &Statement::Delete { entity: NOTE, filter: Filter::Not(Box::new(cmp(due(), CmpOp::Gt, Value::Int(15)))) });
    c.ok(matches!(r, Ok(o) if o.changed == 1), &format!("delete NOT (due > 15): {}", show_outcome(&r)));
}

fn transactions<B: Backend>(c: &mut Checks, backend: &B, a: &mut B::Conn, s: &Schema) {
    let before = count(a, s, TAG, Filter::All);
    // Rollback discards.
    c.ok(a.begin(TxMode::Write).is_ok(), "begin write");
    c.ok(a.in_transaction(), "in_transaction after begin");
    let r = a.execute(s, &insert(TAG, tag_row("rolled back")));
    c.ok(r.is_ok(), &format!("insert in tx: {}", show_outcome(&r)));
    c.ok(count(a, s, TAG, Filter::All) == before + 1, "a transaction sees its own write");
    c.ok(a.rollback().is_ok(), "rollback");
    c.ok(!a.in_transaction(), "not in a transaction after rollback");
    c.ok(count(a, s, TAG, Filter::All) == before, "rollback discarded the insert");

    // A statement that breaks a unique constraint leaves the transaction open and without its effects;
    // commit keeps the rest.
    c.ok(a.begin(TxMode::Write).is_ok(), "begin write 2");
    let r1 = a.execute(s, &insert(TAG, tag_row("kept")));
    let r2 = a.execute(s, &insert(TAG, tag_row("kept")));
    c.ok(r1.is_ok() && is_constraint(&r2, ConstraintKind::Unique, "tag", "uq_tag_name"), &format!("duplicate in tx: {} / {}", show_outcome(&r1), show_outcome(&r2)));
    c.ok(a.in_transaction(), "the transaction survives a failed statement");
    let r = a.commit();
    c.ok(r.is_ok(), &format!("commit after a failed statement: {}", match &r { Ok(_) => "ok".to_string(), Err(e) => describe(e) }));
    c.ok(count(a, s, TAG, Filter::All) == before + 1, "commit kept the good insert only");

    // Rolled-back ids: every committed insert gets a strictly larger id than every previously
    // committed insert (`after > last`). Backends may either recycle a rolled-back id
    // (SQLite's transactional AUTOINCREMENT / MemBackend) or advance past it (PostgreSQL's
    // GENERATED BY DEFAULT AS IDENTITY sequence).
    let last = match a.execute(s, &insert(TAG, tag_row("probe-1"))) {
        Ok(o) => o.last_id,
        Err(_) => -1,
    };
    let _ = a.begin(TxMode::Write);
    let in_tx = match a.execute(s, &insert(TAG, tag_row("probe-2"))) {
        Ok(o) => o.last_id,
        Err(_) => -1,
    };
    let _ = a.rollback();
    let after = match a.execute(s, &insert(TAG, tag_row("probe-3"))) {
        Ok(o) => o.last_id,
        Err(_) => -1,
    };
    c.ok(in_tx > last && after > last, &format!("ids stay strictly monotonic after rollback: {} {} {}", last, in_tx, after));

    // Busy: a second writer.
    let mut b = match backend.connect(OpenMode::ReadWrite) {
        Ok(conn) => conn,
        Err(e) => {
            c.fail(format!("second connection: {}", describe(&e)));
            return;
        }
    };
    c.ok(a.begin(TxMode::Write).is_ok(), "writer A begins");
    let r = b.begin(TxMode::Write);
    c.ok(is_busy(&r), "a second begin(Write) is Busy");
    c.ok(!b.in_transaction(), "a Busy begin leaves no transaction");
    let r = b.execute(s, &insert(TAG, tag_row("autocommit while locked")));
    c.ok(is_busy(&r), &format!("an autocommit write while another writer holds the lock is Busy (writer A in a transaction: {}): {}", a.in_transaction(), show_outcome(&r)));
    // Readers do not wait for the writer, and do not see its uncommitted rows.
    let seen = count(&mut b, s, TAG, Filter::All);
    let _ = a.execute(s, &insert(TAG, tag_row("uncommitted")));
    let seen2 = count(&mut b, s, TAG, Filter::All);
    c.ok(seen >= 0 && seen == seen2, &format!("a reader does not see an uncommitted write: {} {}", seen, seen2));

    // Snapshot: a Read transaction pins the state at begin.
    c.ok(b.begin(TxMode::Read).is_ok(), "reader begins");
    let pinned = count(&mut b, s, TAG, Filter::All);
    c.ok(a.commit().is_ok(), "writer A commits");
    let still = count(&mut b, s, TAG, Filter::All);
    c.ok(pinned == still, &format!("the snapshot is stable across a commit: {} {}", pinned, still));
    let r = b.execute(s, &insert(TAG, tag_row("from a reader")));
    c.ok(is_misuse(&r), "a write in a Read transaction is Misuse");
    c.ok(b.rollback().is_ok(), "reader ends");
    c.ok(count(&mut b, s, TAG, Filter::All) == pinned + 1, "a new read sees the commit");
    c.ok(b.begin(TxMode::Write).is_ok(), "the second writer can begin once the first is done");
    c.ok(b.rollback().is_ok(), "second writer rolls back");
}

fn misuse_cases<B: Backend>(c: &mut Checks, backend: &B, a: &mut B::Conn, s: &Schema) {
    c.ok(is_misuse(&a.commit()), "commit outside a transaction is Misuse");
    c.ok(is_misuse(&a.rollback()), "rollback outside a transaction is Misuse");
    let _ = a.begin(TxMode::Read);
    c.ok(is_misuse(&a.begin(TxMode::Read)), "begin inside a transaction is Misuse");
    let _ = a.rollback();
    let r = a.execute(s, &Statement::Select(db_query::by_id(TAG, 1)));
    c.ok(is_misuse(&r), "execute with a query is Misuse");
    let r = a.query(s, &insert(TAG, tag_row("q")));
    c.ok(is_misuse(&r), "query with a write is Misuse");
    let r = a.execute(s, &insert(99, tag_row("q")));
    c.ok(is_misuse(&r), "an entity out of range is Misuse");
    let r = a.execute(s, &insert(TAG, vec![text("a"), text("b")]));
    c.ok(is_misuse(&r), "a wrong value count is Misuse");
    match backend.connect(OpenMode::ReadOnly) {
        Ok(mut ro) => {
            let r = ro.execute(s, &insert(TAG, tag_row("ro")));
            c.ok(is_misuse(&r), "a write on a ReadOnly connection is Misuse");
            c.ok(is_misuse(&ro.begin(TxMode::Write)), "begin(Write) on a ReadOnly connection is Misuse");
            c.ok(count(&mut ro, s, TAG, Filter::All) > 0, "a ReadOnly connection reads");
        }
        Err(e) => c.fail(format!("connect ReadOnly: {}", describe(&e))),
    }
}

fn graph<C: Connection>(c: &mut Checks, a: &mut C) {
    let g = graph_schema(false);
    if g.len() != 2 {
        c.fail("graph schema is not well-formed".to_string());
        return;
    }
    if let Err(e) = create_all(a, &g) {
        c.fail(format!("create the graph schema: {}", describe(&e)));
        return;
    }
    // 1 root; 2 child of 1; 3 child of 2; 4 refers to itself; 5 guarded by 4
    let rows = vec![
        node_row("root", None, None),
        node_row("child", Some(1), None),
        node_row("grandchild", Some(2), None),
        node_row("selfish", None, Some(4)),
        node_row("guarded", None, Some(4)),
    ];
    for (k, row) in rows.into_iter().enumerate() {
        let r = a.execute(&g, &insert(NODE, row));
        c.ok(matches!(r, Ok(o) if o.last_id == k as i64 + 1), &format!("insert node {}: {}", k + 1, show_outcome(&r)));
    }
    // keeper 1 -> node 3 (optional), keeper 2 -> node 3 (must have)
    let r1 = a.execute(&g, &insert(KEEPER, vec![Value::Int(3), Value::Int(0)]));
    let r2 = a.execute(&g, &insert(KEEPER, vec![Value::Int(3), Value::Int(1)]));
    c.ok(r1.is_ok() && r2.is_ok(), "insert keepers");
    // SET NULL that would break keeper 2's check fails the whole delete.
    let r = a.execute(&g, &Statement::Delete { entity: NODE, filter: cmp(Col::Id, CmpOp::Eq, Value::Int(1)) });
    c.ok(is_constraint(&r, ConstraintKind::Check, "keeper", "ck_keeper_kept"), &format!("SET NULL that breaks a check: {}", show_outcome(&r)));
    let _ = a.execute(&g, &Statement::Delete { entity: KEEPER, filter: cmp(Col::Field(1), CmpOp::Eq, Value::Int(1)) });
    // Cascade through a self-reference: deleting 1 removes 2 and 3; keeper 1 gets NULL.
    let r = a.execute(&g, &Statement::Delete { entity: NODE, filter: cmp(Col::Id, CmpOp::Eq, Value::Int(1)) });
    c.ok(matches!(r, Ok(o) if o.changed == 1), &format!("delete root: {}", show_outcome(&r)));
    match query_ids(a, &g, select(NODE, Filter::All, Vec::new(), None, 0)) {
        Ok(ids) => c.ok(ids == vec![4, 5], &format!("self-referencing cascade: {:?}", ids)),
        Err(e) => c.fail(format!("read nodes: {}", e)),
    }
    match a.query(&g, &Statement::Select(select(KEEPER, Filter::All, Vec::new(), None, 0))) {
        Ok(rows) => c.ok(rows.len() == 1 && matches!(rows[0][1], Value::Null), &format!("SET NULL: {}", show_rows(&rows))),
        Err(e) => c.fail(format!("read keepers: {}", describe(&e))),
    }
    // RESTRICT on a self-reference: 4 is guarded by 5, but a row that references only itself may go.
    let r = a.execute(&g, &Statement::Delete { entity: NODE, filter: cmp(Col::Id, CmpOp::Eq, Value::Int(4)) });
    c.ok(is_constraint(&r, ConstraintKind::ForeignKey, "node", ""), &format!("RESTRICT self-reference: {}", show_outcome(&r)));
    let r = a.execute(&g, &Statement::Delete { entity: NODE, filter: cmp(Col::Id, CmpOp::Eq, Value::Int(5)) });
    c.ok(matches!(r, Ok(o) if o.changed == 1), &format!("delete the guard holder: {}", show_outcome(&r)));
    let r = a.execute(&g, &Statement::Delete { entity: NODE, filter: cmp(Col::Id, CmpOp::Eq, Value::Int(4)) });
    c.ok(matches!(r, Ok(o) if o.changed == 1), &format!("a row referencing only itself may go: {}", show_outcome(&r)));
    let r = a.execute(&g, &insert(NODE, node_row("own", None, Some(6))));
    c.ok(matches!(r, Ok(o) if o.last_id == 6), &format!("a new row may reference its own new id: {}", show_outcome(&r)));

    // AddColumn: append weight (default 7) and memo (nullable).
    let g2 = graph_schema(true);
    for f in [3usize, 4] {
        let r = a.execute(&g2, &Statement::AddColumn { entity: NODE, field: f });
        c.ok(r.is_ok(), &format!("add column {}: {}", f, show_outcome(&r)));
    }
    match a.query(&g2, &Statement::Select(select(NODE, Filter::All, Vec::new(), None, 0))) {
        Ok(rows) => c.ok(rows.len() == 1 && value_eq(&rows[0][4], &Value::Int(7)) && matches!(rows[0][5], Value::Null), &format!("added columns filled: {}", show_rows(&rows))),
        Err(e) => c.fail(format!("read after AddColumn: {}", describe(&e))),
    }
    let r = a.execute(&g2, &insert(NODE, vec![text("heavy"), Value::Null, Value::Null, Value::Int(101), Value::Null]));
    c.ok(matches!(r, Err(DbError::Constraint { kind: ConstraintKind::Check, .. })), &format!("an added column's CHECK holds: {}", show_outcome(&r)));
    // DropIndex / DropTable.
    let r = a.execute(&g2, &Statement::DropTable { name: "keeper".to_string() });
    c.ok(r.is_ok(), &format!("drop table: {}", show_outcome(&r)));
    let r = a.execute(&g2, &Statement::DropTable { name: "keeper".to_string() });
    c.ok(is_io(&r), &format!("drop a missing table is Io: {}", show_outcome(&r)));
    let r = a.execute(&g2, &Statement::DropIndex { name: "ix_node_parent".to_string() });
    c.ok(r.is_ok(), &format!("drop index: {}", show_outcome(&r)));
    let r = a.execute(&g2, &Statement::DropIndex { name: "ix_node_parent".to_string() });
    c.ok(is_io(&r), &format!("drop a missing index is Io: {}", show_outcome(&r)));
}

// ---------------------------------------------------------------------------------------------
// Differential cases: one statement sequence, two backends, compare everything.

/// What a step produced, in a form both backends agree on exactly.
fn outcome_key(r: &Result<Outcome, DbError>, is_insert: bool) -> String {
    match r {
        Ok(o) => {
            if is_insert {
                format!("ok changed={} id={}", o.changed, o.last_id)
            } else {
                format!("ok changed={}", o.changed)
            }
        }
        Err(e) => error_key(e),
    }
}

fn error_key(e: &DbError) -> String {
    match e {
        DbError::Constraint { kind, entity, name } => {
            let k = match kind {
                ConstraintKind::Unique => "unique",
                ConstraintKind::Check => "check",
                ConstraintKind::NotNull => "notnull",
                ConstraintKind::ForeignKey => "fk",
            };
            format!("constraint {} {} {}", k, entity, name)
        }
        DbError::Busy => "busy".to_string(),
        DbError::Misuse(_) => "misuse".to_string(),
        DbError::Io(_) => "io".to_string(),
        DbError::Corrupt(_) => "corrupt".to_string(),
        other => describe(other),
    }
}

/// Tracks an order-preserving bijection of inserted row ids between two backends so
/// differential checks cover both transactional counters (SQLite, MemBackend) and standard
/// non-transactional identity sequences (PostgreSQL GENERATED BY DEFAULT AS IDENTITY).
#[derive(Clone, Default)]
struct IdMap {
    prev_left: BTreeMap<String, i64>,
    prev_right: BTreeMap<String, i64>,
    l2r: BTreeMap<(String, i64), i64>,
}

impl IdMap {
    fn record_insert(&mut self, table: &str, left_id: i64, right_id: i64) -> Result<(), String> {
        let pl = self.prev_left.get(table).copied().unwrap_or(0);
        let pr = self.prev_right.get(table).copied().unwrap_or(0);
        if left_id <= pl || right_id <= pr {
            return Err(format!("non-monotonic ids on {}: left {} (prev {}), right {} (prev {})", table, left_id, pl, right_id, pr));
        }
        self.prev_left.insert(table.to_string(), left_id);
        self.prev_right.insert(table.to_string(), right_id);
        self.l2r.insert((table.to_string(), left_id), right_id);
        Ok(())
    }

    fn map_id(&self, table: &str, id: i64) -> i64 {
        self.l2r.get(&(table.to_string(), id)).copied().unwrap_or(id)
    }

    fn map_filter(&self, table: &str, f: &Filter) -> Filter {
        match f {
            Filter::All => Filter::All,
            Filter::Cmp { col, op, value } => {
                let v = match (col, value) {
                    (Col::Id, Value::Int(id)) => Value::Int(self.map_id(table, *id)),
                    _ => value.clone(),
                };
                Filter::Cmp { col: col.clone(), op: *op, value: v }
            }
            Filter::IsNull(c) => Filter::IsNull(c.clone()),
            Filter::NotNull(c) => Filter::NotNull(c.clone()),
            Filter::In { col, values } => {
                let vs = values
                    .iter()
                    .map(|val| match (col, val) {
                        (Col::Id, Value::Int(id)) => Value::Int(self.map_id(table, *id)),
                        _ => val.clone(),
                    })
                    .collect();
                Filter::In { col: col.clone(), values: vs }
            }
            Filter::And(parts) => Filter::And(parts.iter().map(|p| self.map_filter(table, p)).collect()),
            Filter::Or(parts) => Filter::Or(parts.iter().map(|p| self.map_filter(table, p)).collect()),
            Filter::Not(inner) => Filter::Not(Box::new(self.map_filter(table, inner))),
        }
    }

    fn map_values(&self, schema: &Schema, entity: usize, values: &[Value]) -> Vec<Value> {
        let Some(def) = schema.entity(entity) else { return values.to_vec(); };
        values
            .iter()
            .enumerate()
            .map(|(i, val)| match (def.fields.get(i).map(|f| &f.ty), val) {
                (Some(FieldType::Ref { entity: target, .. }), Value::Int(id)) => Value::Int(self.map_id(target, *id)),
                _ => val.clone(),
            })
            .collect()
    }

    fn map_statement(&self, schema: &Schema, st: &Statement) -> Statement {
        match st {
            Statement::Insert { entity, values } => {
                Statement::Insert { entity: *entity, values: self.map_values(schema, *entity, values) }
            }
            Statement::Update { entity, id, values } => {
                let table = schema.entity(*entity).map(|e| e.name.as_str()).unwrap_or("");
                Statement::Update {
                    entity: *entity,
                    id: self.map_id(table, *id),
                    values: self.map_values(schema, *entity, values),
                }
            }
            Statement::Delete { entity, filter } => {
                let table = schema.entity(*entity).map(|e| e.name.as_str()).unwrap_or("");
                Statement::Delete { entity: *entity, filter: self.map_filter(table, filter) }
            }
            Statement::Count { entity, filter } => {
                let table = schema.entity(*entity).map(|e| e.name.as_str()).unwrap_or("");
                Statement::Count { entity: *entity, filter: self.map_filter(table, filter) }
            }
            Statement::Select(q) => {
                let table = schema.entity(q.entity).map(|e| e.name.as_str()).unwrap_or("");
                Statement::Select(Select {
                    entity: q.entity,
                    filter: self.map_filter(table, &q.filter),
                    order: q.order.clone(),
                    limit: q.limit,
                    offset: q.offset,
                })
            }
            other => other.clone(),
        }
    }

    fn map_rows(&self, schema: &Schema, st: &Statement, rows: &[Vec<Value>]) -> Vec<Vec<Value>> {
        let Statement::Select(q) = st else { return rows.to_vec(); };
        let Some(def) = schema.entity(q.entity) else { return rows.to_vec(); };
        rows.iter()
            .map(|row| {
                row.iter()
                    .enumerate()
                    .map(|(idx, val)| {
                        if idx == 0 {
                            match val {
                                Value::Int(id) => Value::Int(self.map_id(&def.name, *id)),
                                _ => val.clone(),
                            }
                        } else {
                            match (def.fields.get(idx - 1).map(|f| &f.ty), val) {
                                (Some(FieldType::Ref { entity: target, .. }), Value::Int(id)) => {
                                    Value::Int(self.map_id(target, *id))
                                }
                                _ => val.clone(),
                            }
                        }
                    })
                    .collect()
            })
            .collect()
    }
}

/// Runs `steps` on a connection of each backend and reports every disagreement.
fn run_both<A: Connection, B: Connection>(c: &mut Checks, x: &mut A, y: &mut B, schema: &Schema, steps: &[Statement], ids: &mut IdMap, label: &str) {
    for (k, st) in steps.iter().enumerate() {
        let right_st = ids.map_statement(schema, st);
        if db_query::is_query(st) {
            let rx = x.query(schema, st);
            let ry = y.query(schema, &right_st);
            match (&rx, &ry) {
                (Ok(a), Ok(b)) => {
                    let mapped_a = ids.map_rows(schema, st, a);
                    c.ok(rows_eq(&mapped_a, b), &format!("{} step {}: rows differ: {} vs {}", label, k, show_rows(&mapped_a), show_rows(b)));
                }
                (Err(a), Err(b)) => c.ok(error_key(a) == error_key(b), &format!("{} step {}: errors differ: {} vs {}", label, k, describe(a), describe(b))),
                (Ok(a), Err(b)) => c.fail(format!("{} step {}: {} vs error {}", label, k, show_rows(a), describe(b))),
                (Err(a), Ok(b)) => c.fail(format!("{} step {}: error {} vs {}", label, k, describe(a), show_rows(b))),
            }
        } else {
            let rx = x.execute(schema, st);
            let ry = y.execute(schema, &right_st);
            if let Statement::Insert { entity, .. } = st {
                match (&rx, &ry) {
                    (Ok(ox), Ok(oy)) => {
                        let table = schema.entity(*entity).map(|e| e.name.as_str()).unwrap_or("");
                        let ok = ox.changed == oy.changed && ids.record_insert(table, ox.last_id, oy.last_id).is_ok();
                        c.ok(ok, &format!("{} step {}: insert changed/id mismatch: {} vs {}", label, k, show_outcome(&rx), show_outcome(&ry)));
                    }
                    _ => {
                        let kx = outcome_key(&rx, true);
                        let ky = outcome_key(&ry, true);
                        c.ok(kx == ky, &format!("{} step {}: {} vs {}", label, k, kx, ky));
                    }
                }
            } else {
                let kx = outcome_key(&rx, false);
                let ky = outcome_key(&ry, false);
                c.ok(kx == ky, &format!("{} step {}: {} vs {}", label, k, kx, ky));
            }
        }
    }
}

/// Entities that each carry ONE entity check, so a write can violate at most one constraint.
/// Fields: a Int{-100,100} null, b Int{-100,100} null, t Text{0,20} null, flag Bool null.
fn probe_schema() -> (Schema, usize) {
    let f = Operand::Field;
    let checks: Vec<(&str, Check)> = vec![
        ("lt", Check::Cmp { left: f(0), op: CmpOp::Lt, right: f(1) }),
        ("or_null", Check::Or(vec![Check::Cmp { left: f(0), op: CmpOp::Lt, right: f(1) }, Check::IsNull(0)])),
        ("not_both_pos", Check::Not(Box::new(Check::And(vec![Check::Cmp { left: f(0), op: CmpOp::Gt, right: Operand::Int(0) }, Check::Cmp { left: f(1), op: CmpOp::Gt, right: Operand::Int(0) }])))),
        ("len_le_a", Check::Cmp { left: Operand::Len(2), op: CmpOp::Le, right: f(0) }),
        ("len_ne_3", Check::Cmp { left: Operand::Len(2), op: CmpOp::Ne, right: Operand::Int(3) }),
        ("not_null_t", Check::Not(Box::new(Check::IsNull(2)))),
        ("empty_and", Check::And(Vec::new())),
        ("empty_or", Check::Or(Vec::new())),
        ("not_empty_or", Check::Not(Box::new(Check::Or(Vec::new())))),
        ("eq_or_ne", Check::Or(vec![Check::Cmp { left: f(0), op: CmpOp::Eq, right: f(1) }, Check::Cmp { left: f(0), op: CmpOp::Ne, right: f(1) }])),
        ("flag_implies_a", Check::Or(vec![Check::Not(Box::new(Check::Cmp { left: f(3), op: CmpOp::Eq, right: Operand::Int(1) })), Check::Cmp { left: f(0), op: CmpOp::Ge, right: Operand::Int(1) }])),
        ("nested", Check::Not(Box::new(Check::Or(vec![Check::And(vec![Check::IsNull(0), Check::Cmp { left: f(1), op: CmpOp::Le, right: Operand::Int(-1) }]), Check::Not(Box::new(Check::Cmp { left: f(1), op: CmpOp::Ge, right: f(0) }))])))),
    ];
    let n = checks.len();
    let mut entities = Vec::new();
    for (name, check) in checks {
        entities.push(EntityDef {
            name: format!("probe_{}", name),
            fields: vec![
                field("a", FieldType::Int { min: -100, max: 100 }, true, None),
                field("b", FieldType::Int { min: -100, max: 100 }, true, None),
                field("t", FieldType::Text { min_len: 0, max_len: 20 }, true, None),
                field("flag", FieldType::Bool, true, None),
            ],
            uniques: Vec::new(),
            checks: vec![NamedCheck { name: name.to_string(), check }],
        });
    }
    match Schema::new(entities) {
        Ok(s) => (s, n),
        Err(_) => (Schema::empty(), 0),
    }
}

/// Differential cases between two fresh databases (normally MemBackend and SqliteBackend).
pub fn differential<A: Backend, B: Backend>(left: &A, right: &B) -> Checks {
    let mut c = Checks::new("differential");
    let (mut x, mut y) = match (left.connect(OpenMode::ReadWrite), right.connect(OpenMode::ReadWrite)) {
        (Ok(x), Ok(y)) => (x, y),
        _ => {
            c.fail("connect".to_string());
            return c;
        }
    };

    // Q7: CHECK text vs check_holds, on every combination of a few interesting values.
    let mut ids = IdMap::default();
    let (p, n) = probe_schema();
    c.ok(n > 0, "probe schema is well-formed");
    let mut ddl = vec![Statement::MetaInit];
    for e in 0..n {
        ddl.push(Statement::CreateTable { entity: e });
    }
    run_both(&mut c, &mut x, &mut y, &p, &ddl, &mut ids, "probe ddl");
    let ints = [Value::Null, Value::Int(-1), Value::Int(0), Value::Int(1), Value::Int(3), Value::Int(4)];
    let texts = [Value::Null, text(""), text("abc"), text("\u{e9}\u{e9}"), text("abcd")];
    let flags = [Value::Null, Value::Int(0), Value::Int(1)];
    let mut steps = Vec::new();
    for e in 0..n {
        for va in &ints {
            for vb in &ints {
                for vt in &texts {
                    for vf in &flags {
                        steps.push(insert(e, vec![va.clone(), vb.clone(), vt.clone(), vf.clone()]));
                    }
                }
            }
        }
        steps.push(Statement::Count { entity: e, filter: Filter::All });
    }
    run_both(&mut c, &mut x, &mut y, &p, &steps, &mut ids, "Q7 checks");

    // Filters with nulls on the probe rows: three-valued WHERE vs the interpreter.
    let a = || Col::Field(0);
    let b = || Col::Field(1);
    let t = || Col::Field(2);
    let filters = vec![
        cmp(a(), CmpOp::Lt, Value::Int(1)),
        Filter::Not(Box::new(cmp(a(), CmpOp::Lt, Value::Int(1)))),
        Filter::Not(Box::new(Filter::Not(Box::new(cmp(a(), CmpOp::Lt, Value::Int(1)))))),
        Filter::And(vec![cmp(a(), CmpOp::Ge, Value::Int(0)), cmp(b(), CmpOp::Ne, Value::Int(3))]),
        Filter::Or(vec![cmp(a(), CmpOp::Eq, Value::Int(0)), Filter::IsNull(b())]),
        Filter::Not(Box::new(Filter::Or(vec![cmp(a(), CmpOp::Eq, Value::Int(0)), cmp(b(), CmpOp::Eq, Value::Int(1))]))),
        Filter::In { col: b(), values: vec![Value::Int(-1), Value::Int(4)] },
        Filter::Not(Box::new(Filter::In { col: b(), values: vec![Value::Int(-1), Value::Int(4)] })),
        cmp(t(), CmpOp::Gt, text("ab")),
        cmp(t(), CmpOp::Le, text("")),
        Filter::NotNull(t()),
        Filter::And(vec![Filter::NotNull(a()), Filter::Not(Box::new(Filter::IsNull(b())))]),
        Filter::Or(Vec::new()),
        Filter::Not(Box::new(Filter::And(Vec::new()))),
        cmp(Col::Id, CmpOp::Le, Value::Int(40)),
    ];
    let mut queries = Vec::new();
    for e in [0usize, 6] {
        for f in &filters {
            queries.push(Statement::Select(select(e, f.clone(), vec![(a(), Dir::Asc)], None, 0)));
            queries.push(Statement::Select(select(e, f.clone(), vec![(t(), Dir::Desc), (b(), Dir::Asc)], Some(7), 3)));
            queries.push(Statement::Count { entity: e, filter: f.clone() });
        }
    }
    run_both(&mut c, &mut x, &mut y, &p, &queries, &mut ids, "filters");
    let deletes = vec![
        Statement::Delete { entity: 6, filter: Filter::Not(Box::new(cmp(a(), CmpOp::Gt, Value::Int(0)))) },
        Statement::Count { entity: 6, filter: Filter::All },
        Statement::Delete { entity: 6, filter: Filter::IsNull(t()) },
        Statement::Select(select(6, Filter::All, vec![(b(), Dir::Desc)], None, 0)),
    ];
    run_both(&mut c, &mut x, &mut y, &p, &deletes, &mut ids, "deletes");

    // The example schema: DDL, writes that each violate at most one constraint, cascades.
    let s = db_schema::example::schema();
    let mut ddl = Vec::new();
    for e in 0..s.len() {
        ddl.push(Statement::CreateTable { entity: e });
    }
    ddl.push(Statement::CreateUnique { entity: TAG, unique: 0 });
    ddl.push(Statement::CreateUnique { entity: NOTE, unique: 0 });
    ddl.push(Statement::CreateUnique { entity: NOTE_TAG, unique: 0 });
    ddl.push(Statement::CreateRefIndex { entity: NOTE_TAG, field: 0 });
    ddl.push(Statement::CreateRefIndex { entity: NOTE_TAG, field: 1 });
    ddl.push(Statement::MetaPut { body: "example".to_string() });
    ddl.push(Statement::MetaGet);
    run_both(&mut c, &mut x, &mut y, &s, &ddl, &mut ids, "example ddl");
    let mut w = Vec::new();
    for k in 0..6 {
        w.push(insert(TAG, tag_row(&format!("tag{}", k))));
    }
    w.push(insert(TAG, tag_row("tag3")));
    w.push(insert(TAG, tag_row("")));
    w.push(insert(TAG, tag_row(&"x".repeat(41))));
    for k in 0..8i64 {
        let due = if k % 3 == 0 { None } else { Some(k * 10) };
        w.push(insert(NOTE, note_row(&format!("note {}", k), k % 5 + 1, k % 2, k, due)));
    }
    w.push(insert(NOTE, note_row("note 1", 1, 0, 0, None)));
    w.push(insert(NOTE, note_row("late", 1, 0, 50, Some(49))));
    w.push(insert(NOTE, note_row("early", 1, 0, 50, Some(50))));
    let mut heavy = note_row("heavy", 1, 0, 0, None);
    heavy[7] = Value::Blob(vec![1u8; 64]);
    w.push(insert(NOTE, heavy.clone()));
    heavy[0] = text("heavier");
    heavy[7] = Value::Blob(vec![1u8; 65]);
    w.push(insert(NOTE, heavy));
    for (n, t) in [(1i64, 1i64), (1, 2), (2, 2), (3, 4), (2, 2), (99, 1), (1, 99), (5, 5)] {
        w.push(insert(NOTE_TAG, vec![Value::Int(n), Value::Int(t)]));
    }
    w.push(Statement::Update { entity: NOTE, id: 2, values: note_row("renamed", 2, 1, 1, Some(1)) });
    w.push(Statement::Update { entity: NOTE, id: 2, values: note_row("note 3", 2, 1, 1, Some(1)) });
    w.push(Statement::Update { entity: NOTE, id: 77, values: note_row("ghost", 2, 1, 1, Some(1)) });
    w.push(Statement::Delete { entity: TAG, filter: cmp(Col::Id, CmpOp::Eq, Value::Int(2)) });
    w.push(Statement::Delete { entity: TAG, filter: cmp(Col::Id, CmpOp::Eq, Value::Int(6)) });
    w.push(Statement::Delete { entity: NOTE, filter: cmp(Col::Id, CmpOp::Le, Value::Int(2)) });
    w.push(Statement::Select(select(NOTE_TAG, Filter::All, Vec::new(), None, 0)));
    w.push(Statement::Delete { entity: TAG, filter: cmp(Col::Id, CmpOp::Eq, Value::Int(2)) });
    w.push(insert(TAG, tag_row("after delete")));
    w.push(Statement::Select(select(NOTE, Filter::All, vec![(Col::Field(NOTE_DUE_DAY), Dir::Desc), (Col::Field(NOTE_TITLE), Dir::Asc)], None, 0)));
    w.push(Statement::Select(select(TAG, Filter::All, vec![(Col::Field(0), Dir::Desc)], Some(3), 1)));
    w.push(Statement::Count { entity: NOTE_TAG, filter: Filter::All });
    run_both(&mut c, &mut x, &mut y, &s, &w, &mut ids, "example writes");

    // Transactions on both sides: rollback, then commit, then compare the final state.
    let saved_ids = ids.clone();
    let _ = (x.begin(TxMode::Write), y.begin(TxMode::Write));
    run_both(&mut c, &mut x, &mut y, &s, &[insert(TAG, tag_row("tx-a")), insert(TAG, tag_row("tx-a"))], &mut ids, "tx 1");
    let _ = (x.rollback(), y.rollback());
    ids = saved_ids;
    let _ = (x.begin(TxMode::Write), y.begin(TxMode::Write));
    run_both(&mut c, &mut x, &mut y, &s, &[insert(TAG, tag_row("tx-b")), Statement::Delete { entity: NOTE, filter: Filter::All }], &mut ids, "tx 2");
    let _ = (x.commit(), y.commit());
    let fin = vec![
        Statement::Select(select(TAG, Filter::All, Vec::new(), None, 0)),
        Statement::Select(select(NOTE, Filter::All, Vec::new(), None, 0)),
        Statement::Select(select(NOTE_TAG, Filter::All, Vec::new(), None, 0)),
        insert(TAG, tag_row("last")),
    ];
    run_both(&mut c, &mut x, &mut y, &s, &fin, &mut ids, "final state");
    c
}

// ---------------------------------------------------------------------------------------------
// Concurrency stress: writers on their own connections, readers in snapshots, at once.

/// `writers` threads each commit `per_writer` write transactions (retrying on Busy) while
/// `readers` threads keep reading in Read transactions and check that the tag count never
/// goes down and never shows a half-done transaction. Needs a fresh database.
pub fn stress<B: Backend>(backend: &B, writers: usize, per_writer: usize, readers: usize) -> Checks {
    let mut c = Checks::new("stress");
    let s = Arc::new(db_schema::example::schema());
    {
        let mut setup = match backend.connect(OpenMode::ReadWrite) {
            Ok(conn) => conn,
            Err(e) => {
                c.fail(format!("connect: {}", describe(&e)));
                return c;
            }
        };
        if let Err(e) = create_all(&mut setup, &s) {
            c.fail(format!("create schema: {}", describe(&e)));
            return c;
        }
    }
    let mut write_conns = Vec::new();
    for _ in 0..writers {
        match backend.connect(OpenMode::ReadWrite) {
            Ok(conn) => write_conns.push(conn),
            Err(e) => {
                c.fail(format!("connect writer: {}", describe(&e)));
                return c;
            }
        }
    }
    let mut read_conns = Vec::new();
    for _ in 0..readers {
        match backend.connect(OpenMode::ReadOnly) {
            Ok(conn) => read_conns.push(conn),
            Err(e) => {
                c.fail(format!("connect reader: {}", describe(&e)));
                return c;
            }
        }
    }
    let done = Arc::new(AtomicBool::new(false));
    let busy_retries = Arc::new(AtomicU64::new(0));
    let mut writer_handles = Vec::new();
    for (w, mut conn) in write_conns.into_iter().enumerate() {
        let s = s.clone();
        let busy_retries = busy_retries.clone();
        writer_handles.push(thread::spawn(move || -> Vec<String> {
            let mut errors = Vec::new();
            for i in 0..per_writer {
                let mut attempts = 0u32;
                loop {
                    attempts += 1;
                    if attempts > 10_000 {
                        errors.push(format!("writer {} gave up on {}", w, i));
                        break;
                    }
                    match conn.begin(TxMode::Write) {
                        Ok(()) => {}
                        Err(DbError::Busy) => {
                            busy_retries.fetch_add(1, AtomicOrdering::Relaxed);
                            thread::sleep(Duration::from_micros(200));
                            continue;
                        }
                        Err(e) => {
                            errors.push(format!("writer {} begin: {}", w, describe(&e)));
                            break;
                        }
                    }
                    // Two rows per transaction: a tag and a note, so a reader that sees a
                    // different count of each has seen half a transaction.
                    let r1 = conn.execute(&s, &insert(TAG, tag_row(&format!("w{}-{}", w, i))));
                    let r2 = conn.execute(&s, &insert(NOTE, note_row(&format!("w{}-{}", w, i), 1, 0, 0, None)));
                    if r1.is_err() || r2.is_err() {
                        errors.push(format!("writer {} insert: {} / {}", w, show_outcome(&r1), show_outcome(&r2)));
                        let _ = conn.rollback();
                        break;
                    }
                    match conn.commit() {
                        Ok(()) => break,
                        Err(DbError::Busy) => {
                            let _ = conn.rollback();
                            busy_retries.fetch_add(1, AtomicOrdering::Relaxed);
                        }
                        Err(e) => {
                            errors.push(format!("writer {} commit: {}", w, describe(&e)));
                            let _ = conn.rollback();
                            break;
                        }
                    }
                }
            }
            errors
        }));
    }
    let reads = Arc::new(AtomicU64::new(0));
    let mut reader_handles = Vec::new();
    for (r, mut conn) in read_conns.into_iter().enumerate() {
        let s = s.clone();
        let done = done.clone();
        let reads = reads.clone();
        reader_handles.push(thread::spawn(move || -> Vec<String> {
            let mut errors = Vec::new();
            let mut last = 0i64;
            loop {
                let finished = done.load(AtomicOrdering::Acquire);
                if let Err(e) = conn.begin(TxMode::Read) {
                    errors.push(format!("reader {} begin: {}", r, describe(&e)));
                    break;
                }
                let tags = count(&mut conn, &s, TAG, Filter::All);
                let notes = count(&mut conn, &s, NOTE, Filter::All);
                let _ = conn.rollback();
                reads.fetch_add(1, AtomicOrdering::Relaxed);
                if tags != notes {
                    errors.push(format!("reader {} saw half a transaction: {} tags, {} notes", r, tags, notes));
                }
                if tags < last {
                    errors.push(format!("reader {} saw the count go down: {} -> {}", r, last, tags));
                }
                last = tags;
                if finished || errors.len() > 3 {
                    break;
                }
            }
            errors
        }));
    }
    let mut errors = Vec::new();
    for h in writer_handles {
        match h.join() {
            Ok(e) => errors.extend(e),
            Err(_) => errors.push("a writer panicked".to_string()),
        }
    }
    done.store(true, AtomicOrdering::Release);
    for h in reader_handles {
        match h.join() {
            Ok(e) => errors.extend(e),
            Err(_) => errors.push("a reader panicked".to_string()),
        }
    }
    for e in errors {
        c.fail(e);
    }
    let mut check = match backend.connect(OpenMode::ReadWrite) {
        Ok(conn) => conn,
        Err(e) => {
            c.fail(format!("connect for the final count: {}", describe(&e)));
            return c;
        }
    };
    let want = (writers * per_writer) as i64;
    let tags = count(&mut check, &s, TAG, Filter::All);
    let notes = count(&mut check, &s, NOTE, Filter::All);
    c.ok(tags == want && notes == want, &format!("final counts {} tags, {} notes, want {}", tags, notes, want));
    match check.query(&s, &Statement::Select(select(TAG, Filter::All, vec![(Col::Id, Dir::Asc)], None, 0))) {
        Ok(rows) => {
            let ids = ids_of(&rows);
            let dense = ids.iter().enumerate().all(|(k, id)| *id == k as i64 + 1);
            c.ok(dense, "committed ids are 1..n with no gaps (no rolled-back transaction consumed one)");
        }
        Err(e) => c.fail(format!("final select: {}", describe(&e))),
    }
    c.ok(reads.load(AtomicOrdering::Relaxed) > 0, "readers ran");
    c
}
