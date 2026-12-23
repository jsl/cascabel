use db_postgres::{PageType, PgBackend, PgConfig, ReplayError, ReplayLimits, MAX_REPLAY_BYTES};
use db_postgres_wire::page::{self, JSONB, TIMESTAMPTZ, UUID};
use db_query::DbError;
use db_schema::Value;
use db_sqlite::conformance::Checks;

pub fn offline(c: &mut Checks) {
    c.ok(page::lock_lookup("public", "directory", &["id".to_string()]).is_some_and(|sql|
        sql.ends_with(" = $1 LIMIT 2 FOR UPDATE")), "lock one keyed row or detect duplicate");
    c.ok(page::lock_lookup("public", "directory", &["bad key".to_string()]).is_none(), "reject bad lock key");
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

fn replay(pg: &PgBackend, c: &mut Checks) -> Result<(), ReplayError> {
    use db_postgres::{PgPool, PgPoolConfig, ReplayNext};
    let table = "replay_events";
    let fields = [("owner_id", PageType::Uuid), ("revision", PageType::Int8), ("payload", PageType::Text)];
    let key = [17; 16];
    let limits = ReplayLimits { rows: 1024, bytes: MAX_REPLAY_BYTES };
    // 2 bytes for field count, 3 lengths, UUID, bigint and five UTF-8 bytes.
    let width = 43;
    let mut snapshot = pg.snapshot()?;
    for n in [64u16, 65, 1024] {
        let p = snapshot.read_replay(table, &fields, &key, 0, ReplayLimits { rows: n, ..limits })?;
        c.ok(p.rows.len() == usize::from(n) && p.bytes == width * usize::from(n)
            && matches!(p.next, ReplayNext::More(k) if k == 3 * i64::from(n)), "replay count boundary");
    }
    let exact = snapshot.read_replay(table, &fields, &key, 36000 - 3 * 65, ReplayLimits { rows: 65, bytes: width * 65 })?;
    c.ok(exact.rows.len() == 65 && matches!(exact.next, ReplayNext::End), "exactly full final replay page");
    let empty = snapshot.read_replay(table, &fields, &key, 36000, limits)?;
    c.ok(empty.rows.is_empty() && empty.bytes == 0 && matches!(empty.next, ReplayNext::End), "empty replay end");
    let mut after = 0;
    let mut before = 0;
    while after < 36000 {
        let rows = snapshot.read_page(table, &fields, &key, after, 64)?;
        before += 1;
        match rows.last().and_then(|row| row.get(1)) {
            Some(Value::Int(n)) if *n > after => after = *n,
            _ => break,
        }
    }
    c.ok(after == 36000 && before == 188, "legacy replay calls");
    snapshot.finish()?;

    let config = || PgConfig::from_env("cbt_pages").ok_or_else(|| DbError::Misuse("missing fixture".to_string()));
    let pool = PgPool::new(PgBackend::new(config()?)?, PgPoolConfig::default_config())?;
    let mut pinned = pool.snapshot()?;
    let mut cursor = 0;
    let mut calls = 0;
    loop {
        let p = pinned.read_replay(table, &fields, &key, cursor, limits)?;
        calls += 1;
        c.ok(p.rows.iter().enumerate().all(|(i, row)| matches!(row.as_slice(),
            [Value::Blob(k), Value::Int(n), Value::Text(t)]
            if k == &key && *n == cursor + 3 * (i as i64 + 1) && t == "event")), "replay exact ordered rows");
        cursor += 3 * p.rows.len() as i64;
        match p.next {
            ReplayNext::End => break,
            ReplayNext::More(k) => {
                c.ok(k == cursor && !p.rows.is_empty() && calls < 12, "resume at last delivered key");
                if k != cursor || p.rows.is_empty() || calls >= 12 { break; }
                cursor = k;
            }
        }
    }
    c.ok(cursor == 36000 && calls == 12, "all sparse revisions replayed");
    println!("synthetic replay: {} rows, {} legacy calls, {} bounded calls", cursor / 3, before, calls);
    let other = [34; 16];
    // This session cannot receive the 64 KiB payload even as a single message.
    let narrow = PgBackend::new(config()?.with_max_message_bytes(1024))?;
    c.ok(matches!(narrow.read_replay(table, &fields, &other, 1, limits),
        Err(ReplayError::RowTooLarge { required_bytes: 65574 })), "oversize reported without sending payload");
    let small = ReplayLimits { rows: 65, bytes: 80 };
    let prefix = pinned.read_replay(table, &fields, &other, 0, small)?;
    c.ok(prefix.bytes == 39 && prefix.rows.len() == 1 && matches!(prefix.next, ReplayNext::More(1)),
        "byte stop before large row, even if a later row fits");
    c.ok(matches!(pinned.read_replay(table, &fields, &other, 1, small),
        Err(ReplayError::RowTooLarge { required_bytes: 65574 })), "first pending row too large");
    let retry = pinned.read_replay(table, &fields, &other, 1, ReplayLimits { bytes: 65574, ..limits })?;
    c.ok(retry.bytes == 65574 && retry.rows.len() == 1 && matches!(retry.next, ReplayNext::More(3)),
        "retry same snapshot and cursor at exact byte limit");
    let last = pinned.read_replay(table, &fields, &other, 3, small)?;
    c.ok(last.rows.len() == 1 && matches!(last.next, ReplayNext::End), "byte continuation to end");
    pinned.finish()?;
    let docs = [("owner_id", PageType::Uuid), ("revision", PageType::Int4), ("payload", PageType::Jsonb)];
    let first = pool.read_replay("documents", &docs, &key, 0, ReplayLimits { rows: 1, bytes: 50 })?;
    c.ok(first.bytes == 50 && matches!(first.next, ReplayNext::More(2)), "jsonb version and UTF-8 byte count");
    let end = pg.read_replay("documents", &docs, &key, 2, limits)?;
    c.ok(end.bytes == 39 && matches!(end.next, ReplayNext::End)
        && matches!(end.rows.as_slice(), [row] if matches!(row.get(2), Some(Value::Text(t)) if t == "null")),
        "jsonb null replay");
    for (name, kind, width) in [
        ("n", PageType::Int8, 42), ("label", PageType::Text, 35), ("doc", PageType::Jsonb, 39),
    ] {
        let projection = [docs[0], docs[1], (name, kind)];
        // A NULL third field leaves just 34 bytes of key and framing.
        for bytes in [1, 33, 34, 41, 42, MAX_REPLAY_BYTES] {
            let discards = pool.stats().discards;
            let result = pool.read_replay("replay_nulls", &projection, &key, 1, ReplayLimits { rows: 1, bytes });
            c.ok(matches!(result, Err(ReplayError::Database(DbError::Corrupt(_))))
                && pool.stats().discards == discards + 1 && pool.stats().idle_read == 0,
                &format!("SQL NULL in {} at {} bytes must corrupt and discard the pooled reader", name, bytes));
        }
        for limit in [ReplayLimits { rows: 1, ..limits }, ReplayLimits { bytes: width, ..limits }, limits] {
            let mut reader = pg.snapshot()?;
            match reader.read_replay("replay_nulls", &projection, &key, 0, limit) {
                Ok(p) if p.rows.len() == 1 && p.bytes == width && matches!(p.next, ReplayNext::More(1)) => {
                    c.ok(matches!(reader.read_replay("replay_nulls", &projection, &key, 1, limit),
                        Err(ReplayError::Database(DbError::Corrupt(_)))), "resume at required SQL NULL");
                }
                _ => c.fail(format!("missing prefix before SQL NULL in {} at {} rows, {} bytes",
                    name, limit.rows, limit.bytes)),
            }
        }
    }
    let padded = [docs[0], docs[1], ("n", PageType::Int8), ("padding", PageType::Text)];
    c.ok(matches!(narrow.read_replay("replay_nulls", &padded, &key, 1, limits),
        Err(ReplayError::Database(DbError::Corrupt(_)))), "SQL NULL takes precedence over oversized sibling");
    let mut invalid = docs;
    invalid[2] = ("optional", PageType::Text);
    c.ok(matches!(pg.read_replay("documents", &invalid, &key, 0, limits),
        Err(ReplayError::Database(DbError::Corrupt(_)))), "required SQL NULL refused");
    invalid[2] = ("payload", PageType::Text);
    c.ok(matches!(pg.read_replay("documents", &invalid, &key, 9, limits),
        Err(ReplayError::Database(DbError::Corrupt(_)))), "empty replay still checks column types");
    Ok(())
}

pub fn fixture(c: &mut Checks) {
    let pg = match PgConfig::from_env("cbt_pages").and_then(|config| PgBackend::new(config).ok()) {
        Some(pg) => pg,
        None => { c.fail("page configuration missing".to_string()); return; }
    };
    match replay(&pg, c) {
        Ok(()) => {}
        Err(ReplayError::Database(e)) => c.fail(format!("replay: {}", db_query::describe(&e))),
        Err(ReplayError::RowTooLarge { required_bytes }) => c.fail(format!("unexpected replay size {}", required_bytes)),
    }
    let matched = filtered(&pg, c);
    c.ok(matched.is_ok(), "filtered snapshot");
    native(&pg, c);
    origins(&pg, c);
    guarded(&pg, c);
    competing_claims(&pg, c);
    paired(&pg, c);
    initialize(&pg, c);
    linked(&pg, c);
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

fn filtered(pg: &PgBackend, c: &mut Checks) -> Result<(), DbError> {
    use db_postgres::{Column::{Nullable as N, Required as R}, NativeValue as V, PageType as P, ProjectionFilter as F};
    let mut view = pg.snapshot()?;
    let eq = [("closed", P::Bool, V::Bool(false))];
    let f = F { equals: &eq, contains_any: &[("tags", "[1]"), ("refs", "[2]")] };
    let key = [("seq", R(P::Int8))];
    let uuid_key = [("item", R(P::Uuid)), ("seq", R(P::Int8)), ("tags", N(P::Jsonb)), ("refs", N(P::Jsonb))];
    c.ok(view.count_matching("listings", &f)? == 2, "group alternatives under equality");
    c.ok(matches!(view.read_matching("listings", &key, &f, 1, 1)?.as_slice(),
        [row] if matches!(row.as_slice(), [Value::Int(3)])), "ordered offset");
    c.ok(view.read_matching("listings", &key, &f, 2, 64)?.is_empty(), "last page");
    let rows = view.read_matching("listings", &uuid_key, &f, 0, 64)?;
    c.ok(rows.len() == 2
        && matches!((&rows[0][1], &rows[0][2], &rows[0][3]), (Value::Int(3), Value::Null, Value::Text(_)))
        && matches!((&rows[1][1], &rows[1][2], &rows[1][3]), (Value::Int(1), Value::Text(_), Value::Null)),
        "UUID ordering with nullable JSONB columns");

    // Empty result set
    let empty_f = F { equals: &eq, contains_any: &[("tags", "[999]")] };
    c.ok(view.count_matching("listings", &empty_f)? == 0
        && view.read_matching("listings", &key, &empty_f, 0, 10)?.is_empty(),
        "empty filtered set");

    // Snapshot consistency: concurrent insert matching the filter must NOT be visible
    // inside `view`, while a fresh snapshot sees the new row.
    let new_item = [250u8; 16];
    let list_cols = [
        ("seq", R(P::Int8)), ("item", R(P::Uuid)), ("closed", R(P::Bool)),
        ("tags", N(P::Jsonb)), ("refs", N(P::Jsonb)),
    ];
    pg.insert_native("listings", &list_cols, &[
        V::Int8(10), V::Uuid(&new_item), V::Bool(false), V::Jsonb("[1]"), V::Null,
    ])?;
    c.ok(view.count_matching("listings", &f)? == 2, "frozen snapshot count ignores concurrent insert");
    c.ok(view.read_matching("listings", &key, &f, 0, 64)?.len() == 2, "frozen snapshot page ignores concurrent insert");

    // All negative bounds fail closed with Misuse without breaking the snapshot.
    let too_many_eq = [
        ("closed", P::Bool, V::Bool(false)), ("closed", P::Bool, V::Bool(false)),
        ("closed", P::Bool, V::Bool(false)), ("closed", P::Bool, V::Bool(false)),
        ("closed", P::Bool, V::Bool(false)), ("closed", P::Bool, V::Bool(false)),
        ("closed", P::Bool, V::Bool(false)), ("closed", P::Bool, V::Bool(false)),
        ("closed", P::Bool, V::Bool(false)),
    ];
    let long_doc = format!("[{}1]", "1,".repeat(2100));
    for invalid in [
        F { equals: &[], contains_any: &[] },
        F { equals: &too_many_eq, contains_any: &[] },
        F { equals: &eq, contains_any: &[("refs", "[]"); 17] },
        F { equals: &eq, contains_any: &[("refs", long_doc.as_str())] },
        F { equals: &eq, contains_any: &[("bad.name", "[]")] },
        F { equals: &[("closed", P::Bool, V::Int8(1))], contains_any: &[] },
    ] {
        c.ok(matches!(view.count_matching("listings", &invalid), Err(DbError::Misuse(_))),
            "invalid projection predicate");
    }
    for bad_table in ["a.b", "pg_class", "bad name"] {
        c.ok(matches!(view.count_matching(bad_table, &f), Err(DbError::Misuse(_))),
            "unqualified valid table only");
    }
    for (offset, limit) in [(-1, 1), (0, 0), (0, 65)] {
        c.ok(matches!(view.read_matching("listings", &key, &f, offset, limit), Err(DbError::Misuse(_))),
            "invalid page bounds");
    }
    for bad_key in [
        [("closed", R(P::Bool))],
        [("seq", N(P::Int8))],
        [("item", N(P::Uuid))],
    ] {
        c.ok(matches!(view.read_matching("listings", &bad_key, &f, 0, 2), Err(DbError::Misuse(_))),
            "invalid order key");
    }
    // Snapshot stays usable after all rejected calls.
    c.ok(view.count_matching("listings", &f)? == 2, "snapshot still healthy after validation errors");
    view.finish()?;

    // A fresh snapshot sees the committed concurrent insert.
    let mut after = pg.snapshot()?;
    c.ok(after.count_matching("listings", &f)? == 3, "fresh snapshot sees concurrent insert");
    let after_rows = after.read_matching("listings", &key, &f, 0, 64)?;
    c.ok(after_rows.len() == 3
        && matches!((after_rows[0].as_slice(), after_rows[1].as_slice(), after_rows[2].as_slice()),
            ([Value::Int(1)], [Value::Int(3)], [Value::Int(10)])),
        "fresh snapshot keyset ordering includes new row");
    after.finish()
}

fn guarded(pg: &PgBackend, c: &mut Checks) {
    use db_postgres::{Column::Required, LookupKey, NativeValue as V};
    let subject = [17u8; 16];
    let lock = |db: &PgBackend| db.guard_append()?.lock_row(
        "directory", "entry_id", LookupKey::Uuid(&subject), &[("label", Required(PageType::Varchar))]
    ).map(|_| ());
    let Some(probe) = PgConfig::from_env("cbt_pages")
        .and_then(|cfg| PgBackend::new(cfg.with_busy_timeout_ms(60)).ok()) else {
        c.fail("missing lock probe".to_string()); return;
    };
    let guard = pg.guard_append().and_then(|tx| tx.lock_row(
        "directory", "entry_id", LookupKey::Uuid(&subject), &[("label", Required(PageType::Varchar))]
    ));
    let Ok((tx, Some(profile))) = guard else {
        c.fail("no guarded profile".to_string()); return;
    };
    c.ok(matches!(profile.as_slice(), [Value::Blob(id), Value::Text(name)]
        if id == &subject && name == "Mira's ♠"), "locked row typed");
    let Ok((tx, None)) = tx.lock_row("claims", "subject", LookupKey::Uuid(&subject), &[]) else {
        c.fail("claim lookup expected a miss".to_string()); return;
    };
    let key = [103u8; 16];
    let fields = [
        ("owner_id", Required(PageType::Uuid)), ("revision", Required(PageType::Int4)),
        ("data", Required(PageType::Jsonb)),
    ];
    let row = [V::Uuid(&key), V::Int4(1), V::Jsonb("1")];
    let Ok(pending) = tx.stage_versioned("journal", &key, 0,
        VersionedRelation { table: "journal", fields: &fields }, &[&row],
        VersionedRelation { table: "summary", fields: &fields }, &row) else {
        c.fail("guarded append failed".to_string()); return;
    };
    c.ok(matches!(lock(&probe), Err(DbError::Busy)), "profile lock held until commit");
    c.ok(visible(pg, 103, 0, ""), "guarded write invisible until commit");
    let columns = [("subject", Required(PageType::Uuid)), ("stream_id", Required(PageType::Uuid))];
    let values = [V::Uuid(&subject), V::Uuid(&key)];
    c.ok(pending.commit_with_insert("claims", &columns, &values).is_ok(), "dependent insert committed");
    c.ok(lock(&probe).is_ok() && visible(pg, 103, 1, "1"), "commit releases profile and exposes stream");
    let claim = || pg.lookup("claims", "subject", LookupKey::Uuid(&subject), &columns[1..])
        .is_ok_and(|row| row.is_some_and(|r| matches!(r.as_slice(),
            [_, Value::Blob(winner)] if winner == &key)));
    c.ok(claim(), "claim points to winner");
    let other = [104u8; 16];
    let other_row = [V::Uuid(&subject), V::Uuid(&other)];
    let attempt = |table: &str, params: &[V]| {
        let Ok(p) = stage(pg, 104, 0, "2", "journal", "summary") else { return None };
        Some(p.commit_with_insert(table, &columns, params))
    };
    c.ok(matches!(attempt("claims", &other_row), Some(Err(DbError::Constraint {
        kind: db_query::ConstraintKind::Unique, .. }))), "claim collision classified");
    c.ok(visible(pg, 104, 0, "") && claim(), "collision rolls back both earlier writes");
    c.ok(matches!(attempt("claims", &values[..1]), Some(Err(DbError::Misuse(_))))
        && visible(pg, 104, 0, ""), "local validation error drops pending append");
    for name in ["journal", "summary"] {
        c.ok(matches!(attempt(name, &other_row), Some(Err(DbError::Misuse(_))))
            && visible(pg, 104, 0, ""), "no dependent write to primary relations");
    }
    c.ok(matches!(pg.guard_append().and_then(|tx|
        tx.lock_row("directory", "nickname", LookupKey::Text("alias"), &[])),
        Err(DbError::Corrupt(_))), "ambiguous locked row rejected");
    c.ok(lock(&probe).is_ok(), "failed lookup releases locks");
    // Stale head under a held row lock must roll back and release the row lock.
    let stale = pg.guard_append().and_then(|tx| tx.lock_row(
        "directory", "entry_id", LookupKey::Uuid(&subject), &[]
    ));
    let Ok((tx, Some(_))) = stale else {
        c.fail("failed to reacquire profile lock for stale test".to_string()); return;
    };
    let stale_row = [V::Uuid(&key), V::Int4(1), V::Jsonb("9")];
    c.ok(matches!(tx.stage_versioned("journal", &key, 0,
        VersionedRelation { table: "journal", fields: &fields }, &[&stale_row],
        VersionedRelation { table: "summary", fields: &fields }, &stale_row),
        Err(AppendError::Conflict)), "stale guarded append conflicts");
    c.ok(lock(&probe).is_ok() && visible(pg, 103, 1, "1"), "stale guarded append releases lock without altering state");
}

fn competing_claims(pg: &PgBackend, c: &mut Checks) {
    use db_postgres::{Column::Required, LookupKey, NativeValue as V};
    use std::sync::{Arc, Barrier};
    // Stage different streams before racing the final unique-key insert.
    let left = stage(pg, 105, 0, "1", "journal", "summary");
    let right = stage(pg, 106, 0, "1", "journal", "summary");
    let (Ok(a), Ok(b)) = (left, right) else {
        c.fail("independent staging failed".to_string()); return;
    };
    let gate = Arc::new(Barrier::new(2));
    let subject = [34u8; 16];
    let race = |p: PendingAppend, byte: u8| {
        let barrier = gate.clone();
        std::thread::spawn(move || {
            let id = [byte; 16];
            let fields = [("subject", Required(PageType::Uuid)), ("stream_id", Required(PageType::Uuid))];
            barrier.wait();
            match p.commit_with_insert("claims", &fields, &[V::Uuid(&subject), V::Uuid(&id)]) {
                Ok(()) => Some(true),
                Err(DbError::Constraint { kind: db_query::ConstraintKind::Unique, .. }) => Some(false),
                _ => None,
            }
        })
    };
    let first = race(a, 105);
    let second = race(b, 106);
    let (winner, loser) = match (first.join(), second.join()) {
        (Ok(Some(true)), Ok(Some(false))) => (105, 106),
        (Ok(Some(false)), Ok(Some(true))) => (106, 105),
        _ => { c.fail("expected one commit and one unique violation".to_string()); return; }
    };
    c.ok(visible(pg, winner, 1, "1") && visible(pg, loser, 0, ""),
        "concurrent claim keeps only the winning stream and projection");
    c.ok(pg.lookup("claims", "subject", LookupKey::Uuid(&subject), &[("stream_id", Required(PageType::Uuid))])
        .is_ok_and(|row| row.is_some_and(|r| matches!(r.as_slice(),
            [_, Value::Blob(id)] if id == &[winner; 16]))), "dependent claim agrees with winner");
}

fn pair(pg: &PgBackend, a: u8, b: u8, expected: i32, claim: u8, data: &str, table: &str)
    -> Result<(), AppendError>
{
    use db_postgres::{Column::Required, CompanionAppend, DependentInsert, NativeValue as V};
    let key = [a; 16];
    let other = [b; 16];
    let subject = [claim; 16];
    let fields = [
        ("owner_id", Required(PageType::Uuid)), ("revision", Required(PageType::Int4)),
        ("data", Required(PageType::Jsonb)),
    ];
    let first = [V::Uuid(&key), V::Int4(1), V::Jsonb("1")];
    let last = [V::Uuid(&key), V::Int4(2), V::Jsonb("2")];
    let tail = [V::Uuid(&other), V::Int4(expected.saturating_add(1)), V::Jsonb(data)];
    let dependent = [("subject", Required(PageType::Uuid)), ("stream_id", Required(PageType::Uuid))];
    pg.guard_append()?.commit_pair(
        "journal", &key, 0, VersionedRelation { table: "journal", fields: &fields }, &[&first, &last],
        VersionedRelation { table: "summary", fields: &fields }, &last,
        DependentInsert { table, fields: &dependent, row: &[V::Uuid(&subject), V::Uuid(&key)] },
        CompanionAppend { key: &other, expected, row: &tail })
}

fn paired(pg: &PgBackend, c: &mut Checks) {
    use db_postgres::{Column::Required, LookupKey};
    use std::sync::{Arc, Barrier};
    let claim = |subject: u8, owner: Option<u8>| {
        pg.lookup("claims", "subject", LookupKey::Uuid(&[subject; 16]),
            &[("stream_id", Required(PageType::Uuid))]).is_ok_and(|actual| match (actual, owner) {
            (None, None) => true,
            (Some(row), Some(id)) => matches!(row.as_slice(), [_, Value::Blob(k)] if k == &[id; 16]),
            _ => false,
        })
    };
    let tail = |id: u8, count: usize| {
        let key = [id; 16];
        let fields = [("owner_id", PageType::Uuid), ("revision", PageType::Int4), ("data", PageType::Jsonb)];
        pg.read_page("journal", &fields, &key, 0, 8).is_ok_and(|rows| rows.len() == count
            && rows.iter().enumerate().all(|(i, row)| matches!(row.as_slice(),
                [Value::Blob(k), Value::Int(n), Value::Text(v)] if k == &key && *n == i as i64 + 1 && v == "9")))
            && matches!(pg.lookup("summary", "owner_id", LookupKey::Uuid(&key), &[]), Ok(None))
    };
    {
        use db_postgres::{Column::Required, CompanionAppend, DependentInsert, NativeValue as V};
        let key = [130; 16];
        let other = [131; 16];
        let fields = [
            ("owner_id", Required(PageType::Uuid)), ("revision", Required(PageType::Int4)),
            ("data", Required(PageType::Jsonb)),
        ];
        let journal = || VersionedRelation { table: "journal", fields: &fields };
        let single = |expected: i32, rev: i32, json: &str| -> Result<(), AppendError> {
            pg.guard_append()?.commit_event("journal", journal(), CompanionAppend {
                key: &other, expected, row: &[V::Uuid(&other), V::Int4(rev), V::Jsonb(json)] })
        };
        let double = |expected: i32, last: i32, json: &str| -> Result<(), AppendError> {
            let first = [V::Uuid(&key), V::Int4(1), V::Jsonb("1")];
            pg.guard_append()?.commit_pair_two("journal", &key, 0, journal(), &[&first],
                VersionedRelation { table: "summary", fields: &fields }, &first,
                DependentInsert { table: "claims", fields: &[
                    ("subject", Required(PageType::Uuid)), ("stream_id", Required(PageType::Uuid))],
                    row: &[V::Uuid(&key), V::Uuid(&key)] },
                CompanionAppend { key: &other, expected,
                    row: &[V::Uuid(&other), V::Int4(expected + 1), V::Jsonb("9")] },
                &[V::Uuid(&other), V::Int4(last), V::Jsonb(json)])
        };
        c.ok(single(0, 2, "9").is_err() && single(-1, 0, "9").is_err()
            && single(i32::MAX, 0, "9").is_err() && tail(131, 0), "invalid unprojected revisions");
        c.ok(single(0, 1, "-777").is_err() && tail(131, 0), "unprojected constraint rollback");
        let wrong_fields = [
            ("owner_id", Required(PageType::Uuid)), ("revision", Required(PageType::Int4)),
            ("missing", Required(PageType::Jsonb)),
        ];
        let wrong_res = pg.guard_append().map_err(AppendError::from).and_then(|g| g.commit_event(
            "journal",
            VersionedRelation { table: "journal", fields: &wrong_fields },
            CompanionAppend { key: &other, expected: 0, row: &[V::Uuid(&other), V::Int4(1), V::Jsonb("9")] },
        ));
        c.ok(matches!(wrong_res, Err(AppendError::Database(DbError::Corrupt(_)))) && tail(131, 0),
            "incompatible unprojected event rolls back cleanly");
        c.ok(single(0, 1, "9").is_ok() && tail(131, 1), "single event without projection");
        c.ok(matches!(single(0, 1, "9"), Err(AppendError::Conflict)) && tail(131, 1), "stale single event");
        let unchanged = || visible(pg, 130, 0, "") && claim(130, None) && tail(131, 1);
        c.ok(double(1, 4, "9").is_err() && double(i32::MAX - 1, 0, "9").is_err()
            && unchanged(), "reject companion gap and overflow");
        c.ok(matches!(double(0, 2, "-777"), Err(AppendError::Conflict)) && unchanged(),
            "stale companion stops before followup");
        c.ok(matches!(double(1, 3, "-777"), Err(AppendError::Database(DbError::Constraint { .. })))
            && unchanged(), "last companion failure rolls back both streams and dependent");
        c.ok(double(1, 3, "9").is_ok() && visible(pg, 130, 1, "1")
            && claim(130, Some(130)) && tail(131, 3), "two companion events with existing prefix");
    }
    {
        use db_postgres::{CompanionAppend, NativeValue as V};
        let make = |id: u8, owner: u8| {
            pg.insert_native("claims", &[("subject", Required(PageType::Uuid)), ("stream_id", Required(PageType::Uuid))],
                &[V::Uuid(&[id; 16]), V::Uuid(&[owner; 16])]).is_ok()
        };
        let before = |main: u8, prior: u8, data: &str| -> Result<PendingAppend, AppendError> {
            let key = [main; 16];
            let other = [prior; 16];
            let fields = [("owner_id", Required(PageType::Uuid)), ("revision", Required(PageType::Int4)),
                ("data", Required(PageType::Jsonb))];
            let row = [V::Uuid(&key), V::Int4(1), V::Jsonb(data)];
            pg.guard_append()?.stage_after("journal", &key, 0, VersionedRelation { table: "journal", fields: &fields },
                &[&row], VersionedRelation { table: "summary", fields: &fields }, &row,
                CompanionAppend { key: &other, expected: 0, row: &[V::Uuid(&other), V::Int4(1), V::Jsonb("9")] })
        };
        let clean = |p: PendingAppend, n| p.commit_with_cleanup("claims", "stream_id", ("subject", Required(PageType::Uuid)), n);
        let intact = || visible(pg, 140, 0, "") && tail(141, 0) && claim(142, Some(140)) && claim(143, Some(140));
        c.ok(make(142, 140) && make(143, 140) && make(144, 144) && intact(), "dependent cleanup fixture");
        c.ok(before(140, 140, "1").is_err() && intact(), "preceding key must differ");
        c.ok(before(140, 141, "false").is_err() && intact(), "projection failure rolls back preceding event");
        for n in [0, 1, 3, 65] {
            c.ok(before(140, 141, "1").is_ok_and(|p| clean(p, n).is_err()) && intact(), "wrong cleanup count rolls back both heads");
        }
        for (table, owner) in [("journal", "stream_id"), ("summary", "stream_id"), ("claims", "bad-name"), ("claims", "missing")] {
            c.ok(before(140, 141, "1").is_ok_and(|p| p.commit_with_cleanup(table, owner,
                ("subject", Required(PageType::Uuid)), 2).is_err()) && intact(), "invalid cleanup declaration");
        }
        c.ok(before(140, 141, "1").is_ok_and(|p| clean(p, 2).is_ok()) && visible(pg, 140, 1, "1") && tail(141, 1)
            && claim(142, None) && claim(143, None) && claim(144, Some(144)), "release only this owner's rows");
        c.ok(matches!(before(144, 141, "1"), Err(AppendError::Conflict)) && visible(pg, 144, 0, "")
            && claim(144, Some(144)), "stale preceding head blocks projection");
        c.ok(stage(pg, 144, 0, "1", "journal", "summary").is_ok_and(|p| clean(p, 1).is_ok())
            && visible(pg, 144, 1, "1") && claim(144, None), "single stream cleanup");
        c.ok(before(146, 145, "2").is_ok_and(|p| clean(p, 0).is_ok()) && visible(pg, 146, 1, "2")
            && tail(145, 1), "zero matches and reverse key order");
    }
    {
        use db_postgres::{CompanionAppend, ProjectedCleanup, NativeValue as V};
        let ids = [("leases", 154u8, 153u8), ("claims", 155, 151)];
        for (name, subject, owner) in ids {
            c.ok(pg.insert_native(name, &[("subject", Required(PageType::Uuid)), ("stream_id", Required(PageType::Uuid))],
                &[V::Uuid(&[subject; 16]), V::Uuid(&[owner; 16])]).is_ok(), "three-stream cleanup fixture");
        }
        let at = |expected: i32, ids: [u8; 3], a: u8, b: u8, mid: &str, last: &str, relation: &str| -> Result<(), AppendError> {
            let first = [ids[0]; 16];
            let second = [ids[1]; 16];
            let third = [ids[2]; 16];
            let fields = [("owner_id", Required(PageType::Uuid)), ("revision", Required(PageType::Int4)),
                ("data", Required(PageType::Jsonb))];
            let row = [V::Uuid(&first), V::Int4(expected + 1), V::Jsonb("1")];
            let end = [V::Uuid(&third), V::Int4(expected + 1), V::Jsonb(last)];
            pg.guard_append()?.commit_three("journal", VersionedRelation { table: "journal", fields: &fields },
                ProjectedCleanup {
                    event: CompanionAppend { key: &first, expected, row: &row },
                    projection: VersionedRelation { table: "summary", fields: &fields }, state: &row,
                    table: "leases", owner: "stream_id", other: ("subject", Required(PageType::Uuid)), expected_rows: a,
                },
                CompanionAppend { key: &second, expected, row: &[V::Uuid(&second), V::Int4(expected + 1), V::Jsonb(mid)] },
                ProjectedCleanup {
                    event: CompanionAppend { key: &third, expected, row: &end },
                    projection: VersionedRelation { table: relation, fields: &fields }, state: &end,
                    table: "claims", owner: "stream_id", other: ("subject", Required(PageType::Uuid)), expected_rows: b,
                })
        };
        let triple = |ids, a, b, mid: &str, last: &str, relation: &str| at(0, ids, a, b, mid, last, relation);
        let lease = || pg.lookup("leases", "subject", LookupKey::Uuid(&[154; 16]), &[]);
        let view = || pg.lookup("other_summary", "owner_id", LookupKey::Uuid(&[151; 16]),
            &[("revision", Required(PageType::Int4))]);
        let intact = || visible(pg, 153, 0, "") && tail(152, 0) && tail(151, 0) && matches!(view(), Ok(None))
            && matches!(lease(), Ok(Some(_))) && claim(155, Some(151));
        let keys = [153, 152, 151];
        for duplicate in [[153, 153, 151], [153, 152, 153], [153, 151, 151]] {
            c.ok(triple(duplicate, 1, 1, "9", "9", "other_summary").is_err() && intact(), "duplicate stream refused");
        }
        c.ok(triple(keys, 1, 1, "9", "9", "summary").is_err() && intact(), "duplicate projection refused");
        c.ok(triple(keys, 65, 1, "9", "9", "other_summary").is_err() && intact(), "first expected_rows > 64 refused");
        c.ok(triple(keys, 1, 65, "9", "9", "other_summary").is_err() && intact(), "last expected_rows > 64 refused");
        c.ok(triple(keys, 0, 1, "9", "9", "other_summary").is_err() && intact(), "wrong first cleanup");
        c.ok(triple(keys, 1, 1, "-777", "9", "other_summary").is_err() && intact(), "middle failure restores first cleanup");
        c.ok(triple(keys, 1, 1, "9", "false", "other_summary").is_err() && intact(), "late projection rolls back three events");
        c.ok(triple(keys, 1, 0, "9", "9", "other_summary").is_err() && intact(), "late count restores both cleanups");
        c.ok(triple(keys, 1, 1, "9", "9", "other_summary").is_ok() && visible(pg, 153, 1, "1")
            && tail(152, 1) && tail(151, 1) && matches!(view(), Ok(Some(row)) if matches!(row.as_slice(), [_, Value::Int(1)]))
            && matches!(lease(), Ok(None)) && claim(155, None), "three heads two projections two cleanups");
        let ordered = |n: usize| {
            let mut previous = 0;
            for id in keys {
                let fields = [("owner_id", PageType::Uuid), ("revision", PageType::Int4), ("sequence", PageType::Int8)];
                let Ok(rows) = pg.read_page("journal", &fields, &[id; 16], 0, 4) else { return false; };
                if rows.len() != n { return false; }
                let [_, _, Value::Int(sequence)] = rows[n - 1].as_slice() else { return false; };
                if *sequence <= previous { return false; }
                previous = *sequence;
            }
            true
        };
        c.ok(ordered(1), "caller order differs from lock order");
        c.ok(at(1, keys, 0, 1, "9", "9", "other_summary").is_err() && ordered(1)
            && visible(pg, 153, 1, "1") && matches!(view(), Ok(Some(row)) if matches!(row.as_slice(), [_, Value::Int(1)])),
            "late failure preserves existing revisions");
        c.ok(at(1, keys, 0, 0, "9", "9", "other_summary").is_ok() && ordered(2)
            && visible(pg, 153, 2, "1") && matches!(view(), Ok(Some(row)) if matches!(row.as_slice(), [_, Value::Int(2)])),
            "advance three existing streams");
        c.ok(matches!(triple([156, 152, 157], 0, 0, "9", "9", "other_summary"), Err(AppendError::Conflict))
            && visible(pg, 156, 0, "") && tail(157, 0), "stale middle rolls back first event");
        c.ok(triple([156, 158, 157], 0, 0, "9", "9", "other_summary").is_ok() && visible(pg, 156, 1, "1")
            && tail(158, 1) && tail(157, 1), "empty cleanups and mixed key order");
    }
    c.ok(pair(pg, 110, 111, 0, 110, "9", "claims").is_ok() && visible(pg, 110, 2, "2")
        && claim(110, Some(110)) && tail(111, 1), "two primary rows and an independent companion");
    c.ok(matches!(pair(pg, 112, 111, 0, 112, "9", "claims"), Err(AppendError::Conflict))
        && visible(pg, 112, 0, "") && claim(112, None) && tail(111, 1), "stale companion rolls back staged rows");
    c.ok(pair(pg, 112, 111, 1, 112, "9", "claims").is_ok() && visible(pg, 112, 2, "2")
        && claim(112, Some(112)) && tail(111, 2), "reverse UUID order and existing companion");
    c.ok(matches!(pair(pg, 113, 114, 0, 113, "-777", "claims"), Err(AppendError::Database(DbError::Constraint { .. })))
        && visible(pg, 113, 0, "") && claim(113, None) && tail(114, 0), "late constraint aborts pair");
    c.ok(matches!(pair(pg, 113, 114, 0, 110, "9", "claims"), Err(AppendError::Database(DbError::Constraint { .. })))
        && visible(pg, 113, 0, "") && claim(110, Some(110)) && tail(114, 0), "dependent collision aborts pair");
    for (id, version, table) in [(113, 0, "claims"), (114, -1, "claims"), (114, i32::MAX, "claims"),
                                  (114, 0, "journal"), (114, 0, "summary")] {
        c.ok(matches!(pair(pg, 113, id, version, 113, "9", table), Err(AppendError::Database(DbError::Misuse(_))))
            && visible(pg, 113, 0, "") && claim(113, None) && tail(114, 0), "invalid pair leaves no writes");
    }

    // Opposite application order must yield one complete winner and one stale head.
    let gate = Arc::new(Barrier::new(2));
    let writer = |a: u8, b: u8| {
        let barrier = gate.clone();
        std::thread::spawn(move || {
            let db = PgConfig::from_env("cbt_pages").and_then(|cfg| PgBackend::new(cfg).ok());
            barrier.wait();
            match pair(&db?, a, b, 0, a, "9", "claims") {
                Ok(()) => Some(true),
                Err(AppendError::Conflict) => Some(false),
                _ => None,
            }
        })
    };
    let left = writer(115, 116);
    let right = writer(116, 115);
    let (a, b) = match (left.join(), right.join()) {
        (Ok(Some(true)), Ok(Some(false))) => (115, 116),
        (Ok(Some(false)), Ok(Some(true))) => (116, 115),
        _ => { c.fail("opposing paired appends did not serialize".to_string()); return; }
    };
    c.ok(visible(pg, a, 2, "2") && claim(a, Some(a)) && tail(b, 1) && claim(b, None),
        "opposing paired writers preserve only the winner");
}

fn initialize(pg: &PgBackend, c: &mut Checks) {
    use db_postgres::{Column::Required as R, CompanionAppend, DependentInsert, LookupKey,
        NativeValue as V, NewProjection, PageType as P};
    let fields = [("owner_id", R(P::Uuid)), ("revision", R(P::Int4)), ("data", R(P::Jsonb))];
    let origin = [("owner_id", R(P::Uuid)), ("revision", R(P::Int4)), ("first_seq", R(P::Int8))];
    let dependent = [("subject", R(P::Uuid)), ("stream_id", R(P::Uuid))];
    let keys = [[203; 16], [201; 16], [202; 16]];
    let run = |ids: [[u8; 16]; 3], table: &str, summary: &str, tail: &str, expected: i32| -> Result<(), AppendError> {
        let [a, b, d] = ids;
        let one = [V::Uuid(&a), V::Int4(1), V::Jsonb("1")];
        let two = [V::Uuid(&a), V::Int4(2), V::Jsonb("2")];
        let three = [V::Uuid(&b), V::Int4(1), V::Jsonb("3")];
        let four = [V::Uuid(&b), V::Int4(2), V::Jsonb("4")];
        pg.guard_append()?.create_three("journal", VersionedRelation { table: "journal", fields: &fields },
            NewProjection { key: &a, rows: &[&one, &two],
                projection: VersionedRelation { table: "origins", fields: &origin },
                state: &[V::Uuid(&a), V::Int4(2), V::FirstIdentity] },
            NewProjection { key: &b, rows: &[&three, &four],
                projection: VersionedRelation { table, fields: &fields },
                state: &[V::Uuid(&b), V::Int4(2), V::Jsonb(summary)] },
            DependentInsert { table: "leases", fields: &dependent, row: &[V::Uuid(&b), V::Uuid(&a)] },
            CompanionAppend { key: &d, expected, row: &[V::Uuid(&d), V::Int4(1), V::Jsonb(tail)] })
    };
    let read = |key: &[u8; 16]| pg.read_page("journal", &[("owner_id", P::Uuid), ("revision", P::Int4),
        ("sequence", P::Int8)], key, 0, 4);
    let first = || pg.lookup("origins", "owner_id", LookupKey::Uuid(&keys[0]), &origin[1..]);
    let second = || pg.lookup("summary", "owner_id", LookupKey::Uuid(&keys[1]), &fields[1..]);
    let lease = || pg.lookup("leases", "subject", LookupKey::Uuid(&keys[1]), &dependent[1..]);
    let empty = || keys.iter().all(|k| read(k).is_ok_and(|r| r.is_empty())) &&
        matches!((first(), second(), lease()), (Ok(None), Ok(None), Ok(None)));
    for dup in [[keys[0], keys[0], keys[2]], [keys[0], keys[1], keys[0]], [keys[0], keys[1], keys[1]]] {
        c.ok(run(dup, "summary", "4", "5", 0).is_err() && empty(), "new stream keys distinct");
    }
    c.ok(run(keys, "origins", "4", "5", 0).is_err() && empty(), "new projection names distinct");
    c.ok(run(keys, "summary", "4", "5", 1).is_err() && empty(), "last stream must be new");
    c.ok(run(keys, "summary", "false", "5", 0).is_err() && empty(), "second projection rolls back first");
    c.ok(run(keys, "summary", "4", "-777", 0).is_err() && empty(), "tail rolls back both batches and dependent");
    c.ok(run(keys, "summary", "4", "5", 0).is_ok(), "new streams commit together");
    let ordered = match (read(&keys[0]), read(&keys[1]), read(&keys[2]), first()) {
        (Ok(a), Ok(b), Ok(d), Ok(Some(view))) if a.len() == 2 && b.len() == 2 && d.len() == 1 =>
            matches!((&a[0][2], &a[1][2], &b[0][2], &b[1][2], &d[0][2], &view[2]),
                (Value::Int(i), Value::Int(j), Value::Int(k), Value::Int(l), Value::Int(m), Value::Int(id))
                if i == id && i < j && j < k && k < l && l < m),
        _ => false,
    };
    c.ok(ordered, "creation order and first identity");
    c.ok(second().is_ok_and(|row| matches!(row.as_deref(), Some([_, Value::Int(2), Value::Text(s)]) if s == "4"))
        && lease().is_ok_and(|row| matches!(row.as_deref(), Some([_, Value::Blob(k)]) if k == &keys[0])),
        "second projection and dependent");
    c.ok(run(keys, "summary", "4", "5", 0).is_err(), "no duplicate creation");
    c.ok(run([[204; 16], [205; 16], keys[2]], "summary", "4", "5", 0).is_err()
        && [204, 205].iter().all(|n| read(&[*n; 16]).is_ok_and(|r| r.is_empty())), "stale tail restores new streams");
}

fn linked(pg: &PgBackend, c: &mut Checks) {
    use db_postgres::{Column::Required as R, CompanionAppend, DependentInsert, LookupKey,
        NativeValue as V, NewProjection, PageType as P};
    let fields = [("owner_id", R(P::Uuid)), ("revision", R(P::Int4)), ("data", R(P::Jsonb))];
    let dep = [("subject", R(P::Uuid)), ("stream_id", R(P::Uuid))];
    let run = |ids: [u8; 4], claim: bool, extra: bool, data: &str, summary: &str| -> Result<(), AppendError> {
        let [a, b, d, e] = ids.map(|i| [i; 16]);
        let log = VersionedRelation { table: "journal", fields: &fields };
        let one = [V::Uuid(&a), V::Int4(1), V::Jsonb("3")];
        let two = [V::Uuid(&b), V::Int4(1), V::Jsonb("4")];
        let first = NewProjection { key: &a, rows: &[&one], state: &one,
            projection: VersionedRelation { table: "summary", fields: &fields } };
        let second = NewProjection { key: &b, rows: &[&two], state: &two,
            projection: VersionedRelation { table: "other_summary", fields: &fields } };
        let dependent = DependentInsert { table: "claims", fields: &dep, row: &[V::Uuid(&a), V::Uuid(&a)] };
        let lease = DependentInsert { table: "leases", fields: &dep, row: &[V::Uuid(&b), V::Uuid(&b)] };
        let (guard, _) = pg.guard_append()?.lock_row("summary", "owner_id", LookupKey::Uuid(&e), &fields[1..])?;
        guard.create_linked("journal", log, first, claim.then_some(dependent), extra.then_some((second, lease)),
            CompanionAppend { key: &d, expected: 0, row: &[V::Uuid(&d), V::Int4(1), V::Jsonb("5")] },
            CompanionAppend { key: &e, expected: 1, row: &[V::Uuid(&e), V::Int4(2), V::Jsonb(data)] },
            &[V::Uuid(&e), V::Int4(2), V::Jsonb(summary)])
    };
    let exists = |table: &str, id: u8, want: bool| pg.lookup(table, "subject", LookupKey::Uuid(&[id; 16]), &dep[1..])
        .is_ok_and(|r| r.is_some() == want);
    let logged = |id: u8, n: usize| pg.read_page("journal", &[("owner_id", P::Uuid), ("revision", P::Int4)],
        &[id; 16], 0, 3).is_ok_and(|rows| rows.len() == n);
    let keys = [214, 212, 213, 211];
    let intact = || visible(pg, 211, 1, "1") && visible(pg, 214, 0, "") && logged(212, 0)
        && logged(213, 0) && exists("leases", 212, false) && exists("claims", 214, false)
        && matches!(pg.lookup("other_summary", "owner_id", LookupKey::Uuid(&[212; 16]), &fields[1..]), Ok(None));
    c.ok(stage(pg, 211, 0, "1", "journal", "summary").is_ok_and(|p| p.commit().is_ok()), "create link source");
    c.ok(run([214, 212, 212, 211], true, true, "2", "2").is_err() && intact(), "duplicate optional key");
    c.ok(run([214, 212, 213, 214], true, true, "2", "2").is_err() && intact(), "duplicate source and first key");
    c.ok(run(keys, true, true, "-777", "2").is_err() && intact(), "source append restores both dependents");
    c.ok(run(keys, true, true, "2", "false").is_err() && intact(), "source update restores all four streams");
    c.ok(run(keys, true, true, "2", "2").is_ok() && visible(pg, 211, 2, "2") && visible(pg, 214, 1, "3")
        && logged(212, 1) && logged(213, 1) && exists("leases", 212, true) && exists("claims", 214, true),
        "two batches two dependents companion and source");
    c.ok(run([215, 216, 217, 211], false, true, "2", "2").is_err() && visible(pg, 215, 0, "")
        && logged(216, 0) && logged(217, 0) && exists("leases", 216, false), "stale source rolls back");
    c.ok(stage(pg, 218, 0, "1", "journal", "summary").is_ok_and(|p| p.commit().is_ok()), "second link source");
    c.ok(run([219, 220, 221, 218], false, false, "2", "2").is_ok() && visible(pg, 218, 2, "2")
        && visible(pg, 219, 1, "3") && logged(220, 0) && logged(221, 1) && exists("claims", 219, false),
        "linked creation without optional batch or dependent");
    // Unprojected source/companion check: create_linked requires source.expected >= 1.
    let bad_source = || -> Result<(), AppendError> {
        let [a, d, e] = [222u8, 223, 224].map(|i| [i; 16]);
        let log = VersionedRelation { table: "journal", fields: &fields };
        let one = [V::Uuid(&a), V::Int4(1), V::Jsonb("3")];
        let first = NewProjection { key: &a, rows: &[&one], state: &one,
            projection: VersionedRelation { table: "summary", fields: &fields } };
        pg.guard_append()?.create_linked("journal", log, first, None, None,
            CompanionAppend { key: &d, expected: 0, row: &[V::Uuid(&d), V::Int4(1), V::Jsonb("5")] },
            CompanionAppend { key: &e, expected: 0, row: &[V::Uuid(&e), V::Int4(1), V::Jsonb("2")] },
            &[V::Uuid(&e), V::Int4(1), V::Jsonb("2")])
    };
    c.ok(matches!(bad_source(), Err(AppendError::Database(DbError::Misuse(_)))) && visible(pg, 222, 0, ""),
        "linked creation rejects new source stream");
}
