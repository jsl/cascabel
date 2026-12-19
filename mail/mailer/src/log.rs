//! The logging seam, as `jobs` has it: every event is a typed value made only of numbers,
//! flags and codes written in this crate's source (`&'static str`), so an implementation
//! (observe's `Log`, through `ToLog`) can write it as one structured line, and no address,
//! subject, header, body, key or credential can reach a log line: no variant holds one.

use std::sync::Mutex;

/// What happened to one message.
#[derive(Clone, Copy, PartialEq, Debug)]
pub enum MailEvent {
    /// A server accepted the message: its reply code, the number of recipients, the size.
    Sent { code: u16, recipients: u32, bytes: u64 },
    /// The delivery log (or the outbox) says a server accepted it before; nothing was sent.
    AlreadySent,
    /// Delivery failed: the error's stable code (`MailError::code`), whether a retry may
    /// succeed (`MailError::transient`), and the server's reply code (0 if none).
    Failed { code: &'static str, transient: bool, reply: u16 },
}

/// Where events go. Implementations must not block for long: senders call it inline.
pub trait MailLog: Send + Sync + 'static {
    fn record(&self, event: MailEvent);
}

/// Discards every event (the default of every `Mailer`).
pub struct NoLog;

impl MailLog for NoLog {
    fn record(&self, _event: MailEvent) {}
}

/// Keeps every event, for tests.
pub struct MemoryLog {
    events: Mutex<Vec<MailEvent>>,
}

impl MemoryLog {
    pub fn new() -> MemoryLog {
        MemoryLog { events: Mutex::new(Vec::new()) }
    }

    pub fn events(&self) -> Vec<MailEvent> {
        self.events.lock().unwrap().clone()
    }
}

impl MailLog for MemoryLog {
    fn record(&self, event: MailEvent) {
        self.events.lock().unwrap().push(event);
    }
}
