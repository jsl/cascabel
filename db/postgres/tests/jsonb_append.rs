//! `NativeValue::JsonbAppend`: a stored JSONB array grows inside a versioned update.
//! The offline part checks the size decisions. The fixture runs with `--page-fixture` against the
//! disposable PostgreSQL of scripts/check-pages.sh, and compares with a full rewrite of the value.

use std::sync::{Arc, Barrier};
use std::time::{Duration, Instant};

use db_postgres::{AppendError, Column, Column::Nullable as N, Column::Required as R, CompanionAppend, JsonbAppend, NativeValue as V,
    PageType as P, PgConfig, PgPool, PooledCommitOutcome, VersionedRelation, JSONB_APPEND_LIMIT, MAX_JSONB_ARRAY_BYTES};
use db_postgres_wire::{append_allowed, append_fit, both_fit, AppendFit};
use db_query::DbError;
use db_sqlite::conformance::Checks;

use crate::commit_proxy::{pool_of, Cut, Proxy};
use crate::pool_checks::AdminClient;

const NS: &str = "grow:";
const SCHEMA: &str = "cbt_pages";
const LOG: [(&str, Column); 3] = [("owner_id", R(P::Uuid)), ("revision", R(P::Int4)), ("data", R(P::Jsonb))];
const ROW: [(&str, Column); 5] = [("owner_id", R(P::Uuid)), ("revision", R(P::Int4)), ("moves", N(P::Jsonb)), ("note", R(P::Jsonb)), ("label", R(P::Text))];

type Key = [u8; 16];

fn key(n: u16) -> Key {
    let mut k = [0xD1; 16];
    k[14..].copy_from_slice(&n.to_be_bytes());
    k
}

fn hex(k: &Key) -> String {
    k.iter().map(|b| format!("{:02x}", b)).collect()
}

fn log() -> VersionedRelation<'static> {
    VersionedRelation { table: "journal", fields: &LOG }
}

fn grown(table: &str) -> VersionedRelation<'_> {
    VersionedRelation { table, fields: &ROW }
}

pub fn offline_checks(c: &mut Checks) {
    // Every small input, and the ends of the range, against the same rules in wider arithmetic.
    let ends = [0u64, 1, 2, 3, 4, u64::MAX / 2, u64::MAX - 2, u64::MAX - 1, u64::MAX];
    let mut bad = Vec::new();
    for before in ends { for added in ends { for max in ends {
        let room = added > 0 && u128::from(before) + u128::from(added) <= u128::from(max);
        if append_allowed(before, added, max) != room { bad.push(format!("allowed {} {} {}", before, added, max)); }
        for after in ends { for (bytes, most) in [(0, 0), (1, 0), (5, 5), (6, 5), (u64::MAX, u64::MAX), (u64::MAX, u64::MAX - 1)] {
            let want = if u128::from(after) != u128::from(before) + u128::from(added) { AppendFit::LengthMismatch }
                else if after <= max && bytes <= most { AppendFit::Fits } else { AppendFit::OverLimit };
            if append_fit(before, added, after, bytes, max, most) != want { bad.push(format!("fit {} {} {} {} {} {}", before, added, after, bytes, max, most)); }
        } }
    } } }
    c.ok(bad.is_empty(), &format!("grow: size decisions {:?}", bad.first()));
    use AppendFit::{Fits, LengthMismatch as Wrong, OverLimit as Over};
    c.ok([(Fits, Fits, Fits), (Fits, Over, Over), (Over, Fits, Over), (Over, Over, Over), (Fits, Wrong, Wrong), (Wrong, Fits, Wrong),
        (Over, Wrong, Wrong), (Wrong, Over, Wrong), (Wrong, Wrong, Wrong)].iter().all(|(a, b, both)| both_fit(*a, *b) == *both), "grow: the decision for two arrays");
    c.ok(MAX_JSONB_ARRAY_BYTES == 16_777_216, "grow: the largest limit is 16 MiB");
    use db_postgres_wire::page::project_append_sql as sql;
    let names: Vec<String> = ["id", "v", "a", "n"].iter().map(|s| s.to_string()).collect();
    c.ok(sql("s", "t", &names, &[3], &[]).is_some() && sql("s", "t", &names, &[], &[3]).is_some(), "grow: a statement for a field of the row");
    for at in [&[0][..], &[1], &[4], &[3, 4], &[3, 3], &[usize::MAX]] {
        c.ok(sql("s", "t", &names, at, &[]).is_none(), &format!("grow: no statement for the fields {:?}: the key, the version, missing or twice", at));
    }
    let quoted: Vec<String> = ["id", "v", "a\"b", "n"].iter().map(|s| s.to_string()).collect();
    c.ok(sql("s", "t", &quoted, &[3], &[]).is_none(), "grow: no statement with an invalid name");
    let names: Vec<String> = ["id", "v", "a", "n", "b", "c", "d", "e"].iter().map(|s| s.to_string()).collect();
    c.ok(sql("s", "t", &names, &[4, 2], &[]).is_none() && sql("s", "t", &names, &[2, 3, 4, 5, 6], &[]).is_none() && sql("s", "t", &names, &[3, 4, 5, 7], &[]).is_some(),
        "grow: in the order of the row, at most four");
    c.ok(sql("s", "t", &names[..4], &[2], &[]).as_deref() == Some("UPDATE ONLY \"s\".\"t\" SET \"v\" = $2, \"a\" = pg_catalog.jsonb_concat(\"a\", $3), \"n\" = $4 \
WHERE \"id\" = $1 AND \"v\" = $5 AND pg_catalog.jsonb_typeof(\"a\") = 'array' AND CASE WHEN pg_catalog.jsonb_typeof($3) = 'array' \
THEN pg_catalog.jsonb_array_length($3) = $6 ELSE false END RETURNING pg_catalog.jsonb_array_length(\"a\")::bigint, \
pg_catalog.octet_length(pg_catalog.convert_to(\"a\"::text, 'UTF8'))::bigint"), "grow: the statement");
    c.ok(sql("s", "t", &names[..5], &[2, 4], &[]).as_deref() == Some("UPDATE ONLY \"s\".\"t\" SET \"v\" = $2, \"a\" = pg_catalog.jsonb_concat(\"a\", $3), \"n\" = $4, \
\"b\" = pg_catalog.jsonb_concat(\"b\", $5) WHERE \"id\" = $1 AND \"v\" = $6 AND pg_catalog.jsonb_typeof(\"a\") = 'array' \
AND CASE WHEN pg_catalog.jsonb_typeof($3) = 'array' THEN pg_catalog.jsonb_array_length($3) = $7 ELSE false END \
AND pg_catalog.jsonb_typeof(\"b\") = 'array' AND CASE WHEN pg_catalog.jsonb_typeof($5) = 'array' THEN pg_catalog.jsonb_array_length($5) = $8 ELSE false END \
RETURNING pg_catalog.jsonb_array_length(\"a\")::bigint, pg_catalog.octet_length(pg_catalog.convert_to(\"a\"::text, 'UTF8'))::bigint, \
pg_catalog.jsonb_array_length(\"b\")::bigint, pg_catalog.octet_length(pg_catalog.convert_to(\"b\"::text, 'UTF8'))::bigint"), "grow: the statement for two arrays");
    c.ok(sql("s", "t", &names[..4], &[], &[2]).as_deref() == Some("UPDATE ONLY \"s\".\"t\" SET \"v\" = $2, \"n\" = $4 WHERE \"id\" = $1 AND \"v\" = $5")
        && sql("s", "t", &names, &[2], &[1]).is_none() && sql("s", "t", &names, &[2], &[2]).is_none(), "grow: the statement that keeps a field");
}

#[derive(Debug, PartialEq, Clone)]
enum Got {
    Done,
    Conflict,
    Mismatch,
    Limit,
    Misuse,
    Constraint,
    /// The server refused the statement for another reason, or the session was lost.
    Server(String),
    Unknown,
}

fn failed(e: DbError) -> Got {
    match e {
        DbError::Rule(name) if name == JSONB_APPEND_LIMIT => Got::Limit,
        DbError::Misuse(_) => Got::Misuse,
        DbError::Constraint { .. } => Got::Constraint,
        e => Got::Server(db_query::describe(&e)),
    }
}

fn answer(r: Result<(), AppendError>) -> Got {
    match r {
        Ok(()) => Got::Done,
        Err(AppendError::Conflict) => Got::Conflict,
        Err(AppendError::ProjectionMismatch) => Got::Mismatch,
        Err(AppendError::Database(e)) => failed(e),
    }
}

fn append(array: &str, added: u32, before: u32) -> JsonbAppend<'_> {
    JsonbAppend { array, added, before, max_items: 100_000, max_bytes: MAX_JSONB_ARRAY_BYTES }
}

/// One event at `expected + 1` and the row with `moves`, not yet committed.
fn stage(pool: &PgPool, table: &str, k: &Key, expected: i32, moves: V, note: &str) -> Result<db_postgres::PooledPendingAppend, AppendError> {
    let event = [V::Uuid(k), V::Int4(expected + 1), V::Jsonb("1")];
    let state = [V::Uuid(k), V::Int4(expected + 1), moves, V::Jsonb(note), V::Text("x")];
    pool.stage_versioned(NS, k, expected, log(), &[&event], grown(table), &state)
}

fn grow(pool: &PgPool, k: &Key, expected: i32, a: JsonbAppend) -> Got {
    answer(stage(pool, "growing", k, expected, V::JsonbAppend(a), "2").and_then(|p| Ok(p.commit()?)))
}

struct Server(AdminClient);

impl Server {
    fn text(&mut self, sql: &str) -> String {
        self.0.query_text_rows(sql).ok().and_then(|r| r.first().cloned()).unwrap_or_default()
    }

    fn run(&mut self, sql: &str) -> bool {
        self.0.exec_sql(sql).is_ok()
    }

    /// A stream at revision 1 whose stored value is the SQL expression `moves`.
    fn seed(&mut self, table: &str, k: &Key, moves: &str) -> bool {
        self.run(&format!("INSERT INTO cbt_pages.journal (owner_id, revision, data) VALUES ('{}', 1, '1')", hex(k)))
            && self.run(&format!("INSERT INTO cbt_pages.{} VALUES ('{}', 1, {}, '1', '{}')", table, hex(k), moves, hex(k)))
    }

    /// Revision of the log, revision of the row, note, and a hash of the stored array.
    fn state(&mut self, table: &str, k: &Key) -> String {
        self.text(&format!("SELECT concat_ws('/', (SELECT max(revision) FROM cbt_pages.journal WHERE owner_id = g.owner_id), revision, note, \
            coalesce(md5(moves::text), 'null'), label) FROM cbt_pages.{} g WHERE owner_id = '{}'", table, hex(k)))
    }

    fn is(&mut self, k: &Key, revision: i32, moves: &str) -> bool {
        self.text(&format!("SELECT (revision = {0} AND moves = {1} AND moves::text = ({1})::text AND (SELECT max(revision) FROM cbt_pages.journal WHERE owner_id = '{2}') = {0})::text \
            FROM cbt_pages.growing WHERE owner_id = '{2}'", revision, moves, hex(k))) == "true"
    }

    /// Wait until a session of the library satisfies `condition` on pg_stat_activity.
    fn until(&mut self, condition: &str) -> bool {
        let start = Instant::now();
        while start.elapsed() < Duration::from_secs(4) {
            if self.text(&format!("SELECT count(*) FROM pg_stat_activity WHERE application_name = 'cascabel-db' AND {}", condition)) == "1" { return true; }
            std::thread::sleep(Duration::from_millis(2));
        }
        false
    }
}

pub fn fixture(c: &mut Checks) {
    let (Some(pool), Ok(a), Ok(b)) = (PgConfig::from_env(SCHEMA).and_then(pool_of), AdminClient::connect(), AdminClient::connect()) else {
        c.fail("grow: no server".to_string());
        return;
    };
    let (mut server, mut writer) = (Server(a), Server(b));
    same_as_rewrite(&pool, &mut server, c);
    refusals(&pool, &mut server, c);
    limits(&pool, &mut server, c);
    several(&pool, &mut server, c);
    several_streams(&pool, &mut server, c);
    pair(&pool, &mut server, c);
    large(&pool, &mut server, c);
    hostile_schema(&mut server, c);
    long_match(&pool, &mut server, c);
    writers(&pool, &mut server, &mut writer, c);
    many(&mut server, c);
    at_commit(&pool, &mut server, c);
    lost(&mut server, c);
}

/// The result is byte for byte what a full rewrite of the document stores.
fn same_as_rewrite(pool: &PgPool, server: &mut Server, c: &mut Checks) {
    let k = key(1);
    let first = answer(stage(pool, "growing", &k, 0, V::Jsonb("[]"), "2").and_then(|p| Ok(p.commit()?)));
    c.ok(first == Got::Done && server.is(&k, 1, "'[]'::jsonb"), "grow: created with an empty array");
    let parts: [(&str, u32); 9] = [
        (r#"[{"seat": 1, "name": "Zoë"}]"#, 1),
        (r#"[{"name":"😀👩‍👩‍👧 \u00e9 \ud83d\ude00"},{"name":"e\u0301 مرحبا 日本"}]"#, 2),
        (r#"[{"b":1,"a":2,"b":3}]"#, 1),
        ("[1.10, 1e3, -0, 9007199254740993, 123456789012345678901234567890.5]", 5),
        (r#"[null, true, false, "", {}, []]"#, 6),
        (r#"[[1,2],[[]]]"#, 2),
        (r#"[  "quote \" back \\ slash \/ tab \t"  ]"#, 1),
        ("\n[\"'; DROP TABLE x; -- $1\"]\n", 1),
        (r#"[{"moves":[{"deep":[{"deeper":"♠"}]}]}]"#, 1),
    ];
    let (mut length, mut whole) = (0, String::new());
    for (i, (array, added)) in parts.iter().enumerate() {
        let r = grow(pool, &k, i as i32 + 1, append(array, *added, length));
        length += added;
        let inner = array.trim();
        let inner = &inner[1..inner.len() - 1];
        if !whole.is_empty() { whole.push(','); }
        whole.push_str(inner);
        let same = server.is(&k, i as i32 + 2, &format!("$j$[{}]$j$::jsonb", whole));
        c.ok(r == Got::Done && same, &format!("grow: part {} equals a full rewrite: {:?}", i, r));
    }
    c.ok(server.text(&format!("SELECT concat(note, label) FROM cbt_pages.growing WHERE owner_id = '{}'", hex(&k))) == "2x", "grow: the other fields are written too");
    // Several events in one call, and the call with a second stream: the same update.
    let rows = [[V::Uuid(&k), V::Int4(11), V::Jsonb("1")], [V::Uuid(&k), V::Int4(12), V::Jsonb("2")]];
    let state = |revision, a| [V::Uuid(&k), V::Int4(revision), V::JsonbAppend(a), V::Jsonb("2"), V::Text("x")];
    let r = answer(pool.stage_versioned(NS, &k, 10, log(), &[&rows[0], &rows[1]], grown("growing"), &state(12, append("[1,2]", 2, length)))
        .and_then(|p| Ok(p.commit()?)));
    whole.push_str(",1,2");
    c.ok(r == Got::Done && server.is(&k, 12, &format!("$j$[{}]$j$::jsonb", whole)), &format!("grow: two events, one append: {:?}", r));
    let other = key(2);
    let (event, link) = ([V::Uuid(&k), V::Int4(13), V::Jsonb("1")], [V::Uuid(&other), V::Int4(1), V::Jsonb("1")]);
    let mut then = |before| answer(pool.guard_append().map_err(AppendError::from).and_then(|g| g.stage_after(NS, &k, 12, log(), &[&event],
        grown("growing"), &state(13, append("[3]", 1, before)), CompanionAppend { key: &other, expected: 0, row: &link })).and_then(|p| Ok(p.commit()?)));
    let wrong = then(length + 1);
    let right = then(length + 2);
    whole.push_str(",3");
    c.ok(wrong == Got::Mismatch && right == Got::Done && server.is(&k, 13, &format!("$j$[{}]$j$::jsonb", whole)),
        &format!("grow: with an event on another stream: {:?} {:?}", wrong, right));
}

/// Nothing changes, and the pool goes on working.
fn refusals(pool: &PgPool, server: &mut Server, c: &mut Checks) {
    // Stored values that are not arrays. Plain concatenation would accept every one of the first five.
    for (i, stored) in ["'{\"a\": 1}'", "'null'", "'7'", "'\"text\"'", "'true'", "NULL"].iter().enumerate() {
        let k = key(100 + i as u16);
        let ready = server.seed("growing", &k, stored);
        let was = server.state("growing", &k);
        for before in [0, 1] {
            let r = grow(pool, &k, 1, append("[1]", 1, before));
            c.ok(ready && r == Got::Mismatch && server.state("growing", &k) == was, &format!("grow: stored {} refused: {:?}", stored, r));
        }
    }
    // Any stored value can be kept, SQL NULL too.
    for (i, stored) in ["'{\"a\": 1}'", "NULL"].iter().enumerate() {
        let k = key(110 + i as u16);
        let ready = server.seed("growing", &k, stored);
        let r = answer(stage(pool, "growing", &k, 1, V::KeepJsonb, "3").and_then(|p| Ok(p.commit()?)));
        let now = server.text(&format!("SELECT concat(revision, note, moves IS NOT DISTINCT FROM {}::jsonb) FROM cbt_pages.growing WHERE owner_id = '{}'", stored, hex(&k)));
        c.ok(ready && r == Got::Done && now == "23t", &format!("grow: stored {} kept: {:?} {}", stored, r, now));
    }
    let k = key(120);
    let ready = server.seed("growing", &k, "'[1, 2, 3]'");
    let was = server.state("growing", &k);
    let mut refused = |what: &str, r: Got, want: Got, c: &mut Checks| {
        let same = match (&r, &want) { (Got::Server(_), Got::Server(_)) => true, _ => r == want };
        c.ok(ready && same && server.state("growing", &k) == was, &format!("grow: refused: {}: {:?}", what, r));
    };
    let server_error = || Got::Server(String::new());
    for (what, array, added) in [("an object", "{\"a\":1}", 1), ("a number", "1", 1), ("null", "null", 1), ("a string", "\"[1]\"", 1),
        ("fewer elements than declared", "[1]", 2), ("more elements than declared", "[1,2]", 1), ("an empty array", "[]", 1), ("nested elements counted", "[[1,2]]", 2)] {
        refused(what, grow(pool, &k, 1, append(array, added, 3)), Got::Mismatch, c);
    }
    for (what, array) in [("cut off", "[1"), ("two values", "[1][2]"), ("two arrays joined", "[1],[2]"), ("trailing comma", "[1,]"), ("NUL escape", "[\"\\u0000\"]"),
        ("half a surrogate pair", "[\"\\ud83d\"]"), ("raw control character", "[\"\u{1}\"]"), ("NUL byte", "[1]\0"), ("NaN", "[NaN]"), ("a comment", "[1]--")] {
        refused(what, grow(pool, &k, 1, append(array, 1, 3)), server_error(), c);
    }
    for before in [0, 2, 4] { refused("stored length not as expected", grow(pool, &k, 1, append("[1]", 1, before)), Got::Mismatch, c); }
    refused("nothing to add", grow(pool, &k, 1, append("[]", 0, 3)), Got::Misuse, c);
    refused("no text", grow(pool, &k, 1, append("", 1, 3)), Got::Misuse, c);
    let long = format!("[\"{}\"]", "x".repeat(1048576 - 3));
    refused("an array over 1 MiB", grow(pool, &k, 1, append(&long, 1, 3)), Got::Misuse, c);
    refused("a limit over the largest", grow(pool, &k, 1, JsonbAppend { max_bytes: MAX_JSONB_ARRAY_BYTES + 1, ..append("[1]", 1, 3) }), Got::Misuse, c);
    refused("a stale revision", grow(pool, &k, 0 + 2, append("[1]", 1, 3)), Got::Conflict, c);

    // Places where an append has no meaning.
    let a = || V::JsonbAppend(append("[1]", 1, 3));
    let event = [V::Uuid(&k), V::Int4(2), V::Jsonb("1")];
    let mut whole = |rows: &[&[V]], state: &[V]| answer(pool.stage_versioned(NS, &k, 1, log(), rows, grown("growing"), state).and_then(|p| Ok(p.commit()?)));
    let kept_log = whole(&[&[V::Uuid(&k), V::Int4(2), V::KeepJsonb]], &[V::Uuid(&k), V::Int4(2), V::Jsonb("1"), V::Jsonb("1"), V::Text("x")]);
    let text = whole(&[&event], &[V::Uuid(&k), V::Int4(2), a(), V::Jsonb("1"), a()]);
    let only_text = whole(&[&event], &[V::Uuid(&k), V::Int4(2), V::Jsonb("1"), V::Jsonb("1"), a()]);
    let logged = whole(&[&[V::Uuid(&k), V::Int4(2), a()]], &[V::Uuid(&k), V::Int4(2), V::Jsonb("1"), V::Jsonb("1"), V::Text("x")]);
    for (what, r) in [("append and text append", text), ("a text field", only_text), ("a log row", logged), ("a kept log row", kept_log)] { refused(what, r, Got::Misuse, c); }
    let state = [V::Uuid(&k), V::Int4(2), a(), V::Jsonb("1"), V::Text("x")];
    let fresh = key(121);
    let row = [V::Uuid(&fresh), V::Int4(1), a(), V::Jsonb("1"), V::Text("x")];
    refused("an ordinary insert", pool.insert_native("growing", &ROW, &row).map_or_else(failed, |_| Got::Done), Got::Misuse, c);
    let keep = |k: &Key, expected| answer(stage(pool, "growing", k, expected, V::KeepJsonb, "3").and_then(|p| Ok(p.commit()?)));
    refused("a new row with a kept field", keep(&fresh, 0), Got::Misuse, c);
    let row = [V::Uuid(&fresh), V::Int4(1), V::KeepJsonb, V::Jsonb("1"), V::Text("x")];
    refused("an ordinary insert with a kept field", pool.insert_native("growing", &ROW, &row).map_or_else(failed, |_| Got::Done), Got::Misuse, c);
    refused("a new row", grow(pool, &fresh, 0, append("[1]", 1, 0)), Got::Misuse, c);
    let after = pool.stats();
    c.ok(after.active_write == 0 && grow(pool, &k, 1, append("[4]", 1, 3)) == Got::Done && server.is(&k, 2, "'[1, 2, 3, 4]'::jsonb"),
        "grow: works after every refusal");
}

fn limits(pool: &PgPool, server: &mut Server, c: &mut Checks) {
    let k = key(130);
    // The text of the result: [1, 2, "é", "\u0001"] is 21 bytes: escapes count as a reader receives them.
    let ready = server.seed("growing", &k, "'[1, 2]'");
    let was = server.state("growing", &k);
    let a = append("[\"\u{e9}\", \"\\u0001\"]", 2, 2);
    for (what, x) in [("elements", JsonbAppend { max_items: 3, ..a }), ("bytes", JsonbAppend { max_bytes: 21, ..a }), ("no bytes", JsonbAppend { max_bytes: 0, ..a }),
        ("no elements", JsonbAppend { max_items: 0, ..a }), ("count overflow", JsonbAppend { added: u32::MAX, before: u32::MAX, max_items: u32::MAX, ..a })] {
        let r = grow(pool, &k, 1, x);
        c.ok(ready && r == Got::Limit && server.state("growing", &k) == was, &format!("grow: over the limit of {}: {:?}", what, r));
    }
    let size = server.text("SELECT octet_length('[1, 2, \"\u{e9}\", \"\\u0001\"]'::jsonb::text)");
    let r = grow(pool, &k, 1, JsonbAppend { max_items: 4, max_bytes: 22, ..a });
    c.ok(size == "22" && r == Got::Done && server.is(&k, 2, "'[1, 2, \"\u{e9}\", \"\\u0001\"]'::jsonb"), &format!("grow: exactly at both limits: {} {:?}", size, r));
    let stats = pool.stats();
    c.ok(stats.active_write == 0 && stats.idle_write == 1, "grow: a refused size keeps the session");
}

const HAND: [(&str, Column); 7] = [("owner_id", R(P::Uuid)), ("revision", R(P::Int4)), ("actions", R(P::Jsonb)), ("turn", R(P::Int4)),
    ("credits", R(P::Jsonb)), ("third", R(P::Jsonb)), ("fourth", R(P::Jsonb))];

/// A row with more than one growing array: all of them in one update, or none.
fn several(pool: &PgPool, server: &mut Server, c: &mut Checks) {
    let k = key(190);
    let move_to = |fields: &[(&str, Column)], expected: i32, values: &[V]| {
        let event = [V::Uuid(&k), V::Int4(expected + 1), V::Jsonb("1")];
        answer(pool.stage_versioned(NS, &k, expected, log(), &[&event], VersionedRelation { table: "growing_hand", fields }, values).and_then(|p| Ok(p.commit()?)))
    };
    let mut now = || server.text(&format!("SELECT concat_ws('|', revision, turn, actions, credits, third, fourth, (SELECT max(revision) FROM cbt_pages.journal WHERE owner_id = '{0}')) \
        FROM cbt_pages.growing_hand WHERE owner_id = '{0}'", hex(&k)));
    let (id, a) = (|| V::Uuid(&k), |array, added, before| V::JsonbAppend(JsonbAppend { max_bytes: MAX_JSONB_ARRAY_BYTES / 4, ..append(array, added, before) }));
    let r = move_to(&HAND, 0, &[id(), V::Int4(1), V::Jsonb("[]"), V::Int4(0), V::Jsonb("[]"), V::Jsonb("[]"), V::Jsonb("[]")]);
    c.ok(r == Got::Done && now() == "1|0|[]|[]|[]|[]|1", "grow: several: created empty");
    // Different numbers of elements, as when a move also deals.
    let r = move_to(&HAND, 1, &[id(), V::Int4(2), a(r#"["m","deal"]"#, 2, 0), V::Int4(7), a(r#"[{"n":"é"}]"#, 1, 0), V::KeepJsonb, V::KeepJsonb]);
    let two = r#"2|7|["m", "deal"]|[{"n": "é"}]|[]|[]|2"#;
    c.ok(r == Got::Done && now() == two, &format!("grow: several: two arrays in one update: {:?}", r));
    // Each one is checked on its own, in both places. Nothing is written when one of them is wrong.
    let x = |array, added, before| JsonbAppend { max_bytes: MAX_JSONB_ARRAY_BYTES / 4, ..append(array, added, before) };
    for (what, first, second, want) in [
        ("stale length of the first", x("[1]", 1, 1), x("[1]", 1, 1), Got::Mismatch),
        ("stale length of the second", x("[1]", 1, 2), x("[1]", 1, 2), Got::Mismatch),
        ("lengths exchanged", x("[1]", 1, 1), x("[1]", 1, 2), Got::Mismatch),
        ("wrong count in the first", x("[1,2]", 1, 2), x("[1]", 1, 1), Got::Mismatch),
        ("wrong count in the second", x("[1]", 1, 2), x("[1,2]", 1, 1), Got::Mismatch),
        ("counts exchanged", x("[1,2]", 1, 2), x("[1]", 2, 1), Got::Mismatch),
        ("first is an object", x("{}", 1, 2), x("[1]", 1, 1), Got::Mismatch),
        ("second is an object", x("[1]", 1, 2), x("{}", 1, 1), Got::Mismatch),
        ("elements of the second", x("[1]", 1, 2), JsonbAppend { max_items: 1, ..x("[1]", 1, 1) }, Got::Limit),
        ("bytes of the first", JsonbAppend { max_bytes: 9, ..x("[1]", 1, 2) }, x("[1]", 1, 1), Got::Limit),
        ("bytes of the second", x("[1]", 1, 2), JsonbAppend { max_bytes: 9, ..x("[1]", 1, 1) }, Got::Limit),
        ("limit of the first, length of the second", JsonbAppend { max_bytes: 9, ..x("[1]", 1, 2) }, x("[1]", 1, 0), Got::Mismatch),
        ("limits over 16 MiB in all", JsonbAppend { max_bytes: MAX_JSONB_ARRAY_BYTES, ..x("[1]", 1, 2) }, JsonbAppend { max_bytes: 9, ..x("[1]", 1, 1) }, Got::Misuse),
        ("elements of the first, nothing for the second", JsonbAppend { max_items: 1, ..x("[1]", 1, 2) }, x("[]", 0, 1), Got::Misuse),
        ("nothing for the second", x("[1]", 1, 2), x("[]", 0, 1), Got::Misuse),
    ] {
        let r = move_to(&HAND, 2, &[id(), V::Int4(3), V::JsonbAppend(first), V::Int4(8), V::JsonbAppend(second), V::KeepJsonb, V::KeepJsonb]);
        c.ok(r == want && now() == two, &format!("grow: several: {}: {:?}", what, r));
    }
    // Keep both, keep one and grow the other, and replace one next to an append.
    let r = move_to(&HAND, 2, &[id(), V::Int4(3), V::KeepJsonb, V::Int4(8), V::KeepJsonb, V::KeepJsonb, V::KeepJsonb]);
    c.ok(r == Got::Done && now() == r#"3|8|["m", "deal"]|[{"n": "é"}]|[]|[]|3"#, &format!("grow: several: kept: {:?}", r));
    let r = move_to(&HAND, 3, &[id(), V::Int4(4), V::KeepJsonb, V::Int4(7), a("[2]", 1, 1), V::KeepJsonb, V::Jsonb("[0]")]);
    c.ok(r == Got::Done && now() == r#"4|7|["m", "deal"]|[{"n": "é"}, 2]|[]|[0]|4"#, &format!("grow: several: one grows, another is kept: {:?}", r));
    let r = move_to(&HAND, 4, &[id(), V::Int4(5), V::Jsonb("[]"), V::Int4(9), a("[3]", 1, 2), V::KeepJsonb, V::Jsonb("[]")]);
    c.ok(r == Got::Done && now() == r#"5|9|[]|[{"n": "é"}, 2, 3]|[]|[]|5"#, &format!("grow: several: one starts again, the other grows: {:?}", r));
    for (what, expected, turn, actions) in [("another type", 5, V::KeepJsonb, V::KeepJsonb), ("a stale version", 4, V::Int4(1), V::KeepJsonb)] {
        let r = move_to(&HAND, expected, &[id(), V::Int4(expected + 1), actions, turn, V::KeepJsonb, V::KeepJsonb, V::KeepJsonb]);
        c.ok(r == if expected == 5 { Got::Misuse } else { Got::Conflict }, &format!("grow: several: keep refused: {}: {:?}", what, r));
    }
    let r = move_to(&HAND, 5, &[id(), V::Int4(6), a("[1]", 1, 0), V::Int4(9), a("[4]", 1, 3), a("[1,2]", 2, 0), a("[1,2,3]", 3, 0)]);
    c.ok(r == Got::Done && now() == r#"6|9|[1]|[{"n": "é"}, 2, 3, 4]|[1, 2]|[1, 2, 3]|6"#, &format!("grow: several: four arrays: {:?}", r));
    let [id_field, revision, actions, turn, credits, third, fourth] = HAND;
    let five = [id_field, revision, actions, turn, credits, third, fourth, ("fifth", R(P::Jsonb))];
    let small = |array, added, before| V::JsonbAppend(JsonbAppend { max_bytes: 100, ..append(array, added, before) });
    let r = move_to(&five, 6, &[id(), V::Int4(7), small("[1]", 1, 1), V::Int4(9), small("[4]", 1, 4), small("[1]", 1, 2), small("[1]", 1, 3), small("[1]", 1, 0)]);
    c.ok(r == Got::Misuse, &format!("grow: several: a fifth is refused: {:?}", r));
    // Also if one of the five is over its limit: a wrong call is not a full list.
    let over = V::JsonbAppend(JsonbAppend { max_items: 1, max_bytes: 100, ..append("[1]", 1, 1) });
    let r = move_to(&five, 6, &[id(), V::Int4(7), over, V::Int4(9), small("[4]", 1, 4), small("[1]", 1, 2), small("[1]", 1, 3), small("[1]", 1, 0)]);
    c.ok(r == Got::Misuse, &format!("grow: several: a fifth is refused before a limit: {:?}", r));
}

/// `commit_three` writes both projections, `stage_after` the second one only. A refusal keeps nothing of either.
fn several_streams(pool: &PgPool, server: &mut Server, c: &mut Checks) {
    let (one, two, extra) = (key(200), key(201), key(202));
    let mut ready = true;
    for (k, table, owned) in [(&one, "growing_hand", "owned"), (&two, "growing_other", "owned_once")] {
        ready &= server.run(&format!("INSERT INTO cbt_pages.journal (owner_id, revision, data) VALUES ('{0}', 1, '1'); \
            INSERT INTO cbt_pages.{1} VALUES ('{0}', 1, '[0]', 0, '[0, 0]', '[]', '[]'); INSERT INTO cbt_pages.{2} VALUES ('{0}', '{0}')", hex(k), table, owned));
    }
    let mut now = || server.text(&format!("SELECT string_agg(concat_ws('|', revision, actions, credits, (SELECT max(revision) FROM cbt_pages.journal j WHERE j.owner_id = h.owner_id)), ' ' ORDER BY owner_id) \
        FROM (SELECT * FROM cbt_pages.growing_hand UNION ALL SELECT * FROM cbt_pages.growing_other) h WHERE owner_id IN ('{}', '{}')", hex(&one), hex(&two)));
    let hand = |table| VersionedRelation { table, fields: &HAND };
    let x = |array, added, before| JsonbAppend { max_bytes: 4_000_000, ..append(array, added, before) };
    for (what, second, want) in [
        ("wrong length", x("[2]", 1, 1), Got::Mismatch),
        ("over the limit", JsonbAppend { max_bytes: 8, ..x("[2]", 1, 2) }, Got::Limit),
        ("not an array", x("2", 1, 2), Got::Mismatch),
        ("kept", x("[2]", 1, 2), Got::Done),
    ] {
        for call in ["three", "after"] {
            let done = want == Got::Done;
            // The good calls run one after another, so each starts from what the last one left.
            let head: i32 = now().split('|').next().and_then(|n| n.parse().ok()).unwrap_or(1);
            let grown = head as u32 - 1;
            let was = now();
            let state = |k, credits: JsonbAppend<'static>| [V::Uuid(k), V::Int4(head + 1), V::JsonbAppend(x("[1]", 1, 1 + grown)), V::Int4(head),
                V::JsonbAppend(JsonbAppend { before: credits.before + grown, ..credits }), V::KeepJsonb, V::KeepJsonb];
            let (good, last) = (state(&one, x("[2]", 1, 2)), state(&two, second));
            let (a, b) = ([V::Uuid(&one), V::Int4(head + 1), V::Jsonb("1")], [V::Uuid(&two), V::Int4(head + 1), V::Jsonb("1")]);
            let link = [V::Uuid(&extra), V::Int4(1), V::Jsonb("1")];
            let event = |key, row| CompanionAppend { key, expected: head, row };
            let answer = answer(pool.guard_append().map_err(AppendError::from).and_then(|g| match call {
                "three" => {
                    let side = |event, state, view, table| db_postgres::ProjectedCleanup { event, projection: hand(view), state, table, owner: "stream_id", other: ("subject", R(P::Uuid)), expected_rows: 1 };
                    g.commit_three(NS, log(), side(event(&one, &a), &good, "growing_hand", "owned"), CompanionAppend { key: &extra, expected: 0, row: &link }, side(event(&two, &b), &last, "growing_other", "owned_once"))
                }
                _ => g.stage_after(NS, &two, head, log(), &[&b], hand("growing_other"), &last, event(&one, &a)).and_then(|p| Ok(p.commit()?)),
            }));
            let after = now();
            let right = if done { after.split(' ').filter(|row| row.starts_with(&format!("{}|", head + 1))).count() == if call == "three" { 2 } else { 1 } } else { after == was };
            c.ok(ready && answer == want && right, &format!("grow: {} with several arrays, last one {}: {:?} {}", call, what, answer, after));
        }
    }
}

/// `commit_pair`, with a dependent row and an event on another stream: all of it or nothing.
fn pair(pool: &PgPool, server: &mut Server, c: &mut Checks) {
    let (k, other) = (key(240), key(241));
    let ready = server.seed("growing", &k, "'[1]'");
    let mut run = |moves: V, note: V| {
        let (event, tail) = ([V::Uuid(&k), V::Int4(2), V::Jsonb("1")], [V::Uuid(&other), V::Int4(1), V::Jsonb("1")]);
        let r = answer(pool.guard_append().map_err(AppendError::from).and_then(|g| g.commit_pair(NS, &k, 1, log(), &[&event],
            grown("growing"), &[V::Uuid(&k), V::Int4(2), moves, note, V::Text("y")],
            db_postgres::DependentInsert { table: "claims", fields: &[("subject", R(P::Uuid)), ("stream_id", R(P::Uuid))], row: &[V::Uuid(&other), V::Uuid(&k)] },
            CompanionAppend { key: &other, expected: 0, row: &tail })));
        (r, server.text(&format!("SELECT concat_ws('/', revision, moves, label, (SELECT count(*) FROM cbt_pages.claims WHERE stream_id = owner_id), \
            (SELECT count(*) FROM cbt_pages.journal WHERE owner_id = '{}')) FROM cbt_pages.growing WHERE owner_id = '{}'", hex(&other), hex(&k))))
    };
    let before = run(V::JsonbAppend(append("[2]", 1, 2)), V::KeepJsonb);
    let limit = run(V::JsonbAppend(JsonbAppend { max_bytes: 5, ..append("[2]", 1, 1) }), V::KeepJsonb);
    let done = run(V::JsonbAppend(append("[2]", 1, 1)), V::KeepJsonb);
    c.ok(ready && before.0 == Got::Mismatch && limit.0 == Got::Limit && limit.1 == before.1 && before.1.starts_with("1/[1]/") && before.1.ends_with("/0/0"),
        &format!("grow: pair: a refusal keeps nothing: {:?} {:?}", before, limit));
    c.ok(done.0 == Got::Done && done.1 == "2/[1, 2]/y/1/1", &format!("grow: pair: {:?}", done));
}

/// Limits far above the default 1 MiB: 9 MB and 30000 elements are kept, one byte less is refused.
fn large(pool: &PgPool, server: &mut Server, c: &mut Checks) {
    let k = key(210);
    let ready = server.seed("growing", &k, "(SELECT jsonb_agg(repeat('x', 300)) FROM generate_series(1, 30000))");
    let bytes: u32 = server.text(&format!("SELECT octet_length((moves || '[1]')::text) FROM cbt_pages.growing WHERE owner_id = '{}'", hex(&k))).parse().unwrap_or(0);
    let run = |max_items, max_bytes| grow(pool, &k, 1, JsonbAppend { max_items, max_bytes, ..append("[1]", 1, 30_000) });
    let refused = [run(30_001, bytes - 1), run(30_000, bytes)];
    let r = run(30_001, bytes);
    c.ok(ready && bytes > 9_000_000 && refused == [Got::Limit, Got::Limit] && r == Got::Done, &format!("grow: {} bytes: {:?} {:?}", bytes, refused, r));
}

/// Functions of the same names in the schema of the application are not called. Two things see to it: the
/// search path of the session, and the qualified names, which only the exact statements above check.
fn hostile_schema(server: &mut Server, c: &mut Checks) {
    let k = key(220);
    let ready = server.run(&format!("CREATE SCHEMA cbt_hostile; SET search_path TO cbt_hostile, pg_catalog; \
        CREATE TABLE journal (LIKE cbt_pages.journal INCLUDING ALL); CREATE TABLE growing (LIKE cbt_pages.growing INCLUDING ALL); \
        CREATE FUNCTION jsonb_concat(jsonb, jsonb) RETURNS jsonb LANGUAGE sql AS $f$ SELECT '[\"wrong\"]'::jsonb $f$; \
        CREATE FUNCTION jsonb_typeof(jsonb) RETURNS text LANGUAGE sql AS $f$ SELECT 'array'::text $f$; \
        CREATE FUNCTION jsonb_array_length(jsonb) RETURNS integer LANGUAGE sql AS $f$ SELECT 1 $f$; \
        CREATE FUNCTION octet_length(bytea) RETURNS integer LANGUAGE sql AS $f$ SELECT 1 $f$; \
        CREATE FUNCTION convert_to(text, name) RETURNS bytea LANGUAGE sql AS $f$ SELECT ''::bytea $f$; RESET search_path; \
        INSERT INTO cbt_hostile.journal (owner_id, revision, data) VALUES ('{0}', 1, '1'); INSERT INTO cbt_hostile.growing VALUES ('{0}', 1, '[0]', '1', 'x')", hex(&k)));
    let Some(pool) = PgConfig::from_env("cbt_hostile").and_then(pool_of) else { return c.fail("grow: no pool".to_string()) };
    let object = grow(&pool, &k, 1, append("{}", 1, 1));
    let over = grow(&pool, &k, 1, JsonbAppend { max_bytes: 5, ..append("[1]", 1, 1) });
    let r = grow(&pool, &k, 1, append("[1]", 1, 1));
    let now = server.text("SELECT moves::text FROM cbt_hostile.growing");
    c.ok(ready && object == Got::Mismatch && over == Got::Limit && r == Got::Done && now == "[0, 1]", &format!("grow: functions of the schema are not used: {:?} {:?} {:?} {}", object, over, r, now));
}

/// 12000 moves with long names, far above 1 MiB.
fn long_match(pool: &PgPool, server: &mut Server, c: &mut Checks) {
    let k = key(140);
    let moves = |n: u32| format!("(SELECT jsonb_agg(jsonb_build_object('move', i, 'name', repeat(chr(128512), 60)) ORDER BY i) FROM generate_series(1, {}) i)", n);
    let ready = server.seed("growing", &k, &moves(11_998));
    let one = |n: u32| format!("[{{\"name\": \"{}\", \"move\": {}}}]", "😀".repeat(60), n);
    for (revision, n) in [(1, 11_999), (2, 12_000)] {
        let array = one(n);
        let r = grow(pool, &k, revision, JsonbAppend { max_items: 12_000, ..append(&array, 1, n - 1) });
        c.ok(ready && r == Got::Done && server.is(&k, revision + 1, &moves(n)), &format!("grow: move {}: {:?}", n, r));
    }
    let bytes = server.text(&format!("SELECT (octet_length(moves::text) > 3000000)::text FROM cbt_pages.growing WHERE owner_id = '{}'", hex(&k)));
    let array = one(12_001);
    let r = grow(pool, &k, 3, JsonbAppend { max_items: 12_000, ..append(&array, 1, 12_000) });
    c.ok(bytes == "true" && r == Got::Limit && server.is(&k, 3, &moves(12_000)), &format!("grow: move 12001 is over the limit: {:?}", r));
    let read = pool.lookup("growing", "owner_id", db_postgres::LookupKey::Uuid(&k), &[("moves", R(P::Jsonb))]);
    c.ok(matches!(read, Ok(Some(row)) if matches!(row.as_slice(), [_, db_schema::Value::Text(t)] if t.len() > 3_000_000)), "grow: the whole value can be read");
    let whole = format!("[{}]", vec!["1"; 600_000].join(","));
    let r = answer(stage(pool, "growing", &k, 3, V::Jsonb(&whole), "2").and_then(|p| Ok(p.commit()?)));
    c.ok(r == Got::Misuse && server.is(&k, 3, &moves(12_000)), &format!("grow: a whole value over 1 MiB is still refused: {:?}", r));
}

/// Other writers, with and without the stream lock. The other transaction ends only after the server reports the wait.
fn writers(pool: &PgPool, server: &mut Server, writer: &mut Server, c: &mut Checks) {
    let start = |k: Key| std::thread::spawn(move || match PgConfig::from_env(SCHEMA).and_then(pool_of) {
        Some(p) => grow(&p, &k, 1, append("[\"mine\"]", 1, 1)),
        None => Got::Unknown,
    });
    // Two callers of the library: the second waits for the stream, then its revision is stale.
    let k = key(150);
    let ready = server.seed("growing", &k, "'[0]'");
    let first = stage(pool, "growing", &k, 1, V::JsonbAppend(append("[\"first\"]", 1, 1)), "2");
    let second = start(k);
    let waited = server.until("wait_event_type = 'Lock' AND wait_event = 'advisory'");
    let committed = first.is_ok_and(|p| p.commit().is_ok());
    let r = second.join().unwrap_or(Got::Unknown);
    c.ok(ready && waited && committed && r == Got::Conflict && server.is(&k, 2, "'[0, \"first\"]'::jsonb"), &format!("grow: the second caller conflicts: {:?}", r));
    // A writer outside the stream lock changes the row while the append waits for it.
    for (i, (what, change, end, want, stored)) in [
        ("moves the revision", "revision = 2, moves = moves || '[5]'", "COMMIT", Got::Mismatch, "'[0, 5]'::jsonb"),
        ("moves the revision, then gives up", "revision = 2, moves = moves || '[5]'", "ROLLBACK", Got::Done, "'[0, \"mine\"]'::jsonb"),
        ("adds an element only", "moves = moves || '[5]'", "COMMIT", Got::Mismatch, "'[0, 5]'::jsonb"),
        ("turns the array into an object", "moves = '{}'", "COMMIT", Got::Mismatch, "'{}'::jsonb"),
        // The length is what it was, so the change is kept and the append goes behind it.
        ("replaces an element", "moves = '[9]'", "COMMIT", Got::Done, "'[9, \"mine\"]'::jsonb"),
    ].into_iter().enumerate() {
        let k = key(151 + i as u16);
        let ready = server.seed("growing", &k, "'[0]'") && writer.run("BEGIN")
            && writer.run(&format!("UPDATE cbt_pages.growing SET {} WHERE owner_id = '{}'", change, hex(&k)));
        let mine = start(k);
        let waited = server.until("wait_event_type = 'Lock' AND query LIKE 'UPDATE ONLY%jsonb_concat%'");
        let ended = writer.run(end);
        let r = mine.join().unwrap_or(Got::Unknown);
        let now = server.text(&format!("SELECT concat((moves = {})::text, (SELECT max(revision) FROM cbt_pages.journal j WHERE j.owner_id = g.owner_id)) \
            FROM cbt_pages.growing g WHERE owner_id = '{}'", stored, hex(&k)));
        let head = if want == Got::Done { "true2" } else { "true1" };
        c.ok(ready && waited && ended && r == want && now == head, &format!("grow: another writer {}: {:?} {}", what, r, now));
    }
}

/// Eight writers, each adding ten elements of its own: every element is there once, in revision order.
fn many(server: &mut Server, c: &mut Checks) {
    let k = key(160);
    let ready = server.seed("growing", &k, "'[]'");
    let gate = Arc::new(Barrier::new(8));
    let threads: Vec<_> = (0..8u32).map(|writer| {
        let gate = gate.clone();
        std::thread::spawn(move || {
            let Some(pool) = PgConfig::from_env(SCHEMA).and_then(pool_of) else { return false };
            gate.wait();
            let (mut done, mut length) = (0, 0u32);
            // The test's own loop: the library never repeats a call.
            for _ in 0..2000 {
                if done == 10 { return true; }
                let array = format!("[{}]", writer * 100 + done);
                match grow(&pool, &k, length as i32 + 1, append(&array, 1, length)) {
                    Got::Done => { done += 1; length += 1; }
                    Got::Conflict => match pool.lookup("growing", "owner_id", db_postgres::LookupKey::Uuid(&k), &[("revision", R(P::Int4))]) {
                        Ok(Some(row)) => if let Some(db_schema::Value::Int(r)) = row.get(1) { length = *r as u32 - 1; },
                        _ => return false,
                    },
                    _ => return false,
                }
            }
            false
        })
    }).collect();
    let all = threads.into_iter().all(|t| t.join().unwrap_or(false));
    let sound = server.text(&format!("SELECT concat_ws('/', revision, jsonb_array_length(moves), (SELECT count(DISTINCT x) FROM jsonb_array_elements(moves) x), \
        (SELECT bool_and(a = b) FROM (SELECT x, row_number() OVER (PARTITION BY x::int / 100 ORDER BY n) a, x::int % 100 + 1 b FROM jsonb_array_elements(moves) WITH ORDINALITY t(x, n)) q)) \
        FROM cbt_pages.growing WHERE owner_id = '{}'", hex(&k)));
    c.ok(ready && all && sound == "81/80/80/t", &format!("grow: eight writers, nothing lost or repeated: {}", sound));
}

fn at_commit(pool: &PgPool, server: &mut Server, c: &mut Checks) {
    let k = key(170);
    let ready = server.seed("growing", &k, "'[0]'");
    let was = server.state("growing", &k);
    let back = stage(pool, "growing", &k, 1, V::JsonbAppend(append("[1]", 1, 1)), "2").is_ok_and(|p| p.rollback().is_ok());
    c.ok(ready && back && server.state("growing", &k) == was, "grow: rolled back");
    let dropped = stage(pool, "growing", &k, 1, V::JsonbAppend(append("[1]", 1, 1)), "2").map(drop).is_ok();
    c.ok(dropped && grow(pool, &k, 1, append("[2]", 1, 1)) == Got::Done && server.is(&k, 2, "'[0, 2]'::jsonb"), "grow: dropped without a commit, nothing kept");
    // The label "x" is taken, and the constraint is checked at COMMIT.
    let (k, taken) = (key(171), key(172));
    let ready = server.seed("growing_deferred", &k, "'[0]'") && server.seed("growing_deferred", &taken, "'[0]'")
        && server.run(&format!("UPDATE cbt_pages.growing_deferred SET label = 'x' WHERE owner_id = '{}'", hex(&taken)));
    let was = server.state("growing_deferred", &k);
    let staged = || stage(pool, "growing_deferred", &k, 1, V::JsonbAppend(append("[1]", 1, 1)), "2");
    let evidence = staged().map(|p| p.commit_with_evidence());
    c.ok(ready && matches!(evidence, Ok(PooledCommitOutcome::NotCommitted(DbError::Constraint { .. }))) && server.state("growing_deferred", &k) == was,
        "grow: a refused COMMIT is NotCommitted, nothing kept");
    let plain = answer(staged().and_then(|p| Ok(p.commit()?)));
    c.ok(plain == Got::Constraint && server.state("growing_deferred", &k) == was, "grow: the plain call returns the constraint");
}

/// The session is lost in the update, before the COMMIT arrives, or after it took effect.
fn lost(server: &mut Server, c: &mut Checks) {
    let Some((proxy, pool)) = Proxy::start().and_then(|p| { let pool = p.pool(SCHEMA)?; Some((p, pool)) }) else {
        c.fail("grow: no proxy".to_string());
        return;
    };
    let k = key(180);
    let ready = server.seed("growing", &k, "'[0]'");
    let run = |revision, length| match stage(&pool, "growing", &k, revision, V::JsonbAppend(append("[7]", 1, length)), "2") {
        Err(e) => answer(Err(e)),
        Ok(p) => match p.commit_with_evidence() {
            PooledCommitOutcome::Committed => Got::Done,
            PooledCommitOutcome::NotCommitted(e) => failed(e),
            PooledCommitOutcome::Unknown { .. } => Got::Unknown,
        },
    };
    let was = server.state("growing", &k);
    proxy.cut(Cut::LoseReply("jsonb_concat"));
    let r = run(1, 1);
    c.ok(ready && proxy.done() && matches!(r, Got::Server(_)) && proxy.commits() == 0 && server.state("growing", &k) == was,
        &format!("grow: session lost in the update, no COMMIT sent: {:?}", r));
    proxy.cut(Cut::Before("COMMIT\0"));
    let r = run(1, 1);
    c.ok(proxy.done() && r == Got::Unknown && proxy.commits() == 1 && server.state("growing", &k) == was, &format!("grow: COMMIT not delivered: {:?}", r));
    proxy.cut(Cut::LoseReply("COMMIT\0"));
    let r = run(1, 1);
    c.ok(proxy.done() && r == Got::Unknown && proxy.commits() == 2 && server.is(&k, 2, "'[0, 7]'::jsonb"), &format!("grow: answer lost after the commit: {:?}", r));
    // Repeating the same call by hand cannot add the element twice.
    let r = run(1, 1);
    c.ok(r == Got::Conflict && server.is(&k, 2, "'[0, 7]'::jsonb"), &format!("grow: the same call again conflicts: {:?}", r));
    c.ok(run(2, 2) == Got::Done && server.is(&k, 3, "'[0, 7, 7]'::jsonb") && proxy.commits() == 3, "grow: goes on after reconciliation, one COMMIT each");
}
