//! Live-schema migration tests on real SQLite files with existing rows (db/MIGRATIONS.md).
//!
//! Every scenario builds a database at schema A through `migration::apply` (so the history and
//! meta tables are real), fills it with rows (NULLs, multi-byte text, blobs with zero bytes, ids
//! with gaps), migrates to a schema B, and compares every pre-existing row value by value
//! (`value_eq`: bytes for text and blobs, bits for reals) in every column B did not change.
//! Refused migrations are checked to leave the database byte-identical in content (schema text
//! and every row).

use std::sync::atomic::{AtomicU64, Ordering};

use db_query::evolve::{plan_json, plan_table, Evolution, PlanStep};
use db_query::{Connection, DbError, MigratePolicy, OpenMode, Statement};
use db_schema::{value_eq, Check, CmpOp, EntityDef, FieldDef, FieldType, NamedCheck, OnDelete, Operand, Schema, UniqueDef, Value};

use crate::conformance::{show_value, Checks};
use crate::conn::SqliteConn;
use crate::migration::{apply, preview, stored, Applied, ApplyOptions, MigrationError};
use crate::selfcheck::ScratchFile;

static BACKUPS: AtomicU64 = AtomicU64::new(0);

// ---- schemas ---------------------------------------------------------------------------------

fn fd(name: &str, ty: FieldType, nullable: bool, default: Option<Value>) -> FieldDef {
    FieldDef { name: name.to_string(), ty, nullable, default }
}

fn text(min: usize, max: usize) -> FieldType {
    FieldType::Text { min_len: min, max_len: max }
}

fn int(min: i64, max: i64) -> FieldType {
    FieldType::Int { min, max }
}

fn kinds(names: &[&str]) -> FieldType {
    FieldType::Enum { names: names.iter().map(|n| n.to_string()).collect() }
}

fn reference(entity: &str, on_delete: OnDelete) -> FieldType {
    FieldType::Ref { entity: entity.to_string(), on_delete }
}

fn uq(name: &str, fields: Vec<usize>) -> UniqueDef {
    UniqueDef { name: name.to_string(), fields }
}

/// Schema A: owner, item (every field kind, a unique, an entity check), link (two Refs, one
/// cascading).
fn owner_a() -> EntityDef {
    EntityDef { name: "owner".into(), fields: vec![fd("name", text(1, 40), false, None)], uniques: vec![uq("name", vec![0])], checks: vec![] }
}

fn item_a() -> EntityDef {
    EntityDef {
        name: "item".into(),
        fields: vec![
            fd("name", text(1, 40), false, None),
            fd("qty", int(0, 100), false, Some(Value::Int(0))),
            fd("note", text(0, 200), true, None),
            fd("price", FieldType::Real, true, None),
            fd("kind", kinds(&["a", "b", "c"]), false, Some(Value::Text("a".into()))),
            fd("data", FieldType::Blob { max_len: 16 }, true, None),
            fd("done", FieldType::Bool, false, Some(Value::Int(0))),
        ],
        uniques: vec![uq("name", vec![0])],
        checks: vec![NamedCheck { name: "qty_small".into(), check: Check::Cmp { left: Operand::Field(1), op: CmpOp::Le, right: Operand::Int(90) } }],
    }
}

fn link_a() -> EntityDef {
    EntityDef {
        name: "link".into(),
        fields: vec![
            fd("item", reference("item", OnDelete::Cascade), false, None),
            fd("owner", reference("owner", OnDelete::Restrict), false, None),
        ],
        uniques: vec![uq("pair", vec![0, 1])],
        checks: vec![],
    }
}

fn schema(entities: Vec<EntityDef>) -> Schema {
    match Schema::new(entities) {
        Ok(s) => s,
        Err(issues) => {
            let mut t = String::from("test schema is not well-formed:");
            for i in issues.iter() {
                t.push_str(&format!(" {}.{} {};", i.entity, i.item, i.message));
            }
            panic!("{}", t)
        }
    }
}

fn schema_a() -> Schema {
    schema(vec![owner_a(), item_a(), link_a()])
}

/// Schema A with item's fields edited by `edit`.
fn with_item(edit: fn(&mut EntityDef)) -> Schema {
    let mut item = item_a();
    edit(&mut item);
    schema(vec![owner_a(), item, link_a()])
}

// ---- databases -------------------------------------------------------------------------------

const ITEM_COLS: [&str; 7] = ["name", "qty", "note", "price", "kind", "data", "done"];

struct Db {
    file: ScratchFile,
    backups: Vec<ScratchFile>,
}

impl Db {
    fn path(&self) -> &str {
        &self.file.path
    }

    fn backup_path(&mut self) -> String {
        let n = BACKUPS.fetch_add(1, Ordering::Relaxed);
        match ScratchFile::new(&format!("backup{}", n)) {
            Ok(f) => {
                let p = f.path.clone();
                self.backups.push(f);
                p
            }
            Err(e) => panic!("{}", e),
        }
    }

    fn migrate(&mut self, target: &Schema, ev: &Evolution) -> Result<Applied, MigrationError> {
        let plan = preview(self.path(), target, ev)?;
        let b = self.backup_path();
        apply(self.path(), &plan, &ApplyOptions::backup_to(&b))
    }

    fn conn(&self) -> SqliteConn {
        match SqliteConn::open_path(self.path(), OpenMode::ReadWrite) {
            Ok(c) => c,
            Err(e) => panic!("open: {}", db_query::describe(&e)),
        }
    }

    fn exec(&self, sql: &str, params: &[Value]) -> Result<(), DbError> {
        self.conn().raw_execute(sql, params)
    }

    /// `SELECT "id", cols FROM table ORDER BY "id"`.
    fn rows(&self, table: &str, cols: &[&str]) -> Result<Vec<Vec<Value>>, DbError> {
        let mut sql = String::from("SELECT \"id\"");
        for c in cols {
            sql.push_str(&format!(", \"{}\"", c));
        }
        sql.push_str(&format!(" FROM \"{}\" ORDER BY \"id\"", table));
        self.conn().raw_query(&sql, &[])
    }

    fn count(&self, sql: &str) -> i64 {
        match self.conn().raw_query(sql, &[]) {
            Ok(rows) => match rows.first().and_then(|r| r.first()) {
                Some(Value::Int(n)) => *n,
                _ => -1,
            },
            Err(_) => -1,
        }
    }

    fn stored_body(&self) -> String {
        match stored(self.path()) {
            Ok((_, b)) => b,
            Err(e) => format!("error: {}", db_query::describe(&e)),
        }
    }
}

fn new_db(tag: &str) -> Db {
    match ScratchFile::new(tag) {
        Ok(file) => Db { file, backups: Vec::new() },
        Err(e) => panic!("{}", e),
    }
}

/// A database at schema A with 3 owners, 40 items (some deleted, so ids have gaps and the
/// AUTOINCREMENT counter is above the largest id), and 60 links.
fn seeded(c: &mut Checks, tag: &str) -> Db {
    let mut db = new_db(tag);
    match db.migrate(&schema_a(), &Evolution::none()) {
        Ok(a) => c.ok(a.steps > 0 && a.backup.is_some(), "create A from nothing: steps and a backup"),
        Err(e) => c.fail(format!("create A: {}", e.text())),
    }
    let mut conn = db.conn();
    let mut ok = true;
    for o in ["ana", "bo", "cy"] {
        ok &= conn.raw_execute("INSERT INTO \"owner\" (\"name\") VALUES (?1)", &[Value::Text(o.into())]).is_ok();
    }
    for i in 0..40i64 {
        let note = if i % 3 == 0 { Value::Null } else { Value::Text(format!("n\u{e9}{}\u{1f600}", i)) };
        let price = if i % 4 == 0 { Value::Null } else { Value::Real(i as f64 * 1.25 + 0.1) };
        let data = if i % 5 == 0 { Value::Null } else { Value::Blob(vec![0, i as u8, 255, 0]) };
        let kind = ["a", "b", "c"][(i % 3) as usize];
        let r = conn.raw_execute(
            "INSERT INTO \"item\" (\"name\", \"qty\", \"note\", \"price\", \"kind\", \"data\", \"done\") VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)",
            &[Value::Text(format!("item{}", i)), Value::Int(i * 2), note, price, Value::Text(kind.into()), data, Value::Int(i % 2)],
        );
        if let Err(e) = &r {
            c.fail(format!("seed item {}: {}", i, db_query::describe(e)));
        }
        ok &= r.is_ok();
    }
    for i in 0..60i64 {
        ok &= conn
            .raw_execute(
                "INSERT INTO \"link\" (\"item\", \"owner\") VALUES (?1, ?2)",
                &[Value::Int(1 + (i % 30)), Value::Int(1 + (i / 30))],
            )
            .is_ok();
    }
    // the last items go: ids 39 and 40 are gone, the counter stays at 40
    ok &= conn.raw_execute("DELETE FROM \"item\" WHERE \"id\" > 38", &[]).is_ok();
    c.ok(ok, &format!("{}: seed rows", tag));
    db
}

/// Every value of `before` (rows of `cols_before`) equals the matching value of `after` (rows of
/// `cols_after`), row by row, ids included.
fn same_rows(before: &[Vec<Value>], after: &[Vec<Value>], pairs: &[(usize, usize)]) -> Result<(), String> {
    if before.len() != after.len() {
        return Err(format!("{} rows before, {} after", before.len(), after.len()));
    }
    for (r, (a, b)) in before.iter().zip(after.iter()).enumerate() {
        if !matches!((a.first(), b.first()), (Some(x), Some(y)) if value_eq(x, y)) {
            return Err(format!("row {}: id differs", r));
        }
        for (i, j) in pairs {
            match (a.get(i + 1), b.get(j + 1)) {
                (Some(x), Some(y)) if value_eq(x, y) => {}
                (x, y) => {
                    return Err(format!(
                        "row {} column {}: {} became {}",
                        r,
                        i,
                        x.map(show_value).unwrap_or_default(),
                        y.map(show_value).unwrap_or_default()
                    ))
                }
            }
        }
    }
    Ok(())
}

fn identity(n: usize) -> Vec<(usize, usize)> {
    (0..n).map(|i| (i, i)).collect()
}

/// The whole content that matters: schema text and every row of the three tables.
fn content(db: &Db) -> (String, Vec<Vec<Value>>, Vec<Vec<Value>>, Vec<Vec<Value>>) {
    (
        db.stored_body(),
        db.rows("owner", &["name"]).unwrap_or_default(),
        db.rows("item", &ITEM_COLS).unwrap_or_default(),
        db.rows("link", &["item", "owner"]).unwrap_or_default(),
    )
}

fn unchanged(c: &mut Checks, db: &Db, before: &(String, Vec<Vec<Value>>, Vec<Vec<Value>>, Vec<Vec<Value>>), label: &str) {
    let now = content(db);
    c.ok(now.0 == before.0, &format!("{}: schema text unchanged", label));
    c.ok(same_rows(&before.1, &now.1, &identity(1)).is_ok(), &format!("{}: owner rows unchanged", label));
    c.ok(same_rows(&before.2, &now.2, &identity(7)).is_ok() && !before.2.is_empty(), &format!("{}: item rows unchanged", label));
    c.ok(same_rows(&before.3, &now.3, &identity(2)).is_ok() && !before.3.is_empty(), &format!("{}: link rows unchanged", label));
}

fn is_planning(r: &Result<Applied, MigrationError>) -> bool {
    matches!(r, Err(MigrationError::Planning(_)))
}

fn refused_count(r: &Result<Applied, MigrationError>) -> Option<i64> {
    match r {
        Err(MigrationError::Refused { offending, .. }) => Some(*offending),
        _ => None,
    }
}

fn show(r: &Result<Applied, MigrationError>) -> String {
    match r {
        Ok(a) => format!("ok ({} steps, {} statements)", a.steps, a.statements),
        Err(e) => e.text(),
    }
}

fn has_step(plan_steps: &[PlanStep], want: &str) -> bool {
    plan_steps.iter().any(|s| {
        let mut t = String::new();
        db_query::evolve::push_step(&mut t, s);
        t == want
    })
}

// ---- scenarios -------------------------------------------------------------------------------

/// The pre-existing rows of item survive a migration to `target`, compared on `pairs` of
/// (column of A, column of `after_cols`).
fn migrate_keeps_items(c: &mut Checks, tag: &str, target: Schema, ev: Evolution, after_cols: &[&str], pairs: &[(usize, usize)]) -> Option<Db> {
    let mut db = seeded(c, tag);
    let before = db.rows("item", &ITEM_COLS).unwrap_or_default();
    let links = db.rows("link", &["item", "owner"]).unwrap_or_default();
    let r = db.migrate(&target, &ev);
    c.ok(r.is_ok(), &format!("{}: applied: {}", tag, show(&r)));
    if r.is_err() {
        return None;
    }
    match db.rows("item", after_cols) {
        Ok(after) => {
            let same = same_rows(&before, &after, pairs);
            c.ok(same.is_ok(), &format!("{}: every pre-existing item value intact: {}", tag, same.err().unwrap_or_default()));
        }
        Err(e) => c.fail(format!("{}: read items: {}", tag, db_query::describe(&e))),
    }
    let links_after = db.rows("link", &["item", "owner"]).unwrap_or_default();
    c.ok(same_rows(&links, &links_after, &identity(2)).is_ok(), &format!("{}: every link row intact (no cascade)", tag));
    c.ok(db.conn().raw_query("PRAGMA foreign_key_check", &[]).map(|r| r.is_empty()).unwrap_or(false), &format!("{}: foreign keys hold", tag));
    // the AUTOINCREMENT counter survived: a new row gets id 41, not 39
    let ins = db.exec("INSERT INTO \"item\" (\"name\") VALUES ('fresh')", &[]);
    if ins.is_ok() {
        c.ok(db.count("SELECT max(\"id\") FROM \"item\"") == 41, &format!("{}: ids of deleted rows are not reused", tag));
    }
    // re-running is a no-op
    match preview(db.path(), &target, &ev) {
        Ok(p) => {
            c.ok(p.is_empty(), &format!("{}: second preview is empty", tag));
            let b = db.backup_path();
            let again = apply(db.path(), &p, &ApplyOptions::backup_to(&b));
            c.ok(matches!(&again, Ok(a) if a.steps == 0 && a.backup.is_none()), &format!("{}: second apply is a no-op", tag));
            c.ok(std::fs::metadata(&b).is_err(), &format!("{}: no backup for a no-op", tag));
        }
        Err(e) => c.fail(format!("{}: second preview: {}", tag, e.text())),
    }
    c.ok(db.count("SELECT count(*) FROM \"_cascabel_migrations\"") == 2, &format!("{}: two history rows (A, then B)", tag));
    Some(db)
}

fn add_nullable(e: &mut EntityDef) {
    e.fields.push(fd("extra", text(0, 10), true, None));
}
fn add_default(e: &mut EntityDef) {
    e.fields.push(fd("level", int(1, 9), false, Some(Value::Int(5))));
}
fn add_required(e: &mut EntityDef) {
    e.fields.push(fd("must", int(1, 9), false, None));
}
fn widen_qty(e: &mut EntityDef) {
    e.fields[1].ty = int(-10, 1000);
    e.fields[2].ty = text(0, 500);
    e.fields[4].ty = kinds(&["c", "b", "a", "d"]);
}
fn narrow_qty(e: &mut EntityDef) {
    e.fields[1].ty = int(0, 50);
}
fn narrow_kind(e: &mut EntityDef) {
    e.fields[4].ty = kinds(&["a", "b"]);
}
fn note_required(e: &mut EntityDef) {
    e.fields[2].nullable = false;
    e.fields[2].default = Some(Value::Text("none".into()));
}
fn drop_note(e: &mut EntityDef) {
    e.fields.remove(2);
}
fn rename_note(e: &mut EntityDef) {
    e.fields[2].name = "remark".into();
}
fn qty_to_text(e: &mut EntityDef) {
    e.fields[1].ty = text(0, 10);
    e.fields[1].default = Some(Value::Text("0".into()));
    e.checks.clear();
}
fn reorder(e: &mut EntityDef) {
    let f = e.fields.remove(0);
    e.fields.push(f);
    e.uniques[0].fields = vec![6];
    e.checks[0].check = Check::Cmp { left: Operand::Field(0), op: CmpOp::Le, right: Operand::Int(90) };
}
fn unique_kind_done(e: &mut EntityDef) {
    e.uniques.push(uq("kind_done", vec![4, 6]));
}
fn unique_name_qty(e: &mut EntityDef) {
    e.uniques.push(uq("name_qty", vec![0, 1]));
}
fn unique_qty(e: &mut EntityDef) {
    e.uniques.push(uq("qty", vec![1]));
}
fn drop_unique(e: &mut EntityDef) {
    e.uniques.clear();
}
fn tighter_check(e: &mut EntityDef) {
    e.checks.push(NamedCheck { name: "qty_tiny".into(), check: Check::Cmp { left: Operand::Field(1), op: CmpOp::Le, right: Operand::Int(10) } });
}
fn add_ref(e: &mut EntityDef) {
    e.fields.push(fd("maker", reference("owner", OnDelete::SetNull), true, None));
}

pub fn migration_checks() -> Checks {
    let mut c = Checks::new("migration");
    let all: Vec<usize> = (0..7).collect();
    let pairs: Vec<(usize, usize)> = all.iter().map(|i| (*i, *i)).collect();

    // -- safe steps: applied with no acknowledgement, every row intact
    let mut cols8 = ITEM_COLS.to_vec();
    cols8.push("extra");
    if let Some(db) = migrate_keeps_items(&mut c, "add-nullable", with_item(add_nullable), Evolution::none(), &cols8, &pairs) {
        c.ok(db.count("SELECT count(*) FROM \"item\" WHERE \"extra\" IS NULL AND \"id\" < 41") == 38, "add-nullable: old rows read NULL");
    }
    let mut cols8 = ITEM_COLS.to_vec();
    cols8.push("level");
    if let Some(db) = migrate_keeps_items(&mut c, "add-default", with_item(add_default), Evolution::none(), &cols8, &pairs) {
        c.ok(db.count("SELECT count(*) FROM \"item\" WHERE \"level\" = 5 AND \"id\" < 41") == 38, "add-default: old rows read the default");
    }
    let mut cols8 = ITEM_COLS.to_vec();
    cols8.push("maker");
    if let Some(db) = migrate_keeps_items(&mut c, "add-ref", with_item(add_ref), Evolution::none(), &cols8, &pairs) {
        c.ok(db.count("SELECT count(*) FROM \"sqlite_master\" WHERE \"name\" = 'ix_item_maker'") == 1, "add-ref: its index exists");
    }
    migrate_keeps_items(&mut c, "widen", with_item(widen_qty), Evolution::none(), &ITEM_COLS, &pairs);
    {
        let mut e = item_a();
        reorder(&mut e);
        let target = schema(vec![owner_a(), e, link_a()]);
        let cols = ["qty", "note", "price", "kind", "data", "done", "name"];
        let pairs: Vec<(usize, usize)> = (0..7).map(|i| (i, (i + 6) % 7)).collect();
        migrate_keeps_items(&mut c, "reorder", target, Evolution::none(), &cols, &pairs);
    }
    migrate_keeps_items(&mut c, "drop-unique", with_item(drop_unique), Evolution::none(), &ITEM_COLS, &pairs);
    if let Some(db) = migrate_keeps_items(&mut c, "add-unique", with_item(unique_name_qty), Evolution::none(), &ITEM_COLS, &pairs) {
        c.ok(db.count("SELECT count(*) FROM \"sqlite_master\" WHERE \"name\" = 'uq_item_name_qty'") == 1, "add-unique: index exists");
    }
    {
        let mut t = vec![owner_a(), item_a(), link_a()];
        t.push(EntityDef { name: "extra".into(), fields: vec![fd("x", int(0, 9), true, None)], uniques: vec![], checks: vec![] });
        migrate_keeps_items(&mut c, "add-entity", schema(t), Evolution::none(), &ITEM_COLS, &pairs);
    }

    // -- data-checked steps: refused with the count, database unchanged
    {
        let mut db = seeded(&mut c, "unique-dup");
        let before = content(&db);
        let r = db.migrate(&with_item(unique_kind_done_dup), &Evolution::none());
        c.ok(refused_count(&r) == Some(38), &format!("unique-dup: refused with 38 offending rows: {}", show(&r)));
        unchanged(&mut c, &db, &before, "unique-dup");
    }
    {
        let mut db = seeded(&mut c, "check-tighter");
        let before = content(&db);
        let r = db.migrate(&with_item(tighter_check), &Evolution::none());
        // qty = 2i for i in 0..39 (38 rows): qty <= 10 for i <= 5, so 32 rows break it
        c.ok(refused_count(&r) == Some(32), &format!("check-tighter: refused with 32 rows: {}", show(&r)));
        unchanged(&mut c, &db, &before, "check-tighter");
    }

    // -- destructive steps: refused without their own acknowledgement
    for (tag, edit, ack) in [
        ("narrow", narrow_qty as fn(&mut EntityDef), ("narrow", "qty")),
        ("narrow-enum", narrow_kind, ("narrow", "kind")),
        ("not-null", note_required, ("narrow", "note")),
        ("drop-field", drop_note, ("drop", "note")),
        ("add-required", add_required, ("required", "must")),
        ("undeclared-rename", rename_note, ("drop", "note")),
    ] {
        let mut db = seeded(&mut c, tag);
        let before = content(&db);
        let target = with_item(edit);
        let r = db.migrate(&target, &Evolution::none());
        c.ok(is_planning(&r), &format!("{}: refused without acknowledgement: {}", tag, show(&r)));
        // an acknowledgement for another field does not count
        let mut wrong = Evolution::none();
        wrong.allow_drop("item", "price");
        wrong.allow_narrow("item", "price");
        wrong.allow_add_required("item", "price");
        wrong.allow_drop_entity("item");
        let r = db.migrate(&target, &wrong);
        c.ok(is_planning(&r), &format!("{}: an acknowledgement of another step does not count: {}", tag, show(&r)));
        unchanged(&mut c, &db, &before, tag);
        let _ = ack;
    }

    // -- destructive steps with their acknowledgement
    {
        // narrow: 38 rows, qty = 2i for i in 0..38: 12 rows above 50
        let mut db = seeded(&mut c, "narrow-ack");
        let before = content(&db);
        let mut ev = Evolution::none();
        ev.allow_narrow("item", "qty");
        let r = db.migrate(&with_item(narrow_qty), &ev);
        c.ok(refused_count(&r) == Some(12), &format!("narrow-ack: refused with 12 rows above 50: {}", show(&r)));
        unchanged(&mut c, &db, &before, "narrow-ack");
        let _ = db.exec("UPDATE \"item\" SET \"qty\" = 50 WHERE \"qty\" > 50", &[]);
        let fixed = db.rows("item", &ITEM_COLS).unwrap_or_default();
        let r = db.migrate(&with_item(narrow_qty), &ev);
        c.ok(r.is_ok(), &format!("narrow-ack: applied once the data fits: {}", show(&r)));
        c.ok(same_rows(&fixed, &db.rows("item", &ITEM_COLS).unwrap_or_default(), &pairs).is_ok(), "narrow-ack: rows intact");
    }
    {
        let mut db = seeded(&mut c, "enum-ack");
        let before = content(&db);
        let mut ev = Evolution::none();
        ev.allow_narrow("item", "kind");
        let r = db.migrate(&with_item(narrow_kind), &ev);
        // kind = "c" for i % 3 == 2, i in 0..39: 12 rows
        c.ok(refused_count(&r) == Some(12), &format!("enum-ack: refused with 12 rows of kind c: {}", show(&r)));
        unchanged(&mut c, &db, &before, "enum-ack");
    }
    {
        let mut db = seeded(&mut c, "not-null-ack");
        let before = content(&db);
        let mut ev = Evolution::none();
        ev.allow_narrow("item", "note");
        let r = db.migrate(&with_item(note_required), &ev);
        // note is NULL for i % 3 == 0, i in 0..39: 13 rows
        c.ok(refused_count(&r) == Some(13), &format!("not-null-ack: refused with 13 NULL notes: {}", show(&r)));
        unchanged(&mut c, &db, &before, "not-null-ack");
    }
    {
        let mut db = seeded(&mut c, "required-ack");
        let before = content(&db);
        let mut ev = Evolution::none();
        ev.allow_add_required("item", "must");
        let r = db.migrate(&with_item(add_required), &ev);
        c.ok(refused_count(&r) == Some(38), &format!("required-ack: refused with every row (38): {}", show(&r)));
        unchanged(&mut c, &db, &before, "required-ack");
        // on an empty table it applies
        let _ = db.exec("DELETE FROM \"link\"", &[]);
        let _ = db.exec("DELETE FROM \"item\"", &[]);
        let r = db.migrate(&with_item(add_required), &ev);
        c.ok(r.is_ok(), &format!("required-ack: applied on an empty table: {}", show(&r)));
    }
    {
        let mut ev = Evolution::none();
        ev.allow_drop("item", "note");
        let cols = ["name", "qty", "price", "kind", "data", "done"];
        let pairs = [(0, 0), (1, 1), (3, 2), (4, 3), (5, 4), (6, 5)];
        if let Some(db) = migrate_keeps_items(&mut c, "drop-field-ack", with_item(drop_note), ev, &cols, &pairs) {
            c.ok(db.count("SELECT count(*) FROM pragma_table_info('item') WHERE \"name\" = 'note'") == 0, "drop-field-ack: the column is gone");
        }
    }
    {
        let mut ev = Evolution::none();
        ev.rename_field("item", "note", "remark");
        let cols = ["name", "qty", "remark", "price", "kind", "data", "done"];
        migrate_keeps_items(&mut c, "rename-field", with_item(rename_note), ev, &cols, &pairs);
    }
    {
        // rename the parent entity: link is rebuilt to point at the new name; links intact
        let mut item = item_a();
        item.name = "thing".into();
        let mut link = link_a();
        link.fields[0].ty = reference("thing", OnDelete::Cascade);
        let target = schema(vec![owner_a(), item, link]);
        let mut db = seeded(&mut c, "rename-entity");
        let before = db.rows("item", &ITEM_COLS).unwrap_or_default();
        let links = db.rows("link", &["item", "owner"]).unwrap_or_default();
        let r = db.migrate(&target, &Evolution::none());
        c.ok(is_planning(&r), &format!("rename-entity: undeclared rename refused (it is a drop): {}", show(&r)));
        let mut ev = Evolution::none();
        ev.rename_entity("item", "thing");
        let r = db.migrate(&target, &ev);
        c.ok(r.is_ok(), &format!("rename-entity: declared rename applied: {}", show(&r)));
        c.ok(same_rows(&before, &db.rows("thing", &ITEM_COLS).unwrap_or_default(), &pairs).is_ok(), "rename-entity: rows moved intact");
        c.ok(same_rows(&links, &db.rows("link", &["item", "owner"]).unwrap_or_default(), &identity(2)).is_ok(), "rename-entity: links intact");
        c.ok(db.conn().raw_query("PRAGMA foreign_key_check", &[]).map(|r| r.is_empty()).unwrap_or(false), "rename-entity: foreign keys hold");
        // the cascade still works, against the new table
        let _ = db.exec("PRAGMA foreign_keys=ON", &[]);
        let mut conn = db.conn();
        let del = conn.raw_execute("DELETE FROM \"thing\" WHERE \"id\" = 1", &[]);
        let left = conn.raw_query("SELECT count(*) FROM \"link\" WHERE \"item\" = 1", &[]);
        c.ok(del.is_ok() && matches!(left.as_deref(), Ok([row]) if matches!(row.as_slice(), [Value::Int(0)])), "rename-entity: ON DELETE CASCADE follows the renamed table");
    }
    {
        // drop an entity: refused, then acknowledged
        let target = schema(vec![owner_a(), item_a()]);
        let mut db = seeded(&mut c, "drop-entity");
        let before = db.rows("item", &ITEM_COLS).unwrap_or_default();
        let r = db.migrate(&target, &Evolution::none());
        c.ok(is_planning(&r), &format!("drop-entity: refused without acknowledgement: {}", show(&r)));
        let mut ev = Evolution::none();
        ev.allow_drop_entity("link");
        let r = db.migrate(&target, &ev);
        c.ok(r.is_ok(), &format!("drop-entity: applied with allow_drop_entity: {}", show(&r)));
        c.ok(same_rows(&before, &db.rows("item", &ITEM_COLS).unwrap_or_default(), &pairs).is_ok(), "drop-entity: other tables intact");
        c.ok(db.count("SELECT count(*) FROM \"sqlite_master\" WHERE \"name\" = 'link'") == 0, "drop-entity: link is gone");
    }
    {
        let mut db = seeded(&mut c, "type-change");
        let before = content(&db);
        let mut ev = Evolution::none();
        ev.allow_narrow("item", "qty");
        let r = db.migrate(&with_item(qty_to_text), &ev);
        c.ok(is_planning(&r), &format!("type-change: Int to Text is refused even when acknowledged: {}", show(&r)));
        unchanged(&mut c, &db, &before, "type-change");
    }

    preview_checks(&mut c);
    failure_checks(&mut c);
    old_behaviour_checks(&mut c);
    wal_backup_restore_checks(&mut c);
    c
}

fn unique_kind_done_dup(e: &mut EntityDef) {
    // kind (3 values) x done (2 values) over 38 rows: every row is in a duplicate group
    e.uniques.push(uq("kind_done", vec![4, 6]));
}

/// Preview writes nothing; the plan shows steps, probes and SQL; a stale plan is refused.
fn preview_checks(c: &mut Checks) {
    let db = seeded(c, "preview");
    let main = std::fs::read(db.path()).unwrap_or_default();
    let wal = std::fs::read(format!("{}-wal", db.path())).unwrap_or_default();
    let mut ev = Evolution::none();
    ev.allow_narrow("item", "qty");
    ev.rename_field("item", "note", "remark");
    let mut item = item_a();
    narrow_qty(&mut item);
    rename_note(&mut item);
    unique_qty(&mut item);
    let target = schema(vec![owner_a(), item, link_a()]);
    match preview(db.path(), &target, &ev) {
        Ok(plan) => {
            c.ok(std::fs::read(db.path()).unwrap_or_default() == main, "preview: the database file is unchanged");
            c.ok(std::fs::read(format!("{}-wal", db.path())).unwrap_or_default() == wal, "preview: the WAL file is unchanged");
            c.ok(has_step(plan.steps(), "narrow field item.qty"), "preview: lists narrow field item.qty");
            c.ok(has_step(plan.steps(), "rename field item.note -> remark"), "preview: lists the declared rename");
            c.ok(has_step(plan.steps(), "add unique item.qty"), "preview: lists the new unique");
            c.ok(plan.probes().len() == 3, &format!("preview: three probes (field, check, unique), got {}", plan.probes().len()));
            let table = plan_table(&plan);
            c.ok(table.contains("destructive (acknowledged)") && table.contains("probe: rows that break field item.qty must be 0"), "preview: table shows classes and probes");
            c.ok(table.contains("sql: CREATE TABLE \"_cascabel_rebuild\""), "preview: table shows the rebuild SQL");
            let json = plan_json(&plan);
            c.ok(json.starts_with("{\"from\":\"") && json.contains("\"destructive\":true") && json.contains("\"sql\":[{\"sql\":\"CREATE TABLE \\\"_cascabel_rebuild\\\""), "preview: JSON has steps and escaped SQL");
            c.ok(plan.statements().iter().all(|s| !s.sql.contains(';')), "preview: one statement per entry");
            // the same plan applies once the data fits; a stale copy is refused afterwards
            let _ = db.exec("UPDATE \"item\" SET \"qty\" = \"id\"", &[]);
            let plan2 = plan.clone();
            let b1 = ScratchFile::new("pb1").map(|f| f).ok();
            let b2 = ScratchFile::new("pb2").map(|f| f).ok();
            if let (Some(b1), Some(b2)) = (b1, b2) {
                let r = apply(db.path(), &plan, &ApplyOptions::backup_to(&b1.path));
                c.ok(r.is_ok(), &format!("preview: the previewed plan applies: {}", show(&r)));
                let r = apply(db.path(), &plan2, &ApplyOptions::backup_to(&b2.path));
                c.ok(matches!(r, Err(MigrationError::Changed(_))), &format!("preview: a stale plan is refused: {}", show(&r)));
                // the backup restores: it holds schema A and the rows as they were
                match SqliteConn::open_path(&b1.path, OpenMode::ReadOnly) {
                    Ok(mut conn) => {
                        let rows = conn.raw_query("SELECT count(*) FROM \"item\" WHERE \"note\" IS NOT NULL", &[]);
                        c.ok(matches!(rows.as_deref(), Ok([row]) if matches!(row.as_slice(), [Value::Int(25)])), "backup: holds the old column with its 25 notes");
                        let meta = conn.query(&Schema::empty(), &Statement::MetaGet);
                        c.ok(matches!(meta.as_deref(), Ok([row]) if matches!(row.as_slice(), [Value::Text(t)] if *t == schema_a().encode())), "backup: holds schema A");
                    }
                    Err(e) => c.fail(format!("backup: does not open: {}", db_query::describe(&e))),
                }
            }
        }
        Err(e) => c.fail(format!("preview: {}", e.text())),
    }
}

fn fail_at_2(i: usize, _path: &str) -> Result<(), DbError> {
    if i == 2 { Err(DbError::Io("injected failure after statement 2".into())) } else { Ok(()) }
}

/// A crash between statements: copy the files as they are on disk now (what a power cut leaves),
/// then abort.
fn crash_at_4(i: usize, path: &str) -> Result<(), DbError> {
    if i == 4 {
        let to = format!("{}.crash", path);
        for s in ["", "-wal"] {
            let _ = std::fs::copy(format!("{}{}", path, s), format!("{}{}", to, s));
        }
        return Err(DbError::Io("simulated crash".into()));
    }
    Ok(())
}

fn failure_checks(c: &mut Checks) {
    let target = with_item(widen_qty);
    // a statement fails in the middle: rolled back, database intact, backup present
    {
        let db = seeded(c, "fail-mid");
        let before = content(&db);
        let b = ScratchFile::new("failb").ok();
        if let (Ok(plan), Some(b)) = (preview(db.path(), &target, &Evolution::none()), b) {
            c.ok(plan.statements().len() > 4, "fail-mid: the rebuild has several statements");
            let r = apply(db.path(), &plan, &ApplyOptions { backup_to: b.path.clone(), after_statement: Some(fail_at_2) });
            c.ok(matches!(r, Err(MigrationError::Failed { index: 2, .. })), &format!("fail-mid: reported as statement 2: {}", show(&r)));
            unchanged(c, &db, &before, "fail-mid");
            c.ok(db.count("SELECT count(*) FROM \"sqlite_master\" WHERE \"name\" = '_cascabel_rebuild'") == 0, "fail-mid: no temporary table left");
            c.ok(std::fs::metadata(&b.path).is_ok(), "fail-mid: the backup was taken first");
            // and the plan still applies afterwards
            let b2 = ScratchFile::new("failb2").ok();
            if let Some(b2) = b2 {
                let r = apply(db.path(), &plan, &ApplyOptions::backup_to(&b2.path));
                c.ok(r.is_ok(), &format!("fail-mid: the same plan applies afterwards: {}", show(&r)));
            }
        } else {
            c.fail("fail-mid: no plan".into());
        }
    }
    // a crash in the middle: the files on disk at that moment open as the old database
    {
        let db = seeded(c, "crash-mid");
        let before = content(&db);
        let crash = format!("{}.crash", db.path());
        let b = ScratchFile::new("crashb").ok();
        if let (Ok(plan), Some(b)) = (preview(db.path(), &target, &Evolution::none()), b) {
            let r = apply(db.path(), &plan, &ApplyOptions { backup_to: b.path.clone(), after_statement: Some(crash_at_4) });
            c.ok(matches!(r, Err(MigrationError::Failed { index: 4, .. })), &format!("crash-mid: aborted at statement 4: {}", show(&r)));
            c.ok(std::fs::metadata(&crash).is_ok(), "crash-mid: crash image copied");
            let image = Db { file: ScratchFile { path: crash.clone() }, backups: Vec::new() };
            unchanged(c, &image, &before, "crash-mid image");
            c.ok(image.conn().raw_query("PRAGMA integrity_check", &[]).map(|r| matches!(r.as_slice(), [row] if matches!(row.as_slice(), [Value::Text(t)] if t == "ok"))).unwrap_or(false), "crash-mid image: integrity_check ok");
            unchanged(c, &db, &before, "crash-mid");
        }
    }
    // a table that drifted from the recorded schema is refused, not copied
    {
        let db = seeded(c, "drift");
        let _ = db.exec("ALTER TABLE \"item\" ADD COLUMN \"stray\" TEXT", &[]);
        let before = content(&db);
        let b = ScratchFile::new("driftb").ok();
        if let (Ok(plan), Some(b)) = (preview(db.path(), &target, &Evolution::none()), b) {
            let r = apply(db.path(), &plan, &ApplyOptions::backup_to(&b.path));
            c.ok(matches!(r, Err(MigrationError::Changed(_))), &format!("drift: refused: {}", show(&r)));
            unchanged(c, &db, &before, "drift");
            c.ok(db.count("SELECT count(*) FROM pragma_table_info('item') WHERE \"name\" = 'stray'") == 1, "drift: the stray column is still there");
        }
    }
    // the backup must not exist; an existing one refuses before anything runs
    {
        let db = seeded(c, "backup-exists");
        let before = content(&db);
        if let Ok(plan) = preview(db.path(), &target, &Evolution::none()) {
            let r = apply(db.path(), &plan, &ApplyOptions::backup_to(db.path()));
            c.ok(matches!(r, Err(MigrationError::Backup(_))), &format!("backup-exists: refused: {}", show(&r)));
            let r = apply(db.path(), &plan, &ApplyOptions::backup_to(""));
            c.ok(matches!(r, Err(MigrationError::Backup(_))), &format!("backup-missing: refused: {}", show(&r)));
            unchanged(c, &db, &before, "backup-exists");
        }
    }
}

/// What the old path (`store::migrate`, still there for `Db::migrate`) does with the same
/// changes, recorded so the difference is visible: it refuses everything but appends and new
/// uniques under `Safe`, and under `AllowDestructive` an undeclared rename loses the table.
fn old_behaviour_checks(c: &mut Checks) {
    let db = seeded(c, "old-path");
    let mut item = item_a();
    item.name = "thing".into();
    let target = schema(vec![owner_a(), item]);
    let mut conn = db.conn();
    let _ = conn.raw_execute("PRAGMA foreign_keys=ON", &[]);
    let begin = db_query::Connection::begin(&mut conn, db_query::TxMode::Write);
    let r = db_query::store::migrate(&mut conn, &with_item(widen_qty), MigratePolicy::Safe);
    c.ok(begin.is_ok() && r.is_err(), "old path: a widened limit is refused (rebuild needed)");
    let _ = db_query::Connection::rollback(&mut conn);
    let _ = db_query::Connection::begin(&mut conn, db_query::TxMode::Write);
    let r = db_query::store::migrate(&mut conn, &target, MigratePolicy::AllowDestructive);
    let _ = db_query::Connection::commit(&mut conn);
    c.ok(r.is_ok(), "old path: AllowDestructive applies a rename as drop + create");
    c.ok(db.count("SELECT count(*) FROM \"thing\"") == 0, "old path: the renamed table starts empty (38 rows lost)");
    c.ok(db.count("SELECT count(*) FROM \"sqlite_master\" WHERE \"name\" = 'item'") == 0, "old path: the old table is gone");
    // the new path refuses the same change unless the rename is declared
    let b = ScratchFile::new("oldb").ok();
    let db2 = seeded(c, "old-vs-new");
    let r = preview(db2.path(), &target, &Evolution::none());
    c.ok(matches!(r, Err(MigrationError::Planning(_))), "new path: the same undeclared rename is refused");
    let _ = b;
}

/// Online WAL backup and restore regression (matching `migration::backup()`'s `VACUUM INTO`).
/// Verifies that the default `WAL+NORMAL` durability settings remain intact, that committed
/// rows residing solely in uncheckpointed `-wal` frames are preserved alongside base pages,
/// that `PRAGMA integrity_check` returns `"ok"`, and that replaying committed command-receipt
/// keys against the restored single-file database returns the exact stored outcome with zero
/// duplicate execution.
fn wal_backup_restore_checks(c: &mut Checks) {
    let src = match ScratchFile::new("wal-backup-src") {
        Ok(f) => f,
        Err(e) => {
            c.fail(format!("wal-backup: scratch src: {}", e));
            return;
        }
    };
    let backup = match ScratchFile::new("wal-backup-dst") {
        Ok(f) => f,
        Err(e) => {
            c.fail(format!("wal-backup: scratch dst: {}", e));
            return;
        }
    };
    let restored = match ScratchFile::new("wal-backup-restored") {
        Ok(f) => f,
        Err(e) => {
            c.fail(format!("wal-backup: scratch restored: {}", e));
            return;
        }
    };

    let mut base = match SqliteConn::open_path(&src.path, OpenMode::ReadWrite) {
        Ok(conn) => conn,
        Err(e) => {
            c.fail(format!("wal-backup: open src: {}", db_query::describe(&e)));
            return;
        }
    };
    let jm = base.raw_query("PRAGMA journal_mode", &[]);
    c.ok(
        matches!(jm.as_ref().map(|r| r.as_slice()), Ok([row]) if matches!(row.as_slice(), [Value::Text(t)] if t.eq_ignore_ascii_case("wal"))),
        "wal-backup: default journal_mode is WAL",
    );
    let sync = base.raw_query("PRAGMA synchronous", &[]);
    c.ok(
        matches!(sync.as_ref().map(|r| r.as_slice()), Ok([row]) if matches!(row.as_slice(), [Value::Int(1)])),
        "wal-backup: default synchronous is NORMAL (1)",
    );

    let ddl_ok = base
        .raw_execute(
            "CREATE TABLE \"work_item\" (\"id\" INTEGER PRIMARY KEY, \"name\" TEXT NOT NULL, \"amount\" INTEGER NOT NULL)",
            &[],
        )
        .is_ok()
        && base
            .raw_execute(
                "CREATE TABLE \"command_receipt\" (\
                    \"account\" INTEGER NOT NULL, \
                    \"principal\" INTEGER NOT NULL, \
                    \"operation\" TEXT NOT NULL, \
                    \"request_key\" TEXT NOT NULL, \
                    \"outcome\" TEXT NOT NULL, \
                    \"entity_id\" INTEGER NOT NULL, \
                    PRIMARY KEY (\"account\", \"principal\", \"operation\", \"request_key\"))",
                &[],
            )
            .is_ok();
    c.ok(ddl_ok, "wal-backup: create synthetic tables");
    if !ddl_ok {
        return;
    }

    let insert_pair = |conn: &mut SqliteConn, id: i64| -> bool {
        let name = format!("item-{:02}", id);
        let key = format!("req-{:02}", id);
        let outcome = format!("created:{}", id);
        conn.raw_execute(
            "INSERT INTO \"work_item\" (\"id\", \"name\", \"amount\") VALUES (?1, ?2, ?3)",
            &[Value::Int(id), Value::Text(name), Value::Int(id * 100)],
        )
        .is_ok()
            && conn
                .raw_execute(
                    "INSERT INTO \"command_receipt\" (\"account\", \"principal\", \"operation\", \"request_key\", \"outcome\", \"entity_id\") VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
                    &[Value::Int(7), Value::Int(42), Value::Text("create_item".into()), Value::Text(key), Value::Text(outcome), Value::Int(id)],
                )
                .is_ok()
    };

    // Seed rows 1..=20 and truncate them into the main database file.
    let mut seed_ok = true;
    for id in 1..=20i64 {
        seed_ok &= insert_pair(&mut base, id);
    }
    c.ok(seed_ok, "wal-backup: seed base rows 1..=20 and receipts");
    c.ok(base.raw_query("PRAGMA wal_checkpoint(TRUNCATE)", &[]).is_ok(), "wal-backup: checkpoint base rows");

    // Hold a live writer connection with uncheckpointed WAL frames (rows 21..=35) and an active
    // read snapshot pinning the WAL file so frames remain in `-wal` while `VACUUM INTO` runs.
    let mut writer = match SqliteConn::open_path(&src.path, OpenMode::ReadWrite) {
        Ok(conn) => conn,
        Err(e) => {
            c.fail(format!("wal-backup: open writer: {}", db_query::describe(&e)));
            return;
        }
    };
    let _ = writer.raw_execute("PRAGMA wal_autocheckpoint=0", &[]);
    let mut reader = match SqliteConn::open_path(&src.path, OpenMode::ReadOnly) {
        Ok(conn) => conn,
        Err(e) => {
            c.fail(format!("wal-backup: open pinning reader: {}", db_query::describe(&e)));
            return;
        }
    };
    let pin_ok = db_query::Connection::begin(&mut reader, db_query::TxMode::Read).is_ok();
    c.ok(pin_ok, "wal-backup: open pinning read snapshot");

    let mut wal_ok = true;
    for id in 21..=35i64 {
        wal_ok &= insert_pair(&mut writer, id);
    }
    c.ok(wal_ok, "wal-backup: commit WAL rows 21..=35 and receipts");

    // Open an uncommitted write transaction on a separate connection? SQLite allows one writer,
    // so keep `writer` open with an uncommitted insert 99 (which must NOT appear in the backup).
    let uncommitted_ok = db_query::Connection::begin(&mut writer, db_query::TxMode::Write).is_ok()
        && writer
            .raw_execute(
                "INSERT INTO \"work_item\" (\"id\", \"name\", \"amount\") VALUES (99, 'uncommitted', 9900)",
                &[],
            )
            .is_ok();
    c.ok(uncommitted_ok, "wal-backup: hold uncommitted row 99 on active writer");

    let wal_bytes = std::fs::metadata(format!("{}-wal", src.path)).map(|m| m.len()).unwrap_or(0);
    c.ok(wal_bytes > 0, &format!("wal-backup: active -wal is non-empty ({} bytes)", wal_bytes));

    let expected_items = base.raw_query("SELECT \"id\", \"name\", \"amount\" FROM \"work_item\" ORDER BY \"id\"", &[]).unwrap_or_default();
    let expected_receipts = base
        .raw_query(
            "SELECT \"account\", \"principal\", \"operation\", \"request_key\", \"outcome\", \"entity_id\" FROM \"command_receipt\" ORDER BY \"entity_id\"",
            &[],
        )
        .unwrap_or_default();
    c.ok(expected_items.len() == 35 && expected_receipts.len() == 35, "wal-backup: source snapshot sees 35 committed rows/receipts (excludes uncommitted row 99)");

    // Take the online backup via VACUUM INTO while `writer` holds the active WAL + open txn.
    let vac = base.raw_execute("VACUUM INTO ?1", &[Value::Text(backup.path.clone())]);
    c.ok(vac.is_ok(), &format!("wal-backup: VACUUM INTO succeeded while writer active: {:?}", vac.as_ref().err().map(db_query::describe)));
    let _ = db_query::Connection::rollback(&mut writer);
    let _ = db_query::Connection::rollback(&mut reader);
    drop(writer);
    drop(reader);
    drop(base);

    // Restore strictly from the single backup file (no `-wal`/`-shm` siblings).
    let copy_ok = std::fs::copy(&backup.path, &restored.path).is_ok();
    c.ok(copy_ok, "wal-backup: copy single-file backup to restore target");
    if !copy_ok {
        return;
    }
    let mut rconn = match SqliteConn::open_path(&restored.path, OpenMode::ReadWrite) {
        Ok(conn) => conn,
        Err(e) => {
            c.fail(format!("wal-backup: open restored: {}", db_query::describe(&e)));
            return;
        }
    };
    let ic = rconn.raw_query("PRAGMA integrity_check", &[]);
    c.ok(
        matches!(ic.as_ref().map(|r| r.as_slice()), Ok([row]) if matches!(row.as_slice(), [Value::Text(t)] if t == "ok")),
        "wal-backup: restored integrity_check is ok",
    );
    let got_items = rconn.raw_query("SELECT \"id\", \"name\", \"amount\" FROM \"work_item\" ORDER BY \"id\"", &[]).unwrap_or_default();
    let got_receipts = rconn
        .raw_query(
            "SELECT \"account\", \"principal\", \"operation\", \"request_key\", \"outcome\", \"entity_id\" FROM \"command_receipt\" ORDER BY \"entity_id\"",
            &[],
        )
        .unwrap_or_default();
    c.ok(
        same_rows(&expected_items, &got_items, &identity(2)).is_ok() && got_items.len() == 35,
        &format!("wal-backup: restored work_item parity ({}/35 rows)", got_items.len()),
    );
    c.ok(
        same_rows(&expected_receipts, &got_receipts, &identity(5)).is_ok() && got_receipts.len() == 35,
        &format!("wal-backup: restored command_receipt parity ({}/35 receipts)", got_receipts.len()),
    );

    // Command-receipt replay check on the restored database.
    fn run_idempotent(rconn: &mut SqliteConn, executions: &mut i64, key: &str, new_id: i64) -> Result<(String, bool), DbError> {
        let existing = rconn.raw_query(
            "SELECT \"outcome\" FROM \"command_receipt\" WHERE \"account\" = 7 AND \"principal\" = 42 AND \"operation\" = 'create_item' AND \"request_key\" = ?1",
            &[Value::Text(key.to_string())],
        )?;
        if let [row] = existing.as_slice() {
            if let [Value::Text(outcome)] = row.as_slice() {
                return Ok((outcome.clone(), true));
            }
        }
        *executions += 1;
        let outcome = format!("created:{}", new_id);
        rconn.raw_execute(
            "INSERT INTO \"work_item\" (\"id\", \"name\", \"amount\") VALUES (?1, ?2, ?3)",
            &[Value::Int(new_id), Value::Text(format!("item-{:02}", new_id)), Value::Int(new_id * 100)],
        )?;
        rconn.raw_execute(
            "INSERT INTO \"command_receipt\" (\"account\", \"principal\", \"operation\", \"request_key\", \"outcome\", \"entity_id\") VALUES (7, 42, 'create_item', ?1, ?2, ?3)",
            &[Value::Text(key.to_string()), Value::Text(outcome.clone()), Value::Int(new_id)],
        )?;
        Ok((outcome, false))
    }

    let mut executions: i64 = 0;
    let r_base = run_idempotent(&mut rconn, &mut executions, "req-05", 905);
    c.ok(
        matches!(&r_base, Ok((out, true)) if out == "created:5") && executions == 0,
        "wal-backup: replay base receipt req-05 returns stored outcome with 0 executions",
    );
    let r_wal = run_idempotent(&mut rconn, &mut executions, "req-32", 932);
    c.ok(
        matches!(&r_wal, Ok((out, true)) if out == "created:32") && executions == 0,
        "wal-backup: replay uncheckpointed-WAL receipt req-32 returns stored outcome with 0 executions",
    );
    let r_new = run_idempotent(&mut rconn, &mut executions, "req-36", 36);
    let r_new_replay = run_idempotent(&mut rconn, &mut executions, "req-36", 936);
    let final_count = rconn
        .raw_query("SELECT count(*) FROM \"work_item\"", &[])
        .ok()
        .and_then(|rows| rows.first().and_then(|r| r.first()).cloned());
    c.ok(
        matches!(&r_new, Ok((out, false)) if out == "created:36")
            && matches!(&r_new_replay, Ok((out, true)) if out == "created:36")
            && executions == 1
            && matches!(final_count, Some(Value::Int(36))),
        "wal-backup: new key req-36 executes once, replay returns stored outcome with 0 duplicates (36 rows)",
    );
}
