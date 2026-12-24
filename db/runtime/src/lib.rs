//! db_runtime: the concurrent runtime of cascabel-db (DESIGN.md section 7).
//!
//! One writer thread and N reader threads, each owning one backend connection; bounded
//! queues for back-pressure; tickets as join handles; write transactions retried on `Busy`
//! with exponential backoff, checked against the store rules before commit, and rolled back
//! on any error. Rust dialect: only `std::sync::{Arc, Mutex, Condvar}`, atomics,
//! `VecDeque`, `std::thread` and `std::time` are used, so the same source is Rust.

mod pool;
mod queue;
mod retry;
mod ticket;
mod tx;
pub mod selfcheck;

pub use pool::{default_config, Db, DbReader, PoolConfig, PoolStats, TxError, TxFailure};
pub use queue::BoundedQueue;
pub use retry::{backoff_ms, default_retry, RetryPolicy};
pub use selfcheck::self_check;
pub use ticket::{ticket, Reply, Ticket};
pub use tx::{ReadTx, WriteTx};
