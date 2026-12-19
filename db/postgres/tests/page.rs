use db_postgres::{PageType, PgBackend, PgConfig};
use db_postgres_wire::page::{self, JSONB, TIMESTAMPTZ, UUID};
use db_query::DbError;
use db_schema::Value;
use db_sqlite::conformance::Checks;

pub fn offline(c: &mut Checks) {
    c.ok(page::lookup("public", "directory", &[]).is_none(), "lookup needs a key");
    c.ok(page::lookup("public", "directory", &vec!["key".to_string(); 33]).is_none(), "lookup width");
    c.ok(page::lookup("public", "directory", &["bad name".to_string()]).is_none(), "lookup identifier");
    c.ok(page::lookup("public", "directory", &["label".to_string()]).is_some_and(|q| q.ends_with(" = $1 LIMIT 2")), "lookup bound");
    let fields = vec!["owner_id".to_string(), "revision".to_string()];
    c.ok(page::append_returning_sql("public", "journal", &fields, "sequence")
        .is_some_and(|sql| sql.ends_with(" DO NOTHING RETURNING \"sequence\"")), "quoted identity");
    c.ok(page::append_returning_sql("public", "journal", &fields, "bad name").is_none(),
        "invalid identity refused");
    c.ok(page::lock_name("example:", &[17;16]).as_deref() ==
        Some("example:11111111-1111-1111-1111-111111111111"), "canonical per-stream lock");
    c.ok(page::lock_name("", &[17;16]).is_none(), "namespace required");
    c.ok(page::append_sql("public", "journal", &fields[..1]).is_none(), "missing version refused");
    let mut wide: Vec<String> = (0..32).map(|i| format!("field{}", i)).collect();
    c.ok(page::project_sql("public", "summary", &wide, false).is_some_and(|s|
        s.starts_with(r#"UPDATE ONLY "public"."summary" SET "field1" = $2, "field2" = $3, "#)
        && s.ends_with(r#""field31" = $32 WHERE "field0" = $1 AND "field1" = $33"#)),
        "maximum width update binds all fields and the previous version");
    wide.push("field32".to_string());
    for create in [false, true] {
        c.ok(page::project_sql("public", "summary", &wide, create).is_none(), "over-width projection refused");
    }
    c.ok(page::project_sql("public", "bad name", &fields, false).is_none(), "projection name checked");
    c.ok(page::project_sql("public", "summary", &fields, false).is_some_and(|s|
        s.ends_with(r#"WHERE "owner_id" = $1 AND "revision" = $3"#)), "conditional projection");
    c.ok(page::append_sql("public", "journal", &fields).is_some_and(|s|
        s.ends_with(r#"ON CONFLICT ("owner_id", "revision") DO NOTHING"#)), "unique version arbiter");
    c.ok(page::insert("public", "notes", &fields).is_some_and(|(lock, sql)|
        lock == r#"LOCK TABLE ONLY "public"."notes" IN ROW EXCLUSIVE MODE"#
        && sql == r#"INSERT INTO "public"."notes" ("owner_id", "revision") VALUES ($1, $2)"#),
        "native insert binds every value");
    c.ok(page::insert("public", "notes", &[]).is_none(), "insert requires fields");
    c.ok(page::insert("public", "notes", &vec!["id".to_string(); 33]).is_none(), "insert width");
    c.ok(page::insert("public", "notes", &vec!["id".to_string(); 2]).is_none(), "insert duplicate");
    c.ok(page::insert("public", "notes", &["a.b".to_string()]).is_none(), "insert column identifier");
    c.ok(page::insert("public", "bad name", &fields).is_none(), "insert table identifier");
    c.ok(page::jsonb("").is_none(), "empty JSONB");
    c.ok(page::jsonb(&"x".repeat(1048577)).is_none(), "oversize JSONB");
    c.ok(matches!(page::jsonb("null"), Some(Value::Blob(v)) if v == b"\x01null"), "wire version");
    c.ok(page::select("public", "documents", &fields).is_some(), "valid page");
    c.ok(page::select("public", "pg_documents", &fields).is_none(), "reserved relation");
    c.ok(page::select("public", "documents", &[]).is_none(), "missing key");
    c.ok(page::select("public", "documents", &["owner_id".to_string(), "not a name".to_string()]).is_none(), "invalid column");
    c.ok(page::decode(UUID, &Some(vec![0; 15])).is_err(), "short uuid");
    c.ok(page::decode(UUID, &Some(vec![0; 17])).is_err(), "long uuid");
    c.ok(page::decode(JSONB, &Some(vec![2, 48])).is_err(), "unknown jsonb version");
    c.ok(page::decode(JSONB, &Some(vec![1])).is_err(), "empty jsonb");
    c.ok(page::decode(JSONB, &Some(vec![1, 255])).is_err(), "bad jsonb text");
    c.ok(page::decode(JSONB, &None).is_err(), "SQL NULL is not a JSON value");
    c.ok(page::decode(TIMESTAMPTZ, &Some(i64::MIN.to_be_bytes().to_vec())).is_err(), "infinite timestamp");
    c.ok(page::decode(TIMESTAMPTZ, &Some(vec![1])).is_err(), "short timestamp");
}

pub fn fixture(c: &mut Checks) {
    let pg = match PgConfig::from_env("cbt_pages").and_then(|config| PgBackend::new(config).ok()) {
        Some(pg) => pg,
        None => { c.fail("page configuration missing".to_string()); return; }
    };
    native(&pg, c);
    origins(&pg, c);
    versioned(&pg, c);
    batches(&pg, c);
    let key = [17u8; 16];
    let mut projection = [
        ("owner_id", PageType::Uuid), ("revision", PageType::Int4),
        ("payload", PageType::Jsonb), ("created", PageType::TimestampTz),
        ("title", PageType::Varchar), ("counter", PageType::Int8),
    ];
    if let Ok(mut pinned) = pg.snapshot() {
        c.ok(matches!(pinned.read_page("documents", &projection, &key, 0, 1), Ok(rows) if rows.len() == 1),
            "snapshot first page");
        c.ok(matches!(pinned.lookup("directory", "entry_id", LookupKey::Uuid(&key), &[]), Ok(Some(_))),
            "snapshot interleaved lookup");
        c.ok(matches!(pinned.read_page("documents", &projection, &key, 2, 64), Ok(rows) if rows.len() == 1),
            "snapshot second page");
        c.ok(pinned.finish().is_ok(), "mixed snapshot finished");
    } else {
        c.fail("cannot open fixture snapshot".to_string());
    }
    let first = pg.read_page("documents", &projection, &key, 0, 1);
    c.ok(matches!(first.as_deref(), Ok([row]) if matches!(row.as_slice(),
        [Value::Blob(k), Value::Int(2), Value::Text(payload), Value::Int(-1), Value::Text(title), Value::Int(-1)]
        if k == &key && payload == "{\"note\": \"♠\"}" && title == "first")), "first page exact values");
    let second = pg.read_page("documents", &projection, &key, 2, 64);
    c.ok(matches!(second.as_deref(), Ok([row]) if matches!(row.as_slice(),
        [Value::Blob(k), Value::Int(9), Value::Text(payload), Value::Int(1), Value::Text(title), Value::Int(9007199254740993)]
        if k == &key && payload == "null" && title == "last")), "next page exact values");
    c.ok(matches!(pg.read_page("documents", &projection, &key, 9, 2), Ok(rows) if rows.is_empty()), "end of stream");
    c.ok(matches!(pg.read_page("documents", &projection, &key, 0, 0), Err(DbError::Misuse(_))), "zero limit");
    c.ok(matches!(pg.read_page("documents", &projection, &key, 0, 65), Err(DbError::Misuse(_))), "over limit");
    projection[2] = ("payload", PageType::Text);
    c.ok(matches!(pg.read_page("documents", &projection, &key, 9, 2), Err(DbError::Corrupt(_))), "wrong type on empty page");
    projection[2] = ("optional", PageType::Text);
    c.ok(matches!(pg.read_page("documents", &projection, &key, 0, 2), Err(DbError::Corrupt(_))), "unexpected SQL NULL");

    use db_postgres::{Column::{Required, Nullable}, LookupKey};
    let cols = [
        ("parent_id", Nullable(PageType::Uuid)),
        ("metadata", Nullable(PageType::Jsonb)),
        ("active", Required(PageType::Bool)),
    ];
    let hit = pg.lookup("directory", "entry_id", LookupKey::Uuid(&key), &cols);
    c.ok(matches!(hit, Ok(Some(row)) if matches!(row.as_slice(),
        [Value::Blob(k), Value::Null, Value::Null, Value::Int(1)] if k == &key)), "SQL nulls by UUID");
    let other = pg.lookup("directory", "label", LookupKey::Varchar("second"), &cols);
    c.ok(matches!(other, Ok(Some(row)) if matches!(row.as_slice(),
        [Value::Text(s), Value::Blob(k), Value::Text(v), Value::Int(0)]
        if s == "second" && k == &key && v == "null")), "JSON null and nullable UUID");
    let quoted = pg.lookup("directory", "label", LookupKey::Varchar("Mira's ♠"), &[]);
    c.ok(matches!(quoted, Ok(Some(row)) if row.len()==1), "Unicode and apostrophe");
    c.ok(matches!(pg.lookup("directory", "label", LookupKey::Varchar("absent"), &cols),
        Ok(None)), "missing key");
    c.ok(matches!(pg.lookup("directory", "nickname", LookupKey::Text("alias"), &cols),
        Err(DbError::Corrupt(_))), "nonunique result refused");
    c.ok(matches!(pg.lookup("directory", "label", LookupKey::Text("absent"), &cols),
        Err(DbError::Corrupt(_))), "key oid on no match");
    c.ok(matches!(pg.lookup("directory", "entry_id", LookupKey::Uuid(&key),
        &[("parent_id", Required(PageType::Uuid))]), Err(DbError::Corrupt(_))), "null required UUID");
    c.ok(matches!(pg.lookup("directory", "entry_id", LookupKey::Uuid(&key),
        &[("metadata", Nullable(PageType::Text))]), Err(DbError::Corrupt(_))), "null type mismatch");
    c.ok(matches!(pg.lookup("directory", "bad field", LookupKey::Uuid(&key), &cols),
        Err(DbError::Misuse(_))), "invalid lookup column");
}

pub fn snapshot(pg: &PgBackend, c: &mut Checks) -> Result<(), DbError> {
    use db_postgres::{Column::Required, LookupKey};
    use db_query::{Backend, Connection, OpenMode, Statement};
    use db_schema::example::{schema, TAG};
    let schema = schema();
    let mut writer = pg.connect(OpenMode::ReadWrite)?;
    writer.execute(&schema, &Statement::CreateTable { entity: TAG })?;
    let fields = [("id", Required(PageType::Int8))];
    let mut reader = pg.snapshot()?;
    // The insert commits before even the first lookup. This guards against
    // accidentally delaying the transaction snapshot until first use.
    writer.execute(&schema, &Statement::Insert { entity: TAG, values: vec![Value::Text("one".to_string())] })?;
    c.ok(reader.lookup("tag", "name", LookupKey::Text("one"), &fields)?.is_none(),
        "pinned before first lookup");
    c.ok(pg.lookup("tag", "name", LookupKey::Text("one"), &fields)?.is_some(),
        "separate reader sees committed row");
    c.ok(reader.lookup("tag", "name", LookupKey::Text("one"), &fields)?.is_none(),
        "snapshot stable across lookups");
    reader.finish()?;
    let mut fresh = pg.snapshot()?;
    c.ok(fresh.lookup("tag", "name", LookupKey::Text("one"), &fields)?.is_some(),
        "new snapshot sees committed row");
    fresh.finish()?;
    let mut failed = pg.snapshot()?;
    c.ok(failed.lookup("missing_table", "name", LookupKey::Text("one"), &fields).is_err(),
        "missing relation reported");
    c.ok(failed.finish().is_err(), "aborted snapshot does not report success");
    Ok(())
}

fn native(pg: &PgBackend, c: &mut Checks) {
    use db_postgres::{Column::{Required, Nullable}, LookupKey, NativeValue as V};
    let fields = [
        ("note_id", Required(PageType::Uuid)),
        ("data", Nullable(PageType::Jsonb)),
        ("parent_id", Nullable(PageType::Uuid)),
        ("label", Required(PageType::Text)),
    ];
    let widths = [
        ("id", Required(PageType::Uuid)),
        ("low", Required(PageType::Int2)),
        ("high", Required(PageType::Int2)),
    ];
    let id = [93u8; 16];
    let limits = [V::Uuid(&id), V::Int2(i16::MIN), V::Int2(i16::MAX)];
    c.ok(matches!(pg.insert_native("widths", &widths, &[V::Uuid(&id), V::Int4(0), V::Int2(1)]),
        Err(DbError::Misuse(_))), "no implicit int4 to int2 narrowing");
    let wrong = [
        ("id", Required(PageType::Uuid)),
        ("low", Required(PageType::Int4)),
        ("high", Required(PageType::Int2)),
    ];
    c.ok(matches!(pg.insert_native("widths", &wrong, &[V::Uuid(&id), V::Int4(0), V::Int2(1)]),
        Err(DbError::Corrupt(_))), "smallint column rejects integer declaration");
    c.ok(pg.insert_native("widths", &widths, &limits).is_ok(), "signed smallint insert");
    c.ok(matches!(pg.lookup("widths", "id", LookupKey::Uuid(&id), &widths[1..]),
        Ok(Some(row)) if matches!(row.as_slice(), [_, Value::Int(-32768), Value::Int(32767)])),
        "signed smallint bounds round trip");
    let metric = [
        ("measurement_id", Required(PageType::Uuid)),
        ("counter", Required(PageType::Int8)),
        ("ordinal", Required(PageType::Int4)),
        ("recorded", Required(PageType::TimestampTz)),
        ("unit", Required(PageType::Varchar)),
        ("active", Required(PageType::Bool)),
    ];
    let sample = [117u8; 16];
    let mut values = [V::Uuid(&sample), V::Int8(i64::MAX), V::Int4(i32::MIN),
        V::TimestampTz(-1), V::Varchar("♠kg"), V::Bool(true)];
    c.ok(matches!(pg.insert_native("rounded", &metric, &values), Err(DbError::Corrupt(_))),
        "timestamp precision loss refused");
    values[4] = V::Varchar("kg  ");
    c.ok(matches!(pg.insert_native("metrics", &metric, &values), Err(DbError::Corrupt(_))),
        "silent varchar truncation refused");
    values[4] = V::Varchar("♠kg");
    c.ok(pg.insert_native("metrics", &metric, &values).is_ok(), "native scalar insert");
    c.ok(matches!(pg.lookup("metrics", "measurement_id", LookupKey::Uuid(&sample), &metric[1..]),
        Ok(Some(row)) if matches!(row.as_slice(), [_, Value::Int(i64::MAX), Value::Int(-2147483648),
            Value::Int(-1), Value::Text(unit), Value::Int(1)] if unit == "♠kg")), "native scalar round trip");
    values[3] = V::TimestampTz(i64::MAX);
    c.ok(matches!(pg.insert_native("metrics", &metric, &values), Err(DbError::Misuse(_))),
        "infinite timestamp input refused");
    let existing = [17u8; 16];
    let get = |id: &[u8; 16]| pg.lookup("notes", "note_id", LookupKey::Uuid(id), &fields[1..]);
    c.ok(matches!(get(&existing), Ok(Some(row)) if matches!(row.as_slice(),
        [_, Value::Null, Value::Null, Value::Text(v)] if v == "existing")), "pre-migration row preserved");
    let id = [42u8; 16];
    let doc = r#"{"values":[true,null,"♠"], "n":9007199254740993}"#;
    let row = [V::Uuid(&id), V::Jsonb(doc), V::Uuid(&existing), V::Text("it's ♠")];
    c.ok(pg.insert_native("notes", &fields, &row).is_ok(), "native UUID and JSONB insert with semantic check");
    c.ok(matches!(get(&id), Ok(Some(values)) if matches!(values.as_slice(),
        [_, Value::Text(json), Value::Blob(parent), Value::Text(label)]
        if json.contains("9007199254740993") && json.contains("♠") && parent == &existing && label == "it's ♠")),
        "native document and parent round trip");
    c.ok(pg.insert_native("notes", &fields, &row).is_err(), "native duplicate refused");
    for (byte, value) in [(43u8, V::Null), (44u8, V::Jsonb("null"))] {
        let other = [byte; 16];
        let values = [V::Uuid(&other), value, V::Null, V::Text("nullable")];
        c.ok(pg.insert_native("notes", &fields, &values).is_ok(), "native nullable insert");
        c.ok(matches!(get(&other), Ok(Some(row)) if matches!(row.as_slice(),
            [_, data, Value::Null, _] if (byte == 43 && matches!(data, Value::Null))
            || (byte == 44 && matches!(data, Value::Text(t) if t == "null")))), "SQL vs JSON null round trip");
    }
    let missing = [45u8; 16];
    for doc in ["{", "{}", "01"] {
        c.ok(pg.insert_native("notes", &fields,
            &[V::Uuid(&missing), V::Jsonb(doc), V::Null, V::Text("invalid")]).is_err(),
            "invalid JSON or failed semantic check");
        c.ok(matches!(get(&missing), Ok(None)), "failed insert leaves no row");
    }
    for table in ["wrong_kind", "wrong_null"] {
        c.ok(matches!(pg.insert_native(table, &fields, &row), Err(DbError::Corrupt(_))),
            "catalog mismatch before insert");
        c.ok(matches!(pg.lookup(table, "note_id", LookupKey::Uuid(&id), &[]), Ok(None)),
            "incompatible table untouched");
    }
    c.ok(matches!(pg.insert_native("notes", &fields, &[V::Null, V::Null, V::Null, V::Text("a")]),
        Err(DbError::Misuse(_))), "required UUID cannot be NULL");
    c.ok(matches!(pg.insert_native("notes", &fields, &[V::Uuid(&missing), V::Text("null"), V::Null, V::Text("a")]),
        Err(DbError::Misuse(_))), "text cannot stand in for JSONB");
    c.ok(matches!(pg.insert_native("notes", &fields[..3], &row[..3]), Err(DbError::Corrupt(_))),
        "omitted non-identity column rejected");
}

use db_postgres::{AppendError, PendingAppend, VersionedRelation};

fn stage(pg: &PgBackend, byte: u8, expected: i32, data: &str, log: &str, view: &str)
    -> Result<PendingAppend, AppendError>
{
    use db_postgres::{Column::Required, NativeValue as V};
    let key = [byte; 16];
    let fields = [
        ("owner_id", Required(PageType::Uuid)), ("revision", Required(PageType::Int4)),
        ("data", Required(PageType::Jsonb)),
    ];
    let row = [V::Uuid(&key), V::Int4(expected + 1), V::Jsonb(data)];
    pg.stage_versioned(
        log, &key, expected, VersionedRelation { table: log, fields: &fields }, &[&row],
        VersionedRelation { table: view, fields: &fields }, &row)
}

fn visible(pg: &PgBackend, byte: u8, expected: i64, data: &str) -> bool {
    use db_postgres::{Column::Required, LookupKey};
    let key = [byte; 16];
    let fields = [("owner_id", PageType::Uuid), ("revision", PageType::Int4), ("data", PageType::Jsonb)];
    let log = pg.read_page("journal", &fields, &key, 0, 64);
    let view = pg.lookup("summary", "owner_id", LookupKey::Uuid(&key),
        &[("revision", Required(PageType::Int4)), ("data", Required(PageType::Jsonb))]);
    if expected == 0 {
        return matches!(log, Ok(rows) if rows.is_empty()) && matches!(view, Ok(None));
    }
    let check = |row: &[Value]| matches!(row,
        [_, Value::Int(v), Value::Text(t)] if *v == expected && t == data);
    matches!(log, Ok(rows) if rows.len() == expected as usize && rows.last().is_some_and(|r| check(r)))
        && matches!(view, Ok(Some(row)) if check(&row))
}

fn versioned(pg: &PgBackend, c: &mut Checks) {
    use std::sync::{Arc, Barrier};
    let append = |id, expected, body| stage(pg, id, expected, body, "journal", "summary");
    let held = match append(51, 0, "1") {
        Ok(pending) => pending,
        Err(_) => { c.fail("could not stage versioned append".to_string()); return; }
    };
    c.ok(visible(pg, 51, 0, ""), "uncommitted stream and projection invisible");
    // The second physical writer must complete while the first is still held.
    let barrier = Arc::new(Barrier::new(2));
    let other = barrier.clone();
    let worker = std::thread::spawn(move || {
        let db = PgConfig::from_env("cbt_pages").and_then(|cfg| PgBackend::new(cfg).ok());
        other.wait();
        let Some(db) = db else { return (false, false); };
        let independent = stage(&db, 52, 0, "2", "journal", "summary")
            .is_ok_and(|p| p.commit().is_ok());
        let unrelated = stage(&db, 51, 0, "3", "other_journal", "other_summary")
            .is_ok_and(|p| p.commit().is_ok());
        (independent, unrelated)
    });
    barrier.wait();
    let (independent, unrelated) = worker.join().unwrap();
    c.ok(independent && visible(pg, 52, 1, "2"), "independent key commits before held writer");
    c.ok(unrelated, "unrelated tables with same UUID progress");
    c.ok(held.commit().is_ok() && visible(pg, 51, 1, "1"), "committed pair visible");
    c.ok(matches!(append(51, 0, "2"), Err(AppendError::Conflict)), "stale version");
    c.ok(matches!(append(51, 3, "2"), Err(AppendError::Conflict)), "future version");
    c.ok(matches!(append(51, 1, "false"), Err(AppendError::Database(_)))
        && visible(pg, 51, 1, "1"), "failed projection rolls append back");
    c.ok(append(51, 1, "2").is_ok_and(|p| p.rollback().is_ok())
        && visible(pg, 51, 1, "1"), "explicit rollback");
    c.ok(append(51, 1, "2").is_ok_and(|p| p.commit().is_ok())
        && visible(pg, 51, 2, "2"), "conditional projection update");
    c.ok(stage(pg, 53, 0, "1", "unsafe_journal", "summary").is_err(),
        "missing unique pair refused");
    c.ok(stage(pg, 54, 0, "1", "journal", "unsafe_summary").is_err()
        && visible(pg, 54, 0, ""), "missing projection primary key refused");
    let start = Arc::new(Barrier::new(2));
    let mut workers = Vec::new();
    for body in ["41", "42"] {
        let gate = start.clone();
        workers.push(std::thread::spawn(move || {
            let db = PgConfig::from_env("cbt_pages").and_then(|cfg| PgBackend::new(cfg).ok());
            gate.wait();
            let Some(db) = db else { return "error"; };
            match stage(&db, 51, 2, body, "journal", "summary") {
                Ok(p) => if p.commit().is_ok() { body } else { "error" },
                Err(AppendError::Conflict) => "conflict",
                _ => "error",
            }
        }));
    }
    let mut winners = 0;
    let mut conflicts = 0;
    for worker in workers {
        let outcome = worker.join().unwrap();
        if outcome == "conflict" { conflicts += 1; }
        else if outcome != "error" && visible(pg, 51, 3, outcome) { winners += 1; }
    }
    c.ok(winners == 1 && conflicts == 1, "equal version race commits exactly one matching pair");
}

fn batches(pg: &PgBackend, c: &mut Checks) {
    use db_postgres::{Column::Required, NativeValue as V};
    let fields = [
        ("owner_id", Required(PageType::Uuid)), ("revision", Required(PageType::Int4)),
        ("data", Required(PageType::Jsonb)),
    ];
    let key = [55; 16];
    let run = |rows: &[&[V]], state: &[V]| pg.stage_versioned(
        "journal", &key, 0, VersionedRelation { table: "journal", fields: &fields }, rows,
        VersionedRelation { table: "summary", fields: &fields }, state);
    let entries: Vec<_> = (1..=65).map(|v| [V::Uuid(&key), V::Int4(v), V::Jsonb("55")]).collect();
    let rows: Vec<&[V]> = entries.iter().map(|row| row.as_slice()).collect();
    let invalid = |result| matches!(result, Err(AppendError::Database(DbError::Misuse(_))));
    c.ok(invalid(run(&[], rows[0])), "empty batch refused");
    c.ok(invalid(run(&rows, rows[64])), "oversized batch refused");
    c.ok(invalid(run(&rows[..2], rows[0])), "wrong final version refused");
    c.ok(invalid(run(&[rows[0], rows[2]], rows[1])) && visible(pg, 55, 0, ""),
        "gap inside batch rolls back prefix");
    let other = [56; 16];
    let wrong = [V::Uuid(&other), V::Int4(2), V::Jsonb("55")];
    c.ok(invalid(run(&[rows[0], &wrong], rows[1])) && visible(pg, 55, 0, ""),
        "cross-key batch rolls back prefix");
    let mut bad = rows[..32].to_vec();
    let invalid_doc = [V::Uuid(&key), V::Int4(21), V::Jsonb("{")];
    bad[20] = &invalid_doc;
    c.ok(run(&bad, rows[31]).is_err() && visible(pg, 55, 0, ""),
        "late failure inside pipeline rolls back prior groups");
    let denied = [V::Uuid(&key), V::Int4(64), V::Jsonb("false")];
    c.ok(run(&rows[..64], &denied).is_err() && visible(pg, 55, 0, ""),
        "failed first projection rolls back 64 events");
    c.ok(run(&rows[..64], rows[63]).is_ok_and(|p| p.commit().is_ok())
        && visible(pg, 55, 64, "55"), "64 committed events and one projection");
    c.ok(stage(pg, 57, 0, "1", "journal", "summary").is_ok()
        && visible(pg, 57, 0, ""), "uncommitted handle releases on drop");
    c.ok(stage(pg, 57, 0, "1", "journal", "summary").is_ok_and(|p| p.commit().is_ok()),
        "reacquire after drop");
    c.ok(matches!(stage(pg, 57, 1, "2", "journal", "other_summary"),
        Err(AppendError::ProjectionMismatch)) && visible(pg, 57, 1, "1"),
        "missing projection rolls back append");
    c.ok(stage(pg, 57, 1, "2", "journal", "summary").is_ok_and(|p| p.commit().is_ok()),
        "advance projection before stale test");
    c.ok(stage(pg, 57, 0, "1", "other_journal", "other_summary").is_ok_and(|p| p.commit().is_ok()),
        "create stale projection");
    c.ok(matches!(stage(pg, 57, 2, "3", "journal", "other_summary"),
        Err(AppendError::ProjectionMismatch)) && visible(pg, 57, 2, "2"),
        "stale projection rolls back append");
}

fn origins(pg: &PgBackend, c: &mut Checks) {
    use db_postgres::{Column::Required, NativeValue as V, LookupKey};
    let key = [97u8; 16];
    let fields = [
        ("owner_id", Required(PageType::Uuid)), ("revision", Required(PageType::Int4)),
        ("data", Required(PageType::Jsonb)),
    ];
    let view = [
        ("owner_id", Required(PageType::Uuid)), ("revision", Required(PageType::Int4)),
        ("first_seq", Required(PageType::Int8)),
    ];
    let create = |expected: i32, log: &str| {
        let a = [V::Uuid(&key), V::Int4(expected + 1), V::Jsonb("1")];
        let b = [V::Uuid(&key), V::Int4(expected + 2), V::Jsonb("2")];
        let state = [V::Uuid(&key), V::Int4(expected + 2), V::FirstIdentity];
        pg.stage_versioned("origin:", &key, expected, VersionedRelation { table: log, fields: &fields },
            &[&a, &b], VersionedRelation { table: "origins", fields: &view }, &state)
    };
    let read = || pg.read_page("journal", &[("owner_id", PageType::Uuid),
        ("revision", PageType::Int4), ("sequence", PageType::Int8)], &key, 0, 4);
    let lookup = || pg.lookup("origins", "owner_id", LookupKey::Uuid(&key), &view[1..]);
    c.ok(matches!(create(0, "summary"), Err(AppendError::Database(DbError::Corrupt(_)))), "no generated identity refused");
    c.ok(create(0, "journal").is_ok_and(|pending| pending.rollback().is_ok()), "origin rollback");
    c.ok(read().is_ok_and(|rows| rows.is_empty()) && matches!(lookup(), Ok(None)), "origin rollback invisible");
    c.ok(create(0, "journal").is_ok_and(|pending| pending.commit().is_ok()), "project first identity");
    c.ok(matches!(create(0, "journal"), Err(AppendError::Conflict)), "duplicate origin conflicts");
    c.ok(matches!(create(2, "journal"), Err(AppendError::Database(DbError::Misuse(_)))), "origin cannot be replaced on update");
    let exact = match (read(), lookup()) {
        (Ok(rows), Ok(Some(view))) if rows.len() == 2 =>
            matches!((rows[0].as_slice(), rows[1].as_slice(), view.as_slice()),
                ([_, Value::Int(1), Value::Int(first)], [_, Value::Int(2), Value::Int(second)],
                 [_, Value::Int(2), Value::Int(projected)]) if first != second && first == projected),
        _ => false,
    };
    c.ok(exact, "first generated identity preserved across multi-row append");
}
