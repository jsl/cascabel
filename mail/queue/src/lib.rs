//! cascabel_mail_queue: outbound email through the jobs library's durable outbox (Rust
//! dialect, tested).
//!
//! An app renders a message inside its request, posts it in the same write transaction as
//! its own rows, and a jobs worker sends it afterwards:
//!
//! ```text
//! let mail = mail_outbox("send_mail")?;                       // an OutboxDecl<Rendered>
//! let registry = Registry::new().deliver(&mail, send::<App>); // App: SendsMail
//! db.transaction(|tx| {
//!     let id = tx.insert(&row)?;
//!     let rendered = Rendered::new(&message, &stamp(&clock, &mut entropy)).map_err(..)?;
//!     jobs.post(tx, &mail, &Key::new(b"invite-42-ann")?, &rendered).map_err(db_error)?;
//!     Ok(id)
//! })
//! ```
//!
//! What holds, and why:
//! - **Queued exactly when the app's write commits** (type): `Jobs::post` takes the
//!   transaction's `WriteTx`, and `Posted` cannot be made otherwise (`jobs/broken/`).
//! - **The same bytes on every attempt**: the parcel is the rendered message (its
//!   Message-ID and Date included), so a retry resends exactly what was posted.
//! - **At least once, never twice after it was stored as sent**: a parcel delivered once is
//!   never handed to `send` again (`cascabel_jobs::Parcel::dispatch`, proved); a process that
//!   dies between the server's 250 and the stored decision sends again (same Message-ID).
//! - **Bounded retries**: transient failures (`MailError::transient`: 4xx replies, IO) retry
//!   on the kind's backoff until its `max_attempts`; anything else fails the job at once.
//! - **No secret in the database**: the parcel holds the envelope and the rendered message,
//!   never credentials; the mailer (and its credentials) comes from the app's state.

use cascabel_jobs_worker::{Backoff, Claim, Delivery, FailReason, JobError, OutboxDecl, Parcel, Settled};
use cascabel_mail::{Address, Envelope, MailError, Message, Stamp};
use cascabel_mailer::{Mailer, Transport};

/// The most recipients a parcel may carry.
pub const MAX_RECIPIENTS: usize = 1000;

/// A message ready to send: its envelope and its rendered bytes.
#[derive(Clone)]
pub struct Rendered {
    envelope: Envelope,
    message: Vec<u8>,
}

impl Rendered {
    /// Renders `message` with `stamp` (its Date and Message-ID) and pairs it with its envelope.
    pub fn new(message: &Message, stamp: &Stamp) -> Result<Rendered, MailError> {
        let envelope = match message.envelope() {
            Some(e) => e,
            None => return Err(MailError::Invalid),
        };
        if envelope.recipients().len() > MAX_RECIPIENTS {
            return Err(MailError::Invalid);
        }
        Ok(Rendered { envelope, message: message.render(stamp) })
    }

    pub fn envelope(&self) -> &Envelope {
        &self.envelope
    }

    pub fn message(&self) -> &[u8] {
        &self.message
    }
}

fn push_len(out: &mut Vec<u8>, n: usize) {
    out.push((n >> 8) as u8);
    out.push((n & 0xff) as u8);
}

fn read_len(bytes: &[u8], at: usize) -> Option<usize> {
    if at + 2 > bytes.len() {
        return None;
    }
    Some(((bytes[at] as usize) << 8) | bytes[at + 1] as usize)
}

fn read_address(bytes: &[u8], at: &mut usize) -> Option<Address> {
    let n = read_len(bytes, *at)?;
    let start = *at + 2;
    if start + n > bytes.len() {
        return None;
    }
    *at = start + n;
    Address::parse(&bytes[start..start + n])
}

/// Stored as: the recipient count (2 bytes), the sender and each recipient as a 2-byte
/// length and the address, then the message. Decoding parses every address again with
/// `Address::parse` (proved byte classes), so a row edited by hand cannot inject a command
/// into the SMTP envelope; it fails the job instead (`bad_payload`).
impl Parcel for Rendered {
    fn encode(&self, out: &mut Vec<u8>) {
        let to = self.envelope.recipients();
        push_len(out, to.len());
        let from = self.envelope.from().to_bytes();
        push_len(out, from.len());
        out.extend_from_slice(&from);
        for a in to.iter() {
            let b = a.to_bytes();
            push_len(out, b.len());
            out.extend_from_slice(&b);
        }
        out.extend_from_slice(&self.message);
    }

    fn decode(bytes: &[u8]) -> Option<Rendered> {
        let count = read_len(bytes, 0)?;
        if count == 0 || count > MAX_RECIPIENTS {
            return None;
        }
        let mut at = 2;
        let from = read_address(bytes, &mut at)?;
        let mut to = Vec::new();
        for _ in 0..count {
            to.push(read_address(bytes, &mut at)?);
        }
        let envelope = Envelope::new(from, to)?;
        Some(Rendered { envelope, message: bytes[at..].to_vec() })
    }
}

/// An outbox kind for email with defaults that suit a mail relay: 8 attempts, exponential
/// backoff from 30 s to 1 h, a 10-minute lease (SMTP allows a 10-minute wait for the final
/// reply). Use `OutboxDecl::new` for other numbers.
pub fn mail_outbox(name: &'static str) -> Result<OutboxDecl<Rendered>, JobError> {
    OutboxDecl::new(name, 8, Backoff::exponential(30_000, 3_600_000)?, 600_000)
}

/// What `send` needs from the app's state: the mailer, and a way to open its transport.
pub trait SendsMail {
    type Conn: Transport;
    fn mailer(&self) -> &Mailer;
    fn connect(&self) -> Result<Self::Conn, MailError>;
}

/// What one delivery attempt did, before the claim is settled (for tests and custom senders).
#[derive(Clone, Copy)]
pub enum Attempt {
    /// A server accepted it with this code: the job completes and the parcel is delivered.
    Accepted(u16),
    /// A transient failure: the job retries on the kind's backoff (dead after the last attempt).
    Transient(MailError),
    /// A permanent failure: the job fails now.
    Permanent(MailError),
}

/// Sends one rendered message through `state`'s mailer and logs the result in its log.
pub fn attempt<S: SendsMail>(state: &S, rendered: &Rendered) -> Attempt {
    let mailer = state.mailer();
    let result = match state.connect() {
        Ok(mut transport) => {
            mailer.deliver(&mut transport, rendered.envelope.clone(), rendered.message.clone(), &mut |_code| {})
        }
        Err(e) => Err(e),
    };
    mailer.record_result(&rendered.envelope, &rendered.message, &result);
    match result {
        Ok(code) => Attempt::Accepted(code),
        Err(e) if e.transient() => Attempt::Transient(e),
        Err(e) => Attempt::Permanent(e),
    }
}

/// The sender to register: `Registry::new().deliver(&mail, send::<App>)`.
pub fn send<S: SendsMail>(state: &S, delivery: Delivery<Rendered>, claim: Claim) -> Settled {
    match attempt(state, delivery.item()) {
        Attempt::Accepted(_) => claim.complete(),
        Attempt::Transient(_) => claim.retry(),
        Attempt::Permanent(_) => claim.fail(FailReason::Permanent),
    }
}
