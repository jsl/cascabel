//! Typed procedures (DESIGN-SERVER-CALLS.md §6.1): a procedure is declared once as a
//! value (`Procedure::read` / `Procedure::write`), from which come the route, the
//! signature hash an island's `call` checks against, the argument shape that is
//! validated before any handler runs, and the reply body (§5.2).
//!
//! The wire universe is `client_expr::wire`: flat records of at most 32 fields of the
//! island language's five types, with bounds. Untrusted JSON reaches this module only
//! as a `cascabel_json::Json` value that the hardened decoder produced;
//! `record_from_json` is a single forward loop over it, in this run-time-checked dialect.

use std::marker::PhantomData;

use crate::cx::Cx;
use crate::http::Response;
use crate::pure::{HeaderName, HeaderValue};
use crate::push::Outbox;

pub use client_expr::wire::{self, Bound, ChanSig, FieldShape, ProcKind, ProcSig, Record, Shape, WireIssue};
pub use client_expr::{Name, Value};

/// At most this many issues go into a 422 body.
pub const MAX_ISSUES: usize = 64;
/// The argument body limits of §5.1 step 4.
pub const ARG_MAX_DEPTH: usize = 3;
pub const ARG_MAX_INPUT: usize = 262144;
/// The request header that carries the signature hash.
pub const SIG_HEADER: &str = "X-Cascabel-Sig";
/// The response header set on a 409 stale signature mismatch.
pub const STALE_HEADER: &str = "X-Cascabel-Stale";
/// Binary record wire format content type (WASM-DESIGN.md §5.1 / §8.2).
pub const RECORD_CONTENT_TYPE: &str = "application/vnd.cascabel.record";
/// Binary error wire format content type (WASM-DESIGN.md §5.2 kind 4).
pub const ERROR_CONTENT_TYPE: &str = "application/vnd.cascabel.error";

/// Wire encoding chosen for a procedure call.
#[derive(Clone, Copy, PartialEq, Debug)]
pub enum ProcFormat {
    Json,
    Record,
}

/// A value-level codec: a shape plus two plain functions. The framework always checks
/// the shape; `enc`/`dec` only move between `T` and positional values, so they hold no
/// validation logic.
pub struct Codec<T> {
    shape: Shape,
    enc: fn(&T) -> Vec<Value>,
    dec: fn(&Record) -> Option<T>,
}

impl<T> Clone for Codec<T> {
    fn clone(&self) -> Codec<T> {
        Codec { shape: self.shape.clone(), enc: self.enc, dec: self.dec }
    }
}

impl<T> Codec<T> {
    pub fn new(shape: Shape, enc: fn(&T) -> Vec<Value>, dec: fn(&Record) -> Option<T>) -> Codec<T> {
        Codec { shape, enc, dec }
    }

    pub fn shape(&self) -> &Shape {
        &self.shape
    }

    /// `enc`, then `Record::new(shape, ..)`: a value that does not conform is refused here.
    pub fn encode(&self, value: &T) -> Result<Record, Vec<WireIssue>> {
        Record::new(&self.shape, (self.enc)(value))
    }

    pub fn decode(&self, record: &Record) -> Option<T> {
        (self.dec)(record)
    }
}

/// The codecs every app needs. `shape` panics on a bad name or bound: that is a bug in
/// the program, found at start-up.
pub mod codec {
    use super::{Bound, Codec, FieldShape, Name, Record, Shape, Value};

    fn unit_enc(_value: &()) -> Vec<Value> {
        Vec::new()
    }
    fn unit_dec(_record: &Record) -> Option<()> {
        Some(())
    }
    /// The empty shape.
    pub fn unit() -> Codec<()> {
        Codec::new(Shape::empty(), unit_enc, unit_dec)
    }

    fn record_enc(value: &Record) -> Vec<Value> {
        value.values().to_vec()
    }
    fn record_dec(record: &Record) -> Option<Record> {
        Some(record.clone())
    }
    /// Dynamic: the record itself (`cascabel_forms` uses it).
    pub fn record(shape: Shape) -> Codec<Record> {
        Codec::new(shape, record_enc, record_dec)
    }

    fn int_enc(value: &i64) -> Vec<Value> {
        vec![Value::Int(*value)]
    }
    fn int_dec(record: &Record) -> Option<i64> {
        match record.values().get(0) {
            Some(Value::Int(v)) => Some(*v),
            _ => None,
        }
    }
    /// One `Int` field.
    pub fn int(field: &'static str, min: i64, max: i64) -> Codec<i64> {
        Codec::new(shape(&[(field, Bound::Int { min, max })]), int_enc, int_dec)
    }

    fn text_enc(value: &String) -> Vec<Value> {
        vec![Value::Str(value.as_bytes().to_vec())]
    }
    fn text_dec(record: &Record) -> Option<String> {
        match record.values().get(0) {
            Some(Value::Str(v)) => match String::from_utf8(v.clone()) {
                Ok(text) => Some(text),
                Err(_) => None,
            },
            _ => None,
        }
    }
    /// One `Str` field, at most `max_bytes` UTF-8 bytes.
    pub fn text(field: &'static str, max_bytes: u32) -> Codec<String> {
        Codec::new(shape(&[(field, Bound::Str { max_bytes })]), text_enc, text_dec)
    }

    /// A shape from `(name, bound)` pairs. Panics on a bad name, a bad bound, a duplicate
    /// name or more than `MAX_FIELDS` fields.
    pub fn shape(fields: &[(&'static str, Bound)]) -> Shape {
        let mut list = Vec::new();
        for (name, bound) in fields.iter() {
            let name = match Name::new(name.as_bytes()) {
                Some(name) => name,
                None => panic!("bad field name {:?}", name),
            };
            list.push(FieldShape { name, bound: *bound });
        }
        match Shape::new(list) {
            Some(shape) => shape,
            None => panic!("bad shape (bound, duplicate name or too many fields)"),
        }
    }
}

/// One issue in a 422 reply. Only these three strings reach the client.
#[derive(Clone, Debug)]
pub struct Issue {
    pub field: String,
    pub code: String,
    pub message: String,
}

/// What a procedure handler may answer instead of a result (§5.2).
#[derive(Clone, Debug)]
pub enum ProcError {
    Invalid(Vec<Issue>),
    Forbidden,
    NotFound,
    Conflict,
    /// The message is logged, never sent.
    Internal(String),
}

impl ProcError {
    pub fn invalid(field: &str, code: &str, message: &str) -> ProcError {
        ProcError::Invalid(vec![Issue { field: field.to_string(), code: code.to_string(), message: message.to_string() }])
    }

    pub fn status(&self) -> u16 {
        match self {
            ProcError::Invalid(_) => 422,
            ProcError::Forbidden => 403,
            ProcError::NotFound => 404,
            ProcError::Conflict => 409,
            ProcError::Internal(_) => 500,
        }
    }
}

/// Wire-level issues: `wire_code_name` as both code and message.
pub fn wire_issues(issues: &[WireIssue]) -> Vec<Issue> {
    let mut out = Vec::new();
    for issue in issues.iter() {
        let code = String::from_utf8_lossy(wire::wire_code_name(issue.code)).to_string();
        out.push(Issue { field: String::from_utf8_lossy(&issue.field).to_string(), code: code.clone(), message: code });
    }
    out
}

/// A namespace for the two constructors.
pub struct Procedure<A, R> {
    marker: PhantomData<fn() -> (A, R)>,
}

/// A procedure that reads state (`&S`).
pub struct ReadProc<A, R> {
    pub(crate) sig: ProcSig,
    pub(crate) args: Codec<A>,
    pub(crate) result: Codec<R>,
}

/// A procedure that writes state (`&mut S`) and may publish.
pub struct WriteProc<A, R> {
    pub(crate) sig: ProcSig,
    pub(crate) args: Codec<A>,
    pub(crate) result: Codec<R>,
}

fn proc_name(name: &'static str) -> Name {
    match Name::new(name.as_bytes()) {
        Some(name) => name,
        None => panic!("bad procedure name {:?}", name),
    }
}

impl<A, R> Procedure<A, R> {
    /// Panics unless `name` is a `Name` (1 to 32 bytes, `[a-z][a-z0-9_]*`).
    pub fn read(name: &'static str, args: Codec<A>, result: Codec<R>) -> ReadProc<A, R> {
        let sig = ProcSig::new(proc_name(name), ProcKind::Read, args.shape().clone(), result.shape().clone());
        ReadProc { sig, args, result }
    }

    pub fn write(name: &'static str, args: Codec<A>, result: Codec<R>) -> WriteProc<A, R> {
        let sig = ProcSig::new(proc_name(name), ProcKind::Write, args.shape().clone(), result.shape().clone());
        WriteProc { sig, args, result }
    }
}

impl<A, R> ReadProc<A, R> {
    /// What `Builder::call` takes and `Islands::link` compares.
    pub fn sig(&self) -> &ProcSig {
        &self.sig
    }
}

impl<A, R> WriteProc<A, R> {
    pub fn sig(&self) -> &ProcSig {
        &self.sig
    }
}

pub type ProcReadFn<S, A, R> = fn(&Cx, &S, A) -> Result<R, ProcError>;
pub type ProcWriteFn<S, A, R> = fn(&Cx, &mut S, A, &mut Outbox) -> Result<R, ProcError>;

fn issue(field: &[u8], code: wire::WireCode) -> WireIssue {
    WireIssue { field: field.to_vec(), code }
}

fn int_of(json: &cascabel_json::Json) -> Option<i64> {
    match json {
        cascabel_json::Json::Number(n) => n.as_i64(),
        _ => None,
    }
}

/// The value of one field at its type, or `None` for the wrong JSON type. An `Int` is a
/// JSON number whose text is an integer in i64's range (`1.0`, `1e2` are refused).
fn field_value(bound: Bound, json: &cascabel_json::Json) -> Option<Value> {
    match bound {
        Bound::Int { .. } => match int_of(json) {
            Some(v) => Some(Value::Int(v)),
            None => None,
        },
        Bound::Bool => match json {
            cascabel_json::Json::Bool(b) => Some(Value::Bool(*b)),
            _ => None,
        },
        Bound::Str { .. } => match json {
            cascabel_json::Json::Str(s) => Some(Value::Str(s.clone())),
            _ => None,
        },
        Bound::Ints { .. } => match json {
            cascabel_json::Json::Array(items) => {
                let mut out = Vec::new();
                for item in items.iter() {
                    match int_of(item) {
                        Some(v) => out.push(v),
                        None => return None,
                    }
                }
                Some(Value::Ints(out))
            }
            _ => None,
        },
        Bound::Strs { .. } => match json {
            cascabel_json::Json::Array(items) => {
                let mut out = Vec::new();
                for item in items.iter() {
                    match item {
                        cascabel_json::Json::Str(s) => out.push(s.clone()),
                        _ => return None,
                    }
                }
                Some(Value::Strs(out))
            }
            _ => None,
        },
    }
}

/// §5.1 step 5: the value is an object; no unknown key (`unknown_field`); every field
/// present (`required`); each field of its type (`wrong_type`); then `Record::new` for the
/// bounds. Every issue is reported, not the first; a non-object is one base issue.
pub fn record_from_json(shape: &Shape, json: &cascabel_json::Json) -> Result<Record, Vec<WireIssue>> {
    let members = match json {
        cascabel_json::Json::Object(members) => members,
        _ => return Err(vec![issue(b"", wire::WireCode::WrongType)]),
    };
    let mut issues = Vec::new();
    for member in members.iter() {
        if shape.index_of(&member.key).is_none() {
            issues.push(issue(&member.key, wire::WireCode::Unknown));
        }
    }
    let mut values = Vec::new();
    for field in shape.fields().iter() {
        let mut found: Option<&cascabel_json::Json> = None;
        for member in members.iter() {
            if member.key.as_slice() == field.name.as_bytes() {
                found = Some(&member.value);
                break;
            }
        }
        match found {
            None => issues.push(issue(field.name.as_bytes(), wire::WireCode::Missing)),
            Some(value) => match field_value(field.bound, value) {
                Some(v) => values.push(v),
                None => issues.push(issue(field.name.as_bytes(), wire::WireCode::WrongType)),
            },
        }
    }
    if issues.len() > 0 {
        return Err(issues);
    }
    Record::new(shape, values)
}

fn header(text: &str) -> HeaderValue {
    match HeaderValue::new(text.as_bytes()) {
        Some(value) => value,
        None => panic!("header value with a control byte: {:?}", text),
    }
}

/// A §5.2 JSON response: the status, `Content-Type: application/json`,
/// `Cache-Control: no-store`.
pub fn json_reply(status: u16, body: Vec<u8>) -> Response {
    Response::new(status)
        .header(HeaderName::ContentType, header("application/json"))
        .header(HeaderName::CacheControl, header("no-store"))
        .body(body)
}

/// `{"err":"NAME"}` with a status: the framework's own refusals (`stale`,
/// `bad_request`, `forbidden`, `internal`).
pub fn err_reply(status: u16, name: &str) -> Response {
    let mut body = b"{\"err\":".to_vec();
    crate::pure::push_json_string(&mut body, name.as_bytes());
    body.push(b'}');
    json_reply(status, body)
}

/// The 422 body: `{"err":"invalid","issues":[["field","code","message"],…]}`, at most
/// `MAX_ISSUES` triples.
pub fn invalid_reply(issues: &[Issue]) -> Response {
    let mut body = b"{\"err\":\"invalid\",\"issues\":[".to_vec();
    let mut n = 0;
    for issue in issues.iter() {
        if n == MAX_ISSUES {
            break;
        }
        if n > 0 {
            body.push(b',');
        }
        body.push(b'[');
        crate::pure::push_json_string(&mut body, issue.field.as_bytes());
        body.push(b',');
        crate::pure::push_json_string(&mut body, issue.code.as_bytes());
        body.push(b',');
        crate::pure::push_json_string(&mut body, issue.message.as_bytes());
        body.push(b']');
        n += 1;
    }
    body.extend_from_slice(b"]}");
    json_reply(422, body)
}

/// §5.2, exactly. `Internal`'s message is logged, never sent.
pub fn proc_response(result: Result<&Record, &ProcError>, shape: &Shape) -> Response {
    match result {
        Ok(record) => {
            let mut body = b"{\"ok\":".to_vec();
            wire::record_json(shape, record, &mut body);
            body.push(b'}');
            json_reply(200, body)
        }
        Err(ProcError::Invalid(issues)) => invalid_reply(issues),
        Err(ProcError::Forbidden) => err_reply(403, "forbidden"),
        Err(ProcError::NotFound) => err_reply(404, "not_found"),
        Err(ProcError::Conflict) => err_reply(409, "conflict"),
        Err(ProcError::Internal(message)) => {
            eprintln!("procedure error: {}", message);
            err_reply(500, "internal")
        }
    }
}

fn push_blob_str(out: &mut Vec<u8>, bytes: &[u8]) {
    out.extend_from_slice(&(bytes.len() as u32).to_le_bytes());
    out.extend_from_slice(bytes);
}

/// Binary record response: status, `Content-Type: application/vnd.cascabel.record`,
/// `Cache-Control: no-store`.
pub fn record_reply(status: u16, body: Vec<u8>) -> Response {
    Response::new(status)
        .header(HeaderName::ContentType, header(RECORD_CONTENT_TYPE))
        .header(HeaderName::CacheControl, header("no-store"))
        .body(body)
}

/// Binary error response (`WASM-DESIGN.md` §5.2 kind 4):
/// `[code: i64 LE][count: u32 LE][count * (field Str, code Str, msg Str)]`, capped at `MAX_ISSUES`.
pub fn binary_err_reply(status: u16, code: i64, issues: &[Issue]) -> Response {
    let n = issues.len().min(MAX_ISSUES);
    let mut body = Vec::new();
    body.extend_from_slice(&code.to_le_bytes());
    body.extend_from_slice(&(n as u32).to_le_bytes());
    for issue in issues.iter().take(MAX_ISSUES) {
        push_blob_str(&mut body, issue.field.as_bytes());
        push_blob_str(&mut body, issue.code.as_bytes());
        push_blob_str(&mut body, issue.message.as_bytes());
    }
    Response::new(status)
        .header(HeaderName::ContentType, header(ERROR_CONTENT_TYPE))
        .header(HeaderName::CacheControl, header("no-store"))
        .body(body)
}

/// 409 stale signature refusal, with `X-Cascabel-Stale: 1`.
pub fn stale_reply(binary: bool) -> Response {
    let resp = if binary {
        binary_err_reply(409, wire::ERR_TRANSPORT, &[])
    } else {
        err_reply(409, "stale")
    };
    resp.extra_header(STALE_HEADER, header("1"))
}

/// Binary procedure reply (`200` record blob or `application/vnd.cascabel.error`).
pub fn proc_binary_response(result: Result<&Record, &ProcError>, shape: &Shape) -> Response {
    match result {
        Ok(record) => record_reply(200, wire::record_blob(shape, record)),
        Err(ProcError::Invalid(issues)) => binary_err_reply(422, wire::ERR_INVALID, issues),
        Err(ProcError::Forbidden) => binary_err_reply(403, wire::ERR_FORBIDDEN, &[]),
        Err(ProcError::NotFound) => binary_err_reply(404, wire::ERR_NOT_FOUND, &[]),
        Err(ProcError::Conflict) => binary_err_reply(409, wire::ERR_CONFLICT, &[]),
        Err(ProcError::Internal(message)) => {
            eprintln!("procedure error: {}", message);
            binary_err_reply(500, wire::ERR_TRANSPORT, &[])
        }
    }
}
