//! Worker threads and deadlines live in the IO shell. The pending handle is linear.
pub mod pending;
pub mod pool;
pub use pending::{Pending, Poll};
pub use pool::{Dispatch, Completion};
pub mod listener;
