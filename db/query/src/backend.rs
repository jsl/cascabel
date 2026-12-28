//! The backend interface (DESIGN.md 5.4). Rust dialect: no contracts.
//!
//! Statement-level on purpose: an interpreter (the in-memory backend) and an SQL engine are
//! interchangeable, and no interface anywhere accepts SQL text.
//!
//! Contract for every backend:
//! - `execute` with a query statement, `query` with a non-query, or a statement failing
//!   `statement_check`, is `Misuse`. Outside a transaction each call is its own transaction.
//! - `begin` inside a transaction, or `commit`/`rollback` outside one, is `Misuse`. A write
//!   statement on a `ReadOnly` connection or in a `Read` transaction is `Misuse`.
//! - A failed statement inside a transaction leaves the transaction open and without that
//!   statement's effects; the caller decides whether to roll back.
//! - Constraint failures are `Constraint{..}` with the names of 5.1. Lock contention is `Busy`.
//! - `MetaGet` before `MetaInit` returns zero rows, not an error.

use db_schema::{Schema, Value};
use crate::ast::Statement;
use crate::error::DbError;

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum OpenMode { ReadOnly, ReadWrite }

/// Read: a deferred transaction over one snapshot. Write: takes the write lock up front
/// (BEGIN IMMEDIATE), so contention shows as Busy at `begin`, not in the middle.
#[derive(Clone, Copy, PartialEq, Eq)]
pub enum TxMode { Read, Write }

#[derive(Clone, Copy)]
pub struct Outcome { pub changed: u64, pub last_id: i64 }

pub trait Backend: Send + Sync + 'static {
    type Conn: Connection;
    /// A new, independent connection. The first ReadWrite connection creates the database.
    fn connect(&self, mode: OpenMode) -> Result<Self::Conn, DbError>;
}

/// Used by one thread at a time; may move between threads.
pub trait Connection: Send + 'static {
    /// DDL, MetaInit, MetaPut, Insert, Update, Delete.
    fn execute(&mut self, schema: &Schema, statement: &Statement) -> Result<Outcome, DbError>;
    /// MetaGet, Select, Count. Rows are raw and unchecked.
    fn query(&mut self, schema: &Schema, statement: &Statement) -> Result<Vec<Vec<Value>>, DbError>;
    fn begin(&mut self, mode: TxMode) -> Result<(), DbError>;
    fn commit(&mut self) -> Result<(), DbError>;
    fn rollback(&mut self) -> Result<(), DbError>;
    fn in_transaction(&self) -> bool;
    /// True once this connection can never work again, so its owner should replace it: a lost
    /// session, not a failed statement, `Busy`, or a commit the server refused. It says nothing
    /// about whether the last commit took effect. Must not block. A backend whose connections
    /// cannot be lost keeps this default, and is then never reconnected.
    fn is_broken(&self) -> bool {
        false
    }
    /// Called by a pool after each unit of work, outside a transaction, on a connection that is not
    /// broken: clears the session state that the backend can clear (on PostgreSQL, what `DISCARD ALL` ends:
    /// settings, the role, temporary tables, session-level locks and more). After an error the pool must
    /// drop the connection and never use it again. It may block, for a short bounded time.
    ///
    /// This is not the same as a new connection, and other state may stay. On PostgreSQL a custom setting
    /// (`app.tenant`) that was set once reads as an empty text afterwards, not as NULL, and as no error
    /// where a new session gives one (db/postgres/USAGE.md names more that stays; its list is not complete).
    ///
    /// The default does nothing: it is only for a backend whose connections hold no such state. A
    /// connection that wraps another one MUST forward this call; with the default it turns the reset off.
    fn reset_session(&mut self) -> Result<(), DbError> {
        Ok(())
    }
}
