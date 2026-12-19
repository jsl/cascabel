//! db_query's self-check (DESIGN.md section 8). Rust dialect. One line per FAILED check.
//!
//! Covers: golden SQL for every statement kind on the worked example (including the full `note`
//! table); placeholder numbering and parameter lists (Q1, Q3) over a generated corpus;
//! non-interference (Q2) on sampled statement pairs of equal shape with hostile values;
//! `render` failing exactly when `statement_check` fails; `statement_check` rejections; `diff`
//! cases and the Safe policy (Q5, Q6); every `store` operation against a scripted fake
//! `Connection`; and rendering and store calls from many threads at once.

use std::collections::VecDeque;
use std::sync::Arc;
use std::thread;

use db_schema::example::{
    schema as example_schema, NOTE, NOTE_DUE_DAY, NOTE_PINNED, NOTE_PRIORITY, NOTE_STATUS, NOTE_TAG, NOTE_TAG_NOTE,
    NOTE_TAG_TAG, NOTE_TITLE, TAG, TAG_NAME,
};
use db_schema::{
    column_type, row_check, values_eq, Changeset, CmpOp, ColumnType, EntityDef, FieldDef, FieldType, Issue, IssueCode,
    OnDelete, Schema, Target, UniqueDef, ValidRow, Value,
};

use crate::ast::{by_id, by_ref, by_unique, is_query, Col, Dir, Filter, Rendered, Select, Statement};
use crate::ast::{MAX_IN_VALUES, MAX_PARAMS};
use crate::backend::{Connection, Outcome, TxMode};
use crate::error::{describe, is_retryable, ConstraintKind, DbError};
use crate::migrate::{diff, is_destructive, policy_check, step_describe, step_statement, MigratePolicy, Step};
use crate::render::{render, statement_check};
use crate::store::{self, StoreRule};

pub fn self_check() -> Vec<String> {
    run_counted().1
}

/// (number of checks, failure lines).
pub fn run_counted() -> (usize, Vec<String>) {
    let mut t = Tally { total: 0, failures: Vec::new() };
    golden_ddl(&mut t);
    golden_data(&mut t);
    rejections(&mut t);
    corpus_properties(&mut t);
    non_interference(&mut t);
    diff_cases(&mut t);
    store_cases(&mut t);
    migrate_cases(&mut t);
    errors(&mut t);
    concurrency(&mut t);
    (t.total, t.failures)
}

struct Tally {
    total: usize,
    failures: Vec<String>,
}

impl Tally {
    fn ok(&mut self, name: &str, passed: bool) {
        self.total += 1;
        if !passed {
            self.failures.push(format!("FAIL {}", name));
        }
    }
    fn eq(&mut self, name: &str, got: &str, want: &str) {
        self.total += 1;
        if got != want {
            self.failures.push(format!("FAIL {}\n  got:  {}\n  want: {}", name, got, want));
        }
    }
    fn sql(&mut self, name: &str, schema: &Schema, st: &Statement, want: &str) -> Option<Rendered> {
        match render(schema, st) {
            Ok(r) => {
                self.eq(name, &r.sql, want);
                Some(r)
            }
            Err(e) => {
                self.ok(&format!("{} (render failed: {})", name, describe(&e)), false);
                None
            }
        }
    }
    fn params(&mut self, name: &str, r: &Option<Rendered>, want: &[Value]) {
        let passed = match r {
            Some(r) => values_eq(&r.params, want),
            None => false,
        };
        self.ok(&format!("{} params", name), passed);
    }
}

fn int(v: i64) -> Value {
    Value::Int(v)
}
fn text(s: &str) -> Value {
    Value::Text(s.to_string())
}
fn is_misuse<T>(r: &Result<T, DbError>) -> bool {
    matches!(r, Err(DbError::Misuse(_)))
}

// ---- golden DDL ---------------------------------------------------------------------------------

const NOTE_TABLE: &str = concat!(
    "CREATE TABLE \"note\" (\"id\" INTEGER PRIMARY KEY AUTOINCREMENT, ",
    "\"title\" TEXT NOT NULL, \"body\" TEXT NOT NULL DEFAULT '', ",
    "\"priority\" INTEGER NOT NULL DEFAULT 3, \"pinned\" INTEGER NOT NULL DEFAULT 0, ",
    "\"status\" TEXT NOT NULL DEFAULT 'draft', \"created_day\" INTEGER NOT NULL, ",
    "\"due_day\" INTEGER, \"author\" BLOB, ",
    "CONSTRAINT \"cf_note_title\" CHECK (length(CAST(\"title\" AS BLOB)) BETWEEN 1 AND 120), ",
    "CONSTRAINT \"cf_note_body\" CHECK (length(CAST(\"body\" AS BLOB)) BETWEEN 0 AND 10000), ",
    "CONSTRAINT \"cf_note_priority\" CHECK (\"priority\" BETWEEN 1 AND 5), ",
    "CONSTRAINT \"cf_note_pinned\" CHECK (\"pinned\" IN (0, 1)), ",
    "CONSTRAINT \"cf_note_status\" CHECK (\"status\" IN ('draft', 'published', 'archived')), ",
    "CONSTRAINT \"cf_note_created_day\" CHECK (\"created_day\" BETWEEN 0 AND 100000), ",
    "CONSTRAINT \"cf_note_due_day\" CHECK (\"due_day\" BETWEEN 0 AND 100000), ",
    "CONSTRAINT \"cf_note_author\" CHECK (length(\"author\") <= 64), ",
    "CONSTRAINT \"ck_note_due_after_created\" CHECK ((\"due_day\" >= \"created_day\"))) STRICT"
);

const NOTE_TAG_TABLE: &str = concat!(
    "CREATE TABLE \"note_tag\" (\"id\" INTEGER PRIMARY KEY AUTOINCREMENT, ",
    "\"note\" INTEGER NOT NULL REFERENCES \"note\" (\"id\") ON DELETE CASCADE, ",
    "\"tag\" INTEGER NOT NULL REFERENCES \"tag\" (\"id\") ON DELETE RESTRICT, ",
    "CONSTRAINT \"cf_note_tag_note\" CHECK (\"note\" >= 1), ",
    "CONSTRAINT \"cf_note_tag_tag\" CHECK (\"tag\" >= 1)) STRICT"
);

fn example_defs() -> Vec<EntityDef> {
    let s = example_schema();
    (0..s.len()).filter_map(|i| s.entity(i).map(|d| (**d).clone())).collect()
}

/// The example plus extra fields appended to `note` (for AddColumn and diff cases).
fn example_with(extra: Vec<FieldDef>) -> Schema {
    let mut defs = example_defs();
    for f in extra {
        defs[NOTE].fields.push(f);
    }
    schema_of(defs)
}

fn schema_of(defs: Vec<EntityDef>) -> Schema {
    match Schema::new(defs) {
        Ok(s) => s,
        Err(issues) => {
            let mut text = String::from("selfcheck: schema rejected:");
            for i in issues {
                text.push_str(&format!(" {}.{} {};", i.entity, i.item, i.message));
            }
            panic!("{}", text)
        }
    }
}

fn field(name: &str, ty: FieldType, nullable: bool, default: Option<Value>) -> FieldDef {
    FieldDef { name: name.to_string(), ty, nullable, default }
}

fn golden_ddl(t: &mut Tally) {
    let s = example_schema();
    t.ok("example schema has three entities", s.len() == 3);
    t.sql("ddl note_tag table (DESIGN 5.2 golden)", &s, &Statement::CreateTable { entity: NOTE_TAG }, NOTE_TAG_TABLE);
    t.sql(
        "ddl note_tag unique pair",
        &s,
        &Statement::CreateUnique { entity: NOTE_TAG, unique: 0 },
        "CREATE UNIQUE INDEX \"uq_note_tag_pair\" ON \"note_tag\" (\"note\", \"tag\")",
    );
    t.sql(
        "ddl note_tag ref index",
        &s,
        &Statement::CreateRefIndex { entity: NOTE_TAG, field: NOTE_TAG_NOTE },
        "CREATE INDEX \"ix_note_tag_note\" ON \"note_tag\" (\"note\")",
    );
    t.sql("ddl note table (full golden)", &s, &Statement::CreateTable { entity: NOTE }, NOTE_TABLE);
    t.sql(
        "ddl tag table",
        &s,
        &Statement::CreateTable { entity: TAG },
        "CREATE TABLE \"tag\" (\"id\" INTEGER PRIMARY KEY AUTOINCREMENT, \"name\" TEXT NOT NULL, \
         CONSTRAINT \"cf_tag_name\" CHECK (length(CAST(\"name\" AS BLOB)) BETWEEN 1 AND 40)) STRICT",
    );
    t.sql(
        "ddl note unique title",
        &s,
        &Statement::CreateUnique { entity: NOTE, unique: 0 },
        "CREATE UNIQUE INDEX \"uq_note_title\" ON \"note\" (\"title\")",
    );
    for st in [
        Statement::CreateTable { entity: NOTE },
        Statement::CreateUnique { entity: TAG, unique: 0 },
        Statement::MetaInit,
        Statement::MetaGet,
    ] {
        let r = render(&s, &st);
        t.ok("ddl has no parameters", matches!(&r, Ok(r) if r.params.is_empty()));
        t.ok("ddl is one statement, no semicolon", matches!(&r, Ok(r) if !r.sql.contains(';') && !r.sql.contains('\n')));
    }
    t.sql(
        "meta init",
        &s,
        &Statement::MetaInit,
        "CREATE TABLE IF NOT EXISTS \"_cascabel_meta\" (\"id\" INTEGER PRIMARY KEY CHECK (\"id\" = 1), \"body\" TEXT NOT NULL) STRICT",
    );
    t.sql("meta get", &s, &Statement::MetaGet, "SELECT \"body\" FROM \"_cascabel_meta\" WHERE \"id\" = 1");
    let r = t.sql(
        "meta put",
        &s,
        &Statement::MetaPut { body: "x'y\"z".to_string() },
        "INSERT INTO \"_cascabel_meta\" (\"id\", \"body\") VALUES (1, ?1) ON CONFLICT (\"id\") DO UPDATE SET \"body\" = excluded.\"body\"",
    );
    t.params("meta put", &r, &[text("x'y\"z")]);
    t.sql("drop table", &s, &Statement::DropTable { name: "old_things".into() }, "DROP TABLE \"old_things\"");
    t.sql("drop index", &s, &Statement::DropIndex { name: "uq_note_title".into() }, "DROP INDEX \"uq_note_title\"");

    // AddColumn: inline unnamed CHECK, negative integer literals, nullable Ref, Real, Enum, Text.
    let s2 = example_with(vec![
        field("rank", FieldType::Int { min: -5, max: 5 }, false, Some(int(-1))),
        field("parent", FieldType::Ref { entity: "note".into(), on_delete: OnDelete::SetNull }, true, None),
        field("score", FieldType::Real, true, None),
        field("kind", FieldType::Enum { names: vec!["a".into(), "b_2".into()] }, false, Some(text("a"))),
        field("label", FieldType::Text { min_len: 0, max_len: 8 }, false, Some(text("x y.z-1"))),
    ]);
    t.sql(
        "add column int with negative default",
        &s2,
        &Statement::AddColumn { entity: NOTE, field: 8 },
        "ALTER TABLE \"note\" ADD COLUMN \"rank\" INTEGER NOT NULL DEFAULT -1 CHECK (\"rank\" BETWEEN -5 AND 5)",
    );
    t.sql(
        "add column nullable ref",
        &s2,
        &Statement::AddColumn { entity: NOTE, field: 9 },
        "ALTER TABLE \"note\" ADD COLUMN \"parent\" INTEGER REFERENCES \"note\" (\"id\") ON DELETE SET NULL CHECK (\"parent\" >= 1)",
    );
    t.sql(
        "add column real has no check",
        &s2,
        &Statement::AddColumn { entity: NOTE, field: 10 },
        "ALTER TABLE \"note\" ADD COLUMN \"score\" REAL",
    );
    t.sql(
        "add column enum",
        &s2,
        &Statement::AddColumn { entity: NOTE, field: 11 },
        "ALTER TABLE \"note\" ADD COLUMN \"kind\" TEXT NOT NULL DEFAULT 'a' CHECK (\"kind\" IN ('a', 'b_2'))",
    );
    t.sql(
        "add column safe text default",
        &s2,
        &Statement::AddColumn { entity: NOTE, field: 12 },
        "ALTER TABLE \"note\" ADD COLUMN \"label\" TEXT NOT NULL DEFAULT 'x y.z-1' CHECK (length(CAST(\"label\" AS BLOB)) BETWEEN 0 AND 8)",
    );

    // Entity checks: every Check shape, Len, Int literals (negative too), empty And/Or.
    let mut defs = example_defs();
    defs[NOTE].checks.push(db_schema::NamedCheck {
        name: "shapes".into(),
        check: db_schema::Check::Or(vec![
            db_schema::Check::IsNull(NOTE_DUE_DAY),
            db_schema::Check::And(vec![
                db_schema::Check::Cmp {
                    left: db_schema::Operand::Len(NOTE_TITLE),
                    op: CmpOp::Le,
                    right: db_schema::Operand::Int(100),
                },
                db_schema::Check::Not(Box::new(db_schema::Check::Cmp {
                    left: db_schema::Operand::Field(NOTE_PRIORITY),
                    op: CmpOp::Ne,
                    right: db_schema::Operand::Int(-7),
                })),
                db_schema::Check::And(vec![]),
            ]),
            db_schema::Check::Or(vec![]),
        ]),
    });
    let s3 = schema_of(defs);
    let r = render(&s3, &Statement::CreateTable { entity: NOTE }).map(|r| r.sql).unwrap_or_default();
    let want = "CONSTRAINT \"ck_note_shapes\" CHECK (((\"due_day\" IS NULL) OR ((length(CAST(\"title\" AS BLOB)) <= 100) AND (NOT (\"priority\" <> -7)) AND 1) OR 0))) STRICT";
    let tail_start = r.len().saturating_sub(want.len());
    t.eq("entity check shapes render", r.get(tail_start..).unwrap_or(""), want);
}

// ---- golden data statements ---------------------------------------------------------------------

fn note_values() -> Vec<Value> {
    vec![text("hello"), text(""), int(3), int(0), text("draft"), int(10), Value::Null, Value::Blob(vec![1, 2])]
}

const NOTE_COLS: &str =
    "\"id\", \"title\", \"body\", \"priority\", \"pinned\", \"status\", \"created_day\", \"due_day\", \"author\"";

fn golden_data(t: &mut Tally) {
    let s = example_schema();
    let r = t.sql(
        "insert note",
        &s,
        &Statement::Insert { entity: NOTE, values: note_values() },
        "INSERT INTO \"note\" (\"title\", \"body\", \"priority\", \"pinned\", \"status\", \"created_day\", \"due_day\", \"author\") \
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8)",
    );
    t.params("insert note", &r, &note_values());
    let r = t.sql(
        "update note",
        &s,
        &Statement::Update { entity: NOTE, id: 7, values: note_values() },
        "UPDATE \"note\" SET \"title\" = ?1, \"body\" = ?2, \"priority\" = ?3, \"pinned\" = ?4, \"status\" = ?5, \
         \"created_day\" = ?6, \"due_day\" = ?7, \"author\" = ?8 WHERE \"id\" = ?9",
    );
    let mut want = note_values();
    want.push(int(7));
    t.params("update note", &r, &want);
    let r = t.sql(
        "delete by id",
        &s,
        &Statement::Delete { entity: NOTE, filter: Filter::Cmp { col: Col::Id, op: CmpOp::Eq, value: int(7) } },
        "DELETE FROM \"note\" WHERE (\"id\" = ?1)",
    );
    t.params("delete by id", &r, &[int(7)]);
    let r = t.sql(
        "select by_id",
        &s,
        &Statement::Select(by_id(NOTE, 7)),
        &format!("SELECT {} FROM \"note\" WHERE (\"id\" = ?1) ORDER BY \"id\" ASC LIMIT ?2 OFFSET ?3", NOTE_COLS),
    );
    t.params("select by_id", &r, &[int(7), int(1), int(0)]);

    let complex = Select {
        entity: NOTE,
        filter: Filter::And(vec![
            Filter::Cmp { col: Col::Field(NOTE_PINNED), op: CmpOp::Eq, value: int(1) },
            Filter::Or(vec![
                Filter::In { col: Col::Field(NOTE_STATUS), values: vec![text("draft"), text("published")] },
                Filter::IsNull(Col::Field(NOTE_DUE_DAY)),
            ]),
            Filter::Not(Box::new(Filter::Cmp { col: Col::Field(NOTE_PRIORITY), op: CmpOp::Lt, value: int(3) })),
        ]),
        order: vec![(Col::Field(NOTE_PRIORITY), Dir::Desc), (Col::Field(NOTE_TITLE), Dir::Asc)],
        limit: None,
        offset: 10,
    };
    let r = t.sql(
        "select complex",
        &s,
        &Statement::Select(complex),
        &format!(
            "SELECT {} FROM \"note\" WHERE ((\"pinned\" = ?1) AND ((\"status\" IN (?2, ?3)) OR (\"due_day\" IS NULL)) \
             AND (NOT (\"priority\" < ?4))) ORDER BY \"priority\" DESC, \"title\" ASC, \"id\" ASC LIMIT ?5 OFFSET ?6",
            NOTE_COLS
        ),
    );
    t.params("select complex", &r, &[int(1), text("draft"), text("published"), int(3), int(-1), int(10)]);

    let ops = [(CmpOp::Eq, "="), (CmpOp::Ne, "<>"), (CmpOp::Lt, "<"), (CmpOp::Le, "<="), (CmpOp::Gt, ">"), (CmpOp::Ge, ">=")];
    for (op, txt) in ops {
        t.sql(
            &format!("count with op {}", txt),
            &s,
            &Statement::Count { entity: TAG, filter: Filter::Cmp { col: Col::Field(TAG_NAME), op, value: text("x") } },
            &format!("SELECT COUNT(*) FROM \"tag\" WHERE (\"name\" {} ?1)", txt),
        );
    }
    t.sql("count all", &s, &Statement::Count { entity: TAG, filter: Filter::All }, "SELECT COUNT(*) FROM \"tag\" WHERE 1");
    t.sql("empty and", &s, &Statement::Count { entity: TAG, filter: Filter::And(vec![]) }, "SELECT COUNT(*) FROM \"tag\" WHERE 1");
    t.sql("empty or", &s, &Statement::Count { entity: TAG, filter: Filter::Or(vec![]) }, "SELECT COUNT(*) FROM \"tag\" WHERE 0");
    t.sql(
        "not null",
        &s,
        &Statement::Delete { entity: NOTE, filter: Filter::NotNull(Col::Field(NOTE_DUE_DAY)) },
        "DELETE FROM \"note\" WHERE (\"due_day\" IS NOT NULL)",
    );
    let q = by_unique(&s, NOTE_TAG, 0, &[int(3), int(4)]);
    t.ok("by_unique ok", q.is_ok());
    if let Ok(q) = q {
        let r = t.sql(
            "select by_unique pair",
            &s,
            &Statement::Select(q),
            "SELECT \"id\", \"note\", \"tag\" FROM \"note_tag\" WHERE ((\"note\" = ?1) AND (\"tag\" = ?2)) \
             ORDER BY \"id\" ASC LIMIT ?3 OFFSET ?4",
        );
        t.params("select by_unique pair", &r, &[int(3), int(4), int(1), int(0)]);
    }
    t.ok("by_unique wrong key length", is_misuse(&by_unique(&s, NOTE_TAG, 0, &[int(3)])));
    t.ok("by_unique unique out of range", is_misuse(&by_unique(&s, NOTE_TAG, 1, &[int(3)])));
    t.ok("by_unique entity out of range", is_misuse(&by_unique(&s, 3, 0, &[int(3)])));
    let r = t.sql(
        "select by_ref",
        &s,
        &Statement::Select(by_ref(NOTE_TAG, NOTE_TAG_TAG, 9)),
        "SELECT \"id\", \"note\", \"tag\" FROM \"note_tag\" WHERE (\"tag\" = ?1) ORDER BY \"id\" ASC LIMIT ?2 OFFSET ?3",
    );
    t.params("select by_ref", &r, &[int(9), int(-1), int(0)]);
    let r = t.sql(
        "select limit and offset",
        &s,
        &Statement::Select(Select { entity: TAG, filter: Filter::All, order: vec![], limit: Some(i64::MAX as u64), offset: 5 }),
        "SELECT \"id\", \"name\" FROM \"tag\" WHERE 1 ORDER BY \"id\" ASC LIMIT ?1 OFFSET ?2",
    );
    t.params("select limit and offset", &r, &[int(i64::MAX), int(5)]);

    t.ok("is_query select", is_query(&Statement::Select(by_id(0, 1))));
    t.ok("is_query count", is_query(&Statement::Count { entity: 0, filter: Filter::All }));
    t.ok("is_query metaget", is_query(&Statement::MetaGet));
    t.ok("is_query not insert", !is_query(&Statement::Insert { entity: 0, values: vec![] }));
    t.ok("is_query not metaput", !is_query(&Statement::MetaPut { body: String::new() }));
}

// ---- statement_check rejections ----------------------------------------------------------------

fn rejections(t: &mut Tally) {
    let s = example_schema();
    let s2 = example_with(vec![
        field("must", FieldType::Int { min: 0, max: 1 }, false, None),
        field("owner", FieldType::Ref { entity: "tag".into(), on_delete: OnDelete::Restrict }, false, Some(int(1))),
    ]);
    let cmp = |col: Col, value: Value| Filter::Cmp { col, op: CmpOp::Eq, value };
    let sel = |entity: usize, filter: Filter| Statement::Select(Select { entity, filter, order: vec![], limit: None, offset: 0 });
    let many = |n: usize| (0..n).map(|i| int(i as i64)).collect::<Vec<_>>();
    let deep = {
        let mut f = Filter::All;
        for _ in 0..40 {
            f = Filter::Not(Box::new(f));
        }
        f
    };
    let too_many_params = Filter::Or((0..3).map(|_| Filter::In { col: Col::Id, values: many(400) }).collect());
    let cases: Vec<(&str, &Schema, Statement)> = vec![
        ("entity out of range", &s, Statement::CreateTable { entity: 3 }),
        ("unique out of range", &s, Statement::CreateUnique { entity: TAG, unique: 1 }),
        ("ref index on non-ref", &s, Statement::CreateRefIndex { entity: NOTE, field: NOTE_TITLE }),
        ("ref index field out of range", &s, Statement::CreateRefIndex { entity: NOTE_TAG, field: 2 }),
        ("add column out of range", &s, Statement::AddColumn { entity: NOTE, field: 8 }),
        ("add column not null without default", &s2, Statement::AddColumn { entity: NOTE, field: 8 }),
        ("add column non-nullable ref", &s2, Statement::AddColumn { entity: NOTE, field: 9 }),
        ("add column existing not-null field", &s, Statement::AddColumn { entity: NOTE, field: NOTE_TITLE }),
        ("drop table bad name", &s, Statement::DropTable { name: "x\"; DROP TABLE note; --".into() }),
        ("drop table meta", &s, Statement::DropTable { name: "_cascabel_meta".into() }),
        ("drop index empty", &s, Statement::DropIndex { name: String::new() }),
        ("insert too few values", &s, Statement::Insert { entity: TAG, values: vec![] }),
        ("insert too many values", &s, Statement::Insert { entity: TAG, values: vec![text("a"), text("b")] }),
        ("insert wrong class", &s, Statement::Insert { entity: TAG, values: vec![int(1)] }),
        ("insert NaN", &s2, Statement::Insert { entity: NOTE, values: vec![Value::Real(f64::NAN)] }),
        ("insert entity out of range", &s, Statement::Insert { entity: 7, values: vec![] }),
        ("update wrong class", &s, Statement::Update { entity: TAG, id: 1, values: vec![Value::Blob(vec![])] }),
        ("cmp null value", &s, sel(TAG, cmp(Col::Field(TAG_NAME), Value::Null))),
        ("cmp wrong class", &s, sel(TAG, cmp(Col::Field(TAG_NAME), int(1)))),
        ("cmp id with text", &s, sel(TAG, cmp(Col::Id, text("1")))),
        ("cmp field out of range", &s, sel(TAG, cmp(Col::Field(1), text("a")))),
        ("in empty", &s, sel(TAG, Filter::In { col: Col::Id, values: vec![] })),
        ("in too long", &s, sel(TAG, Filter::In { col: Col::Id, values: many(MAX_IN_VALUES + 1) })),
        ("in with null", &s, sel(TAG, Filter::In { col: Col::Id, values: vec![int(1), Value::Null] })),
        ("in wrong class", &s, sel(TAG, Filter::In { col: Col::Id, values: vec![int(1), text("2")] })),
        ("is null out of range", &s, sel(TAG, Filter::IsNull(Col::Field(5)))),
        ("nested bad value", &s, sel(NOTE, Filter::Not(Box::new(Filter::Or(vec![Filter::All, cmp(Col::Field(NOTE_PINNED), text("1"))]))))),
        ("too deep", &s, sel(TAG, deep)),
        ("too many params", &s, sel(TAG, too_many_params)),
        ("order out of range", &s, Statement::Select(Select { entity: TAG, filter: Filter::All, order: vec![(Col::Field(3), Dir::Asc)], limit: None, offset: 0 })),
        ("limit above i64", &s, Statement::Select(Select { entity: TAG, filter: Filter::All, order: vec![], limit: Some(1u64 << 63), offset: 0 })),
        ("offset above i64", &s, Statement::Select(Select { entity: TAG, filter: Filter::All, order: vec![], limit: None, offset: u64::MAX })),
        ("delete bad filter", &s, Statement::Delete { entity: TAG, filter: cmp(Col::Field(TAG_NAME), Value::Real(1.0)) }),
        ("count bad entity", &s, Statement::Count { entity: 3, filter: Filter::All }),
    ];
    for (name, schema, st) in cases.iter() {
        let c = statement_check(schema, st);
        let r = render(schema, st);
        t.ok(&format!("reject: {}", name), matches!(c, Err(DbError::Misuse(_))));
        t.ok(&format!("render fails too: {}", name), matches!(r, Err(DbError::Misuse(_))));
    }
    // NaN in a Real column (the only class where it can appear)
    let mut defs = example_defs();
    defs[TAG].fields.push(field("weight", FieldType::Real, true, None));
    let sr = schema_of(defs);
    t.ok("insert NaN into a Real column", is_misuse(&render(&sr, &Statement::Insert { entity: TAG, values: vec![text("a"), Value::Real(f64::NAN)] })));
    t.ok("filter NaN on a Real column", is_misuse(&render(&sr, &sel(TAG, cmp(Col::Field(1), Value::Real(f64::NAN))))));
    t.ok("filter Real on a Real column", render(&sr, &sel(TAG, cmp(Col::Field(1), Value::Real(0.5)))).is_ok());
    // accepted at the edge
    t.ok("in with MAX_IN_VALUES", render(&s, &sel(TAG, Filter::In { col: Col::Id, values: many(MAX_IN_VALUES) })).is_ok());
    t.ok("insert Null in not-null is left to the database", render(&s, &Statement::Insert { entity: TAG, values: vec![Value::Null] }).is_ok());
    t.ok("out-of-bounds value is left to the database", render(&s, &Statement::Insert { entity: TAG, values: vec![text("")] }).is_ok());
    let exactly = Filter::Or(vec![
        Filter::In { col: Col::Id, values: many(500) },
        Filter::In { col: Col::Id, values: many(MAX_PARAMS - 2 - 500) },
    ]);
    let r = render(&s, &sel(TAG, exactly));
    t.ok("exactly MAX_PARAMS parameters", matches!(&r, Ok(r) if r.params.len() == MAX_PARAMS));
    let over = Filter::Or(vec![
        Filter::In { col: Col::Id, values: many(500) },
        Filter::In { col: Col::Id, values: many(MAX_PARAMS - 1 - 500) },
    ]);
    t.ok("MAX_PARAMS + 1 parameters refused", is_misuse(&render(&s, &sel(TAG, over))));
}

// ---- generated corpus: Q1, Q3, render iff check -------------------------------------------------

struct Rng(u64);
impl Rng {
    fn next(&mut self) -> u64 {
        // xorshift64*
        let mut x = self.0;
        x ^= x >> 12;
        x ^= x << 25;
        x ^= x >> 27;
        self.0 = x;
        x.wrapping_mul(0x2545F4914F6CDD1D)
    }
    fn below(&mut self, n: u64) -> u64 {
        if n == 0 { 0 } else { self.next() % n }
    }
    fn chance(&mut self, percent: u64) -> bool {
        self.below(100) < percent
    }
}

const HOSTILE: [&str; 8] = [
    "'; DROP TABLE note; --",
    "\" OR 1=1 --",
    "?1",
    "x' || (SELECT 1) || '",
    "\0nul",
    "Robert'); DROP TABLE tag;--",
    "\u{202e}rtl \u{1F600}",
    "",
];

fn gen_value(rng: &mut Rng, class: ColumnType) -> Value {
    match class {
        ColumnType::Integer => match rng.below(4) {
            0 => int(i64::MIN),
            1 => int(i64::MAX),
            _ => int(rng.next() as i64 % 1000),
        },
        ColumnType::Real => Value::Real((rng.below(2000) as f64) / 7.0 - 100.0),
        ColumnType::Text => {
            if rng.chance(50) {
                text(HOSTILE[rng.below(HOSTILE.len() as u64) as usize])
            } else {
                text(&format!("t{}", rng.below(100000)))
            }
        }
        ColumnType::Blob => Value::Blob((0..rng.below(8)).map(|_| rng.next() as u8).collect()),
    }
}

fn gen_col(rng: &mut Rng, def: &EntityDef) -> (Col, ColumnType) {
    let i = rng.below(def.fields.len() as u64 + 1) as usize;
    if i == def.fields.len() {
        (Col::Id, ColumnType::Integer)
    } else {
        (Col::Field(i), column_type(&def.fields[i].ty))
    }
}

/// A random filter. With `bad` > 0, each node has that percentage chance of being ill-formed.
fn gen_filter(rng: &mut Rng, def: &EntityDef, depth: u32, bad: u64) -> Filter {
    let pick = if depth >= 3 { rng.below(5) } else { rng.below(8) };
    let ops = [CmpOp::Eq, CmpOp::Ne, CmpOp::Lt, CmpOp::Le, CmpOp::Gt, CmpOp::Ge];
    match pick {
        0 => Filter::All,
        1 | 2 => {
            let (col, class) = gen_col(rng, def);
            let mut value = gen_value(rng, class);
            if rng.chance(bad) {
                value = if rng.chance(50) { Value::Null } else { gen_value(rng, ColumnType::Real) };
            }
            Filter::Cmp { col, op: ops[rng.below(6) as usize], value }
        }
        3 => {
            let (col, class) = gen_col(rng, def);
            let n = if rng.chance(bad) { 0 } else { 1 + rng.below(4) };
            Filter::In { col, values: (0..n).map(|_| gen_value(rng, class)).collect() }
        }
        4 => {
            let (col, _) = gen_col(rng, def);
            let col = if rng.chance(bad) { Col::Field(99) } else { col };
            if rng.chance(50) { Filter::IsNull(col) } else { Filter::NotNull(col) }
        }
        5 => Filter::And((0..rng.below(4)).map(|_| gen_filter(rng, def, depth + 1, bad)).collect()),
        6 => Filter::Or((0..rng.below(4)).map(|_| gen_filter(rng, def, depth + 1, bad)).collect()),
        _ => Filter::Not(Box::new(gen_filter(rng, def, depth + 1, bad))),
    }
}

fn gen_statement(rng: &mut Rng, schema: &Schema, bad: u64) -> Statement {
    let entity = rng.below(schema.len() as u64) as usize;
    let def: EntityDef = match schema.entity(entity) {
        Some(d) => (**d).clone(),
        None => return Statement::MetaGet,
    };
    let mut row = |rng: &mut Rng| -> Vec<Value> {
        let mut vs: Vec<Value> = def
            .fields
            .iter()
            .map(|f| if f.nullable && rng.chance(30) { Value::Null } else { gen_value(rng, column_type(&f.ty)) })
            .collect();
        if rng.chance(bad) {
            if rng.chance(50) {
                vs.pop();
            } else {
                vs[0] = gen_value(rng, ColumnType::Real);
            }
        }
        vs
    };
    let entity = if rng.chance(bad / 2) { 3 } else { entity };
    match rng.below(5) {
        0 => Statement::Insert { entity, values: row(rng) },
        1 => Statement::Update { entity, id: rng.below(100) as i64, values: row(rng) },
        2 => Statement::Delete { entity, filter: gen_filter(rng, &def, 0, bad) },
        3 => Statement::Count { entity, filter: gen_filter(rng, &def, 0, bad) },
        _ => {
            let order = (0..rng.below(3))
                .map(|_| (gen_col(rng, &def).0, if rng.chance(50) { Dir::Asc } else { Dir::Desc }))
                .collect();
            let limit = if rng.chance(50) { None } else { Some(rng.below(100)) };
            let limit = if rng.chance(bad) { Some(u64::MAX) } else { limit };
            Statement::Select(Select { entity, filter: gen_filter(rng, &def, 0, bad), order, limit, offset: rng.below(50) })
        }
    }
}

/// The left-to-right values of a statement (the spec `statement_values`, written independently).
fn statement_values(st: &Statement) -> Vec<Value> {
    fn filter_values(f: &Filter, out: &mut Vec<Value>) {
        match f {
            Filter::Cmp { value, .. } => out.push(value.clone()),
            Filter::In { values, .. } => out.extend(values.iter().cloned()),
            Filter::And(fs) | Filter::Or(fs) => fs.iter().for_each(|g| filter_values(g, out)),
            Filter::Not(g) => filter_values(g, out),
            _ => {}
        }
    }
    let mut out = Vec::new();
    match st {
        Statement::Insert { values, .. } => out.extend(values.iter().cloned()),
        Statement::Update { id, values, .. } => {
            out.extend(values.iter().cloned());
            out.push(int(*id));
        }
        Statement::Delete { filter, .. } | Statement::Count { filter, .. } => filter_values(filter, &mut out),
        Statement::Select(s) => {
            filter_values(&s.filter, &mut out);
            out.push(int(s.limit.map(|n| n as i64).unwrap_or(-1)));
            out.push(int(s.offset as i64));
        }
        Statement::MetaPut { body } => out.push(text(body)),
        _ => {}
    }
    out
}

/// Q1: the placeholders in `sql` are exactly ?1..?n in order, n = params.len().
fn placeholders_in_order(sql: &str, n: usize) -> bool {
    let b = sql.as_bytes();
    let mut expect = 1usize;
    let mut i = 0;
    while i < b.len() {
        if b[i] == b'?' {
            let mut j = i + 1;
            let mut k = 0usize;
            while j < b.len() && b[j].is_ascii_digit() {
                k = k * 10 + (b[j] - b'0') as usize;
                j += 1;
            }
            if j == i + 1 || k != expect {
                return false;
            }
            expect += 1;
            i = j;
        } else {
            i += 1;
        }
    }
    expect - 1 == n
}

fn corpus_properties(t: &mut Tally) {
    let s = example_schema();
    let mut rng = Rng(0x9E3779B97F4A7C15);
    let (mut q1, mut q3, mut iff, mut quotes, mut accepted, mut refused) = (0, 0, 0, 0, 0usize, 0usize);
    for i in 0..4000 {
        let bad = if i % 2 == 0 { 0 } else { 15 };
        let st = gen_statement(&mut rng, &s, bad);
        let c = statement_check(&s, &st);
        let r = render(&s, &st);
        if c.is_ok() != r.is_ok() {
            iff += 1;
        }
        match r {
            Ok(r) => {
                accepted += 1;
                if !placeholders_in_order(&r.sql, r.params.len()) {
                    q1 += 1;
                }
                if !values_eq(&r.params, &statement_values(&st)) {
                    q3 += 1;
                }
                // data statements carry no literal text at all
                if r.sql.contains('\'') || r.sql.contains("DROP") || r.sql.contains('\0') {
                    quotes += 1;
                }
            }
            Err(_) => refused += 1,
        }
    }
    t.ok(&format!("corpus: render ok iff statement_check ok ({} mismatches)", iff), iff == 0);
    t.ok(&format!("corpus: Q1 placeholders ?1..?n ({} bad)", q1), q1 == 0);
    t.ok(&format!("corpus: Q3 params are the statement's values in order ({} bad)", q3), q3 == 0);
    t.ok(&format!("corpus: no quote, DROP or NUL in data SQL ({} bad)", quotes), quotes == 0);
    t.ok(
        &format!("corpus: both accepted ({}) and refused ({}) statements were sampled", accepted, refused),
        accepted > 1000 && refused > 200,
    );
}

// ---- Q2: non-interference -----------------------------------------------------------------------

fn reshape_filter(rng: &mut Rng, def: &EntityDef, f: &Filter) -> Filter {
    let class_of = |col: &Col| match col {
        Col::Id => ColumnType::Integer,
        Col::Field(i) => def.fields.get(*i).map(|f| column_type(&f.ty)).unwrap_or(ColumnType::Integer),
    };
    let same_class = |rng: &mut Rng, col: &Col, v: &Value| match v {
        Value::Null => Value::Null,
        Value::Real(_) => gen_value(rng, ColumnType::Real),
        _ => gen_value(rng, class_of(col)),
    };
    match f {
        Filter::Cmp { col, op, value } => Filter::Cmp { col: col.clone(), op: *op, value: same_class(rng, col, value) },
        Filter::In { col, values } => {
            Filter::In { col: col.clone(), values: values.iter().map(|v| same_class(rng, col, v)).collect() }
        }
        Filter::And(fs) => Filter::And(fs.iter().map(|g| reshape_filter(rng, def, g)).collect()),
        Filter::Or(fs) => Filter::Or(fs.iter().map(|g| reshape_filter(rng, def, g)).collect()),
        Filter::Not(g) => Filter::Not(Box::new(reshape_filter(rng, def, g))),
        other => other.clone(),
    }
}

/// The same statement with every Value replaced by another of the same storage class (Null stays
/// Null), In lists of the same length, and new limit/offset numbers: the same shape.
fn reshape(rng: &mut Rng, schema: &Schema, st: &Statement) -> Statement {
    let def = |e: usize| schema.entity(e).map(|d| (**d).clone());
    let same_class = |rng: &mut Rng, v: &Value| match v {
        Value::Null => Value::Null,
        Value::Int(_) => gen_value(rng, ColumnType::Integer),
        Value::Real(_) => gen_value(rng, ColumnType::Real),
        Value::Text(_) => gen_value(rng, ColumnType::Text),
        Value::Blob(_) => gen_value(rng, ColumnType::Blob),
    };
    match st {
        Statement::Insert { entity, values } => {
            Statement::Insert { entity: *entity, values: values.iter().map(|v| same_class(rng, v)).collect() }
        }
        Statement::Update { entity, values, .. } => Statement::Update {
            entity: *entity,
            id: rng.next() as i64,
            values: values.iter().map(|v| same_class(rng, v)).collect(),
        },
        Statement::Delete { entity, filter } => match def(*entity) {
            Some(d) => Statement::Delete { entity: *entity, filter: reshape_filter(rng, &d, filter) },
            None => st.clone(),
        },
        Statement::Count { entity, filter } => match def(*entity) {
            Some(d) => Statement::Count { entity: *entity, filter: reshape_filter(rng, &d, filter) },
            None => st.clone(),
        },
        Statement::Select(s) => match def(s.entity) {
            Some(d) => Statement::Select(Select {
                entity: s.entity,
                filter: reshape_filter(rng, &d, &s.filter),
                order: s.order.clone(),
                limit: s.limit.map(|n| if n > i64::MAX as u64 { n } else { rng.below(1 << 40) }),
                offset: rng.below(1 << 40),
            }),
            None => st.clone(),
        },
        Statement::MetaPut { .. } => Statement::MetaPut { body: HOSTILE[rng.below(8) as usize].to_string() },
        other => other.clone(),
    }
}

fn non_interference(t: &mut Tally) {
    let s = example_schema();
    let mut rng = Rng(0xD1B54A32D192ED03);
    let (mut pairs, mut differ, mut verdicts) = (0usize, 0usize, 0usize);
    for i in 0..3000 {
        let st = gen_statement(&mut rng, &s, if i % 3 == 0 { 10 } else { 0 });
        let other = reshape(&mut rng, &s, &st);
        match (render(&s, &st), render(&s, &other)) {
            (Ok(a), Ok(b)) => {
                pairs += 1;
                if a.sql != b.sql {
                    differ += 1;
                }
            }
            (Err(_), Err(_)) => {}
            _ => verdicts += 1,
        }
    }
    // hand-picked pair: the classic payload against a plain value
    let a = Statement::Count { entity: TAG, filter: Filter::Cmp { col: Col::Field(TAG_NAME), op: CmpOp::Eq, value: text("work") } };
    let b = Statement::Count {
        entity: TAG,
        filter: Filter::Cmp { col: Col::Field(TAG_NAME), op: CmpOp::Eq, value: text("work' OR '1'='1") },
    };
    let same = matches!((render(&s, &a), render(&s, &b)), (Ok(x), Ok(y)) if x.sql == y.sql);
    t.ok("Q2 classic payload renders the same SQL", same);
    let mp = matches!(
        (render(&s, &Statement::MetaPut { body: "a".into() }), render(&s, &Statement::MetaPut { body: "'); DROP TABLE x;".into() })),
        (Ok(x), Ok(y)) if x.sql == y.sql
    );
    t.ok("Q2 MetaPut body is never in the SQL", mp);
    t.ok(
        &format!("Q2 sampled same-shape pairs render the same SQL ({} of {} differ)", differ, pairs),
        differ == 0 && pairs > 1500,
    );
    t.ok(&format!("Q2 same-shape pairs get the same verdict ({} differ)", verdicts), verdicts == 0);
}

// ---- diff ---------------------------------------------------------------------------------------

fn steps_text(schema: &Schema, steps: &[Step]) -> String {
    steps.iter().map(|s| step_describe(schema, s)).collect::<Vec<_>>().join("; ")
}

fn diff_text(old: &Schema, new: &Schema) -> String {
    match diff(old, new) {
        Ok(steps) => steps_text(new, &steps),
        Err(e) => describe(&e),
    }
}

fn diff_cases(t: &mut Tally) {
    let ex = example_schema();
    let empty = Schema::empty();
    t.ok("Q5 diff(s, s) is empty", matches!(diff(&ex, &ex), Ok(v) if v.is_empty()));
    t.ok("diff(empty, empty) is empty", matches!(diff(&empty, &empty), Ok(v) if v.is_empty()));
    t.eq(
        "diff from empty",
        &diff_text(&empty, &ex),
        "create table tag; create unique index uq_tag_name on tag (name); create table note; \
         create unique index uq_note_title on note (title); create table note_tag; \
         create unique index uq_note_tag_pair on note_tag (note, tag); \
         create index ix_note_tag_note on note_tag (note); create index ix_note_tag_tag on note_tag (tag)",
    );
    t.eq(
        "appended nullable and defaulted fields",
        &diff_text(
            &ex,
            &example_with(vec![
                field("extra", FieldType::Int { min: 0, max: 9 }, true, None),
                field("parent", FieldType::Ref { entity: "note".into(), on_delete: OnDelete::SetNull }, true, None),
                field("mood", FieldType::Enum { names: vec!["ok".into()] }, false, Some(text("ok"))),
            ]),
        ),
        "add column note.extra; add column note.parent; create index ix_note_parent on note (parent); add column note.mood",
    );
    t.eq(
        "appended not-null field without default",
        &diff_text(&ex, &example_with(vec![field("x", FieldType::Bool, false, None)])),
        "misuse: rebuild needed: note.x",
    );
    t.eq(
        "appended non-nullable ref",
        &diff_text(
            &ex,
            &example_with(vec![field(
                "t",
                FieldType::Ref { entity: "tag".into(), on_delete: OnDelete::Restrict },
                false,
                Some(int(1)),
            )]),
        ),
        "misuse: rebuild needed: note.t",
    );
    let mut d = example_defs();
    d[NOTE].fields[NOTE_PRIORITY].ty = FieldType::Int { min: 1, max: 9 };
    t.eq("changed bound", &diff_text(&ex, &schema_of(d)), "misuse: rebuild needed: note.priority");
    let mut d = example_defs();
    d[NOTE].fields[NOTE_DUE_DAY].nullable = false;
    t.eq("changed nullability", &diff_text(&ex, &schema_of(d)), "misuse: rebuild needed: note.due_day");
    let mut d = example_defs();
    d[NOTE].fields[NOTE_PRIORITY].default = Some(int(4));
    t.eq("changed default", &diff_text(&ex, &schema_of(d)), "misuse: rebuild needed: note.priority");
    let mut d = example_defs();
    if let FieldType::Enum { names } = &mut d[NOTE].fields[NOTE_STATUS].ty {
        names.push("deleted".into());
    }
    t.eq("changed enum", &diff_text(&ex, &schema_of(d)), "misuse: rebuild needed: note.status");
    let mut d = example_defs();
    d[NOTE].fields.pop();
    t.eq("removed field", &diff_text(&ex, &schema_of(d)), "misuse: rebuild needed: note.author");
    let mut d = example_defs();
    d[NOTE].fields.swap(6, 7);
    d[NOTE].checks.clear();
    t.eq("reordered fields", &diff_text(&ex, &schema_of(d)), "misuse: rebuild needed: note.due_day");
    let mut d = example_defs();
    d[NOTE].checks.clear();
    t.eq("removed check", &diff_text(&ex, &schema_of(d)), "misuse: rebuild needed: note.checks");
    let mut d = example_defs();
    d[NOTE].checks[0].check = db_schema::Check::Cmp {
        left: db_schema::Operand::Field(NOTE_DUE_DAY),
        op: CmpOp::Gt,
        right: db_schema::Operand::Field(5),
    };
    t.eq("changed check", &diff_text(&ex, &schema_of(d)), "misuse: rebuild needed: note.due_after_created");
    let mut d = example_defs();
    d[NOTE].uniques.push(UniqueDef { name: "day_prio".into(), fields: vec![5, NOTE_PRIORITY] });
    t.eq("new unique", &diff_text(&ex, &schema_of(d)), "create unique index uq_note_day_prio on note (created_day, priority)");
    let mut d = example_defs();
    d[NOTE].uniques.clear();
    let new = schema_of(d);
    t.eq("removed unique", &diff_text(&ex, &new), "drop index uq_note_title");
    t.ok("removed unique is destructive", matches!(diff(&ex, &new), Ok(v) if v.len() == 1 && is_destructive(&v[0])));
    let mut d = example_defs();
    d[NOTE].uniques[0].fields = vec![NOTE_STATUS];
    t.eq(
        "changed unique",
        &diff_text(&ex, &schema_of(d)),
        "drop index uq_note_title; create unique index uq_note_title on note (status)",
    );
    let mut d = example_defs();
    d.truncate(2);
    let two = schema_of(d);
    t.eq("removed entity", &diff_text(&ex, &two), "drop table note_tag");
    t.eq(
        "added entity",
        &diff_text(&two, &ex),
        "create table note_tag; create unique index uq_note_tag_pair on note_tag (note, tag); \
         create index ix_note_tag_note on note_tag (note); create index ix_note_tag_tag on note_tag (tag)",
    );
    t.eq("removed everything", &diff_text(&ex, &empty), "drop table note_tag; drop table note; drop table tag");

    // Q6 helper and step statements
    let drops = diff(&ex, &empty).unwrap_or_default();
    t.ok("Q6 Safe refuses destructive steps", is_misuse(&policy_check(&drops, MigratePolicy::Safe)));
    t.ok("AllowDestructive accepts them", policy_check(&drops, MigratePolicy::AllowDestructive).is_ok());
    let creates = diff(&empty, &ex).unwrap_or_default();
    t.ok("Safe accepts creations", policy_check(&creates, MigratePolicy::Safe).is_ok());
    t.ok("no creation is destructive", creates.iter().all(|s| !is_destructive(s)));
    let all_render = creates.iter().all(|s| render(&ex, &step_statement(s)).is_ok())
        && drops.iter().all(|s| render(&empty, &step_statement(s)).is_ok());
    t.ok("every diff step renders", all_render);
    t.ok(
        "step_statement maps DropTable",
        matches!(step_statement(&Step::DropTable { name: "x".into() }), Statement::DropTable { name } if name == "x"),
    );
}

// ---- store against a scripted fake connection ----------------------------------------------------

enum Reply {
    Exec(Result<Outcome, DbError>),
    Rows(Result<Vec<Vec<Value>>, DbError>),
}

/// Records each statement's rendered SQL (or `begin`/`commit`/`rollback`) and replays scripted
/// replies. With `auto`, it answers MetaGet from the last MetaPut and every execute with
/// `Outcome{1, 1}` once the script is empty.
struct Fake {
    log: Vec<String>,
    script: VecDeque<Reply>,
    auto: bool,
    meta: Option<String>,
    in_tx: bool,
}

impl Fake {
    fn new(script: Vec<Reply>) -> Fake {
        Fake { log: Vec::new(), script: script.into(), auto: false, meta: None, in_tx: false }
    }
    fn auto() -> Fake {
        Fake { log: Vec::new(), script: VecDeque::new(), auto: true, meta: None, in_tx: false }
    }
    fn record(&mut self, schema: &Schema, st: &Statement) -> Result<(), DbError> {
        let r = render(schema, st)?;
        self.log.push(r.sql);
        Ok(())
    }
}

impl Connection for Fake {
    fn execute(&mut self, schema: &Schema, st: &Statement) -> Result<Outcome, DbError> {
        if is_query(st) {
            return Err(DbError::Misuse("execute of a query".into()));
        }
        self.record(schema, st)?;
        if self.auto {
            if let Statement::MetaPut { body } = st {
                self.meta = Some(body.clone());
            }
        }
        match self.script.pop_front() {
            Some(Reply::Exec(r)) => r,
            Some(Reply::Rows(_)) => Err(DbError::Io("script: expected a query".into())),
            None if self.auto => Ok(Outcome { changed: 1, last_id: 1 }),
            None => Err(DbError::Io("script: no reply left".into())),
        }
    }
    fn query(&mut self, schema: &Schema, st: &Statement) -> Result<Vec<Vec<Value>>, DbError> {
        if !is_query(st) {
            return Err(DbError::Misuse("query of a non-query".into()));
        }
        self.record(schema, st)?;
        if self.auto && matches!(st, Statement::MetaGet) {
            return Ok(match &self.meta {
                Some(body) => vec![vec![text(body)]],
                None => vec![],
            });
        }
        match self.script.pop_front() {
            Some(Reply::Rows(r)) => r,
            Some(Reply::Exec(_)) => Err(DbError::Io("script: expected an execute".into())),
            None => Err(DbError::Io("script: no reply left".into())),
        }
    }
    fn begin(&mut self, _mode: TxMode) -> Result<(), DbError> {
        self.log.push("begin".into());
        self.in_tx = true;
        Ok(())
    }
    fn commit(&mut self) -> Result<(), DbError> {
        self.log.push("commit".into());
        self.in_tx = false;
        Ok(())
    }
    fn rollback(&mut self) -> Result<(), DbError> {
        self.log.push("rollback".into());
        self.in_tx = false;
        Ok(())
    }
    fn in_transaction(&self) -> bool {
        self.in_tx
    }
}

fn constraint(kind: ConstraintKind, entity: &str, name: &str) -> DbError {
    DbError::Constraint { kind, entity: entity.into(), name: name.into() }
}

fn valid_note(schema: &Schema, title: &str) -> ValidRow {
    let def = match schema.entity(NOTE) {
        Some(d) => d,
        None => panic!("selfcheck: no note entity"),
    };
    let mut cs = Changeset::for_insert(def);
    cs.put(NOTE_TITLE, text(title));
    cs.put(5, int(10));
    match cs.validate() {
        Ok(v) => v,
        Err(_) => panic!("selfcheck: example note did not validate"),
    }
}

fn valid_note_tag(schema: &Schema) -> ValidRow {
    let def = match schema.entity(NOTE_TAG) {
        Some(d) => d,
        None => panic!("selfcheck: no note_tag entity"),
    };
    let mut cs = Changeset::for_insert(def);
    cs.put(NOTE_TAG_NOTE, int(1));
    cs.put(NOTE_TAG_TAG, int(2));
    match cs.validate() {
        Ok(v) => v,
        Err(_) => panic!("selfcheck: example note_tag did not validate"),
    }
}

fn raw_note(id: i64, title: &str, priority: i64) -> Vec<Value> {
    vec![int(id), text(title), text(""), int(priority), int(0), text("draft"), int(10), Value::Null, Value::Null]
}

fn one_issue<T>(r: &Result<T, DbError>, code: IssueCode, target: Option<usize>, detail: &str) -> bool {
    match r {
        Err(DbError::Invalid(issues)) if issues.len() == 1 => {
            let i: &Issue = &issues[0];
            let target_ok = match (&i.target, target) {
                (Target::Field(a), Some(b)) => *a == b,
                (Target::Base, None) => true,
                _ => false,
            };
            i.code == code && target_ok && i.detail == detail
        }
        _ => false,
    }
}

fn at_most_three_pinned(conn: &mut Fake, schema: &Schema) -> Result<bool, DbError> {
    let pinned = Filter::Cmp { col: Col::Field(NOTE_PINNED), op: CmpOp::Eq, value: int(1) };
    Ok(store::count(conn, schema, NOTE, pinned)? <= 3)
}

fn store_cases(t: &mut Tally) {
    let s = example_schema();
    let note = valid_note(&s, "hello");

    let mut c = Fake::new(vec![Reply::Exec(Ok(Outcome { changed: 1, last_id: 42 }))]);
    t.ok("insert returns last_id", matches!(store::insert(&mut c, &s, &note), Ok(42)));
    t.ok("insert renders one INSERT", c.log.len() == 1 && c.log[0].starts_with("INSERT INTO \"note\""));

    let mut c = Fake::new(vec![Reply::Exec(Err(constraint(ConstraintKind::Unique, "note", "uq_note_title")))]);
    t.ok(
        "unique (one field) maps to NotUnique on the field",
        one_issue(&store::insert(&mut c, &s, &note), IssueCode::NotUnique, Some(NOTE_TITLE), "title"),
    );
    let nt = valid_note_tag(&s);
    let mut c = Fake::new(vec![Reply::Exec(Err(constraint(ConstraintKind::Unique, "note_tag", "uq_note_tag_pair")))]);
    t.ok("unique (pair) maps to NotUnique on Base", one_issue(&store::insert(&mut c, &s, &nt), IssueCode::NotUnique, None, "pair"));
    let mut c = Fake::new(vec![Reply::Exec(Err(constraint(ConstraintKind::Check, "note", "ck_note_due_after_created")))]);
    t.ok(
        "check maps to CheckFailed",
        one_issue(&store::insert(&mut c, &s, &note), IssueCode::CheckFailed, None, "ck_note_due_after_created"),
    );
    let mut c = Fake::new(vec![Reply::Exec(Err(constraint(ConstraintKind::NotNull, "note", "title")))]);
    t.ok(
        "not null maps to Required on the field",
        one_issue(&store::insert(&mut c, &s, &note), IssueCode::Required, Some(NOTE_TITLE), ""),
    );
    let mut c = Fake::new(vec![Reply::Exec(Err(constraint(ConstraintKind::ForeignKey, "note_tag", "")))]);
    t.ok("foreign key on write maps to MissingRef", one_issue(&store::insert(&mut c, &s, &nt), IssueCode::MissingRef, None, ""));
    let mut c = Fake::new(vec![Reply::Exec(Err(constraint(ConstraintKind::ForeignKey, "tag", "")))]);
    t.ok(
        "foreign key on delete maps to StillReferenced",
        one_issue(&store::delete(&mut c, &s, TAG, 2), IssueCode::StillReferenced, None, ""),
    );
    let mut c = Fake::new(vec![Reply::Exec(Err(DbError::Busy))]);
    t.ok("Busy passes through", matches!(store::insert(&mut c, &s, &note), Err(DbError::Busy)));

    // update
    let row = match s.entity(NOTE) {
        Some(def) => row_check(def, 7, raw_note(7, "hello", 3)[1..].to_vec()).ok(),
        None => None,
    };
    t.ok("row_check accepts the raw note", row.is_some());
    if let Some(row) = row {
        let mut cs = Changeset::for_update(&row);
        cs.put(NOTE_PRIORITY, int(5));
        if let Ok(upd) = cs.validate() {
            let mut c = Fake::new(vec![Reply::Exec(Ok(Outcome { changed: 1, last_id: 0 }))]);
            t.ok("update ok", store::update(&mut c, &s, &upd).is_ok());
            t.ok("update renders WHERE id", c.log.len() == 1 && c.log[0].ends_with("WHERE \"id\" = ?9"));
            let mut c = Fake::new(vec![Reply::Exec(Ok(Outcome { changed: 0, last_id: 0 }))]);
            t.ok("update of a missing id is NotFound", matches!(store::update(&mut c, &s, &upd), Err(DbError::NotFound)));
            let mut c = Fake::new(vec![]);
            t.ok("insert of an update row is Misuse", is_misuse(&store::insert(&mut c, &s, &upd)) && c.log.is_empty());
        } else {
            t.ok("update changeset validates", false);
        }
    }
    let mut c = Fake::new(vec![]);
    t.ok("update of an insert row is Misuse", is_misuse(&store::update(&mut c, &s, &note)) && c.log.is_empty());

    // a row validated against another schema version is refused
    let other = example_with(vec![field("extra", FieldType::Bool, true, None)]);
    let foreign = valid_note(&other, "x");
    let mut c = Fake::new(vec![]);
    t.ok("row from another schema version is Misuse", is_misuse(&store::insert(&mut c, &s, &foreign)));
    let s_copy = example_schema();
    let mut c = Fake::new(vec![Reply::Exec(Ok(Outcome { changed: 1, last_id: 5 }))]);
    t.ok("row from an equal schema value is accepted", matches!(store::insert(&mut c, &s_copy, &note), Ok(5)));

    // reads
    let mut c = Fake::new(vec![Reply::Rows(Ok(vec![raw_note(7, "hello", 3)]))]);
    let got = store::get(&mut c, &s, NOTE, 7);
    t.ok("get returns the checked row", matches!(&got, Ok(Some(r)) if r.id() == 7 && matches!(r.get(NOTE_TITLE), Some(Value::Text(x)) if x.as_str() == "hello")));
    t.ok("get renders select by id", c.log.len() == 1 && c.log[0].contains("WHERE (\"id\" = ?1)"));
    let mut c = Fake::new(vec![Reply::Rows(Ok(vec![]))]);
    t.ok("get of a missing id is None", matches!(store::get(&mut c, &s, NOTE, 7), Ok(None)));
    let mut c = Fake::new(vec![Reply::Rows(Ok(vec![raw_note(7, "hello", 9)]))]);
    t.ok("non-conforming stored row is Corrupt", matches!(store::get(&mut c, &s, NOTE, 7), Err(DbError::Corrupt(_))));
    let mut bad = raw_note(7, "hello", 3);
    bad[0] = text("7");
    let mut c = Fake::new(vec![Reply::Rows(Ok(vec![bad]))]);
    t.ok("non-integer id is Corrupt", matches!(store::get(&mut c, &s, NOTE, 7), Err(DbError::Corrupt(_))));
    let mut c = Fake::new(vec![Reply::Rows(Ok(vec![raw_note(0, "hello", 3)]))]);
    t.ok("id 0 is Corrupt", matches!(store::get(&mut c, &s, NOTE, 0), Err(DbError::Corrupt(_))));
    let mut short = raw_note(7, "hello", 3);
    short.pop();
    let mut c = Fake::new(vec![Reply::Rows(Ok(vec![short]))]);
    t.ok("short row is Corrupt", matches!(store::get(&mut c, &s, NOTE, 7), Err(DbError::Corrupt(_))));
    let mut c = Fake::new(vec![Reply::Rows(Ok(vec![vec![]]))]);
    t.ok("empty row is Corrupt", matches!(store::get(&mut c, &s, NOTE, 7), Err(DbError::Corrupt(_))));

    let mut c = Fake::new(vec![Reply::Rows(Ok(vec![vec![int(3), text("work")]]))]);
    let got = store::get_by(&mut c, &s, TAG, 0, &[text("work")]);
    t.ok("get_by returns the row", matches!(&got, Ok(Some(r)) if r.id() == 3));
    t.ok("get_by renders the unique filter", c.log.len() == 1 && c.log[0].contains("WHERE ((\"name\" = ?1))"));
    let mut c = Fake::new(vec![]);
    t.ok("get_by with a wrong key class is Misuse", is_misuse(&store::get_by(&mut c, &s, TAG, 0, &[int(1)])));

    let mut c = Fake::new(vec![Reply::Rows(Ok(vec![vec![int(1), int(7), int(2)], vec![int(4), int(7), int(3)]]))]);
    let got = store::referencing(&mut c, &s, NOTE_TAG, NOTE_TAG_NOTE, 7);
    t.ok("referencing returns rows", matches!(&got, Ok(v) if v.len() == 2 && v[1].id() == 4));
    let mut c = Fake::new(vec![]);
    t.ok("referencing a non-Ref field is Misuse", is_misuse(&store::referencing(&mut c, &s, NOTE, NOTE_TITLE, 7)));

    let mut c = Fake::new(vec![Reply::Rows(Ok(vec![raw_note(1, "a", 1), raw_note(2, "b", 2)]))]);
    let q = Select { entity: NOTE, filter: Filter::All, order: vec![(Col::Field(NOTE_PRIORITY), Dir::Asc)], limit: Some(10), offset: 0 };
    t.ok("select returns rows in backend order", matches!(store::select(&mut c, &s, &q), Ok(v) if v.len() == 2 && v[0].id() == 1));

    let mut c = Fake::new(vec![Reply::Rows(Ok(vec![vec![int(4)]]))]);
    t.ok("count", matches!(store::count(&mut c, &s, NOTE, Filter::All), Ok(4)));
    let mut c = Fake::new(vec![Reply::Rows(Ok(vec![vec![int(-1)]]))]);
    t.ok("negative count is Corrupt", matches!(store::count(&mut c, &s, NOTE, Filter::All), Err(DbError::Corrupt(_))));
    let mut c = Fake::new(vec![Reply::Rows(Ok(vec![]))]);
    t.ok("count without a row is Corrupt", matches!(store::count(&mut c, &s, NOTE, Filter::All), Err(DbError::Corrupt(_))));

    let mut c = Fake::new(vec![
        Reply::Exec(Ok(Outcome { changed: 1, last_id: 0 })),
        Reply::Exec(Ok(Outcome { changed: 0, last_id: 0 })),
    ]);
    t.ok("delete existing is true", matches!(store::delete(&mut c, &s, NOTE, 7), Ok(true)));
    t.ok("delete missing is false", matches!(store::delete(&mut c, &s, NOTE, 7), Ok(false)));
    t.eq("delete renders by id", c.log.first().map(|x| x.as_str()).unwrap_or(""), "DELETE FROM \"note\" WHERE (\"id\" = ?1)");
    let mut c = Fake::new(vec![Reply::Exec(Ok(Outcome { changed: 3, last_id: 0 }))]);
    let pinned = Filter::Cmp { col: Col::Field(NOTE_PINNED), op: CmpOp::Eq, value: int(1) };
    t.ok("delete_where returns the count", matches!(store::delete_where(&mut c, &s, NOTE, pinned), Ok(3)));
    let mut c = Fake::new(vec![]);
    t.ok("delete out of range is Misuse", is_misuse(&store::delete(&mut c, &s, 9, 1)));

    // rules
    let rules = vec![StoreRule { name: "at_most_three_pinned".to_string(), holds: at_most_three_pinned }];
    let mut c = Fake::new(vec![Reply::Rows(Ok(vec![vec![int(4)]]))]);
    t.ok(
        "rule false gives Rule(name)",
        matches!(store::check_rules(&mut c, &s, &rules), Err(DbError::Rule(n)) if n == "at_most_three_pinned"),
    );
    let mut c = Fake::new(vec![Reply::Rows(Ok(vec![vec![int(3)]]))]);
    t.ok("rule true passes", store::check_rules(&mut c, &s, &rules).is_ok());
    let mut c = Fake::new(vec![Reply::Rows(Err(DbError::Busy))]);
    t.ok("rule error passes through", matches!(store::check_rules(&mut c, &s, &rules), Err(DbError::Busy)));
    let cloned = rules[0].clone();
    t.ok("StoreRule clones", cloned.name == "at_most_three_pinned");
}

fn migrate_cases(t: &mut Tally) {
    let ex = example_schema();
    let mut c = Fake::auto();
    let stored = store::stored_schema(&mut c);
    t.ok("stored_schema before migrate is empty", matches!(&stored, Ok(s) if s.len() == 0));
    let planned = store::plan(&mut c, &ex);
    t.ok("plan reports 8 steps", matches!(&planned, Ok(v) if v.len() == 8));
    t.ok("plan executes nothing", c.log.iter().all(|l| l.starts_with("SELECT")));

    let mut c = Fake::auto();
    let steps = store::migrate(&mut c, &ex, MigratePolicy::Safe);
    t.ok("migrate fresh applies 8 steps", matches!(&steps, Ok(v) if v.len() == 8));
    t.ok(
        "migrate starts with MetaInit then MetaGet",
        c.log.len() == 11 && c.log[0].starts_with("CREATE TABLE IF NOT EXISTS") && c.log[1].starts_with("SELECT \"body\""),
    );
    let want = render(&ex, &Statement::CreateTable { entity: TAG }).map(|r| r.sql).unwrap_or_default();
    t.eq("migrate creates tag first", c.log.get(2).map(|s| s.as_str()).unwrap_or(""), &want);
    t.ok("migrate ends with MetaPut", c.log.last().map(|l| l.starts_with("INSERT INTO \"_cascabel_meta\"")).unwrap_or(false));
    t.ok("migrate does not begin or commit", !c.log.iter().any(|l| l == "begin" || l == "commit"));
    t.ok(
        "stored schema after migrate equals target",
        matches!(store::stored_schema(&mut c), Ok(s) if s.len() == 3 && diff(&s, &ex).map(|v| v.is_empty()).unwrap_or(false)),
    );
    let again = store::migrate(&mut c, &ex, MigratePolicy::Safe);
    t.ok("second migrate has no steps", matches!(&again, Ok(v) if v.is_empty()));

    let mut d = example_defs();
    d.truncate(2);
    let two = schema_of(d);
    let before = c.log.len();
    let refused = store::migrate(&mut c, &two, MigratePolicy::Safe);
    t.ok("Safe refuses dropping a table", is_misuse(&refused));
    let tail: Vec<&String> = c.log[before..].iter().collect();
    t.ok(
        "nothing applied after the refusal",
        tail.len() == 2 && !tail.iter().any(|l| l.starts_with("DROP") || l.starts_with("INSERT")),
    );
    let allowed = store::migrate(&mut c, &two, MigratePolicy::AllowDestructive);
    t.ok("AllowDestructive drops it", matches!(&allowed, Ok(v) if v.len() == 1 && is_destructive(&v[0])));
    t.ok("DROP TABLE was executed", c.log.iter().any(|l| l == "DROP TABLE \"note_tag\""));

    let mut c = Fake::new(vec![Reply::Rows(Ok(vec![vec![text("not a schema")]]))]);
    t.ok("undecodable meta is Corrupt", matches!(store::stored_schema(&mut c), Err(DbError::Corrupt(_))));
    let mut c = Fake::new(vec![Reply::Rows(Ok(vec![vec![int(1)]]))]);
    t.ok("non-text meta is Corrupt", matches!(store::stored_schema(&mut c), Err(DbError::Corrupt(_))));
    let mut c = Fake::new(vec![Reply::Exec(Err(DbError::Busy))]);
    t.ok("migrate passes Busy through", matches!(store::migrate(&mut c, &ex, MigratePolicy::Safe), Err(DbError::Busy)));
}

fn errors(t: &mut Tally) {
    let all = [
        DbError::Busy,
        constraint(ConstraintKind::Unique, "note", "uq_note_title"),
        DbError::Invalid(vec![Issue { target: Target::Field(0), code: IssueCode::NotUnique, detail: "title".into() }]),
        DbError::NotFound,
        DbError::Corrupt("x".into()),
        DbError::Misuse("x".into()),
        DbError::Rule("r".into()),
        DbError::QueueFull,
        DbError::Timeout,
        DbError::Closed,
        DbError::Io("x".into()),
    ];
    t.ok("only Busy is retryable", all.iter().filter(|e| is_retryable(e)).count() == 1 && is_retryable(&all[0]));
    t.eq("describe constraint", &describe(&all[1]), "constraint unique on note: uq_note_title");
    t.eq("describe invalid", &describe(&all[2]), "invalid: field#0:not-unique(title)");
    t.ok("describe is one line for every variant", all.iter().all(|e| !describe(e).is_empty() && !describe(e).contains('\n')));
}

// ---- concurrency --------------------------------------------------------------------------------

fn concurrency(t: &mut Tally) {
    let schema = Arc::new(example_schema());
    let mut rng = Rng(0xA0761D6478BD642F);
    let corpus: Vec<Statement> = (0..2000).map(|_| gen_statement(&mut rng, &schema, 5)).collect();
    let expected: Vec<Option<String>> = corpus.iter().map(|st| render(&schema, st).ok().map(|r| r.sql)).collect();
    let corpus = Arc::new(corpus);
    let expected = Arc::new(expected);
    let mut handles = Vec::new();
    for k in 0..8usize {
        let (schema, corpus, expected) = (schema.clone(), corpus.clone(), expected.clone());
        handles.push(thread::spawn(move || {
            let mut mismatches = 0usize;
            for round in 0..5 {
                for i in 0..corpus.len() {
                    let j = (i * 7 + k * 131 + round * 17) % corpus.len();
                    let got = render(&schema, &corpus[j]).ok().map(|r| r.sql);
                    if got != expected[j] {
                        mismatches += 1;
                    }
                }
            }
            // store calls on this thread's own connection, sharing the schema
            let note = valid_note(&schema, &format!("note {}", k));
            let mut ok = 0usize;
            for n in 0..200i64 {
                let mut c = Fake::new(vec![
                    Reply::Exec(Ok(Outcome { changed: 1, last_id: n + 1 })),
                    Reply::Rows(Ok(vec![raw_note(n + 1, "x", 2)])),
                ]);
                let id = store::insert(&mut c, &schema, &note);
                let row = store::get(&mut c, &schema, NOTE, n + 1);
                if matches!(id, Ok(i) if i == n + 1) && matches!(row, Ok(Some(r)) if r.id() == n + 1) {
                    ok += 1;
                }
            }
            (mismatches, ok)
        }));
    }
    let mut mismatches = 0;
    let mut ok = 0;
    for h in handles {
        match h.join() {
            Ok((m, o)) => {
                mismatches += m;
                ok += o;
            }
            Err(_) => mismatches += 1_000_000,
        }
    }
    t.ok(&format!("8 threads render a shared corpus identically ({} mismatches)", mismatches), mismatches == 0);
    t.ok(&format!("8 threads x 200 store round trips ({} of 1600 ok)", ok), ok == 1600);
}
