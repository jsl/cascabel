//! `db_postgres::migration` (the `db_query::evolve` planner on PostgreSQL): a module of
//! `pg_check`. A port of db/sqlite/src/migration_tests.rs, through `Statement`s only (no SQL
//! text: the public interface has none).
//!
//! Offline: the Postgres texts of plans (rebuild order, the foreign keys dropped first and
//! re-added last, the primary-key and identity-sequence renames, the identity sequence carried
//! past the old position and the highest id, probes with typed sources).
//!
//! Live (CASCABEL_PG_*): every scenario builds a database schema at A through
//! `migration::apply`, fills it with rows (NULLs, multi-byte text, blobs with zero bytes, reals,
//! id gaps), migrates to B and compares every pre-existing value of every unaffected column
//! (`value_eq`), links included; refused migrations leave the schema text and every row
//! unchanged; the same refusals as SQLite; a failure injected after statement 2 rolls back; a
//! drifted table, an existing or missing backup schema, and a stale plan are refused; the backup
//! holds schema A and the old rows; a second apply is a no-op.

use std::sync::atomic::{AtomicU64, Ordering};

use db_postgres::migration::{apply, preview, statement_failure, stored, Applied, ApplyOptions, MigrationError};
use db_postgres::{PgBackend, PgConfig, PgConn};
use db_postgres_wire::errmap::is_fk_violation;
use db_postgres_wire::pgevolve::{backup_counts_text, backup_mismatch, backup_tables, backup_texts, drift_verdict, pg_plan_sql, verify_backup, NoDrift};
use db_query::evolve::{plan, Evolution, PlanStep};
use db_query::{describe, Backend, Col, Connection, DbError, Filter, OpenMode, Select, Statement, TxMode};
use db_schema::{value_eq, Check, CmpOp, EntityDef, FieldDef, FieldType, NamedCheck, OnDelete, Operand, Schema, UniqueDef, Value};
use db_sqlite::conformance::{show_value, Checks};

static SEQ: AtomicU64 = AtomicU64::new(0);

// ---- schemas (as migration_tests.rs) ---------------------------------------------------------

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
        fields: vec![fd("item", reference("item", OnDelete::Cascade), false, None), fd("owner", reference("owner", OnDelete::Restrict), false, None)],
        uniques: vec![uq("pair", vec![0, 1])],
        checks: vec![],
    }
}

fn schema(entities: Vec<EntityDef>) -> Schema {
    match Schema::new(entities) {
        Ok(s) => s,
        Err(_) => panic!("test schema is not well-formed"),
    }
}

fn schema_a() -> Schema {
    schema(vec![owner_a(), item_a(), link_a()])
}

fn with_item(edit: fn(&mut EntityDef)) -> Schema {
    let mut item = item_a();
    edit(&mut item);
    schema(vec![owner_a(), item, link_a()])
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
/// A required Ref with a default that no owner has: the new foreign key cannot hold.
fn add_bad_ref(e: &mut EntityDef) {
    e.fields.push(fd("boss", reference("owner", OnDelete::Restrict), false, Some(Value::Int(999))));
}
fn add_stray(e: &mut EntityDef) {
    e.fields.push(fd("stray", text(0, 10), true, None));
}

const ITEM_COLS: [&str; 7] = ["name", "qty", "note", "price", "kind", "data", "done"];

// ---- offline: the Postgres texts --------------------------------------------------------------

fn texts_of(stored_schema: &Schema, target: &Schema, ev: &Evolution) -> Result<(Vec<String>, Vec<String>), String> {
    let body = if stored_schema.len() == 0 { String::new() } else { stored_schema.encode() };
    let p = plan(stored_schema, &body, target, ev).map_err(|e| describe(&e))?;
    let sql = pg_plan_sql(&p).map_err(|e| describe(&e))?;
    Ok((sql.statements.into_iter().map(|(s, _)| s).collect(), sql.probes.into_iter().map(|(s, _)| s).collect()))
}

fn index_of(list: &[String], want: &str) -> Option<usize> {
    list.iter().position(|s| s == want)
}

pub fn offline_checks(c: &mut Checks) {
    // A -> A with item.qty widened: one rebuild of item; link's key into item goes first and
    // comes back last; the identity sequence is set from item's, then primary key and sequence
    // take item's names.
    match texts_of(&schema_a(), &with_item(widen_qty), &Evolution::none()) {
        Ok((st, probes)) => {
            let drop_fk = index_of(&st, "ALTER TABLE IF EXISTS \"link\" DROP CONSTRAINT IF EXISTS \"fk_link_item\"");
            let create = st.iter().position(|s| s.starts_with("CREATE TABLE \"_cascabel_rebuild\" (\"id\" BIGINT GENERATED BY DEFAULT AS IDENTITY (SEQUENCE NAME \"_seq__cascabel_rebuild\") CONSTRAINT \"_pk__cascabel_rebuild\" PRIMARY KEY"));
            let copy = index_of(&st, "INSERT INTO \"_cascabel_rebuild\" (\"id\", \"name\", \"qty\", \"note\", \"price\", \"kind\", \"data\", \"done\") SELECT \"id\", \"name\", \"qty\", \"note\", \"price\", \"kind\", \"data\", \"done\" FROM \"item\"");
            let next = index_of(&st, "SELECT pg_catalog.setval('\"_seq__cascabel_rebuild\"', GREATEST((SELECT CASE WHEN \"is_called\" THEN \"last_value\" + 1 ELSE \"last_value\" END FROM \"_seq_item\"), (SELECT coalesce(max(\"id\"), 0) + 1 FROM \"_cascabel_rebuild\")), false)");
            let drop = index_of(&st, "DROP TABLE \"item\"");
            let rename = index_of(&st, "ALTER TABLE \"_cascabel_rebuild\" RENAME TO \"item\"");
            let pk = index_of(&st, "ALTER TABLE \"item\" RENAME CONSTRAINT \"_pk__cascabel_rebuild\" TO \"_pk_item\"");
            let seq = index_of(&st, "ALTER SEQUENCE \"_seq__cascabel_rebuild\" RENAME TO \"_seq_item\"");
            let unique = index_of(&st, "CREATE UNIQUE INDEX \"uq_item_name\" ON \"item\" (\"name\")");
            let add_fk = index_of(&st, "ALTER TABLE \"link\" ADD CONSTRAINT \"fk_link_item\" FOREIGN KEY (\"item\") REFERENCES \"item\" (\"id\") ON DELETE CASCADE");
            let ordered = match (drop_fk, create, copy, next, drop, rename, pk, seq, unique, add_fk) {
                (Some(a), Some(b), Some(c2), Some(n), Some(d), Some(e), Some(f), Some(q), Some(g), Some(h)) => {
                    a < b && b < c2 && c2 < n && n < d && d < e && e < f && f < q && q < g && g < h
                }
                _ => false,
            };
            c.ok(ordered, &format!("pg texts (widen): fk dropped, rebuild, copy, sequence set from the old one, drop, rename, pk and sequence renamed, unique, fk re-added, in order: {:?}", st));
            c.ok(!st.iter().any(|s| s.contains("fk_link_owner")), "pg texts (widen): the key between untouched tables is left alone");
            c.ok(!st.iter().any(|s| s.contains("_cascabel_seq")), "pg texts (widen): no _cascabel_seq table (identity columns)");
            c.ok(st.iter().all(|s| !s.contains(';')), "pg texts: one statement per entry");
            c.ok(probes.len() == 1 && probes[0].starts_with("SELECT count(*) FROM (SELECT \"id\" AS \"id\", \"name\" AS \"name\"") && probes[0].ends_with(") AS \"_cascabel_rows\" WHERE NOT (\"qty\" <= 90)"), &format!("pg texts (widen): the entity check probe: {:?}", probes));
            let create_text = create.and_then(|i| st.get(i)).cloned().unwrap_or_default();
            c.ok(!create_text.contains("REFERENCES") && create_text.contains("CONSTRAINT \"ck_item_qty_small\" CHECK ((\"qty\" <= 90))"), &format!("pg texts (widen): rebuild table has its checks, no foreign keys: {}", create_text));
        }
        Err(e) => c.fail(format!("pg texts (widen): {}", e)),
    }
    // Rename item -> thing: the sequence is set from item's and named for thing; link's key is
    // re-added against thing.
    let mut thing = item_a();
    thing.name = "thing".into();
    let mut link = link_a();
    link.fields[0].ty = reference("thing", OnDelete::Cascade);
    let mut ev = Evolution::none();
    ev.rename_entity("item", "thing");
    match texts_of(&schema_a(), &schema(vec![owner_a(), thing, link]), &ev) {
        Ok((st, _)) => {
            c.ok(st.iter().any(|s| s.starts_with("SELECT pg_catalog.setval('\"_seq__cascabel_rebuild\"', GREATEST((SELECT CASE WHEN \"is_called\" THEN \"last_value\" + 1 ELSE \"last_value\" END FROM \"_seq_item\")")), &format!("pg texts (rename entity): the next id comes from item's sequence: {:?}", st));
            c.ok(index_of(&st, "ALTER SEQUENCE \"_seq__cascabel_rebuild\" RENAME TO \"_seq_thing\"").is_some(), "pg texts (rename entity): the sequence is named for thing");
            c.ok(index_of(&st, "ALTER TABLE \"link\" ADD CONSTRAINT \"fk_link_item\" FOREIGN KEY (\"item\") REFERENCES \"thing\" (\"id\") ON DELETE CASCADE").is_some(), &format!("pg texts (rename entity): link's key points at thing: {:?}", st));
            c.ok(index_of(&st, "ALTER TABLE \"thing\" RENAME CONSTRAINT \"_pk__cascabel_rebuild\" TO \"_pk_thing\"").is_some(), "pg texts (rename entity): primary key named for thing");
        }
        Err(e) => c.fail(format!("pg texts (rename entity): {}", e)),
    }
    // Probes: an added default and a NULL source are cast to the column type.
    let mut ev = Evolution::none();
    ev.allow_add_required("item", "must");
    match texts_of(&schema_a(), &with_item(add_required), &ev) {
        Ok((_, probes)) => c.ok(probes.iter().any(|p| p.contains("CAST(NULL AS BIGINT) AS \"must\"") && p.contains("WHERE (\"must\" IS NULL) OR (NOT (\"must\" BETWEEN 1 AND 9))")), &format!("pg texts (add required): typed NULL source and the field probe: {:?}", probes)),
        Err(e) => c.fail(format!("pg texts (add required): {}", e)),
    }
    match texts_of(&schema_a(), &with_item(unique_kind_done), &Evolution::none()) {
        Ok((st, probes)) => {
            c.ok(probes.iter().any(|p| p.starts_with("SELECT coalesce(sum(\"n\"), 0)::bigint FROM (SELECT count(*) AS \"n\" FROM (") && p.ends_with("WHERE \"kind\" IS NOT NULL AND \"done\" IS NOT NULL GROUP BY \"kind\", \"done\" HAVING count(*) > 1) AS \"_cascabel_groups\"")), &format!("pg texts (add unique): duplicate-group probe: {:?}", probes));
            c.ok(st == vec![s("CREATE UNIQUE INDEX \"uq_item_kind_done\" ON \"item\" (\"kind\", \"done\")")], &format!("pg texts (add unique): only the index, no rebuild: {:?}", st));
        }
        Err(e) => c.fail(format!("pg texts (add unique): {}", e)),
    }
    // From nothing: tables in schema order, every key added after all tables exist.
    match texts_of(&Schema::empty(), &schema_a(), &Evolution::none()) {
        Ok((st, _)) => {
            let last_create = st.iter().rposition(|s| s.starts_with("CREATE TABLE"));
            let first_fk = st.iter().position(|s| s.contains("ADD CONSTRAINT \"fk_"));
            c.ok(matches!((last_create, first_fk), (Some(a), Some(b)) if a < b) && st.iter().filter(|s| s.contains("ADD CONSTRAINT \"fk_")).count() == 2, &format!("pg texts (create A): tables first, then both keys: {:?}", st));
        }
        Err(e) => c.fail(format!("pg texts (create A): {}", e)),
    }
    // Dropping an entity that is referenced removes the incoming key first.
    let mut ev = Evolution::none();
    ev.allow_drop_entity("link");
    match texts_of(&schema_a(), &schema(vec![owner_a(), item_a()]), &ev) {
        Ok((st, _)) => {
            let drop_fk = index_of(&st, "ALTER TABLE IF EXISTS \"link\" DROP CONSTRAINT IF EXISTS \"fk_link_item\"");
            let drop = index_of(&st, "DROP TABLE \"link\"");
            c.ok(matches!((drop_fk, drop), (Some(a), Some(b)) if a < b), &format!("pg texts (drop entity): keys of the dropped table first: {:?}", st));
        }
        Err(e) => c.fail(format!("pg texts (drop entity): {}", e)),
    }    verdict_checks(c);
}

/// The pure verdicts `apply` reports through (the live path never produces a bad backup copy or
/// a foreign-key failure, so these are where the refusals are exercised).
fn said(got: &Option<String>, want: &str) -> bool {
    match got {
        Some(t) => t == want,
        None => false,
    }
}

fn cols(names: &[&str]) -> Vec<String> {
    names.iter().map(|n| s(n)).collect()
}

fn drift_ok(stored: &Schema, columns: &[Vec<String>], identities: &[i64]) -> Option<NoDrift> {
    drift_verdict(stored, columns, identities).ok()
}

fn verified(r: &Result<db_postgres_wire::pgevolve::BackupVerified, String>) -> String {
    match r {
        Ok(v) => format!("verified {}", v.tables()),
        Err(e) => e.clone(),
    }
}

/// The drift verdict (columns and identity ids), the one-row count text, and the backup
/// verification that needs the drift evidence.
fn drift_and_counts_checks(c: &mut Checks) {
    let tag = EntityDef { name: s("tag"), fields: vec![fd("label", text(1, 40), false, None), fd("rank", int(0, 9), true, None)], uniques: Vec::new(), checks: Vec::new() };
    let stored = schema(vec![owner_a(), tag]);
    let link_cols = cols(&["rank", "id", "label"]);
    let good = vec![cols(&["name", "id"]), link_cols.clone()];
    c.ok(drift_verdict(&stored, &good, &[1, 1]).is_ok(), "drift verdict: every table with exactly its columns (any order) and an identity id passes");
    let r = drift_verdict(&stored, &good, &[1, 0]);
    c.ok(matches!(&r, Err(t) if t == "table tag has no identity id with sequence _seq_tag"), &format!("drift verdict: a table without its identity sequence is refused: {:?}", r.as_ref().err()));
    let r = drift_verdict(&stored, &good, &[2, 1]);
    c.ok(matches!(&r, Err(t) if t == "table owner has no identity id with sequence _seq_owner"), &format!("drift verdict: an identity count other than 1 is refused: {:?}", r.as_ref().err()));
    let r = drift_verdict(&stored, &vec![cols(&["id", "name", "stray"]), link_cols.clone()], &[1, 1]);
    c.ok(matches!(&r, Err(t) if t == "table owner has columns [id, name, stray], the stored schema says [id, name]"), &format!("drift verdict: an extra column is refused: {:?}", r.as_ref().err()));
    let r = drift_verdict(&stored, &vec![cols(&["id"]), link_cols.clone()], &[1, 1]);
    c.ok(r.is_err(), "drift verdict: a missing column is refused");
    let r = drift_verdict(&stored, &vec![cols(&["id", "nome"]), link_cols.clone()], &[1, 1]);
    c.ok(r.is_err(), "drift verdict: a renamed column (same count) is refused");
    c.ok(drift_verdict(&stored, &vec![cols(&["id", "name"])], &[1]).is_err() && drift_verdict(&stored, &good, &[1]).is_err(), "drift verdict: lists that do not cover every table are refused");
    // One query, each table's count then its copy's.
    let tables = vec![s("item"), s("_seq_item")];
    let want = "SELECT (SELECT count(*) FROM \"app\".\"item\"), (SELECT count(*) FROM \"app_b1\".\"item\"), (SELECT count(*) FROM \"app\".\"_seq_item\"), (SELECT count(*) FROM \"app_b1\".\"_seq_item\")";
    let got = backup_counts_text("app", "app_b1", &tables);
    c.ok(matches!(&got, Some(t) if t == want), &format!("backup counts text: one row, table then copy, in order: {:?}", got));
    let no_tables: Vec<String> = Vec::new();
    c.ok(backup_counts_text("app", "app_b1", &no_tables).is_none(), "backup counts text: nothing to count, no query");
    // The verification reads that row in that order.
    let body = s("{\"stored\":1}");
    let empty_schema = Schema::empty();
    let none: Vec<Vec<String>> = Vec::new();
    let no_ids: Vec<i64> = Vec::new();
    let ev = |counts: &[i64], copied: &Option<String>| match drift_ok(&empty_schema, &none, &no_ids) {
        Some(d) => verified(&verify_backup(d, &tables, counts, &body, copied)),
        None => s("no drift evidence for the empty schema"),
    };
    c.ok(ev(&[38, 38, 1, 1], &Some(body.clone())) == "verified 2", &format!("verify backup: a faithful row passes: {}", ev(&[38, 38, 1, 1], &Some(body.clone()))));
    let r = ev(&[38, 37, 1, 1], &Some(body.clone()));
    c.ok(r == "backup of item holds 37 rows, the table 38", &format!("verify backup: the copy's count is the second of each pair: {}", r));
    let r = ev(&[38, 38, 1, 0], &Some(body.clone()));
    c.ok(r == "backup of _seq_item holds 0 rows, the table 1", &format!("verify backup: the last pair is compared: {}", r));
    let r = ev(&[38, 38, 1], &Some(body.clone()));
    c.ok(r == "backup row counts do not cover every table", &format!("verify backup: an odd row is refused: {}", r));
    let r = ev(&[38, 38], &Some(body.clone()));
    c.ok(r == "backup row counts do not cover every table", &format!("verify backup: a short row is refused: {}", r));
    let r = ev(&[38, 38, 1, 1], &None);
    c.ok(r == "backup holds another schema text", &format!("verify backup: the schema text is still compared: {}", r));
}

fn verdict_checks(c: &mut Checks) {
    let tables = vec![s("owner"), s("item"), s("_seq_item")];
    let body = s("{\"stored\":1}");
    c.ok(backup_mismatch(&tables, &[2, 38, 2], &[2, 38, 2], &body, &Some(body.clone())).is_none(), "backup verdict: a faithful copy passes");
    c.ok(backup_mismatch(&tables, &[2, 38, 2], &[2, 38, 2], "", &None).is_none(), "backup verdict: no stored text, no meta copy, passes");
    let short = backup_mismatch(&tables, &[2, 38, 2], &[2, 37, 2], &body, &Some(body.clone()));
    c.ok(said(&short, "backup of item holds 37 rows, the table 38"), &format!("backup verdict: a missing row is refused: {:?}", short));
    let extra = backup_mismatch(&tables, &[2, 38, 2], &[2, 38, 3], &body, &Some(body.clone()));
    c.ok(said(&extra, "backup of _seq_item holds 3 rows, the table 2"), &format!("backup verdict: an extra row is refused: {:?}", extra));
    let first = backup_mismatch(&tables, &[0, 38, 2], &[1, 38, 2], &body, &Some(body.clone()));
    c.ok(said(&first, "backup of owner holds 1 rows, the table 0"), &format!("backup verdict: the first table is compared too: {:?}", first));
    let other = backup_mismatch(&tables, &[2, 38, 2], &[2, 38, 2], &body, &Some(s("{}")));
    c.ok(said(&other, "backup holds another schema text"), &format!("backup verdict: another schema text is refused: {:?}", other));
    let none = backup_mismatch(&tables, &[2, 38, 2], &[2, 38, 2], &body, &None);
    c.ok(said(&none, "backup holds another schema text"), &format!("backup verdict: a missing schema text is refused: {:?}", none));
    let uneven = backup_mismatch(&tables, &[2, 38], &[2, 38], &body, &Some(body.clone()));
    c.ok(uneven.is_some(), &format!("backup verdict: counts that do not cover every table are refused: {:?}", uneven));
    let uneven = backup_mismatch(&tables, &[2, 38, 2], &[2, 38], &body, &Some(body.clone()));
    c.ok(uneven.is_some(), &format!("backup verdict: a missing copy count is refused: {:?}", uneven));
    // What the backup copies: each table, then each identity sequence; the meta table last.
    let a = schema_a();
    c.ok(backup_tables(&a) == vec![s("owner"), s("item"), s("link"), s("_seq_owner"), s("_seq_item"), s("_seq_link")], &format!("backup tables: every table and its identity sequence: {:?}", backup_tables(&a)));
    match backup_texts("app", "app_b1", &a, true) {
        Some(texts) => {
            c.ok(texts.len() == 8 && texts[0] == "CREATE SCHEMA \"app_b1\"", &format!("backup texts: the schema, 6 copies and the meta table: {:?}", texts));
            c.ok(texts.iter().any(|t| t == "CREATE TABLE \"app_b1\".\"_seq_item\" AS TABLE \"app\".\"_seq_item\"") && texts.last().map(|t| t == "CREATE TABLE \"app_b1\".\"_cascabel_meta\" AS TABLE \"app\".\"_cascabel_meta\"").unwrap_or(false), "backup texts: sequences copied, meta table last");
        }
        None => c.fail(s("backup texts: refused a valid name")),
    }
    c.ok(backup_texts("app", "app", &a, true).is_none() && backup_texts("app", "Bad-Name", &a, true).is_none() && backup_texts("app", "pg_x", &a, true).is_none(), "backup texts: own schema, a non-identifier and pg_* refused");
    drift_and_counts_checks(c);
    let sql = "ALTER TABLE \"link\" ADD CONSTRAINT \"fk_link_item\" FOREIGN KEY (\"item\") REFERENCES \"item\" (\"id\")";
    for code in ["23503", "23001"].iter() {
        let r = statement_failure(4, sql, *code, format!("postgres {}: violates", code));
        c.ok(matches!(&r, MigrationError::Integrity(t) if t.contains(*code) && t.contains("fk_link_item")), &format!("statement failure {}: Integrity: {}", code, r.text()));
    }
    for code in ["23505", "42P01", ""].iter() {
        let r = statement_failure(4, sql, *code, format!("postgres {}: other", code));
        c.ok(matches!(&r, MigrationError::Failed { index: 4, .. }), &format!("statement failure {:?}: Failed at 4: {}", code, r.text()));
    }
    c.ok(is_fk_violation(b"23503") && is_fk_violation(b"23001") && !is_fk_violation(b"23505") && !is_fk_violation(b"2350"), "is_fk_violation: 23503 and 23001 only");
}

fn s(t: &str) -> String {
    t.to_string()
}

// ---- live ------------------------------------------------------------------------------------

/// One database schema of its own (dropped at the end with every backup schema it made).
struct Db {
    pg: PgBackend,
    name: String,
    backups: Vec<String>,
}

fn new_db(tag: &str) -> Option<Db> {
    let n = SEQ.fetch_add(1, Ordering::Relaxed);
    let name = format!("cbt_ev{}_{}_{}", n, std::process::id() % 100000, tag.replace('-', "_"));
    let name: String = name.chars().take(40).collect();
    let config = PgConfig::from_env(&name)?;
    let pg = PgBackend::new(config).ok()?;
    Some(Db { pg, name, backups: Vec::new() })
}

impl Db {
    fn backup_name(&mut self) -> String {
        let n = SEQ.fetch_add(1, Ordering::Relaxed);
        let b = format!("{}_b{}", self.name, n);
        let b: String = b.chars().take(48).collect();
        self.backups.push(b.clone());
        b
    }

    fn migrate(&mut self, target: &Schema, ev: &Evolution) -> Result<Applied, MigrationError> {
        let plan = preview(&self.pg, target, ev)?;
        let b = self.backup_name();
        apply(&self.pg, &plan, &ApplyOptions::backup_to_schema(&b))
    }

    fn conn(&self) -> Option<PgConn> {
        self.pg.connect(OpenMode::ReadWrite).ok()
    }

    fn stored_body(&self) -> String {
        match stored(&self.pg) {
            Ok((_, b)) => b,
            Err(e) => format!("error: {}", describe(&e)),
        }
    }

    fn current(&self) -> Schema {
        match stored(&self.pg) {
            Ok((s, _)) => s,
            Err(_) => Schema::empty(),
        }
    }

    /// `id` and the named columns of every row of `table`, by id, read under the stored schema.
    fn rows(&self, table: &str, cols: &[&str]) -> Vec<Vec<Value>> {
        rows_in(&self.pg, &self.current(), table, cols)
    }

    fn drop_all(&self) {
        let _ = self.pg.drop_schema_dangerously();
        for b in self.backups.iter() {
            if let Some(config) = PgConfig::from_env(b) {
                if let Ok(pg) = PgBackend::new(config) {
                    let _ = pg.drop_schema_dangerously();
                }
            }
        }
    }
}

fn rows_in(pg: &PgBackend, sch: &Schema, table: &str, cols: &[&str]) -> Vec<Vec<Value>> {
    let e = match sch.find(table) {
        Some(e) => e,
        None => return Vec::new(),
    };
    let def = match sch.entity(e) {
        Some(d) => d.clone(),
        None => return Vec::new(),
    };
    let mut conn = match pg.connect(OpenMode::ReadOnly) {
        Ok(c) => c,
        Err(_) => return Vec::new(),
    };
    let select = Select { entity: e, filter: Filter::All, order: vec![(Col::Id, db_query::Dir::Asc)], limit: None, offset: 0 };
    let all = match conn.query(sch, &Statement::Select(select)) {
        Ok(r) => r,
        Err(_) => return Vec::new(),
    };
    let mut out = Vec::new();
    for row in all.iter() {
        let mut r = vec![row.first().cloned().unwrap_or(Value::Null)];
        for c in cols {
            let at = def.fields.iter().position(|f| f.name == *c);
            r.push(match at {
                Some(i) => row.get(i + 1).cloned().unwrap_or(Value::Null),
                None => Value::Null,
            });
        }
        out.push(r);
    }
    out
}

fn exec(conn: &mut PgConn, sch: &Schema, st: Statement) -> Result<i64, DbError> {
    conn.execute(sch, &st).map(|o| if o.last_id != 0 { o.last_id } else { o.changed as i64 })
}

/// Schema A with 3 owners, 38 items (ids 39 and 40 deleted, so the counter is at 40) and 60 links.
fn seeded(c: &mut Checks, tag: &str) -> Option<Db> {
    let mut db = new_db(tag)?;
    match db.migrate(&schema_a(), &Evolution::none()) {
        Ok(a) => c.ok(a.steps > 0 && a.backup.is_some(), &format!("{}: create A from nothing: steps and a backup", tag)),
        Err(e) => c.fail(format!("{}: create A: {}", tag, e.text())),
    }
    let sch = schema_a();
    let mut conn = db.conn()?;
    let mut ok = true;
    for o in ["ana", "bo", "cy"] {
        ok &= exec(&mut conn, &sch, Statement::Insert { entity: 0, values: vec![Value::Text(o.into())] }).is_ok();
    }
    for i in 0..40i64 {
        let note = if i % 3 == 0 { Value::Null } else { Value::Text(format!("n\u{e9}{}\u{1f600}", i)) };
        let price = if i % 4 == 0 { Value::Null } else { Value::Real(i as f64 * 1.25 + 0.1) };
        let data = if i % 5 == 0 { Value::Null } else { Value::Blob(vec![0, i as u8, 255, 0]) };
        let kind = ["a", "b", "c"][(i % 3) as usize];
        let values = vec![Value::Text(format!("item{}", i)), Value::Int(i * 2), note, price, Value::Text(kind.into()), data, Value::Int(i % 2)];
        let r = exec(&mut conn, &sch, Statement::Insert { entity: 1, values });
        if let Err(e) = &r {
            c.fail(format!("{}: seed item {}: {}", tag, i, describe(e)));
        }
        ok &= r.is_ok();
    }
    for i in 0..60i64 {
        ok &= exec(&mut conn, &sch, Statement::Insert { entity: 2, values: vec![Value::Int(1 + (i % 30)), Value::Int(1 + (i / 30))] }).is_ok();
    }
    ok &= exec(&mut conn, &sch, Statement::Delete { entity: 1, filter: Filter::Cmp { col: Col::Id, op: CmpOp::Gt, value: Value::Int(38) } }).is_ok();
    c.ok(ok, &format!("{}: seed rows", tag));
    Some(db)
}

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
                (x, y) => return Err(format!("row {} column {}: {} became {}", r, i, x.map(show_value).unwrap_or_default(), y.map(show_value).unwrap_or_default())),
            }
        }
    }
    Ok(())
}

fn identity(n: usize) -> Vec<(usize, usize)> {
    (0..n).map(|i| (i, i)).collect()
}

type Content = (String, Vec<Vec<Value>>, Vec<Vec<Value>>, Vec<Vec<Value>>);

fn content(db: &Db) -> Content {
    (db.stored_body(), db.rows("owner", &["name"]), db.rows("item", &ITEM_COLS), db.rows("link", &["item", "owner"]))
}

fn unchanged(c: &mut Checks, db: &Db, before: &Content, label: &str) {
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

fn has_step(steps: &[PlanStep], want: &str) -> bool {
    steps.iter().any(|st| {
        let mut t = String::new();
        db_query::evolve::push_step(&mut t, st);
        t == want
    })
}

/// A link to an item id that does not exist is refused: the foreign key is in place.
fn fk_holds(db: &Db, link_entity: usize) -> bool {
    let sch = db.current();
    match db.conn() {
        Some(mut conn) => matches!(
            exec(&mut conn, &sch, Statement::Insert { entity: link_entity, values: vec![Value::Int(999), Value::Int(1)] }),
            Err(DbError::Constraint { .. }) | Err(DbError::Invalid(_))
        ),
        None => false,
    }
}

fn migrate_keeps_items(c: &mut Checks, tag: &str, target: Schema, ev: Evolution, after_cols: &[&str], pairs: &[(usize, usize)]) -> Option<Db> {
    let mut db = seeded(c, tag)?;
    let before = db.rows("item", &ITEM_COLS);
    let links = db.rows("link", &["item", "owner"]);
    let r = db.migrate(&target, &ev);
    c.ok(r.is_ok(), &format!("{}: applied: {}", tag, show(&r)));
    if r.is_err() {
        return Some(db);
    }
    let after = rows_in(&db.pg, &target, "item", after_cols);
    let same = same_rows(&before, &after, pairs);
    c.ok(same.is_ok(), &format!("{}: every pre-existing item value intact: {}", tag, same.err().unwrap_or_default()));
    let links_after = rows_in(&db.pg, &target, "link", &["item", "owner"]);
    c.ok(same_rows(&links, &links_after, &identity(2)).is_ok(), &format!("{}: every link row intact", tag));
    if let Some(l) = target.find("link") {
        c.ok(fk_holds(&db, l), &format!("{}: the foreign key from link is in place", tag));
    }
    // the identity sequence kept its position: a new item gets id 41, not 39
    if let (Some(e), Some(mut conn)) = (target.find("item"), db.conn()) {
        if let Some(def) = target.entity(e) {
            let values: Vec<Value> = def
                .fields
                .iter()
                .map(|f| match (&f.default, f.nullable) {
                    (Some(v), _) => v.clone(),
                    (None, true) => Value::Null,
                    (None, false) => match &f.ty {
                        FieldType::Text { .. } => Value::Text("fresh".into()),
                        FieldType::Int { min, .. } => Value::Int(*min),
                        _ => Value::Int(1),
                    },
                })
                .collect();
            let id = exec(&mut conn, &target, Statement::Insert { entity: e, values });
            c.ok(matches!(id, Ok(41)), &format!("{}: ids of deleted rows are not reused: {:?}", tag, id.map_err(|e| describe(&e))));
        }
    }
    match preview(&db.pg, &target, &ev) {
        Ok(p) => {
            c.ok(p.is_empty(), &format!("{}: second preview is empty", tag));
            let b = db.backup_name();
            let again = apply(&db.pg, &p, &ApplyOptions::backup_to_schema(&b));
            c.ok(matches!(&again, Ok(a) if a.steps == 0 && a.backup.is_none()), &format!("{}: second apply is a no-op", tag));
        }
        Err(e) => c.fail(format!("{}: second preview: {}", tag, e.text())),
    }
    Some(db)
}

fn finish(db: Option<Db>) {
    if let Some(d) = db {
        d.drop_all();
    }
}

pub fn live_checks(c: &mut Checks) {
    let all: Vec<usize> = (0..7).collect();
    let pairs: Vec<(usize, usize)> = all.iter().map(|i| (*i, *i)).collect();

    let mut cols8 = ITEM_COLS.to_vec();
    cols8.push("extra");
    let db = migrate_keeps_items(c, "add-nullable", with_item(add_nullable), Evolution::none(), &cols8, &pairs);
    if let Some(d) = &db {
        let rows = rows_in(&d.pg, &with_item(add_nullable), "item", &["extra"]);
        c.ok(rows.iter().filter(|r| matches!(r.first(), Some(Value::Int(id)) if *id < 41) && matches!(r.get(1), Some(Value::Null))).count() == 38, "add-nullable: old rows read NULL");
    }
    finish(db);
    let mut cols8 = ITEM_COLS.to_vec();
    cols8.push("level");
    let db = migrate_keeps_items(c, "add-default", with_item(add_default), Evolution::none(), &cols8, &pairs);
    if let Some(d) = &db {
        let rows = rows_in(&d.pg, &with_item(add_default), "item", &["level"]);
        c.ok(rows.iter().filter(|r| matches!(r.first(), Some(Value::Int(id)) if *id < 41) && matches!(r.get(1), Some(Value::Int(5)))).count() == 38, "add-default: old rows read the default");
    }
    finish(db);
    let mut cols8 = ITEM_COLS.to_vec();
    cols8.push("maker");
    finish(migrate_keeps_items(c, "add-ref", with_item(add_ref), Evolution::none(), &cols8, &pairs));
    finish(migrate_keeps_items(c, "widen", with_item(widen_qty), Evolution::none(), &ITEM_COLS, &pairs));
    {
        let mut e = item_a();
        reorder(&mut e);
        let target = schema(vec![owner_a(), e, link_a()]);
        let cols = ["qty", "note", "price", "kind", "data", "done", "name"];
        let pairs: Vec<(usize, usize)> = (0..7).map(|i| (i, (i + 6) % 7)).collect();
        finish(migrate_keeps_items(c, "reorder", target, Evolution::none(), &cols, &pairs));
    }
    finish(migrate_keeps_items(c, "drop-unique", with_item(drop_unique), Evolution::none(), &ITEM_COLS, &pairs));
    let db = migrate_keeps_items(c, "add-unique", with_item(unique_name_qty), Evolution::none(), &ITEM_COLS, &pairs);
    if let Some(d) = &db {
        // the new unique holds: a second row with an existing (name, qty) is refused
        let target = with_item(unique_name_qty);
        let dup = d.conn().map(|mut conn| exec(&mut conn, &target, Statement::Insert { entity: 1, values: vec![Value::Text("item1".into()), Value::Int(2), Value::Null, Value::Null, Value::Text("a".into()), Value::Null, Value::Int(0)] }));
        c.ok(matches!(dup, Some(Err(DbError::Constraint { .. }))) || matches!(dup, Some(Err(DbError::Invalid(_)))), "add-unique: the index refuses a duplicate");
    }
    finish(db);
    {
        let mut t = vec![owner_a(), item_a(), link_a()];
        t.push(EntityDef { name: "extra".into(), fields: vec![fd("x", int(0, 9), true, None)], uniques: vec![], checks: vec![] });
        finish(migrate_keeps_items(c, "add-entity", schema(t), Evolution::none(), &ITEM_COLS, &pairs));
    }

    // -- data-checked steps: refused with the count, database unchanged
    if let Some(mut db) = seeded(c, "unique-dup") {
        let before = content(&db);
        let r = db.migrate(&with_item(unique_kind_done), &Evolution::none());
        c.ok(refused_count(&r) == Some(38), &format!("unique-dup: refused with 38 offending rows: {}", show(&r)));
        unchanged(c, &db, &before, "unique-dup");
        db.drop_all();
    }
    if let Some(mut db) = seeded(c, "check-tighter") {
        let before = content(&db);
        let r = db.migrate(&with_item(tighter_check), &Evolution::none());
        c.ok(refused_count(&r) == Some(32), &format!("check-tighter: refused with 32 rows: {}", show(&r)));
        unchanged(c, &db, &before, "check-tighter");
        db.drop_all();
    }

    // -- destructive steps: refused without their own acknowledgement
    for (tag, edit) in [
        ("narrow", narrow_qty as fn(&mut EntityDef)),
        ("narrow-enum", narrow_kind),
        ("not-null", note_required),
        ("drop-field", drop_note),
        ("add-required", add_required),
        ("undeclared-rename", rename_note),
    ] {
        if let Some(mut db) = seeded(c, tag) {
            let before = content(&db);
            let target = with_item(edit);
            let r = db.migrate(&target, &Evolution::none());
            c.ok(is_planning(&r), &format!("{}: refused without acknowledgement: {}", tag, show(&r)));
            let mut wrong = Evolution::none();
            wrong.allow_drop("item", "price");
            wrong.allow_narrow("item", "price");
            wrong.allow_add_required("item", "price");
            wrong.allow_drop_entity("item");
            let r = db.migrate(&target, &wrong);
            c.ok(is_planning(&r), &format!("{}: an acknowledgement of another step does not count: {}", tag, show(&r)));
            unchanged(c, &db, &before, tag);
            db.drop_all();
        }
    }

    // -- destructive steps with their acknowledgement
    if let Some(mut db) = seeded(c, "narrow-ack") {
        let before = content(&db);
        let mut ev = Evolution::none();
        ev.allow_narrow("item", "qty");
        let r = db.migrate(&with_item(narrow_qty), &ev);
        c.ok(refused_count(&r) == Some(12), &format!("narrow-ack: refused with 12 rows above 50: {}", show(&r)));
        unchanged(c, &db, &before, "narrow-ack");
        // bring the data into range (Statement::Update per row), then it applies
        let sch = schema_a();
        if let Some(mut conn) = db.conn() {
            for row in before.2.iter() {
                if let (Some(Value::Int(id)), Some(Value::Int(q))) = (row.first(), row.get(2)) {
                    if *q > 50 {
                        let mut values: Vec<Value> = row[1..].to_vec();
                        values[1] = Value::Int(50);
                        let _ = exec(&mut conn, &sch, Statement::Update { entity: 1, id: *id, values });
                    }
                }
            }
        }
        let fixed = db.rows("item", &ITEM_COLS);
        let r = db.migrate(&with_item(narrow_qty), &ev);
        c.ok(r.is_ok(), &format!("narrow-ack: applied once the data fits: {}", show(&r)));
        c.ok(same_rows(&fixed, &db.rows("item", &ITEM_COLS), &pairs).is_ok(), "narrow-ack: rows intact");
        db.drop_all();
    }
    if let Some(mut db) = seeded(c, "enum-ack") {
        let before = content(&db);
        let mut ev = Evolution::none();
        ev.allow_narrow("item", "kind");
        let r = db.migrate(&with_item(narrow_kind), &ev);
        c.ok(refused_count(&r) == Some(12), &format!("enum-ack: refused with 12 rows of kind c: {}", show(&r)));
        unchanged(c, &db, &before, "enum-ack");
        db.drop_all();
    }
    if let Some(mut db) = seeded(c, "not-null-ack") {
        let before = content(&db);
        let mut ev = Evolution::none();
        ev.allow_narrow("item", "note");
        let r = db.migrate(&with_item(note_required), &ev);
        c.ok(refused_count(&r) == Some(13), &format!("not-null-ack: refused with 13 NULL notes: {}", show(&r)));
        unchanged(c, &db, &before, "not-null-ack");
        db.drop_all();
    }
    if let Some(mut db) = seeded(c, "required-ack") {
        let before = content(&db);
        let mut ev = Evolution::none();
        ev.allow_add_required("item", "must");
        let r = db.migrate(&with_item(add_required), &ev);
        c.ok(refused_count(&r) == Some(38), &format!("required-ack: refused with every row (38): {}", show(&r)));
        unchanged(c, &db, &before, "required-ack");
        let sch = schema_a();
        if let Some(mut conn) = db.conn() {
            let _ = exec(&mut conn, &sch, Statement::Delete { entity: 2, filter: Filter::All });
            let _ = exec(&mut conn, &sch, Statement::Delete { entity: 1, filter: Filter::All });
        }
        let r = db.migrate(&with_item(add_required), &ev);
        c.ok(r.is_ok(), &format!("required-ack: applied on an empty table: {}", show(&r)));
        db.drop_all();
    }
    {
        let mut ev = Evolution::none();
        ev.allow_drop("item", "note");
        let cols = ["name", "qty", "price", "kind", "data", "done"];
        let pairs = [(0, 0), (1, 1), (3, 2), (4, 3), (5, 4), (6, 5)];
        let db = migrate_keeps_items(c, "drop-field-ack", with_item(drop_note), ev, &cols, &pairs);
        if let Some(d) = &db {
            c.ok(d.current().entity(1).map(|e| !e.fields.iter().any(|f| f.name == "note")).unwrap_or(false), "drop-field-ack: the stored schema has no note");
        }
        finish(db);
    }
    {
        let mut ev = Evolution::none();
        ev.rename_field("item", "note", "remark");
        let cols = ["name", "qty", "remark", "price", "kind", "data", "done"];
        finish(migrate_keeps_items(c, "rename-field", with_item(rename_note), ev, &cols, &pairs));
    }
    if let Some(mut db) = seeded(c, "rename-entity") {
        let mut item = item_a();
        item.name = "thing".into();
        let mut link = link_a();
        link.fields[0].ty = reference("thing", OnDelete::Cascade);
        let target = schema(vec![owner_a(), item, link]);
        let before = db.rows("item", &ITEM_COLS);
        let links = db.rows("link", &["item", "owner"]);
        let r = db.migrate(&target, &Evolution::none());
        c.ok(is_planning(&r), &format!("rename-entity: undeclared rename refused (it is a drop): {}", show(&r)));
        let mut ev = Evolution::none();
        ev.rename_entity("item", "thing");
        let r = db.migrate(&target, &ev);
        c.ok(r.is_ok(), &format!("rename-entity: declared rename applied: {}", show(&r)));
        c.ok(same_rows(&before, &rows_in(&db.pg, &target, "thing", &ITEM_COLS), &pairs).is_ok(), "rename-entity: rows moved intact");
        c.ok(same_rows(&links, &rows_in(&db.pg, &target, "link", &["item", "owner"]), &identity(2)).is_ok(), "rename-entity: links intact");
        c.ok(fk_holds(&db, 2), "rename-entity: the foreign key from link is in place");
        if let Some(mut conn) = db.conn() {
            let del = exec(&mut conn, &target, Statement::Delete { entity: 1, filter: Filter::Cmp { col: Col::Id, op: CmpOp::Eq, value: Value::Int(1) } });
            let left = conn.query(&target, &Statement::Count { entity: 2, filter: Filter::Cmp { col: Col::Field(0), op: CmpOp::Eq, value: Value::Int(1) } });
            c.ok(del.is_ok() && matches!(left.as_deref(), Ok([row]) if matches!(row.as_slice(), [Value::Int(0)])), "rename-entity: ON DELETE CASCADE follows the renamed table");
            let id = exec(&mut conn, &target, Statement::Insert { entity: 1, values: vec![Value::Text("fresh".into()), Value::Int(0), Value::Null, Value::Null, Value::Text("a".into()), Value::Null, Value::Int(0)] });
            c.ok(matches!(id, Ok(41)), &format!("rename-entity: the identity sequence moved with the table: {:?}", id.map_err(|e| describe(&e))));
        }
        db.drop_all();
    }
    if let Some(mut db) = seeded(c, "drop-entity") {
        let target = schema(vec![owner_a(), item_a()]);
        let before = db.rows("item", &ITEM_COLS);
        let r = db.migrate(&target, &Evolution::none());
        c.ok(is_planning(&r), &format!("drop-entity: refused without acknowledgement: {}", show(&r)));
        let mut ev = Evolution::none();
        ev.allow_drop_entity("link");
        let r = db.migrate(&target, &ev);
        c.ok(r.is_ok(), &format!("drop-entity: applied with allow_drop_entity: {}", show(&r)));
        c.ok(same_rows(&before, &db.rows("item", &ITEM_COLS), &pairs).is_ok(), "drop-entity: other tables intact");
        c.ok(db.current().find("link").is_none(), "drop-entity: link is no longer stored");
        db.drop_all();
    }
    if let Some(mut db) = seeded(c, "type-change") {
        let before = content(&db);
        let mut ev = Evolution::none();
        ev.allow_narrow("item", "qty");
        let r = db.migrate(&with_item(qty_to_text), &ev);
        c.ok(is_planning(&r), &format!("type-change: Int to Text is refused even when acknowledged: {}", show(&r)));
        unchanged(c, &db, &before, "type-change");
        db.drop_all();
    }
    preview_checks(c);
    failure_checks(c);
}

fn preview_checks(c: &mut Checks) {
    let mut db = match seeded(c, "preview") {
        Some(d) => d,
        None => return,
    };
    let mut ev = Evolution::none();
    ev.allow_narrow("item", "qty");
    ev.rename_field("item", "note", "remark");
    let mut item = item_a();
    narrow_qty(&mut item);
    rename_note(&mut item);
    unique_qty(&mut item);
    let target = schema(vec![owner_a(), item, link_a()]);
    let before = content(&db);
    match (preview(&db.pg, &target, &ev), preview(&db.pg, &target, &ev)) {
        (Ok(plan), Ok(stale)) => {
            unchanged(c, &db, &before, "preview");
            c.ok(has_step(plan.plan().steps(), "narrow field item.qty"), "preview: lists narrow field item.qty");
            c.ok(has_step(plan.plan().steps(), "rename field item.note -> remark"), "preview: lists the declared rename");
            c.ok(has_step(plan.plan().steps(), "add unique item.qty"), "preview: lists the new unique");
            c.ok(plan.probe_sql().len() == 3, &format!("preview: three probes (field, check, unique), got {}", plan.probe_sql().len()));
            let table = plan.table();
            c.ok(table.contains("destructive (acknowledged)") && table.contains("probe: rows that break field item.qty must be 0"), "preview: table shows classes and probes");
            c.ok(table.contains("sql: CREATE TABLE \"_cascabel_rebuild\"") && table.contains("RENAME CONSTRAINT") && !table.contains("sqlite_sequence"), "preview: table shows the Postgres rebuild SQL, not SQLite's");
            let json = plan.json();
            c.ok(json.starts_with("{\"from\":\"") && json.contains("\"destructive\":true") && json.contains("\"sql\":[{\"sql\":\"ALTER TABLE IF EXISTS \\\"link\\\"") && !json.contains("sqlite_sequence"), &format!("preview: JSON has steps and the Postgres SQL, escaped: {}", &json[..json.len().min(300)]));
            // make the data fit (qty = id), apply; the stale copy is refused afterwards
            let sch = schema_a();
            if let Some(mut conn) = db.conn() {
                for row in before.2.iter() {
                    if let Some(Value::Int(id)) = row.first() {
                        let mut values: Vec<Value> = row[1..].to_vec();
                        values[1] = Value::Int(*id);
                        let _ = exec(&mut conn, &sch, Statement::Update { entity: 1, id: *id, values });
                    }
                }
            }
            let b1 = db.backup_name();
            let r = apply(&db.pg, &plan, &ApplyOptions::backup_to_schema(&b1));
            c.ok(r.is_ok(), &format!("preview: the previewed plan applies: {}", show(&r)));
            let b2 = db.backup_name();
            let r = apply(&db.pg, &stale, &ApplyOptions::backup_to_schema(&b2));
            // Refused by the stored-schema comparison itself, not only by the drift check behind it.
            c.ok(
                matches!(&r, Err(MigrationError::Changed(m)) if m.contains("another schema than the plan's")),
                &format!("preview: a stale plan is refused (stored schema differs): {}", show(&r)),
            );
            // the backup holds schema A and the old rows
            match PgConfig::from_env(&b1).map(PgBackend::new) {
                Some(Ok(bpg)) => {
                    let rows = rows_in(&bpg, &schema_a(), "item", &["note"]);
                    let notes = rows.iter().filter(|r| !matches!(r.get(1), Some(Value::Null))).count();
                    c.ok(rows.len() == 38 && notes == 25, &format!("backup: holds the old column with its 25 notes ({} rows, {} notes)", rows.len(), notes));
                    let body = stored(&bpg).map(|(_, b)| b).unwrap_or_default();
                    c.ok(body == schema_a().encode(), "backup: holds schema A");
                }
                _ => c.fail(s("backup: cannot open its schema")),
            }
        }
        (Err(e), _) | (_, Err(e)) => c.fail(format!("preview: {}", e.text())),
    }
    db.drop_all();
}

fn fail_at_2(i: usize) -> Result<(), DbError> {
    if i == 2 { Err(DbError::Io("injected failure after statement 2".into())) } else { Ok(()) }
}

fn failure_checks(c: &mut Checks) {
    let target = with_item(widen_qty);
    if let Some(mut db) = seeded(c, "fail-mid") {
        let before = content(&db);
        if let Ok(plan) = preview(&db.pg, &target, &Evolution::none()) {
            c.ok(plan.statements().len() > 4, "fail-mid: the rebuild has several statements");
            let b = db.backup_name();
            let r = apply(&db.pg, &plan, &ApplyOptions { backup_schema: b.clone(), after_statement: Some(fail_at_2) });
            c.ok(matches!(r, Err(MigrationError::Failed { index: 2, .. })), &format!("fail-mid: reported as statement 2: {}", show(&r)));
            unchanged(c, &db, &before, "fail-mid");
            // same plan, same backup name: applies (no temporary table, no backup schema left)
            let r = apply(&db.pg, &plan, &ApplyOptions::backup_to_schema(&b));
            c.ok(r.is_ok(), &format!("fail-mid: the same plan and backup name apply afterwards (nothing was left behind): {}", show(&r)));
        } else {
            c.fail(s("fail-mid: no plan"));
        }
        db.drop_all();
    }
    if let Some(mut db) = seeded(c, "drift") {
        // a column the stored schema does not have, added by a Statement outside any plan
        let stray = with_item(add_stray);
        let added = db.conn().map(|mut conn| {
            let _ = conn.begin(TxMode::Write);
            let r = exec(&mut conn, &stray, Statement::AddColumn { entity: 1, field: 7 });
            let _ = conn.commit();
            r
        });
        c.ok(matches!(added, Some(Ok(_))), "drift: stray column added");
        let before = content(&db);
        if let Ok(plan) = preview(&db.pg, &target, &Evolution::none()) {
            let b = db.backup_name();
            let r = apply(&db.pg, &plan, &ApplyOptions::backup_to_schema(&b));
            c.ok(matches!(r, Err(MigrationError::Changed(_))), &format!("drift: refused: {}", show(&r)));
            unchanged(c, &db, &before, "drift");
            c.ok(rows_in(&db.pg, &stray, "item", &["stray"]).len() == 38, "drift: the stray column is still there");
        }
        db.drop_all();
    }
    if let Some(mut db) = seeded(c, "backup-exists") {
        let before = content(&db);
        if let Ok(plan) = preview(&db.pg, &target, &Evolution::none()) {
            let own = db.name.clone();
            let r = apply(&db.pg, &plan, &ApplyOptions::backup_to_schema(&own));
            c.ok(matches!(r, Err(MigrationError::Backup(_))), &format!("backup-own-schema: refused: {}", show(&r)));
            // the backup schema of the seeding migration exists already
            let existing = db.backups.first().cloned().unwrap_or_default();
            let r = apply(&db.pg, &plan, &ApplyOptions::backup_to_schema(&existing));
            // refused by the pre-check, before anything is created (not by CREATE SCHEMA failing)
            let want = format!("backup schema {} already exists", existing);
            c.ok(!existing.is_empty() && matches!(&r, Err(MigrationError::Backup(t)) if *t == want), &format!("backup-exists: refused by the pre-check: {}", show(&r)));
            let r = apply(&db.pg, &plan, &ApplyOptions::backup_to_schema(""));
            c.ok(matches!(r, Err(MigrationError::Backup(_))), &format!("backup-missing: refused: {}", show(&r)));
            let r = apply(&db.pg, &plan, &ApplyOptions::backup_to_schema("Bad-Name"));
            c.ok(matches!(r, Err(MigrationError::Backup(_))), &format!("backup-bad-name: refused: {}", show(&r)));
            unchanged(c, &db, &before, "backup-exists");
        }
        db.drop_all();
    }
    integrity_checks(c);
    rebuild_again_checks(c);
}

/// A foreign key the plan adds that the rows break is `Integrity` from `apply` (the call site of
/// `statement_failure`), rolled back.
fn integrity_checks(c: &mut Checks) {
    let mut db = match seeded(c, "integrity") {
        Some(d) => d,
        None => return,
    };
    let before = content(&db);
    let r = db.migrate(&with_item(add_bad_ref), &Evolution::none());
    c.ok(matches!(&r, Err(MigrationError::Integrity(t)) if t.contains("23503") && t.contains("fk_item_boss")), &format!("integrity: a new key to a missing owner is Integrity: {}", show(&r)));
    unchanged(c, &db, &before, "integrity");
    c.ok(db.current().entity(1).map(|e| !e.fields.iter().any(|f| f.name == "boss")).unwrap_or(false), "integrity: the stored schema has no boss");
    db.drop_all();
}

/// Two rebuilds in a row: the second passes the drift check (the first left `"id"` an identity
/// column with sequence `_seq_item`), ids and rows are kept, and the next id is still 41.
fn rebuild_again_checks(c: &mut Checks) {
    let mut db = match seeded(c, "rebuild-again") {
        Some(d) => d,
        None => return,
    };
    let before = db.rows("item", &ITEM_COLS);
    let first = db.migrate(&with_item(widen_qty), &Evolution::none());
    c.ok(first.is_ok(), &format!("rebuild-again: first rebuild: {}", show(&first)));
    let mut item = item_a();
    widen_qty(&mut item);
    reorder(&mut item);
    let target = schema(vec![owner_a(), item, link_a()]);
    let second = db.migrate(&target, &Evolution::none());
    c.ok(second.is_ok(), &format!("rebuild-again: second rebuild passes the identity drift check: {}", show(&second)));
    let cols = ["qty", "note", "price", "kind", "data", "done", "name"];
    let pairs: Vec<(usize, usize)> = (0..7).map(|i| (i, (i + 6) % 7)).collect();
    let after = rows_in(&db.pg, &target, "item", &cols);
    let same = same_rows(&before, &after, &pairs);
    c.ok(same.is_ok(), &format!("rebuild-again: ids and values kept: {}", same.err().unwrap_or_default()));
    if let Some(mut conn) = db.conn() {
        let id = exec(&mut conn, &target, Statement::Insert { entity: 1, values: vec![Value::Int(0), Value::Null, Value::Null, Value::Text("a".into()), Value::Null, Value::Int(0), Value::Text("fresh".into())] });
        c.ok(matches!(id, Ok(41)), &format!("rebuild-again: the next id is 41 (deleted 39 and 40 not reused): {:?}", id.map_err(|e| describe(&e))));
        let id = exec(&mut conn, &target, Statement::Insert { entity: 1, values: vec![Value::Int(0), Value::Null, Value::Null, Value::Text("a".into()), Value::Null, Value::Int(0), Value::Text("fresh2".into())] });
        c.ok(matches!(id, Ok(42)), &format!("rebuild-again: then 42: {:?}", id.map_err(|e| describe(&e))));
    }
    db.drop_all();
}
