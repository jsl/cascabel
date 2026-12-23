//! `commit_rows` and `due_keys`: ordinary rows changed by their key, and found by a date.
//! The fixture runs with `--page-fixture` against the disposable PostgreSQL of scripts/check-pages.sh.

use std::time::{Duration, Instant};

use db_postgres::Column::{Nullable as N, Required as R};
use db_postgres::{AppendError, Bound, DueKeys, LookupKey, NativeValue as V, PageType as P, PgBackend, PgConfig, PgPool, RowChange};
use db_postgres_wire::row_change::{change_row_sql, due_keys_sql, lock_rows_sql};
use db_postgres_wire::{row_count_allowed, still_exact};
use db_query::DbError;
use db_sqlite::conformance::Checks;

use crate::commit_proxy::{pool_of, Cut, Proxy};
use crate::pool_checks::AdminClient;

type Key = [u8; 16];
type Field<'a> = (&'a str, db_postgres::Column, V<'a>);

fn key(n: u16) -> Key {
    let mut k = [0xE3; 16];
    k[14..].copy_from_slice(&n.to_be_bytes());
    k
}

fn hex(k: &Key) -> String {
    k.iter().map(|b| format!("{:02x}", b)).collect()
}

pub fn offline_checks(c: &mut Checks) {
    c.ok([0u64, 1, 2, 63, 64, 65, u64::MAX].iter().all(|n| row_count_allowed(*n) == (1..=64).contains(n))
        && [0u64, 1, 2, u64::MAX].iter().all(|n| still_exact(true, *n) == (*n == 1) && !still_exact(false, *n)), "rows: decisions");
    let names = |of: &[&str]| -> Vec<String> { of.iter().map(|s| s.to_string()).collect() };
    let sql = |set: &[&str], only: &[&str], most: Option<&str>| change_row_sql("s", "t", "id", &names(set), &names(only), most);
    c.ok(sql(&["a", "b"], &["a", "c"], Some("d")).as_deref() == Some("UPDATE ONLY \"s\".\"t\" SET \"a\" = $2, \"b\" = $3 WHERE \"id\" OPERATOR(pg_catalog.=) $1 \
AND \"a\" IS NOT DISTINCT FROM $4 AND \"c\" IS NOT DISTINCT FROM $5 AND \"d\" <= $6"), "rows: update statement");
    c.ok(sql(&[], &["a"], None).as_deref() == Some("DELETE FROM ONLY \"s\".\"t\" WHERE \"id\" OPERATOR(pg_catalog.=) $1 AND \"a\" IS NOT DISTINCT FROM $2"), "rows: delete statement");
    let many: Vec<String> = (0..32).map(|i| format!("c{}", i)).collect();
    c.ok(sql(&["id"], &[], None).is_none() && sql(&["a", "a"], &[], None).is_none() && sql(&["a\"b"], &[], None).is_none() && sql(&["a"], &["b c"], None).is_none() && sql(&["a"], &[], Some("b,c")).is_none()
        && change_row_sql("s", "t", "id", &many, &[], None).is_none() && change_row_sql("s", "t", "id", &many[..31], &[], None).is_some()
        && change_row_sql("s", "t", "id", &[], &many[..9], None).is_none() && change_row_sql("s", "t; --", "id", &[], &[], None).is_none(), "rows: refused names");
    c.ok(due_keys_sql("s", "t", "id", "day", Some("a")).as_deref() == Some("SELECT \"id\" FROM ONLY \"s\".\"t\" \
WHERE ($1 IS NULL OR \"id\" > $1) AND \"day\" <= $2 AND \"a\" IS DISTINCT FROM $4 ORDER BY \"id\" LIMIT $3") && due_keys_sql("s", "t", "id", "da y", None).is_none(), "rows: due statement");
    c.ok(lock_rows_sql("s", "t", true).as_deref() == Some("LOCK TABLE ONLY \"s\".\"t\" IN ROW EXCLUSIVE MODE") && lock_rows_sql("s", "t", false).as_deref() == Some("LOCK TABLE ONLY \"s\".\"t\" IN ACCESS SHARE MODE")
        && lock_rows_sql("s", "t t", true).is_none(), "rows: lock statement");
}

struct Server(AdminClient);

impl Server {
    fn text(&mut self, sql: &str) -> String {
        self.0.query_text_rows(sql).ok().and_then(|r| r.first().cloned()).unwrap_or_default()
    }
    fn run(&mut self, sql: &str) -> bool {
        self.0.exec_sql(sql).is_ok()
    }
    /// Every row, and who still holds something.
    fn all(&mut self) -> String {
        self.text("SELECT concat((SELECT md5(string_agg(f::text, '|' ORDER BY id)) FROM cbt_pages.feedback f), (SELECT count(*) FROM pg_stat_activity WHERE application_name = 'cascabel-db' AND state <> 'idle'))")
    }
    fn body(&mut self, k: &Key) -> String {
        self.text(&format!("SELECT concat_ws('/', body, score, doc) FROM cbt_pages.feedback WHERE id = '{}'", hex(k)))
    }
}

fn show(r: &Result<(), AppendError>) -> String {
    match r {
        Ok(()) => "done".to_string(),
        Err(AppendError::Conflict) => "conflict".to_string(),
        Err(AppendError::ProjectionMismatch) => "mismatch".to_string(),
        Err(AppendError::Database(DbError::Misuse(_))) => "misuse".to_string(),
        Err(AppendError::Database(e)) => db_query::describe(e),
    }
}

fn commit(pool: &PgPool, changes: &[RowChange]) -> Result<(), AppendError> {
    pool.guard_append()?.commit_rows("feedback", "id", changes)
}

pub fn fixture(c: &mut Checks) {
    let (Some(pool), Ok(a), Ok(b)) = (PgConfig::from_env("cbt_pages").and_then(pool_of), AdminClient::connect(), AdminClient::connect()) else {
        return c.fail("rows: no server".to_string());
    };
    let (mut server, mut other) = (Server(a), Server(b));
    let ready = server.run("INSERT INTO cbt_pages.feedback (id, day, body, score, code) SELECT ('e3e3e3e3e3e3e3e3e3e3e3e3e3e3' || lpad(to_hex(i), 4, '0'))::uuid, \
        date '2026-01-01' + i, 'text ' || i, i, 'c' || i FROM generate_series(1, 300) i WHERE i <> 13");
    c.ok(ready, "rows: fixture");
    changes(&pool, &mut server, c);
    refusals(&pool, &mut server, c);
    due(&pool, &mut server, c);
    renewed(&pool, &mut server, c);
    relations(&pool, &mut server, c);
    iso_days(&pool, &mut server, &mut other, c);
    others(&pool, &mut server, &mut other, c);
    outcomes(&mut server, c);
}

fn changes(pool: &PgPool, server: &mut Server, c: &mut Checks) {
    let (one, two, three) = (key(1), key(2), key(3));
    let clear: [Field; 3] = [("body", R(P::Varchar), V::Varchar("Zoë 😀 '\"; --")), ("score", N(P::Int4), V::Null), ("doc", N(P::Jsonb), V::Jsonb("{\"a\":1}"))];
    let was: [Field; 2] = [("body", R(P::Varchar), V::Varchar("text 2")), ("doc", N(P::Jsonb), V::Null)];
    let r = commit(pool, &[
        RowChange::Update { key: LookupKey::Uuid(&three), set: &clear, only_if: &[], at_most: None },
        RowChange::Delete { key: LookupKey::Uuid(&one), only_if: &[], at_most: None },
        RowChange::Update { key: LookupKey::Uuid(&two), set: &clear[..1], only_if: &was, at_most: None },
    ]);
    c.ok(r.is_ok() && server.body(&one).is_empty() && server.body(&two) == "Zoë 😀 '\"; --/2" && server.body(&three) == "Zoë 😀 '\"; --/{\"a\": 1}"
        && server.text("SELECT count(*) FROM cbt_pages.feedback") == "298", &format!("rows: two updates and a delete: {}", show(&r)));
    // By a text key, through a backend without a pool.
    let r = PgConfig::from_env("cbt_pages").map(|x| PgBackend::new(x).map_err(AppendError::from)
        .and_then(|pg| pg.guard_append()?.commit_rows("feedback", "code", &[RowChange::Update { key: LookupKey::Text("c4"), set: &clear[..1], only_if: &[], at_most: None }])));
    c.ok(matches!(r, Some(Ok(()))) && server.body(&key(4)).starts_with("Zoë"), "rows: by a text key, without a pool");
}

fn refusals(pool: &PgPool, server: &mut Server, c: &mut Checks) {
    let was = server.all();
    let good: [Field; 1] = [("body", R(P::Varchar), V::Varchar("no"))];
    let (five, six, gone, unlucky) = (key(5), key(6), key(9999), key(7));
    let first = || RowChange::Update { key: LookupKey::Uuid(&five), set: &good, only_if: &[], at_most: None };
    let long = "x".repeat(201);
    let sets: Vec<(&str, [Field; 1], &str)> = vec![
        ("a column of another type", [("score", N(P::Text), V::Text("1"))], "corrupt"),
        ("a narrower type, which the server would convert", [("score", N(P::Int2), V::Int2(1))], "corrupt"),
        ("a bigint for an integer", [("score", N(P::Int8), V::Int8(2147483648))], "corrupt"),
        ("text for varchar", [("body", R(P::Text), V::Text("a"))], "corrupt"),
        ("no such column", [("nothing", R(P::Text), V::Text("a"))], "corrupt"),
        ("NULL where it is not allowed", [("body", N(P::Varchar), V::Null)], "corrupt"),
        ("a refused value", [("score", N(P::Int4), V::Int4(13))], "constraint"),
        ("a value that another row has", [("code", R(P::Text), V::Text("c8"))], "constraint"),
        ("a text that is too long", [("body", R(P::Varchar), V::Varchar(&long))], "corrupt"),
        ("NULL for a required column", [("body", R(P::Varchar), V::Null)], "misuse"),
        ("the key", [("id", R(P::Uuid), V::Uuid(&gone))], "misuse"),
    ];
    for (what, set, want) in &sets {
        let r = commit(pool, &[first(), RowChange::Update { key: LookupKey::Uuid(&six), set, only_if: &[], at_most: None }]);
        c.ok(show(&r).contains(want) && server.all() == was, &format!("rows: refused: {}: {}", what, show(&r)));
    }
    let stale: [Field; 1] = [("body", R(P::Varchar), V::Varchar("text 5"))];
    let null: [Field; 1] = [("score", N(P::Int4), V::Null)];
    let wrong_type: [Field; 1] = [("score", N(P::Int8), V::Int8(6))];
    for (what, change, want) in [
        ("a missing row", RowChange::Delete { key: LookupKey::Uuid(&gone), only_if: &[], at_most: None }, "conflict"),
        ("an update of a missing row", RowChange::Update { key: LookupKey::Uuid(&gone), set: &good, only_if: &[], at_most: None }, "conflict"),
        ("another value than expected", RowChange::Delete { key: LookupKey::Uuid(&six), only_if: &stale, at_most: None }, "conflict"),
        ("a value where NULL was expected", RowChange::Delete { key: LookupKey::Uuid(&six), only_if: &null, at_most: None }, "conflict"),
        ("a wider type in the comparison", RowChange::Delete { key: LookupKey::Uuid(&six), only_if: &wrong_type, at_most: None }, "corrupt"),
        ("the same row twice", RowChange::Delete { key: LookupKey::Uuid(&five), only_if: &[], at_most: None }, "misuse"),
        ("nothing to write", RowChange::Update { key: LookupKey::Uuid(&six), set: &[], only_if: &[], at_most: None }, "misuse"),
    ] {
        let r = commit(pool, &[first(), change]);
        c.ok(show(&r).contains(want) && server.all() == was, &format!("rows: refused: {}: {}", what, show(&r)));
    }
    let keys: Vec<Key> = (20..85).map(key).collect();
    let deletes = |n: usize| -> Vec<RowChange> { keys[..n].iter().map(|k| RowChange::Delete { key: LookupKey::Uuid(k), only_if: &[], at_most: None }).collect() };
    c.ok(show(&commit(pool, &deletes(65))) == "misuse" && show(&commit(pool, &[])) == "misuse" && server.all() == was, "rows: refused: none, and more than 64");
    // More than 8 MiB of values is refused before anything is sent.
    let big = "x".repeat(1 << 20);
    let set: [Field; 1] = [("code", R(P::Text), V::Text(&big))];
    let mut too_much: Vec<RowChange> = keys[..8].iter().map(|k| RowChange::Update { key: LookupKey::Uuid(k), set: &set, only_if: &[], at_most: None }).collect();
    c.ok(show(&commit(pool, &too_much)) == "misuse" && server.all() == was, "rows: refused: too many bytes");
    // The eighth row exhausts the budget. Do not even prepare the invalid ninth row.
    too_much.push(RowChange::Update { key: LookupKey::Uuid(&six), set: &[], only_if: &[], at_most: None });
    let refused = commit(pool, &too_much);
    c.ok(matches!(refused, Err(AppendError::Database(DbError::Misuse(reason))) if reason == "row changes exceed MAX_ROW_CHANGE_BYTES")
        && server.all() == was, "rows: stop preparing at the first over-budget value");
    // The reference is checked at COMMIT.
    let held = server.run(&format!("INSERT INTO cbt_pages.feedback_child VALUES ('{}')", hex(&unlucky)));
    let delete = [RowChange::Delete { key: LookupKey::Uuid(&unlucky), only_if: &[], at_most: None }];
    let plain = commit(pool, &delete);
    c.ok(held && matches!(plain, Err(AppendError::Database(DbError::Constraint { .. }))) && server.all() == was,
        &format!("rows: refused at COMMIT: {}", show(&plain)));
    c.ok(commit(pool, &deletes(64)).is_ok() && server.text("SELECT count(*) FROM cbt_pages.feedback") == "234" && pool.stats().active_write == 0, "rows: 64 at once, after every refusal");
}

/// The daily purge that asked for this: empty the text of old rows, page by page.
fn due(pool: &PgPool, server: &mut Server, c: &mut Checks) {
    let gone = pool.stats().discards;
    let empty: [Field; 1] = [("body", R(P::Varchar), V::Varchar(""))];
    let day = server.text("SELECT date '2026-01-01' + 250 - date '2000-01-01'").parse().unwrap_or(0);
    let unless = || Some(("body", R(P::Varchar), V::Varchar("")));
    let expected = server.text("SELECT count(*) FROM cbt_pages.feedback WHERE day <= date '2026-01-01' + 250");
    let (mut pages, mut total) = (Vec::new(), 0);
    loop {
        let keys = match pool.due_keys("feedback", &DueKeys { key: "id", column: "day", at_most: Bound::Date(day), unless: unless(), after: None, limit: 64 }) {
            Ok(k) => k,
            Err(e) => return c.fail(format!("rows: due: {}", db_query::describe(&e))),
        };
        if keys.is_empty() || pages.len() > 9 { break; }
        let changes: Vec<RowChange> = keys.iter().map(|k| RowChange::Update { key: LookupKey::Uuid(k), set: &empty, only_if: &[], at_most: Some(("day", Bound::Date(day))) }).collect();
        if commit(pool, &changes).is_err() { break; }
        pages.push(keys.len());
        total += keys.len();
    }
    let left = server.text("SELECT concat_ws('/', count(*) FILTER (WHERE body = '' AND day <= date '2026-01-01' + 250), count(*) FILTER (WHERE body = '' AND day > date '2026-01-01' + 250), \
        count(*) FILTER (WHERE body <> '' AND day <= date '2026-01-01' + 250)) FROM cbt_pages.feedback");
    c.ok(pages.len() == 3 && total.to_string() == expected && left == format!("{}/0/0", expected), &format!("rows: purge of {} rows in {:?}: {}", expected, pages, left));
    // Pages by the last key, without a comparison: every key once, in order.
    let (mut seen, mut last): (Vec<Key>, Option<Key>) = (Vec::new(), None);
    while let Ok(keys) = pool.due_keys("feedback", &DueKeys { key: "id", column: "day", at_most: Bound::Date(day), unless: None, after: last.as_ref(), limit: 50 }) {
        if keys.is_empty() { break; }
        last = keys.last().copied();
        seen.extend(keys);
    }
    c.ok(seen.len().to_string() == expected && seen.windows(2).all(|p| p[0] < p[1]), "rows: pages by key");
    let direct = PgConfig::from_env("cbt_pages").and_then(|x| PgBackend::new(x).ok());
    let first = |at_most, column, limit| direct.as_ref().map(|pg| pg.due_keys("feedback", &DueKeys { key: "id", column, at_most, unless: None, after: None, limit }).map(|k| k.len()).map_err(|e| db_query::describe(&e)));
    c.ok(first(Bound::Date(0), "day", 9) == Some(Ok(0)) && first(Bound::TimestampTz(700_000_000_000_000), "at", 9) == Some(Ok(9)) && first(Bound::TimestampTz(0), "at", 9) == Some(Ok(0)), "rows: due by date and time");
    for (what, r) in [("a date for a time", first(Bound::Date(9000), "at", 9)), ("bigint for integer", first(Bound::Int8(9), "score", 9)), ("no limit", first(Bound::Date(0), "day", 0)),
        ("limit 65", first(Bound::Date(0), "day", 65)), ("infinity", first(Bound::Date(i32::MAX), "day", 1)), ("minus infinity", first(Bound::TimestampTz(i64::MIN), "at", 1))] {
        c.ok(matches!(&r, Some(Err(e)) if e.contains(if what.contains(" for ") { "incompatible relation" } else { "misuse" })), &format!("rows: due refused: {}: {:?}", what, r));
    }
    c.ok(pool.stats().active_read == 0 && pool.stats().idle_read == 1 && pool.stats().discards == gone
        && server.text("SELECT count(*) FROM pg_stat_activity WHERE application_name = 'cascabel-db' AND state LIKE 'idle in%'") == "0", "rows: readers returned, in no transaction");
}

/// The day as varchar and a long text: count first, then purge while another writer adds rows.
fn iso_days(pool: &PgPool, server: &mut Server, other: &mut Server, c: &mut Checks) {
    let ready = server.run("INSERT INTO cbt_pages.reports SELECT md5('report' || n)::uuid, to_char(date '2025-12-01' + n % 60, 'YYYY-MM-DD'), 'bug', \
        CASE WHEN n % 7 = 0 THEN '' WHEN n = 1 THEN repeat('long ', 40000) ELSE 'text ' || n END FROM generate_series(1, 300) n");
    let rest = "SELECT md5(string_agg(concat_ws('/', aggregate_id, submitted_day, kind, CASE WHEN submitted_day <= '2025-12-31' THEN '' ELSE free_text END), ',' ORDER BY aggregate_id)) FROM cbt_pages.reports";
    let due = "SELECT count(*) FROM cbt_pages.reports WHERE submitted_day <= '2025-12-31' AND free_text <> ''";
    let (kept, expected) = (server.text(rest), server.text(due));
    let cutoff = Bound::IsoDay(*b"2025-12-31");
    let page = |at_most, column, after: Option<&Key>| pool.due_keys("reports", &DueKeys { key: "aggregate_id", column, at_most, unless: Some(("free_text", R(P::Text), V::Text(""))), after, limit: 64 });
    // A dry run: the pages by key, writing nothing.
    let (mut found, mut last): (usize, Option<Key>) = (0, None);
    while let Ok(keys) = page(cutoff, "submitted_day", last.as_ref()) {
        if keys.is_empty() { break; }
        found += keys.len();
        last = keys.last().copied();
    }
    c.ok(ready && found > 128 && found.to_string() == expected && server.text(due) == expected, &format!("rows: text days: {} due, {} counted", expected, found));
    let empty: [Field; 1] = [("free_text", R(P::Text), V::Text(""))];
    let commit = |changes: &[RowChange]| -> Result<(), AppendError> { pool.guard_append()?.commit_rows("reports", "aggregate_id", changes) };
    let purge = |k: &Key, day| commit(&[RowChange::Update { key: LookupKey::Uuid(k), set: &empty, only_if: &[], at_most: Some(("submitted_day", day)) }]);
    // Another writer has added a report and not committed yet: neither waits for the other.
    let open = other.run("BEGIN") && other.run("INSERT INTO cbt_pages.reports VALUES (md5('filed')::uuid, '2026-02-01', 'bug', 'new')");
    let start = Instant::now();
    let mut changed = 0;
    for _ in 0..9 {
        let Ok(keys) = page(cutoff, "submitted_day", None) else { break };
        if keys.is_empty() { break; }
        let all: Vec<RowChange> = keys.iter().map(|k| RowChange::Update { key: LookupKey::Uuid(k), set: &empty, only_if: &[], at_most: Some(("submitted_day", cutoff)) }).collect();
        if commit(&all).is_err() { break; }
        changed += all.len();
    }
    let took = start.elapsed();
    c.ok(open && changed == found && server.text(due) == "0" && server.text(rest) == kept && took < Duration::from_secs(2), &format!("rows: text days: {} emptied in {:?}", changed, took));
    c.ok(other.run("COMMIT") && server.text("SELECT free_text FROM cbt_pages.reports WHERE aggregate_id = md5('filed')::uuid") == "new", "rows: text days: a report filed meanwhile stays");
    let (day, k) = (key(700), "UPDATE cbt_pages.reports SET aggregate_id = '");
    let one = server.run(&format!("{}{}', free_text = 'x' WHERE aggregate_id = md5('filed')::uuid", k, hex(&day)));
    c.ok(one && matches!(purge(&day, Bound::IsoDay(*b"2026-01-31")), Err(AppendError::Conflict)) && purge(&day, Bound::IsoDay(*b"2026-02-01")).is_ok(), "rows: text days: the day itself is due, the day before is not");
    for bad in [b"2026-13-01", b"2026-00-01", b"2026-01-32", b"2026-01-00", b"2026/01/01", b"20260-1-01", b"2026-1 -01", b"+026-01-01", b"2026-01-0\xff", b"2026-01-0\0"] {
        let r = purge(&day, Bound::IsoDay(*bad));
        c.ok(matches!(r, Err(AppendError::Database(DbError::Misuse(_)))) && matches!(page(Bound::IsoDay(*bad), "submitted_day", None), Err(DbError::Misuse(_))), &format!("rows: not a day: {:?}: {}", String::from_utf8_lossy(bad), show(&r)));
    }
    let wrong = |r: Result<Vec<Key>, DbError>| matches!(r, Err(DbError::Corrupt(_)));
    c.ok(wrong(page(Bound::Date(9000), "submitted_day", None)) && wrong(page(cutoff, "free_text", None))
        && wrong(pool.due_keys("feedback", &DueKeys { key: "id", column: "day", at_most: cutoff, unless: None, after: None, limit: 9 })), "rows: a date for text, a text day for text or date: refused");
}

/// A row that was due when it was read, and is not any more.
fn renewed(pool: &PgPool, server: &mut Server, c: &mut Checks) {
    let (old, new) = (key(290), key(291));
    let ready = server.run(&format!("UPDATE cbt_pages.feedback SET day = date '2000-01-01' + CASE id WHEN '{}' THEN 100 ELSE 101 END, at = '2000-01-01 00:00:01', score = NULL WHERE id IN ('{0}', '{}')", hex(&old), hex(&new)));
    let was = server.all();
    let run = |most: (&'static str, Bound), both: bool| {
        let one = |k| RowChange::Delete { key: LookupKey::Uuid(k), only_if: &[], at_most: Some(most) };
        let changes = if both { vec![one(&old), one(&new)] } else { vec![one(&old)] };
        show(&commit(pool, &changes))
    };
    for (what, most, both, want) in [("one day over", ("day", Bound::Date(100)), true, "conflict"), ("one microsecond over", ("at", Bound::TimestampTz(999_999)), false, "conflict"),
        ("NULL", ("code", Bound::Int8(9)), false, "corrupt"), ("infinity", ("day", Bound::Date(i32::MAX)), false, "misuse")] {
        let r = run(most, both);
        c.ok(ready && r.contains(want) && server.all() == was, &format!("rows: still due: {}: {}", what, r));
    }
    c.ok(run(("day", Bound::Date(101)), true) == "done" && server.body(&old).is_empty() && server.body(&new).is_empty(), "rows: still due: both deleted");
}

/// Relations that a call must not touch: what is found or stored would not be what the caller said.
fn relations(pool: &PgPool, server: &mut Server, c: &mut Checks) {
    let k = key(500);
    let ready = server.run(&format!("SELECT cbt_pages.fill_rows('{}')", hex(&k)));
    let set: [Field; 1] = [("body", R(P::Varchar), V::Varchar(""))];
    let page = |table: &str| pool.due_keys(table, &DueKeys { key: "id", column: "day", at_most: Bound::Date(9000), unless: Some(("body", R(P::Varchar), V::Varchar(""))), after: None, limit: 9 });
    let write = |table: &str, key: LookupKey, key_name: &str, set: &[Field], only_if: &[Field]|
        pool.guard_append().map_err(AppendError::from).and_then(|g| g.commit_rows(table, key_name, &[RowChange::Update { key, set, only_if, at_most: None }]));
    c.ok(ready && page("rows_plain").is_ok_and(|p| p == [k]) && write("rows_plain", LookupKey::Uuid(&k), "id", &set, &[]).is_ok() && page("rows_plain").is_ok_and(|p| p.is_empty()), "rows: a plain table for comparison");
    // A generated key could follow the first update from "a" to "z", making
    // a second update hit the same row even though "z" was originally absent.
    let generated = [
        RowChange::Update { key: LookupKey::Text("a"), set: &[("body", R(P::Text), V::Text("z"))], only_if: &[], at_most: None },
        RowChange::Update { key: LookupKey::Text("z"), set: &[("body", R(P::Text), V::Text("zz"))], only_if: &[], at_most: None },
    ];
    let result = pool.guard_append().map_err(AppendError::from)
        .and_then(|g| g.commit_rows("rows_generated", "id", &generated));
    c.ok(matches!(result, Err(AppendError::Database(DbError::Corrupt(_))))
        && server.text("SELECT body FROM cbt_pages.rows_generated") == "a",
        "rows: refuse a generated key before an update can change it");
    for table in ["rows_parted", "rows_unparted", "rows_parent", "rows_view", "rows_twice", "rows_partial_key", "rows_pair_key", "rows_deferred_key", "rows_null_key", "rows_ruled", "rows_nothing"] {
        let (read, wrote) = (page(table), write(table, LookupKey::Uuid(&k), "id", &set, &[]));
        let want = if table == "rows_nothing" { "42P01" } else { "incompatible relation" };
        c.ok(matches!(&read, Err(e) if db_query::describe(e).contains(want)) && show(&wrote).contains(want), &format!("rows: refused table: {}: {:?} {}", table, read.map(|k| k.len()).map_err(|e| db_query::describe(&e)), show(&wrote)));
    }
    let was = server.text("SELECT (SELECT t::text FROM cbt_pages.rows_typed t)");
    let (long, exact, short): ([Field; 1], [Field; 1], [Field; 1]) = ([("four", R(P::Varchar), V::Varchar("abcd "))], [("four", R(P::Varchar), V::Varchar("zoë😀"))], [("four", R(P::Varchar), V::Varchar("ab"))]);
    let (second, domain, enumerated): ([Field; 1], [Field; 1], [Field; 1]) = ([("second", R(P::TimestampTz), V::TimestampTz(1_500_000))], [("domained", R(P::Varchar), V::Varchar("ab"))], [("mood", R(P::Text), V::Text("ok"))]);
    let nocase: [Field; 1] = [("folded", R(P::Text), V::Text("HELLO"))];
    for (what, set, only) in [("spaces that would be cut", &long[..], &[][..]), ("a time that would be rounded", &second[..], &[]), ("a domain", &domain[..], &[]), ("an enum", &enumerated[..], &[]),
        ("a comparison with a longer text", &short[..], &long[..]), ("a comparison that ignores case", &short[..], &nocase[..])] {
        let r = write("rows_typed", LookupKey::Uuid(&k), "id", set, only);
        c.ok(show(&r).contains("corrupt") && server.text("SELECT (SELECT t::text FROM cbt_pages.rows_typed t)") == was, &format!("rows: refused: {}: {}", what, show(&r)));
    }
    let folded = write("rows_typed", LookupKey::Text("HELLO"), "folded", &short, &[]);
    c.ok(show(&folded).contains("corrupt"), &format!("rows: refused: a key that ignores case: {}", show(&folded)));
    let r = write("rows_typed", LookupKey::Uuid(&k), "id", &exact, &[]);
    c.ok(r.is_ok() && server.text("SELECT four FROM cbt_pages.rows_typed") == "zoë😀" && pool.stats().active_write == 0, &format!("rows: four characters fit: {}", show(&r)));
}

/// Another writer has the row: wait, then decide on what it left.
fn others(pool: &PgPool, server: &mut Server, other: &mut Server, c: &mut Checks) {
    let k = key(260);
    let run = move || {
        let was: [Field; 1] = [("body", R(P::Varchar), V::Varchar("text 260"))];
        let set: [Field; 1] = [("body", R(P::Varchar), V::Varchar("mine"))];
        PgConfig::from_env("cbt_pages").and_then(pool_of).map(|p| show(&commit(&p, &[RowChange::Update { key: LookupKey::Uuid(&k), set: &set, only_if: &was, at_most: None }])))
    };
    for (what, change, want, left) in [("changes it back", "body = body", "done", "mine"), ("changes the value", "body = 'theirs'", "conflict", "theirs")] {
        let ready = server.run(&format!("UPDATE cbt_pages.feedback SET body = 'text 260' WHERE id = '{}'", hex(&k)))
            && other.run("BEGIN") && other.run(&format!("UPDATE cbt_pages.feedback SET {} WHERE id = '{}'", change, hex(&k)));
        let mine = std::thread::spawn(run);
        let mut waited = false;
        for _ in 0..1000 {
            waited = server.text("SELECT count(*) FROM pg_stat_activity WHERE application_name = 'cascabel-db' AND wait_event_type = 'Lock'") == "1";
            if waited { break; }
            std::thread::sleep(Duration::from_millis(2));
        }
        let ended = other.run("COMMIT");
        let r = mine.join().ok().flatten().unwrap_or_default();
        c.ok(ready && waited && ended && r == want && server.body(&k).starts_with(left), &format!("rows: another writer {}: {}", what, r));
    }
    // The lower key is taken: the call waits there, and has not locked the higher one before.
    let (low, high) = (key(272), key(273));
    let held = other.run("BEGIN") && other.run(&format!("SELECT 1 FROM cbt_pages.feedback WHERE id = '{}' FOR UPDATE", hex(&low)));
    let mine = std::thread::spawn(move || {
        let set: [Field; 1] = [("doc", N(P::Jsonb), V::Jsonb("3"))];
        PgConfig::from_env("cbt_pages").and_then(pool_of).is_some_and(|p| commit(&p, &[RowChange::Update { key: LookupKey::Uuid(&high), set: &set, only_if: &[], at_most: None },
            RowChange::Update { key: LookupKey::Uuid(&low), set: &set, only_if: &[], at_most: None }]).is_ok())
    });
    let mut waited = false;
    for _ in 0..1000 {
        waited = server.text("SELECT count(*) FROM pg_stat_activity WHERE application_name = 'cascabel-db' AND wait_event_type = 'Lock'") == "1";
        if waited { break; }
        std::thread::sleep(Duration::from_millis(2));
    }
    let free = server.run(&format!("SELECT 1 FROM cbt_pages.feedback WHERE id = '{}' FOR UPDATE NOWAIT", hex(&high)));
    c.ok(held && waited && free && other.run("COMMIT") && mine.join().unwrap_or(false), "rows: locked in key order, whatever order the caller gave");
    // Two callers with the same rows in opposite order: locks are taken in key order, so no deadlock.
    let (a, b) = (key(270), key(271));
    let threads: Vec<_> = [[a, b], [b, a]].into_iter().map(|pair| std::thread::spawn(move || {
        let Some(p) = PgConfig::from_env("cbt_pages").and_then(pool_of) else { return false };
        let set: [Field; 1] = [("doc", N(P::Jsonb), V::Jsonb("2"))];
        (0..100).all(|_| commit(&p, &[RowChange::Update { key: LookupKey::Uuid(&pair[0]), set: &set, only_if: &[], at_most: None }, RowChange::Update { key: LookupKey::Uuid(&pair[1]), set: &set, only_if: &[], at_most: None }]).is_ok())
    })).collect();
    c.ok(threads.into_iter().all(|t| t.join().unwrap_or(false)) && pool.stats().active_write == 0, "rows: opposite order, no deadlock");
}

fn outcomes(server: &mut Server, c: &mut Checks) {
    let Some((proxy, pool)) = Proxy::start().and_then(|p| { let pool = p.pool("cbt_pages")?; Some((p, pool)) }) else { return c.fail("rows: no proxy".to_string()) };
    let k = key(280);
    let run = |from: &str, to: &str| {
        let (was, set): ([Field; 1], [Field; 1]) = ([("body", R(P::Varchar), V::Varchar(from))], [("body", R(P::Varchar), V::Varchar(to))]);
        pool.guard_append().map_err(AppendError::from).and_then(|g| g.commit_rows("feedback", "id", &[RowChange::Update { key: LookupKey::Uuid(&k), set: &set, only_if: &was, at_most: None }]))
    };
    for (cut, commits, left) in [(Cut::LoseReply("UPDATE ONLY"), 0, "text 280"), (Cut::Before("COMMIT\0"), 1, "text 280"), (Cut::LoseReply("COMMIT\0"), 2, "new")] {
        proxy.cut(cut);
        let r = run("text 280", "new");
        let right = matches!(r, Err(AppendError::Database(DbError::Io(_))));
        c.ok(proxy.done() && right && proxy.commits() == commits && server.body(&k).starts_with(left), &format!("rows: session lost, {} COMMIT sent so far, row is {}", commits, left));
    }
    c.ok(matches!(run("text 280", "new"), Err(AppendError::Conflict)) && matches!(run("new", "newer"), Ok(())) && proxy.commits() == 3, "rows: the expected value decides a repeat");
}
