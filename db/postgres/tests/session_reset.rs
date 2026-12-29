//! The state that `peek` below leaves in a pooled session is not there for its next use, live. Other
//! kinds of state are not tested here; USAGE.md says what a reset is known to leave.
//!
//! The driver sends no such statement itself. The function `peek` below does, as an application's own
//! trigger or view may: it says what the session looks like from inside, and then leaves behind what
//! the table `mode` asks for. A state includes the server process, so an equal state also shows
//! that the session was used again and not replaced.

use db_postgres::{Column, LookupKey, NativeValue, PageType, PgBackend, PgConfig, PgPool, PgPoolConfig};
use db_query::{describe, Backend, Col, DbError, Dir, Filter, MigratePolicy, OpenMode, Select};
use db_runtime::{default_config, Db, PoolConfig};
use db_schema::example::{self, NOTE, NOTE_BODY, TAG, TAG_NAME};
use db_schema::{Changeset, Value};
use db_sqlite::conformance::Checks;

use crate::pool_checks::AdminClient;

const KEY: [u8; 16] = [0x5E; 16];
/// A lock of the session: it outlives a transaction that is rolled back.
const LOCK: i64 = 777_001;

const SETUP: &str = r#"
CREATE TABLE {s}.mode (leave text NOT NULL);
INSERT INTO {s}.mode VALUES ('');
CREATE TABLE {s}.seen (n bigint GENERATED ALWAYS AS IDENTITY, state text NOT NULL);
CREATE FUNCTION {s}.peek() RETURNS text LANGUAGE plpgsql AS $$
DECLARE state text; what text;
BEGIN
  state := concat_ws(' ', 'pid=' || pg_backend_pid(), 'user=' || current_user || '/' || session_user,
    'search_path=' || current_setting('search_path'), 'lock_timeout=' || current_setting('lock_timeout'),
    'read_only=' || current_setting('default_transaction_read_only'),
    'client=' || current_setting('application_name') || '/' || current_setting('client_encoding'),
    'tenant=' || coalesce(quote_literal(current_setting('app.tenant', true)), 'NULL'),
    'temp=' || (SELECT count(*) FROM pg_class WHERE relnamespace = pg_my_temp_schema() AND relkind = 'r'),
    'listen=' || (SELECT count(*) FROM pg_listening_channels()),
    'prepared=' || (SELECT count(*) FROM pg_prepared_statements),
    'lock=' || (SELECT count(*) FROM pg_locks WHERE pid = pg_backend_pid() AND locktype = 'advisory' AND classid = 0 AND objid = {lock}),
    'set=' || (SELECT string_agg(name, ',' ORDER BY name) FROM pg_settings WHERE source = 'session' AND name NOT LIKE 'transaction_%'));
  SELECT leave INTO what FROM {s}.mode;
  IF what = 'state' THEN
    PERFORM set_config('app.tenant', 'tenant-a', false), set_config('statement_timeout', '61000', false);
    PERFORM pg_advisory_lock({lock});
    IF current_setting('transaction_read_only') = 'off' THEN CREATE TEMP TABLE cbt_left (n int); END IF;
    LISTEN cbt_left;
    EXECUTE 'PREPARE cbt_left AS SELECT 1';
  ELSIF what = 'settings' THEN
    PERFORM set_config('lock_timeout', '61000', false), set_config('search_path', 'pg_catalog', false),
      set_config('default_transaction_read_only', CASE current_setting('default_transaction_read_only') WHEN 'on' THEN 'off' ELSE 'on' END, false),
      set_config('role', 'pg_monitor', false);
  END IF;
  RETURN state;
END $$;
CREATE FUNCTION {s}.note_state() RETURNS trigger LANGUAGE plpgsql AS $$
BEGIN INSERT INTO {s}.seen (state) VALUES ({s}.peek()); RETURN NEW; END $$;
CREATE TABLE {s}.native (id uuid PRIMARY KEY, label text NOT NULL);
CREATE TRIGGER peek BEFORE INSERT ON {s}.native FOR EACH ROW EXECUTE FUNCTION {s}.note_state();
CREATE TRIGGER peek BEFORE INSERT ON {s}.tag FOR EACH ROW EXECUTE FUNCTION {s}.note_state();
CREATE VIEW {s}.peeked AS SELECT '5e5e5e5e-5e5e-5e5e-5e5e-5e5e5e5e5e5e'::uuid AS id, {s}.peek() AS state;
"#;

fn text(e: DbError) -> String {
    describe(&e)
}

fn backend(schema: &str) -> Result<PgBackend, String> {
    let config = PgConfig::from_env(schema).ok_or_else(|| "no server".to_string())?;
    PgBackend::new(config.with_busy_timeout_ms(1500)).map_err(text)
}

struct Server {
    admin: AdminClient,
    schema: String,
}

impl Server {
    fn leave(&mut self, what: &str) -> Result<(), String> {
        self.admin.exec_sql(&format!("UPDATE {}.mode SET leave = '{}'", self.schema, what))
    }

    /// What the last insert saw.
    fn seen(&mut self) -> Result<String, String> {
        let rows = self.admin.query_text_rows(&format!("SELECT state FROM {}.seen ORDER BY n DESC LIMIT 1", self.schema))?;
        rows.into_iter().next().ok_or_else(|| "nothing seen".to_string())
    }
}

/// `leave` uses a session and may fail (a transaction given up); `look` uses it and says what it saw.
fn cycle(
    c: &mut Checks, server: &mut Server, path: &str, read_only: &str, sets: &str,
    leave: &mut dyn FnMut(&mut Server) -> Result<(), String>,
    look: &mut dyn FnMut(&mut Server) -> Result<String, String>,
) -> Result<(), String> {
    let fresh = look(server)?;
    // The values themselves, not only that they stay the same.
    let user = std::env::var("CASCABEL_PG_USER").map_err(|e| e.to_string())?;
    let want = format!(
        " user={0}/{0} search_path=\"{1}\" lock_timeout=1500ms read_only={2} client=cascabel-db/UTF8 tenant=NULL temp=0 listen=0 prepared=0 lock=0 set={3}",
        user, server.schema, read_only, sets,
    );
    c.ok(fresh.ends_with(&want), &format!("{}: a new session has the settings of the driver only: {} wanted{}", path, fresh, want));
    // PostgreSQL keeps the name of a custom setting for as long as the session lives: DISCARD ALL takes its
    // value away and leaves an empty text, where a new session has NULL. Nothing else may differ.
    let cleared = fresh.replace("tenant=NULL", "tenant=''");
    for what in ["state", "settings"] {
        server.leave(what)?;
        let left = leave(server);
        server.leave("")?;
        c.ok(left.is_ok(), &format!("{}: the use that leaves {}: {:?}", path, what, left));
        let next = look(server);
        c.ok(next.as_ref() == Ok(&cleared), &format!("{}: the next use of the session after one that left {}: saw {:?}, wanted {}", path, what, next, cleared));
    }
    Ok(())
}

/// The settings that `PgConn` sets when it opens a session.
const WRITER_SETS: &str = "lock_timeout,search_path";
const READER_SETS: &str = "default_transaction_read_only,lock_timeout,search_path";

fn native(c: &mut Checks, server: &mut Server) -> Result<(), String> {
    let config = PgPoolConfig { max_read_conns: 1, max_write_conns: 1, max_waiters: 4, acquire_timeout_ms: 5000, max_idle_ms: 60000 };
    let pool = PgPool::new(backend(&server.schema)?, config).map_err(text)?;
    let snapshots = PgPool::new(backend(&server.schema)?, config).map_err(text)?;
    let mut n = 0u8;
    let mut insert = |_: &mut Server| {
        n += 1;
        let key = [n; 16];
        let fields = [("id", Column::Required(PageType::Uuid)), ("label", Column::Required(PageType::Text))];
        pool.insert_native("native", &fields, &[NativeValue::Uuid(&key), NativeValue::Text("x")]).map(|_| ()).map_err(text)
    };
    let writes = std::cell::RefCell::new(&mut insert);
    cycle(c, server, "PgPool write", "off", WRITER_SETS,
        &mut |s| (*writes.borrow_mut())(s),
        &mut |s| { (*writes.borrow_mut())(s)?; s.seen() })?;

    let fields = [("state", Column::Required(PageType::Text))];
    let state = |row: Result<Option<Vec<Value>>, DbError>| match row.map_err(text)?.as_deref() {
        Some([_, Value::Text(t)]) => Ok(t.clone()),
        _ => Err("no state".to_string()),
    };
    let look = |pool: &PgPool| state(pool.lookup("peeked", "id", LookupKey::Uuid(&KEY), &fields));
    cycle(c, server, "PgPool read", "on", READER_SETS, &mut |_| look(&pool).map(|_| ()), &mut |_| look(&pool))?;
    // Given back inside its transaction. The rollback keeps the lock.
    cycle(c, server, "PgPool snapshot dropped", "on", READER_SETS,
        &mut |_| {
            let mut snapshot = snapshots.snapshot().map_err(text)?;
            state(snapshot.lookup("peeked", "id", LookupKey::Uuid(&KEY), &fields)).map(|_| ())
        },
        &mut |_| look(&snapshots))?;
    for (pool, sessions, reuses) in [(&pool, 2, 8), (&snapshots, 1, 4)] {
        let stats = pool.stats();
        c.ok(stats.opens == sessions && stats.discards == 0 && stats.reuses == reuses && (stats.idle_read + stats.idle_write) as u64 == sessions,
            &format!("PgPool: one session each way, used again: {} opens, {} reuses, {} discards", stats.opens, stats.reuses, stats.discards));
    }
    Ok(())
}

fn open(server: &Server) -> Result<Db<PgBackend>, String> {
    Db::open(backend(&server.schema)?, example::schema(), Vec::new(), PoolConfig { readers: 1, ..default_config() }).map_err(text)
}

/// One write path of `Db`: the use that leaves something commits (`keep`) or is given up.
fn runtime_write(c: &mut Checks, server: &mut Server, path: &str, keep: bool) -> Result<(), String> {
    let schema = example::schema();
    let mut db = open(server)?;
    let mut n = 0;
    let mut insert = |keep: bool| {
        n += 1;
        let def = schema.entity(TAG).ok_or_else(|| "no tag".to_string())?;
        let mut row = Changeset::for_insert(def);
        row.put(TAG_NAME, Value::Text(format!("{} {}", path, n)));
        let row = row.validate().map_err(|_| "tag".to_string())?;
        match db.transaction(move |tx| {
            tx.insert(&row)?;
            if keep { Ok(()) } else { Err(DbError::Misuse("given up".to_string())) }
        }) {
            Err(DbError::Misuse(m)) if !keep && m == "given up" => Ok(()),
            r => r.map_err(text),
        }
    };
    let writes = std::cell::RefCell::new(&mut insert);
    cycle(c, server, path, "off", WRITER_SETS,
        &mut |_| (*writes.borrow_mut())(keep),
        &mut |s| { (*writes.borrow_mut())(true)?; s.seen() })
}

fn runtime_read(c: &mut Checks, server: &mut Server) -> Result<(), String> {
    // The entity `note` becomes a view, and the body of its only row says what the reader's session looks like.
    server.admin.exec_sql(&format!(
        "INSERT INTO {0}.note (title, body, priority, pinned, status, created_day) VALUES ('one', '', 3, 0, 'draft', 0);
         ALTER TABLE {0}.note RENAME TO note_rows;
         CREATE VIEW {0}.note AS SELECT id, title, {0}.peek() AS body, priority, pinned, status, created_day, due_day, author FROM {0}.note_rows",
        server.schema))?;
    let db = open(server)?;
    let all = Select { entity: NOTE, filter: Filter::All, order: vec![(Col::Id, Dir::Asc)], limit: None, offset: 0 };
    let look = || {
        let all = all.clone();
        db.read(move |tx| match tx.select(&all)?.first() {
            Some(row) => Ok(row.text(NOTE_BODY).to_string()),
            None => Err(DbError::Misuse("no state".to_string())),
        }).map_err(text)
    };
    cycle(c, server, "Db read", "on", READER_SETS, &mut |_| look().map(|_| ()), &mut |_| look())
}

pub fn live_checks(c: &mut Checks, pg: &PgBackend) {
    let run = |c: &mut Checks| -> Result<(), String> {
        // The writer makes the schema; `migrate` makes the table `tag`.
        drop(pg.connect(OpenMode::ReadWrite).map_err(text)?);
        let mut db = Db::open(backend(pg.schema())?, example::schema(), Vec::new(), default_config()).map_err(text)?;
        db.migrate(MigratePolicy::Safe).map_err(text)?;
        drop(db);
        let mut server = Server { admin: AdminClient::connect()?, schema: pg.schema().to_string() };
        server.admin.exec_sql(&SETUP.replace("{s}", pg.schema()).replace("{lock}", &LOCK.to_string()))?;
        let runs = [
            native(c, &mut server),
            runtime_write(c, &mut server, "Db write", true),
            runtime_write(c, &mut server, "Db write rolled back", false),
            runtime_read(c, &mut server),
        ];
        for e in runs.into_iter().filter_map(|r| r.err()) {
            c.fail(e);
        }
        Ok(())
    };
    if let Err(e) = run(c) {
        c.fail(e);
    }
}
