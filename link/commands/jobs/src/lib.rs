//! Relay into the existing jobs outbox in a separate durable worker database.
use cascabel_delivery::Intent;
use cascabel_jobs_worker::{db_error, Jobs, Key, OutboxDecl, Parcel};
use db_query::{Backend, DbError};
use db_runtime::Db;
use std::any::Any;

/// A stable, unique namespace per source database. Keep it across worker restarts.
pub fn enqueue<B: Backend, P: Parcel + Any + Send, F: FnOnce(Intent) -> P>(
    db: &mut Db<B>, jobs: &Jobs, namespace: u64, kind: OutboxDecl<P>, intent: Intent, encode: F,
) -> Result<(), DbError> {
    let key = Key::new(format!("command_{}_{}", namespace, intent.id).as_bytes())
        .ok_or_else(|| DbError::Misuse("invalid delivery key".to_string()))?;
    let parcel = encode(intent);
    let jobs = jobs.clone();
    db.transaction(move |tx| {
        jobs.post(tx, &kind, &key, &parcel).map_err(db_error)?;
        Ok(())
    })
}
