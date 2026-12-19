//! The queue seam. An app never talks SMTP inside a request: it renders the message (with an
//! injected clock and randomness) and enqueues a `MailJob`; a worker sends it with
//! `send_job`. The job holds the rendered bytes, so a retry resends exactly the same message,
//! with the same Message-ID.
//!
//! `Outbox` is the minimal interface this library needs from the jobs library (which should
//! enqueue in the same transaction as the app's own write). `DeliveryLog` records, by
//! idempotency key, that a server accepted a message; `send_job` consults it first, so a
//! retry after an acknowledged send does not send again. The window that remains: a crash
//! after the server's 250 and before `record` returns resends once (at least once, never
//! silently zero times).

use std::collections::HashMap;

use cascabel_mail::{Envelope, MailError, Message, Stamp};

use crate::deliver::{Mailer, Transport};
use crate::log::MailEvent;

/// An idempotency key: 1 to 64 bytes of letters, digits and `-_.:`.
#[derive(Clone, PartialEq, Eq, Hash)]
pub struct MailKey(Vec<u8>);

impl MailKey {
    pub fn new(text: &[u8]) -> Option<MailKey> {
        if text.is_empty() || text.len() > 64 {
            return None;
        }
        for &b in text {
            let ok = b.is_ascii_alphanumeric() || b == b'-' || b == b'_' || b == b'.' || b == b':';
            if !ok {
                return None;
            }
        }
        Some(MailKey(text.to_vec()))
    }

    pub fn as_bytes(&self) -> &[u8] {
        &self.0
    }
}

/// One message to send: its key, its envelope and its rendered bytes.
pub struct MailJob {
    pub key: MailKey,
    pub envelope: Envelope,
    pub message: Vec<u8>,
}

impl MailJob {
    /// Renders `message` with `stamp` and pairs it with its envelope.
    pub fn new(key: MailKey, message: &Message, stamp: &Stamp) -> Result<MailJob, MailError> {
        let envelope = match message.envelope() {
            Some(e) => e,
            None => return Err(MailError::Invalid),
        };
        Ok(MailJob { key, envelope, message: message.render(stamp) })
    }
}

/// Where jobs wait to be sent (the jobs library implements this durably).
pub trait Outbox {
    fn enqueue(&mut self, job: MailJob) -> Result<(), MailError>;
}

/// What servers have accepted, by key.
pub trait DeliveryLog {
    fn acknowledged(&self, key: &MailKey) -> bool;
    fn record(&mut self, key: &MailKey, code: u16) -> Result<(), MailError>;
}

/// How a job ended.
#[derive(Clone, Copy, PartialEq, Debug)]
pub enum Outcome {
    /// A server accepted it now, with this code.
    Sent(u16),
    /// The log says a server accepted it before; nothing was sent.
    AlreadySent,
}

/// Sends one job unless the log says it was accepted before. `connect` opens the transport.
pub fn send_job<T: Transport>(
    job: &MailJob,
    log: &mut dyn DeliveryLog,
    mailer: &Mailer,
    connect: &mut dyn FnMut(&Mailer) -> Result<T, MailError>,
) -> Result<Outcome, MailError> {
    if log.acknowledged(&job.key) {
        mailer.record(MailEvent::AlreadySent);
        return Ok(Outcome::AlreadySent);
    }
    let mut transport = match connect(mailer) {
        Ok(t) => t,
        Err(e) => {
            mailer.record_result(&job.envelope, &job.message, &Err(e));
            return Err(e);
        }
    };
    let mut recorded: Result<(), MailError> = Ok(());
    let key = job.key.clone();
    let sent = mailer.deliver(&mut transport, job.envelope.clone(), job.message.clone(), &mut |code| {
        recorded = log.record(&key, code);
    });
    mailer.record_result(&job.envelope, &job.message, &sent);
    let code = sent?;
    recorded?;
    Ok(Outcome::Sent(code))
}

/// An in-memory outbox (tests, examples).
pub struct MemOutbox {
    pub jobs: Vec<MailJob>,
}

impl MemOutbox {
    pub fn new() -> MemOutbox {
        MemOutbox { jobs: Vec::new() }
    }
}

impl Outbox for MemOutbox {
    fn enqueue(&mut self, job: MailJob) -> Result<(), MailError> {
        self.jobs.push(job);
        Ok(())
    }
}

/// An in-memory delivery log (tests, examples).
pub struct MemDeliveryLog {
    pub accepted: HashMap<MailKey, u16>,
}

impl MemDeliveryLog {
    pub fn new() -> MemDeliveryLog {
        MemDeliveryLog { accepted: HashMap::new() }
    }
}

impl DeliveryLog for MemDeliveryLog {
    fn acknowledged(&self, key: &MailKey) -> bool {
        self.accepted.contains_key(key)
    }

    fn record(&mut self, key: &MailKey, code: u16) -> Result<(), MailError> {
        self.accepted.insert(key.clone(), code);
        Ok(())
    }
}
