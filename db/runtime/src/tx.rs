//! Transaction handles and the attempt loops that run on worker threads.
//!
//! `ReadTx` and `WriteTx` wrap `&mut C` and `&Schema` and delegate to `db_query`'s store
//! functions. Neither exposes the connection, a `Statement`, or `begin`/`commit`, so the
//! only way to touch the database from inside `Db::read`/`Db::transaction` is through
//! validated rows and typed queries.

use crate::retry::{attempts, sleep_backoff, RetryPolicy};
// The store functions of DESIGN 5.5 live in `db_query::store`.
use db_query::store;
use db_query::{is_retryable, Connection, DbError, Filter, Select, StoreRule, TxMode};
use db_schema::{Row, Schema, ValidRow, Value};
use std::sync::atomic::{AtomicU64, Ordering};

/// Reads only: get, get_by, select, referencing, count; each delegates to db_query::store.
pub struct ReadTx<'a, C: Connection> {
    conn: &'a mut C,
    schema: &'a Schema,
}

/// Everything ReadTx has, plus insert, update, delete, delete_where.
pub struct WriteTx<'a, C: Connection> {
    conn: &'a mut C,
    schema: &'a Schema,
}

macro_rules! read_methods {
    () => {
        pub fn schema(&self) -> &Schema {
            self.schema
        }
        pub fn get(&mut self, entity: usize, id: i64) -> Result<Option<Row>, DbError> {
            store::get(self.conn, self.schema, entity, id)
        }
        pub fn get_by(&mut self, entity: usize, unique: usize, key: &[Value]) -> Result<Option<Row>, DbError> {
            store::get_by(self.conn, self.schema, entity, unique, key)
        }
        pub fn select(&mut self, query: &Select) -> Result<Vec<Row>, DbError> {
            store::select(self.conn, self.schema, query)
        }
        pub fn referencing(&mut self, entity: usize, field: usize, target_id: i64) -> Result<Vec<Row>, DbError> {
            store::referencing(self.conn, self.schema, entity, field, target_id)
        }
        pub fn count(&mut self, entity: usize, filter: Filter) -> Result<u64, DbError> {
            store::count(self.conn, self.schema, entity, filter)
        }
    };
}

impl<'a, C: Connection> ReadTx<'a, C> {
    pub(crate) fn new(conn: &'a mut C, schema: &'a Schema) -> ReadTx<'a, C> {
        ReadTx { conn, schema }
    }
    read_methods!();
}

impl<'a, C: Connection> WriteTx<'a, C> {
    pub(crate) fn new(conn: &'a mut C, schema: &'a Schema) -> WriteTx<'a, C> {
        WriteTx { conn, schema }
    }
    read_methods!();
    pub fn insert(&mut self, row: &ValidRow) -> Result<i64, DbError> {
        store::insert(self.conn, self.schema, row)
    }
    pub fn update(&mut self, row: &ValidRow) -> Result<(), DbError> {
        store::update(self.conn, self.schema, row)
    }
    pub fn delete(&mut self, entity: usize, id: i64) -> Result<bool, DbError> {
        store::delete(self.conn, self.schema, entity, id)
    }
    pub fn delete_where(&mut self, entity: usize, filter: Filter) -> Result<u64, DbError> {
        store::delete_where(self.conn, self.schema, entity, filter)
    }
}

fn abandon<C: Connection>(conn: &mut C) {
    if conn.in_transaction() {
        // A failed rollback is ignored: the original error is what the caller needs.
        let _ = conn.rollback();
    }
}

/// One write attempt: begin(Write) -> work -> check_rules -> commit. An error says whether
/// COMMIT was tried.
fn write_attempt<C, R, W>(conn: &mut C, schema: &Schema, rules: &[StoreRule<C>], work: &W) -> Result<R, (DbError, bool)>
where
    C: Connection,
    W: Fn(&mut C, &Schema) -> Result<R, DbError>,
{
    let done = match conn.begin(TxMode::Write) {
        Ok(()) => work(conn, schema),
        Err(error) => Err(error),
    };
    let result = match done {
        Ok(result) => result,
        Err(error) => return Err((error, false)),
    };
    if let Err(error) = store::check_rules(conn, schema, rules) {
        return Err((error, false));
    }
    match conn.commit() {
        Ok(()) => Ok(result),
        Err(error) => Err((error, true)),
    }
}

/// The write-transaction loop of DESIGN 7.3. `Busy` from begin, work, the rules or commit
/// rolls back, sleeps `backoff_ms`, and reruns `work`; after the last attempt it is `Busy`.
/// Any other error (including `Rule`) rolls back and is returned as is, with whether COMMIT was
/// tried (false for `Busy`, which means it did not commit). `starting` runs before each attempt,
/// so that a caller can forget what the attempt before left behind: `work` does not run when
/// `begin` fails.
pub(crate) fn run_write<C, R, W>(
    conn: &mut C,
    schema: &Schema,
    rules: &[StoreRule<C>],
    policy: &RetryPolicy,
    retries: &AtomicU64,
    starting: &dyn Fn(),
    work: &W,
) -> Result<R, (DbError, bool)>
where
    C: Connection,
    W: Fn(&mut C, &Schema) -> Result<R, DbError>,
{
    abandon(conn);
    let limit = attempts(policy);
    let mut attempt: u32 = 0;
    loop {
        starting();
        match write_attempt(conn, schema, rules, work) {
            Ok(result) => return Ok(result),
            Err((error, commit_tried)) => {
                abandon(conn);
                if !is_retryable(&error) {
                    return Err((error, commit_tried));
                }
                attempt += 1;
                if attempt >= limit {
                    return Err((DbError::Busy, false));
                }
                retries.fetch_add(1, Ordering::Relaxed);
                sleep_backoff(policy, attempt - 1);
            }
        }
    }
}

/// The read loop: `Busy` is retried only at `begin`; `work` runs at most once. The read
/// transaction is always rolled back (there is nothing to commit).
pub(crate) fn run_read<C, R, W>(
    conn: &mut C,
    schema: &Schema,
    policy: &RetryPolicy,
    retries: &AtomicU64,
    work: W,
) -> Result<R, DbError>
where
    C: Connection,
    W: FnOnce(&mut C, &Schema) -> Result<R, DbError>,
{
    abandon(conn);
    let limit = attempts(policy);
    let mut attempt: u32 = 0;
    loop {
        match conn.begin(TxMode::Read) {
            Ok(()) => break,
            Err(error) => {
                abandon(conn);
                if !is_retryable(&error) {
                    return Err(error);
                }
                attempt += 1;
                if attempt >= limit {
                    return Err(DbError::Busy);
                }
                retries.fetch_add(1, Ordering::Relaxed);
                sleep_backoff(policy, attempt - 1);
            }
        }
    }
    let result = work(conn, schema);
    abandon(conn);
    result
}
