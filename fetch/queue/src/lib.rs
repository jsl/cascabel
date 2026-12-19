//! cascabel_fetch_queue: outbound HTTP calls and webhook deliveries through the jobs
//! library's durable outbox (Rust dialect, tested).
//!
//! An app posts the call in the same write transaction as its own rows, and a jobs worker
//! makes it afterwards:
//!
//! ```text
//! let calls = call_outbox("charge")?;                              // OutboxDecl<Call>
//! let registry = Registry::new().deliver(&calls, send_call::<App>); // App: SendsHttp
//! db.transaction(|tx| {
//!     let id = tx.insert(&order)?;
//!     let call = Call::post(b"payments", ContentType::Json, body).segment(b"charges");
//!     jobs.post(tx, &calls, &Key::new(b"order-42-charge")?, &call).map_err(db_error)?;
//!     Ok(id)
//! })
//! ```
//!
//! What holds, and why:
//! - **Queued exactly when the app's write commits** (type): `Jobs::post` takes the
//!   transaction's `WriteTx`, and `Posted` cannot be made otherwise (`jobs/broken/`).
//! - **Only declared endpoints**: a `Call` names its endpoint, and the sender builds the
//!   request through `OutboundDecl::find` and `request`, so the address checks, path
//!   encoding and limits of `cascabel_fetch` (proved) apply as to any request. A call whose
//!   endpoint is no longer declared fails (`bad_payload` is not used: it is a permanent
//!   failure with the code `fetch.decl.unknown_endpoint` in the log).
//! - **The idempotency key travels**: every attempt sends the outbox key as
//!   `Idempotency-Key` (and as the webhook id), so a receiver can drop the repeat that
//!   at-least-once delivery allows.
//! - **Bounded retries**: no answer, 408, 425, 429 and 5xx retry on the kind's backoff (a
//!   webhook on its proved schedule, `retry_delay`) until `max_attempts`; anything else
//!   fails now.
//! - **No secret in the database**: a `Call` has no header field, and a `HookPost` no key.
//!   Authorization headers come from `SendsHttp::authorize` and webhook signing keys from
//!   the app's `OutboundHook`s, at send time.

use cascabel_fetch_shell::{
    hook_request, retryable_status, transient, unix_now, Client, ContentType, EndpointId, FetchError, Method,
    OutboundHook, Request, RequestBuilder, Response,
};
use cascabel_jobs_worker::{Backoff, Claim, Delivery, FailReason, JobError, Key, OutboxDecl, Parcel, Settled};
use cascabel_webhook::{delivery_retryable, retry_delay, MAX_DELIVERY_ATTEMPTS};

/// One outbound call to a declared endpoint, as stored: the endpoint's declared name, the
/// method, path segments and query parameters (each percent-encoded when the request is
/// built), and an optional body. There are no headers: credentials are added at send time.
#[derive(Clone)]
pub struct Call {
    endpoint: Vec<u8>,
    method: Method,
    segments: Vec<Vec<u8>>,
    query: Vec<(Vec<u8>, Vec<u8>)>,
    body: Option<(ContentType, Vec<u8>)>,
}

impl Call {
    /// A call of `method` to the endpoint declared as `endpoint`, without a body.
    pub fn new(endpoint: &[u8], method: Method) -> Call {
        Call { endpoint: endpoint.to_vec(), method, segments: Vec::new(), query: Vec::new(), body: None }
    }

    /// A POST with a body.
    pub fn post(endpoint: &[u8], content_type: ContentType, body: Vec<u8>) -> Call {
        let mut c = Call::new(endpoint, Method::Post);
        c.body = Some((content_type, body));
        c
    }

    pub fn segment(mut self, segment: &[u8]) -> Call {
        self.segments.push(segment.to_vec());
        self
    }

    pub fn query(mut self, key: &[u8], value: &[u8]) -> Call {
        self.query.push((key.to_vec(), value.to_vec()));
        self
    }

    pub fn body(mut self, content_type: ContentType, bytes: Vec<u8>) -> Call {
        self.body = Some((content_type, bytes));
        self
    }

    pub fn endpoint(&self) -> &[u8] {
        &self.endpoint
    }

    pub fn method(&self) -> Method {
        self.method
    }
}

fn method_code(m: Method) -> u8 {
    match m {
        Method::Get => 0,
        Method::Head => 1,
        Method::Post => 2,
        Method::Put => 3,
        Method::Patch => 4,
        Method::Delete => 5,
    }
}

fn method_of(b: u8) -> Option<Method> {
    match b {
        0 => Some(Method::Get),
        1 => Some(Method::Head),
        2 => Some(Method::Post),
        3 => Some(Method::Put),
        4 => Some(Method::Patch),
        5 => Some(Method::Delete),
        _ => None,
    }
}

fn type_code(c: ContentType) -> u8 {
    match c {
        ContentType::Json => 1,
        ContentType::Form => 2,
        ContentType::Text => 3,
        ContentType::OctetStream => 4,
    }
}

fn type_of(b: u8) -> Option<ContentType> {
    match b {
        1 => Some(ContentType::Json),
        2 => Some(ContentType::Form),
        3 => Some(ContentType::Text),
        4 => Some(ContentType::OctetStream),
        _ => None,
    }
}

fn put(out: &mut Vec<u8>, bytes: &[u8]) {
    let n = bytes.len() as u32;
    out.extend_from_slice(&n.to_be_bytes());
    out.extend_from_slice(bytes);
}

/// Reads a length-prefixed field at `*at`.
fn take<'a>(bytes: &'a [u8], at: &mut usize) -> Option<&'a [u8]> {
    if *at + 4 > bytes.len() {
        return None;
    }
    let n = u32::from_be_bytes([bytes[*at], bytes[*at + 1], bytes[*at + 2], bytes[*at + 3]]) as usize;
    let start = *at + 4;
    if n > bytes.len() - start {
        return None;
    }
    *at = start + n;
    Some(&bytes[start..start + n])
}

fn count(bytes: &[u8], at: &mut usize) -> Option<usize> {
    let b = take(bytes, at)?;
    if b.len() != 2 {
        return None;
    }
    Some(((b[0] as usize) << 8) | b[1] as usize)
}

fn put_count(out: &mut Vec<u8>, n: usize) {
    put(out, &[(n >> 8) as u8, (n & 0xff) as u8]);
}

/// Stored as length-prefixed fields: endpoint, method, segments, query pairs, then the
/// content type (0 for none) and the body. Every field is checked again when the request
/// is built, so an edited row cannot leave the declared endpoint.
impl Parcel for Call {
    fn encode(&self, out: &mut Vec<u8>) {
        put(out, &self.endpoint);
        put(out, &[method_code(self.method)]);
        put_count(out, self.segments.len());
        for s in self.segments.iter() {
            put(out, s);
        }
        put_count(out, self.query.len());
        for (k, v) in self.query.iter() {
            put(out, k);
            put(out, v);
        }
        match &self.body {
            Some((t, b)) => {
                put(out, &[type_code(*t)]);
                put(out, b);
            }
            None => put(out, &[0]),
        }
    }

    fn decode(bytes: &[u8]) -> Option<Call> {
        let mut at = 0;
        let endpoint = take(bytes, &mut at)?.to_vec();
        let m = take(bytes, &mut at)?;
        if m.len() != 1 {
            return None;
        }
        let method = method_of(m[0])?;
        let mut segments = Vec::new();
        for _ in 0..count(bytes, &mut at)? {
            segments.push(take(bytes, &mut at)?.to_vec());
        }
        let mut query = Vec::new();
        for _ in 0..count(bytes, &mut at)? {
            let k = take(bytes, &mut at)?.to_vec();
            let v = take(bytes, &mut at)?.to_vec();
            query.push((k, v));
        }
        let t = take(bytes, &mut at)?;
        if t.len() != 1 {
            return None;
        }
        let body = if t[0] == 0 {
            None
        } else {
            Some((type_of(t[0])?, take(bytes, &mut at)?.to_vec()))
        };
        if at != bytes.len() {
            return None;
        }
        Some(Call { endpoint, method, segments, query, body })
    }
}

/// One outbound webhook delivery, as stored: the hook's declared name and the JSON body.
/// The signing key is the hook's (in memory), never stored.
#[derive(Clone, PartialEq)]
pub struct HookPost {
    pub hook: Vec<u8>,
    pub body: Vec<u8>,
}

impl Parcel for HookPost {
    fn encode(&self, out: &mut Vec<u8>) {
        put(out, &self.hook);
        put(out, &self.body);
    }

    fn decode(bytes: &[u8]) -> Option<HookPost> {
        let mut at = 0;
        let hook = take(bytes, &mut at)?.to_vec();
        let body = take(bytes, &mut at)?.to_vec();
        if at != bytes.len() {
            return None;
        }
        Some(HookPost { hook, body })
    }
}

/// An outbox kind for calls: 6 attempts, exponential backoff from 10 s to 10 min, and a lease
/// of 2 minutes (longer than an endpoint's timeout times its own retries).
pub fn call_outbox(name: &'static str) -> Result<OutboxDecl<Call>, JobError> {
    OutboxDecl::new(name, 6, Backoff::exponential(10_000, 600_000)?, 120_000)
}

/// An outbox kind for webhook deliveries: `MAX_DELIVERY_ATTEMPTS` (8) attempts; the waits
/// between them are the proved schedule `retry_delay` (10 s, 1 min, 5 min, 30 min, 2 h, 6 h,
/// 12 h), which `send_hook` asks for with `retry_after` (never sooner than the declared 10 s).
pub fn hook_outbox(name: &'static str) -> Result<OutboxDecl<HookPost>, JobError> {
    OutboxDecl::new(name, MAX_DELIVERY_ATTEMPTS, Backoff::fixed(10_000)?, 120_000)
}

/// What a sender needs from the app's state: the client, and the credentials of a call.
pub trait SendsHttp {
    fn client(&self) -> &Client;
    /// Adds what a call needs at send time (an `Authorization` header from configuration,
    /// say). The default adds nothing.
    fn authorize(&self, _endpoint: EndpointId, builder: RequestBuilder) -> Result<RequestBuilder, FetchError> {
        Ok(builder)
    }
}

/// What `send_hook` needs: the client and the app's outbound hooks (with their keys).
pub trait SendsHooks: SendsHttp {
    fn hooks(&self) -> &[OutboundHook];
}

/// How one attempt ended (for tests and for custom senders that keep the response).
pub enum Attempt {
    /// A 2xx answer.
    Done(Response),
    /// Worth another attempt: no answer (the code), or 408, 425, 429, 5xx (the status).
    Transient(Option<Response>, &'static str),
    /// Not worth another: the error's code, or any other status.
    Permanent(Option<Response>, &'static str),
}

/// The request for `call` with `key` as its `Idempotency-Key`.
pub fn build<S: SendsHttp>(state: &S, call: &Call, key: &Key) -> Result<Request, FetchError> {
    let client = state.client();
    let id = match client.decl().find(call.endpoint()) {
        Some(id) => id,
        None => return Err(FetchError::UnknownEndpoint),
    };
    let mut b = client.request(id, call.method)?;
    for s in call.segments.iter() {
        b = b.segment(s)?;
    }
    for (k, v) in call.query.iter() {
        b = b.query(k, v);
    }
    b = state.authorize(id, b)?;
    b = b.idempotency_key(key.as_bytes())?;
    if let Some((t, body)) = &call.body {
        b = b.body(*t, body.clone())?;
    }
    Ok(b.finish())
}

/// Makes one attempt of `call` (the client logs it).
pub fn attempt_call<S: SendsHttp>(state: &S, call: &Call, key: &Key) -> Attempt {
    let req = match build(state, call, key) {
        Ok(r) => r,
        Err(e) => return Attempt::Permanent(None, e.code()),
    };
    match state.client().send(req) {
        Ok(r) if r.ok() => Attempt::Done(r),
        Ok(r) if retryable_status(r.status) => Attempt::Transient(Some(r), "fetch.status.retryable"),
        Ok(r) => Attempt::Permanent(Some(r), "fetch.status.refused"),
        Err(e) if transient(e) => Attempt::Transient(None, e.code()),
        Err(e) => Attempt::Permanent(None, e.code()),
    }
}

/// The sender for calls: `Registry::new().deliver(&calls, send_call::<App>)`.
pub fn send_call<S: SendsHttp>(state: &S, delivery: Delivery<Call>, claim: Claim) -> Settled {
    match attempt_call(state, delivery.item(), delivery.key()) {
        Attempt::Done(_) => claim.complete(),
        Attempt::Transient(_, _) => claim.retry(),
        Attempt::Permanent(_, _) => claim.fail(FailReason::Permanent),
    }
}

/// Makes one attempt of a webhook delivery at `now` (Unix seconds).
pub fn attempt_hook<S: SendsHooks>(state: &S, post: &HookPost, key: &Key, now: u64) -> Attempt {
    let hook = match state.hooks().iter().find(|h| h.scheme.name() == post.hook.as_slice()) {
        Some(h) => h,
        None => return Attempt::Permanent(None, "fetch.delivery.unknown_hook"),
    };
    let req = match hook_request(state.client(), hook, key.as_bytes(), post.body.clone(), now) {
        Ok(r) => r,
        Err(e) => return Attempt::Permanent(None, e.code()),
    };
    match state.client().send(req) {
        Ok(r) if r.ok() => Attempt::Done(r),
        Ok(r) if delivery_retryable(r.status) => Attempt::Transient(Some(r), "fetch.status.retryable"),
        Ok(r) => Attempt::Permanent(Some(r), "fetch.status.refused"),
        Err(e) if transient(e) => Attempt::Transient(None, e.code()),
        Err(e) => Attempt::Permanent(None, e.code()),
    }
}

/// The sender for webhook deliveries: `Registry::new().deliver(&hooks, send_hook::<App>)`.
/// A transient failure waits `retry_delay(attempt)`; after the 8th attempt it gives up.
pub fn send_hook<S: SendsHooks>(state: &S, delivery: Delivery<HookPost>, claim: Claim) -> Settled {
    match attempt_hook(state, delivery.item(), delivery.key(), unix_now()) {
        Attempt::Done(_) => claim.complete(),
        Attempt::Transient(_, _) => match retry_delay(delivery.attempt()) {
            Some(secs) => claim.retry_after(secs * 1000),
            None => claim.fail(FailReason::Permanent),
        },
        Attempt::Permanent(_, _) => claim.fail(FailReason::Permanent),
    }
}
