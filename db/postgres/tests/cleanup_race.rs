//! `commit_with_cleanup` against writers that do not take the stream lock.
//! Runs with `--page-fixture` against the disposable PostgreSQL of scripts/check-pages.sh.
//! No sleeps decide an outcome: the other writer holds a real transaction open, and it ends only
//! after the server reports that the cleanup waits for it.

use std::time::{Duration, Instant};

use db_postgres::Column::Required as R;
use db_postgres::{AppendError, CompanionAppend, NativeValue as V, PageType as P, PendingAppend, PgBackend, PgConfig, PgPool,
    PgPoolConfig, ProjectedCleanup, VersionedRelation};
use db_query::DbError;
use db_sqlite::conformance::Checks;

use crate::pool_checks::AdminClient;

const FIELDS: [(&str, db_postgres::Column); 3] = [("owner_id", R(P::Uuid)), ("revision", R(P::Int4)), ("data", R(P::Jsonb))];
const NS: &str = "cleanup:";
const SCHEMA: &str = "cbt_pages";

type Key = [u8; 16];

fn key(n: u8) -> Key {
    let mut k = [0xC1; 16];
    k[15] = n;
    k
}

fn hex(k: &Key) -> String {
    k.iter().map(|b| format!("{:02x}", b)).collect()
}

/// Condition on pg_stat_activity: the session has the stream lock of `k`, which one session at a time
/// can have. Only the call under test takes the lock of its key, so this is not a session of somebody else.
fn holds(k: &Key) -> String {
    format!("pid IN (SELECT l.pid FROM pg_locks l JOIN pg_database d ON d.oid = l.database WHERE d.datname = current_database() \
        AND l.locktype = 'advisory' AND l.objsubid = 1 AND l.granted \
        AND (l.classid::bigint << 32 | l.objid::bigint) = hashtextextended('{}' || '{}'::uuid, 0))", NS, hex(k))
}

fn rel(table: &str) -> VersionedRelation<'_> {
    VersionedRelation { table, fields: &FIELDS }
}

fn event(k: &Key, revision: i32) -> [V<'_>; 3] {
    [V::Uuid(k), V::Int4(revision), V::Jsonb("1")]
}

fn backend() -> Result<PgBackend, DbError> {
    PgBackend::new(PgConfig::from_env(SCHEMA).ok_or_else(|| DbError::Misuse("no server".to_string()))?)
}

fn pool() -> Result<PgPool, DbError> {
    PgPool::new(backend()?, PgPoolConfig { max_read_conns: 1, max_write_conns: 1, max_waiters: 4, acquire_timeout_ms: 5000, max_idle_ms: 60000 })
}

fn staged(pg: &PgBackend, k: &Key, expected: i32) -> Result<PendingAppend, AppendError> {
    let row = event(k, expected + 1);
    pg.guard_append()?.stage_versioned(NS, k, expected, rel("journal"), &[&row], rel("summary"), &row)
}

/// The three callers of the same deletion.
#[derive(Clone, Copy, Debug, PartialEq)]
enum Call {
    Direct,
    Pooled,
    Three,
}

#[derive(Debug, PartialEq)]
enum Got {
    Committed,
    WrongCount,
    Conflict,
    /// The server refused the COMMIT.
    Refused,
    Misuse,
    Other(String),
}

fn failed(e: DbError) -> Got {
    match e {
        DbError::Corrupt(m) if m == "dependent count mismatch" => Got::WrongCount,
        DbError::Constraint { .. } => Got::Refused,
        DbError::Misuse(_) => Got::Misuse,
        e => Got::Other(db_query::describe(&e)),
    }
}

fn answer(r: Result<(), AppendError>) -> Got {
    match r {
        Ok(()) => Got::Committed,
        Err(AppendError::Conflict) => Got::Conflict,
        Err(AppendError::Database(e)) => failed(e),
        Err(_) => Got::Other("projection".to_string()),
    }
}

/// One event, its row, and the removal of `expected` rows of the stream from `table`.
fn clean(call: Call, k: Key, table: &str, expected: u8) -> Got {
    let other = ("subject", R(P::Uuid));
    match call {
        Call::Direct => answer(backend().map_err(AppendError::from)
            .and_then(|pg| staged(&pg, &k, 0)?.commit_with_cleanup(table, "stream_id", other, expected).map_err(AppendError::from))),
        Call::Pooled => {
            let row = event(&k, 1);
            let p = pool().map_err(AppendError::from).and_then(|p| p.guard_append().map_err(AppendError::from))
                .and_then(|g| g.stage_versioned(NS, &k, 0, rel("journal"), &[&row], rel("summary"), &row));
            match p {
                Err(e) => answer(Err(e)),
                Ok(p) => answer(p.commit_with_cleanup(table, "stream_id", other, expected).map_err(AppendError::from)),
            }
        }
        Call::Three => {
            let (mut link, mut last) = (k, k);
            link[14] = 1;
            last[14] = 2;
            let (a, b, z) = (event(&k, 1), event(&link, 1), event(&last, 1));
            answer(backend().map_err(AppendError::from).and_then(|pg| pg.guard_append()?.commit_three(NS, rel("journal"),
                ProjectedCleanup { event: CompanionAppend { key: &k, expected: 0, row: &a }, projection: rel("summary"), state: &a,
                    table, owner: "stream_id", other, expected_rows: expected },
                CompanionAppend { key: &link, expected: 0, row: &b },
                ProjectedCleanup { event: CompanionAppend { key: &last, expected: 0, row: &z }, projection: rel("other_summary"), state: &z,
                    table: "claims", owner: "stream_id", other: ("subject", R(P::Uuid)), expected_rows: 0 })))
        }
    }
}

struct Server {
    /// The writer outside the stream lock.
    writer: AdminClient,
    watch: AdminClient,
}

impl Server {
    fn number(&mut self, sql: &str) -> i64 {
        self.watch.query_text_rows(sql).ok().and_then(|r| r.first().and_then(|v| v.parse().ok())).unwrap_or(-1)
    }

    fn rows(&mut self, table: &str, k: &Key) -> i64 {
        self.number(&format!("SELECT count(*) FROM {}.{} WHERE stream_id = '{}'", SCHEMA, table, hex(k)))
    }

    /// Events and projection rows of the stream.
    fn written(&mut self, k: &Key) -> (i64, i64) {
        (self.number(&format!("SELECT count(*) FROM {}.journal WHERE owner_id = '{}'", SCHEMA, hex(k))),
         self.number(&format!("SELECT count(*) FROM {}.summary WHERE owner_id = '{}'", SCHEMA, hex(k))))
    }

    /// `n` rows of the stream with the subjects 1 to n, or `n` equal rows.
    fn seed(&mut self, table: &str, k: &Key, n: u16, equal: bool) -> bool {
        self.watch.exec_sql(&format!("INSERT INTO {}.{} SELECT lpad(to_hex({}), 32, '0')::uuid, '{}' FROM generate_series(1, {}) i", SCHEMA, table,
            if equal { "1" } else { "i" }, hex(k), n)).is_ok()
    }

    /// Ends the session that `until` found, if it still holds the stream lock of `k`.
    fn end_session(&mut self, pid: i64, k: &Key) -> bool {
        self.number(&format!("SELECT count(pg_terminate_backend(pid)) FROM pg_stat_activity \
            WHERE pid = {} AND datname = current_database() AND usename = current_user AND application_name = 'cascabel-db' AND {}", pid, holds(k))) == 1
    }

    /// `pg_reload_conf` for `setting`, waited for in this session and, through a checkpoint, in the checkpointer.
    fn standby(&mut self, change: &str, value: &str) -> bool {
        self.watch.exec_sql(&format!("ALTER SYSTEM {}", change)).is_ok() && self.watch.exec_sql("SELECT pg_reload_conf()").is_ok()
            && settled(self, value) && self.watch.exec_sql("CHECKPOINT").is_ok()
    }

    /// Wait until one session of the library in this database satisfies `condition` on
    /// pg_stat_activity; its process id. More than one is no answer.
    fn until(&mut self, condition: &str) -> Option<i64> {
        let start = Instant::now();
        while start.elapsed() < Duration::from_secs(4) {
            let pid = self.number(&format!("SELECT CASE WHEN count(*) = 1 THEN max(pid) ELSE 0 END FROM pg_stat_activity \
                WHERE datname = current_database() AND usename = current_user AND application_name = 'cascabel-db' AND {}", condition));
            if pid > 0 { return Some(pid); }
            std::thread::sleep(Duration::from_millis(2));
        }
        None
    }
}

struct Case {
    what: &'static str,
    call: Call,
    table: &'static str,
    rows: u16,
    equal: bool,
    /// SQL of the other writer; `{o}` is the stream, `{t}` the table, `{s}` the subject 1.
    writer: &'static str,
    end: &'static str,
    expected: u8,
    got: Got,
    /// Rows of the stream afterwards.
    left: i64,
}

const TOUCH: &str = "UPDATE {t} SET subject = subject WHERE ctid = (SELECT min(ctid) FROM {t} WHERE stream_id = '{o}')";
const REMOVE: &str = "DELETE FROM {t} WHERE ctid = (SELECT min(ctid) FROM {t} WHERE stream_id = '{o}')";
const MOVE: &str = "UPDATE {t} SET stream_id = '{s}' WHERE ctid = (SELECT min(ctid) FROM {t} WHERE stream_id = '{o}')";

/// The cleanup meets a row that another transaction has changed and not yet committed.
fn waits(server: &mut Server, c: &mut Checks, n: u8, case: Case) {
    let k = key(n);
    let what = format!("cleanup race: {} ({:?}, {}, {})", case.what, case.call, case.table, case.end);
    let table = format!("{}.{}", SCHEMA, case.table);
    let sql = case.writer.replace("{t}", &table).replace("{o}", &hex(&k)).replace("{s}", &hex(&[0xEE; 16]));
    let me = server.writer.query_text_rows("SELECT pg_backend_pid()").ok().and_then(|r| r.first().cloned()).unwrap_or_default();
    let ready = server.seed(case.table, &k, case.rows, case.equal)
        && server.writer.exec_sql("BEGIN").is_ok() && server.writer.exec_sql(&sql).is_ok();
    let (call, table, expected) = (case.call, case.table, case.expected);
    let cleaner = std::thread::spawn(move || clean(call, k, table, expected));
    let blocked = server.until(&format!("query LIKE 'DELETE FROM ONLY%' AND '{}' = ANY (pg_blocking_pids(pid)::text[])", me)).is_some();
    let ended = server.writer.exec_sql(case.end).is_ok();
    let got = cleaner.join().unwrap_or(Got::Other("panic".to_string()));
    let left = server.rows(case.table, &k);
    let written = server.written(&k);
    let right = if case.got == Got::Committed { (1, 1) } else { (0, 0) };
    c.ok(ready && blocked && ended, &format!("{}: the writer blocks the deletion", what));
    c.ok(got == case.got && left == case.left && written == right,
        &format!("{}: got {:?}, {} rows left, {:?} written", what, got, left, written));
}

/// A session that proves the server fit for the live checks, or why it is not. This only reads. Every
/// live check ends sessions, through sessions of its own that check the mark again. The fixture also
/// changes settings of the whole server, so nobody else may use that one; it makes those changes in
/// the session returned here, which therefore must stay open.
pub fn admit(fixture: bool) -> Result<AdminClient, String> {
    // The fixture's proxy always connects to 127.0.0.1, so no other server may be meant.
    if fixture && std::env::var("CASCABEL_PG_HOST").as_deref() != Ok("127.0.0.1") {
        return Err(String::from("the fixture needs CASCABEL_PG_HOST=127.0.0.1"));
    }
    let mut admin = AdminClient::connect()?;
    if !fixture {
        return Ok(admin);
    }
    let rules = [
        // Others can see neither all sessions nor what they are.
        ("SELECT current_setting('is_superuser')", "on", "the fixture needs a superuser"),
        ("SELECT count(*) FROM pg_database WHERE datname NOT IN ('cascabel_disposable', 'postgres', 'template0', 'template1')", "0", "it has other databases"),
        ("SELECT count(*) FROM pg_db_role_setting", "0", "a database or role has settings of its own"),
        ("SELECT count(*) FROM pg_settings WHERE name IN ('synchronous_standby_names', 'default_transaction_isolation') AND source <> 'default'",
            "0", "a setting that the fixture changes is already set"),
        ("SELECT count(*) FROM pg_stat_activity WHERE backend_type = 'client backend' AND pid <> pg_backend_pid()", "0", "it has other sessions"),
    ];
    for (sql, want, why) in rules {
        // A session that has just been closed can be listed for a moment longer.
        let until = Instant::now() + Duration::from_secs(2);
        let mut found = admin.query_text_rows(sql);
        while why == "it has other sessions" && !matches!(&found, Ok(rows) if rows.len() == 1 && rows[0] == want) && Instant::now() < until {
            std::thread::sleep(Duration::from_millis(50));
            found = admin.query_text_rows(sql);
        }
        match found {
            Ok(rows) if rows.len() == 1 && rows[0] == want => {}
            Ok(rows) => return Err(format!("{} ({:?})", why, rows)),
            Err(e) => return Err(e),
        }
    }
    Ok(admin)
}

/// `watch` is the session that `admit(true)` returned: all changes to the server are made in it.
pub fn fixture(c: &mut Checks, watch: AdminClient) {
    let Ok(writer) = AdminClient::connect() else {
        c.fail("cleanup race: no server".to_string());
        return;
    };
    let mut server = Server { writer, watch };
    let case = |what, call, table, rows, writer, expected, got, left|
        Case { what, call, table, rows, equal: false, writer, end: "COMMIT", expected, got, left };

    // More rows than the caller expects, and one of them is being updated: nothing may be removed.
    let mut n = 1;
    for call in [Call::Direct, Call::Pooled, Call::Three] {
        for table in ["owned", "owned_once"] {
            waits(&mut server, c, n, case("3 rows, 2 expected, one updated", call, table, 3, TOUCH, 2, Got::WrongCount, 3));
            n += 1;
        }
        waits(&mut server, c, n, case("2 rows, both expected, one updated", call, "owned", 2, TOUCH, 2, Got::Committed, 0));
        n += 1;
    }
    let equal = |rows, expected, got, left| Case { equal: true, ..case("equal rows, one updated", Call::Direct, "owned", rows, TOUCH, expected, got, left) };
    waits(&mut server, c, 20, equal(2, 1, Got::WrongCount, 2));
    waits(&mut server, c, 21, equal(2, 2, Got::Committed, 0));
    waits(&mut server, c, 22, case("one row updated, none expected", Call::Direct, "owned", 1, TOUCH, 0, Got::WrongCount, 1));
    // The writer removes a row or gives it to another stream: what is left counts.
    waits(&mut server, c, 23, case("one of 2 removed, 2 expected", Call::Direct, "owned", 2, REMOVE, 2, Got::WrongCount, 1));
    waits(&mut server, c, 24, case("one of 3 removed, 2 expected", Call::Direct, "owned", 3, REMOVE, 2, Got::Committed, 0));
    waits(&mut server, c, 25, case("one of 2 moved, 2 expected", Call::Direct, "owned", 2, MOVE, 2, Got::WrongCount, 1));
    waits(&mut server, c, 26, case("one of 2 moved, 1 expected", Call::Direct, "owned", 2, MOVE, 1, Got::Committed, 0));
    let moved = server.rows("owned", &[0xEE; 16]);
    c.ok(moved == 2, "cleanup race: moved rows stay with their new stream");
    for (i, (what, sql)) in [("update", TOUCH), ("removal", REMOVE), ("move", MOVE)].into_iter().enumerate() {
        waits(&mut server, c, 30 + i as u8, Case { end: "ROLLBACK", ..case(what, Call::Direct, "owned", 2, sql, 2, Got::Committed, 0) });
        waits(&mut server, c, 35 + i as u8, Case { end: "ROLLBACK", ..case(what, Call::Direct, "owned", 2, sql, 1, Got::WrongCount, 2) });
    }

    // Around the largest count, without another writer.
    for (id, rows, expected, got, left) in [(40, 0, 0, Got::Committed, 0), (41, 0, 1, Got::WrongCount, 0), (42, 64, 64, Got::Committed, 0),
        (43, 65, 64, Got::WrongCount, 65), (44, 66, 64, Got::WrongCount, 66), (45, 130, 1, Got::WrongCount, 130),
        (46, 258, 2, Got::WrongCount, 258), (47, 65, 65, Got::Misuse, 65)] {
        let k = key(id);
        let ready = server.seed("owned", &k, rows, false);
        let r = clean(Call::Direct, k, "owned", expected);
        let after = server.rows("owned", &k);
        c.ok(ready && r == got && after == left, &format!("cleanup: {} rows, {} expected: {:?}, {} left", rows, expected, r, after));
    }

    // Not a dependent table, or not exactly two columns.
    for (id, table, got) in [(48, "journal", Got::Misuse), (49, "summary", Got::Misuse)] {
        let r = clean(Call::Direct, key(id), table, 0);
        c.ok(r == got && server.written(&key(id)) == (0, 0), &format!("cleanup: refused from {}: {:?}", table, r));
    }
    let r = clean(Call::Direct, key(53 + 10), "owned_wide", 0);
    c.ok(matches!(&r, Got::Other(m) if m.contains("incompatible dependent relation")), &format!("cleanup: three columns refused: {:?}", r));

    // The table is locked before its shape is read: a lock that DELETE would also wait for stops the first statement.
    let k = key(64);
    let ready = server.seed("owned", &k, 1, false) && server.writer.exec_sql("BEGIN; LOCK TABLE cbt_pages.owned IN SHARE MODE").is_ok();
    let cleaner = std::thread::spawn(move || clean(Call::Direct, k, "owned", 1));
    let first = server.until("wait_event_type = 'Lock' AND query LIKE 'LOCK TABLE ONLY%owned%'").is_some();
    let ended = server.writer.exec_sql("COMMIT").is_ok();
    let r = cleaner.join().unwrap_or(Got::Other("panic".to_string()));
    c.ok(ready && first && ended && r == Got::Committed, &format!("cleanup: the table is locked first: {:?}", r));

    // A server with a stricter default: the call names its own isolation level.
    let strict = server.watch.exec_sql("ALTER DATABASE cascabel_disposable SET default_transaction_isolation = 'serializable'").is_ok();
    waits(&mut server, c, 65, case("serializable default, one of 2 updated", Call::Direct, "owned", 2, TOUCH, 2, Got::Committed, 0));
    waits(&mut server, c, 66, case("serializable default, 3 rows, 2 expected", Call::Pooled, "owned", 3, TOUCH, 2, Got::WrongCount, 3));
    let plain = server.watch.exec_sql("ALTER DATABASE cascabel_disposable RESET default_transaction_isolation").is_ok();
    c.ok(strict && plain, "cleanup race: server default isolation changed and restored");

    unseen(&mut server, c);
    stream_lock(&mut server, c);
    at_commit(&mut server, c);
}

/// What only the stream lock protects against: a row that is not yet committed is not seen and does not block.
fn unseen(server: &mut Server, c: &mut Checks) {
    for (id, sql) in [(50, "INSERT INTO {t} VALUES ('{s}', '{o}')"), (51, "UPDATE {t} SET stream_id = '{o}' WHERE stream_id = '{x}'")] {
        let (k, from) = (key(id), key(id + 5));
        let sql = sql.replace("{t}", "cbt_pages.owned").replace("{o}", &hex(&k)).replace("{s}", &hex(&[9; 16])).replace("{x}", &hex(&from));
        let ready = server.seed("owned", &k, 2, false) && server.seed("owned", &from, 1, false)
            && server.writer.exec_sql("BEGIN").is_ok() && server.writer.exec_sql(&sql).is_ok();
        let r = clean(Call::Direct, k, "owned", 2);
        let ended = server.writer.exec_sql("COMMIT").is_ok();
        c.ok(ready && ended && r == Got::Committed && server.rows("owned", &k) == 1,
            "cleanup race: a row that arrives outside the stream lock is not seen (documented)");
        let r = clean(Call::Direct, key(id + 2), "owned", 0);
        c.ok(r == Got::Committed, "cleanup race: the next cleanup runs");
    }
    let k = key(67);
    let again = format!("WITH gone AS (DELETE FROM cbt_pages.owned WHERE ctid = (SELECT min(ctid) FROM cbt_pages.owned WHERE stream_id = '{0}') RETURNING *) \
        INSERT INTO cbt_pages.owned SELECT * FROM gone", hex(&k));
    let ready = server.seed("owned", &k, 3, false) && server.writer.exec_sql("BEGIN").is_ok() && server.writer.exec_sql(&again).is_ok();
    let cleaner = std::thread::spawn(move || clean(Call::Direct, k, "owned", 2));
    let waited = server.until("wait_event_type = 'Lock' AND query LIKE 'DELETE FROM ONLY%'").is_some();
    let ended = server.writer.exec_sql("COMMIT").is_ok();
    let r = cleaner.join().unwrap_or(Got::Other("panic".to_string()));
    c.ok(ready && waited && ended && r == Got::Committed && server.rows("owned", &k) == 1,
        "cleanup race: a row removed and inserted again outside the stream lock is not seen (documented)");
    let k = key(60);
    c.ok(server.seed("owned", &k, 3, false) && clean(Call::Direct, k, "owned", 2) == Got::WrongCount && server.rows("owned", &k) == 3,
        "cleanup: a row committed before is counted");
}

/// Two callers of the library on one stream: the second waits, then finds its revision stale.
fn stream_lock(server: &mut Server, c: &mut Checks) {
    let k = key(61);
    let ready = server.seed("owned", &k, 2, false);
    let first = backend().map_err(AppendError::from).and_then(|pg| staged(&pg, &k, 0));
    let second = std::thread::spawn(move || clean(Call::Direct, k, "owned", 2));
    let waited = server.until("wait_event_type = 'Lock' AND wait_event = 'advisory'").is_some();
    let held = server.rows("owned", &k) == 2 && server.written(&k) == (0, 0);
    let one = first.is_ok_and(|p| p.commit_with_cleanup("owned", "stream_id", ("subject", R(P::Uuid)), 2).is_ok());
    let two = second.join().unwrap_or(Got::Other("panic".to_string()));
    c.ok(ready && waited && held && one && two == Got::Conflict && server.rows("owned", &k) == 0 && server.written(&k) == (1, 1),
        &format!("cleanup: a stale writer waits for the stream lock, then conflicts: {:?}", two));
}

/// The server refuses the COMMIT, or its answer is lost before or after it took effect.
fn at_commit(server: &mut Server, c: &mut Checks) {
    for (i, call) in [Call::Direct, Call::Pooled].into_iter().enumerate() {
        let i = i as u8;
        // Neither call can say that the outcome is unknown; they must at least not report success.
        let lost = |r: &Got| matches!(r, Got::Other(_));
        let k = key(70 + i);
        let ready = server.seed("owned_refused", &k, 2, false);
        let r = clean(call, k, "owned_refused", 2);
        c.ok(ready && r == Got::Refused && server.rows("owned_refused", &k) == 2 && server.written(&k) == (0, 0),
            &format!("cleanup: refused at COMMIT, nothing removed: {:?} {:?}", call, r));

        // The session dies while its COMMIT waits for a lock: not committed, and the caller cannot know.
        let k = key(80 + i);
        let ready = server.seed("owned_waiting", &k, 2, false)
            && server.writer.exec_sql("BEGIN; SELECT pg_advisory_xact_lock(193)").is_ok();
        let cleaner = std::thread::spawn(move || clean(call, k, "owned_waiting", 2));
        let pid = server.until(&format!("query = 'COMMIT' AND wait_event = 'advisory' AND {}", holds(&k))).unwrap_or(0);
        let ended = server.end_session(pid, &k);
        let r = cleaner.join().unwrap_or(Got::Refused);
        let released = server.writer.exec_sql("ROLLBACK").is_ok();
        c.ok(ready && ended && released && lost(&r) && server.rows("owned_waiting", &k) == 2 && server.written(&k) == (0, 0),
            &format!("cleanup: answer lost before the commit took effect: {:?} {:?}", call, r));

        // The session dies after its commit, while it waits for a standby that does not exist: committed, same answer.
        let k = key(90 + i);
        let ready = server.seed("owned", &k, 2, false) && server.standby("SET synchronous_standby_names = 'nobody'", "nobody");
        let cleaner = std::thread::spawn(move || clean(call, k, "owned", 2));
        let pid = server.until(&format!("wait_event = 'SyncRep' AND {}", holds(&k))).unwrap_or(0);
        let ended = server.end_session(pid, &k);
        let reset = server.standby("RESET synchronous_standby_names", "");
        let r = cleaner.join().unwrap_or(Got::Refused);
        c.ok(ready && ended && reset && lost(&r) && server.rows("owned", &k) == 0 && server.written(&k) == (1, 1),
            &format!("cleanup: answer lost after the commit took effect: {:?} {:?}", call, r));
    }
}

/// Every new session sees this value of synchronous_standby_names.
fn settled(server: &mut Server, value: &str) -> bool {
    let start = Instant::now();
    while start.elapsed() < Duration::from_secs(4) {
        if server.watch.query_text_rows("SELECT current_setting('synchronous_standby_names')").is_ok_and(|r| r.first().is_some_and(|v| v == value)) {
            return true;
        }
        std::thread::sleep(Duration::from_millis(5));
    }
    false
}
