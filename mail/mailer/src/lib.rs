//! cascabel_mailer: the app-facing half of outbound email, in Rattle's Rust dialect.
//!
//! - `decl`: `MailDecl`, the declaration of one mail an app can send (name, purpose, typed
//!   arguments, subject and body builders), and `describe`, which renders every declared mail
//!   and the mailer's transport as a Markdown table and as JSON.
//! - `deliver`: the `Transport` trait, the plain TCP transport, `Mailer` (where and how mail
//!   leaves), and `deliver`, which drives `cascabel_mail::Session` over a transport.
//! - `outbox`: the queue seam. `MailJob` (rendered bytes, envelope, idempotency key), the
//!   `Outbox` trait the jobs library implements, the `DeliveryLog` trait that makes a retry
//!   skip a message a server already accepted, and in-memory versions of both for tests.
//!
//! - `testing`: the in-memory test sink (`MemSink`, `MemTransport`, `Captured`, `Failure`),
//!   selected only by the named opt-in `Mailer::in_memory_test_sink`.
//! - `log`, `observe`: the logging seam (`MailEvent`, `MailLog`) and `ToLog`, which writes
//!   every event through a `cascabel_observe` `Log`. Events hold only codes and numbers.
//! - `memory`: `MemoryTransport` and `MemoryInbox`, an in-memory SMTP transport (`EHLO`,
//!   `STARTTLS`, `AUTH PLAIN`, `MAIL FROM`, `RCPT TO`, `DATA`, `QUIT`) for app tests.
//!   The jobs-backed durable outbox is the crate `cascabel_mail_queue` (`mail/queue/`).
//!
//! Everything that reads a byte a server chose, and every byte of a message, is decided in
//! the plain-Rattle crate `cascabel_mail`; this crate moves bytes and holds declarations.

pub mod decl;
pub mod deliver;
pub mod log;
pub mod memory;
pub mod observe;
pub mod outbox;
pub mod testing;

pub use cascabel_mail::message::push_date;
pub use cascabel_mail::read::{read, ReadAttachment, ReadMailbox, ReadMessage};
pub use cascabel_mail::{
    Address, Attachment, Body, Credentials, Domain, Envelope, ExtName, Io, MailError, Mailbox, Media, Message,
    PlainBody, Security, Session, Stage, Stamp, Step, Text,
};
pub use decl::{describe, text, Catalog, Content, Described, MailArgs, MailDecl, Param, ParamKind};
pub use deliver::{connect_any, connect_within, deliver, stamp, Clock, Connection, Entropy, FixedClock, Mailer, OsEntropy, SeqEntropy, SystemClock, TcpTransport, Transport, CONNECT_LIMIT};
pub use log::{MailEvent, MailLog, MemoryLog, NoLog};
pub use memory::{MemoryInbox, MemoryTransport, SentMail};
pub use observe::ToLog;
pub use outbox::{send_job, DeliveryLog, MailJob, MailKey, MemDeliveryLog, MemOutbox, Outbox, Outcome};
pub use testing::{Captured, Failure, MemSink, MemTransport, ReplyCode, Verb};
