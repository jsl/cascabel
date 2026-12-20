//! Requests and responses. Parsing is the pure core's; this module turns its
//! spans into owned values and serializes responses.

use crate::cx::{Cx, FRAGMENT_HEADER};
use crate::error::Error;
use crate::json::Json;
use crate::pure::{HeaderName, HeaderValue, Href, Html};
use crate::sse::EventStream;
use std::sync::Arc;

#[derive(Clone, Debug, PartialEq)]
pub enum Method {
    Get,
    Head,
    Post,
    Put,
    Patch,
    Delete,
    Options,
    Other(String),
}

impl Method {
    pub fn parse(text: &str) -> Method {
        match text {
            "GET" => Method::Get,
            "HEAD" => Method::Head,
            "POST" => Method::Post,
            "PUT" => Method::Put,
            "PATCH" => Method::Patch,
            "DELETE" => Method::Delete,
            "OPTIONS" => Method::Options,
            _ => Method::Other(text.to_string()),
        }
    }

    pub fn as_str(&self) -> &str {
        match self {
            Method::Get => "GET",
            Method::Head => "HEAD",
            Method::Post => "POST",
            Method::Put => "PUT",
            Method::Patch => "PATCH",
            Method::Delete => "DELETE",
            Method::Options => "OPTIONS",
            Method::Other(text) => text.as_str(),
        }
    }

    /// GET, HEAD and OPTIONS: the methods that read-only handlers serve.
    pub fn is_safe(&self) -> bool {
        match self {
            Method::Get | Method::Head | Method::Options => true,
            _ => false,
        }
    }
}

/// A parsed request. `path` and `query` are raw (still percent-encoded);
/// header names are kept as sent and compared without regard to case.
#[derive(Clone, Debug)]
pub struct Request {
    pub method: Method,
    pub path: String,
    pub query: String,
    pub headers: Vec<(String, String)>,
    pub body: Vec<u8>,
    /// The socket's peer address (the server sets it; `None` for a request built in memory).
    pub peer: Option<std::net::IpAddr>,
}

impl Request {
    /// A request built in memory, for tests and self-checks.
    pub fn new(method: Method, target: &str) -> Request {
        let (path, query) = split_target(target);
        Request { method, path, query, headers: Vec::new(), body: Vec::new(), peer: None }
    }

    /// The same request as if it came from `peer` (for tests).
    pub fn with_peer(mut self, peer: std::net::IpAddr) -> Request {
        self.peer = Some(peer);
        self
    }

    pub fn with_header(mut self, name: &str, value: &str) -> Request {
        self.headers.push((name.to_string(), value.to_string()));
        self
    }

    pub fn with_body(mut self, body: &[u8]) -> Request {
        self.body = body.to_vec();
        self
    }

    pub fn header(&self, name: &str) -> Option<&str> {
        for (key, value) in self.headers.iter() {
            if key.eq_ignore_ascii_case(name) {
                return Some(value.as_str());
            }
        }
        None
    }
}

/// Splits a target into path and query, dropping any fragment.
pub fn split_target(target: &str) -> (String, String) {
    let without_fragment = match target.find('#') {
        Some(at) => &target[..at],
        None => target,
    };
    match without_fragment.find('?') {
        Some(at) => (without_fragment[..at].to_string(), without_fragment[at + 1..].to_string()),
        None => (without_fragment.to_string(), String::new()),
    }
}

fn span_text(bytes: &[u8], span: crate::pure::Span) -> Result<String, Error> {
    match String::from_utf8(bytes[span.start..span.end].to_vec()) {
        Ok(text) => Ok(text),
        Err(_) => Err(Error::bad_request("request head is not UTF-8")),
    }
}

/// What the server needs from a head before reading the body.
pub struct ParsedHead {
    pub method: Method,
    pub path: String,
    pub query: String,
    pub headers: Vec<(String, String)>,
}

/// Parses a head (the bytes up to `find_head_end`) with the core's bounded
/// parser.
pub fn parse_head(head: &[u8]) -> Result<ParsedHead, Error> {
    let spans = match crate::pure::parse_head(head) {
        Ok(spans) => spans,
        Err(431) => return Err(Error::new(431, "request head too large")),
        Err(status) => return Err(Error::new(status, "malformed request head")),
    };
    let method = Method::parse(&span_text(head, spans.line.method)?);
    let target = span_text(head, spans.line.target)?;
    let (path, query) = split_target(&target);
    let mut headers = Vec::new();
    for pair in spans.headers.iter() {
        headers.push((span_text(head, pair.key)?, span_text(head, pair.value)?));
    }
    Ok(ParsedHead { method, path, query, headers })
}

/// The body's length from `Content-Length`; chunked bodies get 501 and a
/// body over `limit` gets 413.
pub fn body_length(head: &ParsedHead, limit: usize) -> Result<usize, Error> {
    let mut fold = crate::pure::FixedLengthFold::new();
    for (key, value) in head.headers.iter() {
        fold = match fold.step(key.as_bytes(), value.as_bytes()) {
            Ok(next) => next,
            Err(err) => return Err(fixed_length_error(err)),
        };
    }
    match fold.finish(limit as u64) {
        Ok(length) => Ok(length as usize),
        Err(err) => Err(fixed_length_error(err)),
    }
}

fn fixed_length_error(err: crate::pure::FixedLengthError) -> Error {
    match err {
        crate::pure::FixedLengthError::TransferEncodingNotSupported => {
            Error::new(501, "transfer-encoding is not supported")
        }
        crate::pure::FixedLengthError::MalformedContentLength => {
            Error::bad_request("malformed content-length")
        }
        crate::pure::FixedLengthError::ConflictingContentLength => {
            Error::bad_request("conflicting content-length")
        }
        crate::pure::FixedLengthError::TooLarge => {
            Error::new(413, "request body too large")
        }
    }
}

/// Parses a `Host` header value into `(lowercase_host, optional_port)`.
///
/// Accepts IPv4/hostname (`example.com`, `127.0.0.1:8080`) and bracketed IPv6 (`[::1]`,
/// `[::1]:8080`). Rejects empty values, userinfo (`@`), paths (`/`), unbracketed colons,
/// invalid ports (0 or > 65535), whitespace, and control characters.
pub fn parse_host_header(raw: &str) -> Option<(String, Option<u16>)> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return None;
    }
    for &b in trimmed.as_bytes() {
        if b <= 32 || b >= 127 || b == b'/' || b == b'@' || b == b'?' || b == b'#' || b == b'\\' {
            return None;
        }
    }
    if trimmed.starts_with('[') {
        let close = trimmed.find(']')?;
        if close <= 1 {
            return None;
        }
        for &b in trimmed[1..close].as_bytes() {
            if !(b.is_ascii_hexdigit() || b == b':' || b == b'.') {
                return None;
            }
        }
        let host = trimmed[..=close].to_ascii_lowercase();
        let rest = &trimmed[close + 1..];
        if rest.is_empty() {
            return Some((host, None));
        }
        let port_str = rest.strip_prefix(':')?;
        let port = parse_port(port_str)?;
        return Some((host, Some(port)));
    }
    if trimmed.contains('[') || trimmed.contains(']') {
        return None;
    }
    match trimmed.find(':') {
        Some(colon) => {
            let host_part = &trimmed[..colon];
            let port_str = &trimmed[colon + 1..];
            if host_part.is_empty() || port_str.contains(':') || !is_host_chars(host_part) {
                return None;
            }
            let port = parse_port(port_str)?;
            Some((host_part.to_ascii_lowercase(), Some(port)))
        }
        None => {
            if !is_host_chars(trimmed) {
                return None;
            }
            Some((trimmed.to_ascii_lowercase(), None))
        }
    }
}

fn is_host_chars(s: &str) -> bool {
    !s.is_empty() && s.as_bytes().iter().all(|&b| b.is_ascii_alphanumeric() || b == b'.' || b == b'-' || b == b'_')
}

fn parse_port(s: &str) -> Option<u16> {
    if s.is_empty() || s.len() > 5 || !s.as_bytes().iter().all(|b| b.is_ascii_digit()) {
        return None;
    }
    match s.parse::<u16>() {
        Ok(p) if p >= 1 => Some(p),
        _ => None,
    }
}

/// Validates that an HTTP/1.1 header list contains exactly one syntactically valid `Host` header.
pub fn validate_host_header(headers: &[(String, String)]) -> Result<(), Error> {
    let mut host_val: Option<&str> = None;
    for (key, value) in headers.iter() {
        if key.eq_ignore_ascii_case("host") {
            if host_val.is_some() {
                return Err(Error::bad_request("duplicate Host header"));
            }
            host_val = Some(value.as_str());
        }
    }
    match host_val {
        None => Err(Error::bad_request("missing Host header")),
        Some(val) => {
            if parse_host_header(val).is_none() {
                return Err(Error::bad_request("malformed Host header"));
            }
            Ok(())
        }
    }
}

/// Validates that an HTTP header list contains at most one `Content-Type` header.
/// Duplicates (case-insensitive, including identical values) are rejected with 400.
pub fn validate_content_type_header(headers: &[(String, String)]) -> Result<(), Error> {
    let mut seen = false;
    for (key, _) in headers.iter() {
        if key.eq_ignore_ascii_case("content-type") {
            if seen {
                return Err(Error::bad_request("duplicate Content-Type header"));
            }
            seen = true;
        }
    }
    Ok(())
}

/// Maximum number of parameters accepted by the RFC 9110 §8.3.1 fallback parser.
const MAX_CONTENT_TYPE_PARAMS: usize = 32;

/// Parsed essence and optional `charset` metadata from a syntactically valid
/// HTTP request `Content-Type` header.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct ParsedContentType {
    type_name: String,
    subtype: String,
    charset: Option<Vec<u8>>,
}

impl ParsedContentType {
    pub(crate) fn is_essence(&self, t: &str, s: &str) -> bool {
        self.type_name.eq_ignore_ascii_case(t) && self.subtype.eq_ignore_ascii_case(s)
    }

    pub(crate) fn charset(&self) -> Option<&[u8]> {
        self.charset.as_deref()
    }
}

/// Outcome of bounded RFC 9110 §8.3.1 request `Content-Type` parsing.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum RequestContentType {
    Missing,
    Valid(ParsedContentType),
    Wildcard,
    Malformed,
}

fn is_qdtext(b: u8) -> bool {
    b == b'\t' || b == b' ' || b == 0x21 || (0x23..=0x5b).contains(&b) || (0x5d..=0x7e).contains(&b)
}

fn is_quoted_pair_byte(b: u8) -> bool {
    b == b'\t' || b == b' ' || (0x21..=0x7e).contains(&b)
}

fn skip_ows(bytes: &[u8], mut i: usize, end: usize) -> usize {
    while i < end && shed_media_type::is_ows(bytes[i]) {
        i += 1;
    }
    i
}

fn trim_trailing_ows(bytes: &[u8], start: usize, mut end: usize) -> usize {
    while end > start && shed_media_type::is_ows(bytes[end - 1]) {
        end -= 1;
    }
    end
}

fn find_byte(bytes: &[u8], start: usize, end: usize, needle: u8) -> usize {
    let mut i = start;
    while i < end {
        if bytes[i] == needle {
            return i;
        }
        i += 1;
    }
    end
}

fn parse_lower_token(bytes: &[u8], start: usize, end: usize) -> Option<String> {
    let len = end - start;
    if len == 0 || len > shed_media_type::MAX_TOKEN_BYTES {
        return None;
    }
    let mut out = Vec::with_capacity(len);
    for &b in &bytes[start..end] {
        if !shed_media_type::is_tchar(b) {
            return None;
        }
        out.push(shed_media_type::to_ascii_lower(b));
    }
    String::from_utf8(out).ok()
}

fn parse_param_quoted_value(bytes: &[u8], start: usize, end: usize, allow_empty: bool) -> Option<(Vec<u8>, usize)> {
    if start >= end || bytes[start] != b'"' {
        return None;
    }
    let mut out = Vec::new();
    let mut i = start + 1;
    while i < end {
        let b = bytes[i];
        if b == b'"' {
            if out.is_empty() && !allow_empty {
                return None;
            }
            return Some((out, i + 1));
        }
        if b == b'\\' {
            if i + 1 >= end {
                return None;
            }
            let esc = bytes[i + 1];
            if !is_quoted_pair_byte(esc) || out.len() >= shed_media_type::MAX_PARAM_VALUE_BYTES {
                return None;
            }
            out.push(esc);
            i += 2;
        } else {
            if !is_qdtext(b) || out.len() >= shed_media_type::MAX_PARAM_VALUE_BYTES {
                return None;
            }
            out.push(b);
            i += 1;
        }
    }
    None
}

fn parse_param_token_value(bytes: &[u8], start: usize, end: usize) -> Option<(Vec<u8>, usize)> {
    let mut out = Vec::new();
    let mut i = start;
    while i < end && !shed_media_type::is_ows(bytes[i]) && bytes[i] != b';' {
        let b = bytes[i];
        if !shed_media_type::is_tchar(b) || out.len() >= shed_media_type::MAX_PARAM_VALUE_BYTES {
            return None;
        }
        out.push(b);
        i += 1;
    }
    if out.is_empty() {
        return None;
    }
    Some((out, i))
}

fn parse_request_content_type_full(bytes: &[u8]) -> RequestContentType {
    if bytes.len() > shed_media_type::MAX_HEADER_BYTES {
        return RequestContentType::Malformed;
    }
    let end = trim_trailing_ows(bytes, 0, bytes.len());
    let start = skip_ows(bytes, 0, end);
    if start >= end {
        return RequestContentType::Malformed;
    }
    let semi = find_byte(bytes, start, end, b';');
    let essence_end = trim_trailing_ows(bytes, start, semi);
    let slash = find_byte(bytes, start, essence_end, b'/');
    if slash >= essence_end {
        return RequestContentType::Malformed;
    }
    let type_name = match parse_lower_token(bytes, start, slash) {
        Some(t) => t,
        None => return RequestContentType::Malformed,
    };
    let subtype = match parse_lower_token(bytes, slash + 1, essence_end) {
        Some(s) => s,
        None => return RequestContentType::Malformed,
    };
    if type_name == "*" && subtype != "*" {
        return RequestContentType::Malformed;
    }
    let is_wildcard = type_name == "*" || subtype == "*";

    let mut seen_names: Vec<String> = Vec::new();
    let mut charset: Option<Vec<u8>> = None;
    let mut pos = semi;
    while pos < end {
        if seen_names.len() >= MAX_CONTENT_TYPE_PARAMS {
            return RequestContentType::Malformed;
        }
        let after_semi = skip_ows(bytes, pos + 1, end);
        if after_semi >= end {
            return RequestContentType::Malformed;
        }
        let eq = find_byte(bytes, after_semi, end, b'=');
        if eq >= end {
            return RequestContentType::Malformed;
        }
        let name = match parse_lower_token(bytes, after_semi, eq) {
            Some(n) => n,
            None => return RequestContentType::Malformed,
        };
        if seen_names.iter().any(|seen| seen == &name) {
            return RequestContentType::Malformed;
        }
        seen_names.push(name.clone());
        let val_start = eq + 1;
        if val_start >= end {
            return RequestContentType::Malformed;
        }
        let allow_empty = name != "charset" && name != "boundary";
        let (value, next) = if bytes[val_start] == b'"' {
            match parse_param_quoted_value(bytes, val_start, end, allow_empty) {
                Some(v) => v,
                None => return RequestContentType::Malformed,
            }
        } else {
            match parse_param_token_value(bytes, val_start, end) {
                Some(v) => v,
                None => return RequestContentType::Malformed,
            }
        };
        let next_pos = skip_ows(bytes, next, end);
        if next_pos < end && bytes[next_pos] != b';' {
            return RequestContentType::Malformed;
        }
        if name == "charset" {
            charset = Some(value);
        }
        pos = next_pos;
    }

    if is_wildcard {
        RequestContentType::Wildcard
    } else {
        RequestContentType::Valid(ParsedContentType { type_name, subtype, charset })
    }
}

/// Bounded RFC 9110 §8.3.1 request `Content-Type` parser.
///
/// Uses `shed_media_type::ContentType::parse` on the fast path, and falls through to a
/// bounded full-parameter RFC 9110 parser for `UnsupportedParameter`,
/// `WildcardNotAllowed`, and `MalformedParameter` so parameter validation is
/// order-independent, legal unconsumed parameters (including empty quoted values on
/// non-`charset`/non-`boundary` params) are preserved, valid wildcards (`*/*`, `type/*`)
/// are distinguished from malformed syntax (including `*/subtype`), and all parameters
/// are checked for syntax errors and case-insensitive duplicates.
pub(crate) fn parse_request_content_type(raw: Option<&str>) -> RequestContentType {
    let s = match raw {
        Some(s) => s,
        None => return RequestContentType::Missing,
    };
    match shed_media_type::ContentType::parse(s.as_bytes()) {
        Ok(ct) => {
            let type_name = String::from_utf8_lossy(ct.type_name()).into_owned();
            let subtype = String::from_utf8_lossy(ct.subtype()).into_owned();
            let charset = ct.charset().map(|b| b.to_vec());
            RequestContentType::Valid(ParsedContentType { type_name, subtype, charset })
        }
        Err(shed_media_type::Error::UnsupportedParameter)
        | Err(shed_media_type::Error::WildcardNotAllowed)
        | Err(shed_media_type::Error::MalformedParameter) => {
            parse_request_content_type_full(s.as_bytes())
        }
        Err(_) => RequestContentType::Malformed,
    }
}

/// Parses a whole request held in memory, as the server does over a socket.
pub fn parse_request(bytes: &[u8], body_limit: usize) -> Result<Request, Error> {
    let end = match crate::pure::find_head_end(bytes) {
        Some(end) => end,
        None => {
            if bytes.len() > crate::pure::MAX_HEAD_BYTES {
                return Err(Error::new(431, "request head too large"));
            }
            return Err(Error::bad_request("incomplete request head"));
        }
    };
    let head = parse_head(&bytes[..end])?;
    let length = body_length(&head, body_limit)?;
    validate_host_header(&head.headers)?;
    validate_content_type_header(&head.headers)?;
    if bytes.len() - end < length {
        return Err(Error::bad_request("incomplete request body"));
    }
    Ok(Request {
        method: head.method,
        path: head.path,
        query: head.query,
        headers: head.headers,
        body: bytes[end..end + length].to_vec(),
        peer: None,
    })
}

/// An address as the two halves of an IPv6 address: IPv4 is mapped (`::ffff:a.b.c.d`),
/// `None` is `(0, 0)`.
pub fn ip_halves(ip: Option<std::net::IpAddr>) -> (u64, u64) {
    let octets: [u8; 16] = match ip {
        Some(std::net::IpAddr::V4(v4)) => v4.to_ipv6_mapped().octets(),
        Some(std::net::IpAddr::V6(v6)) => v6.octets(),
        None => return (0, 0),
    };
    let mut high: u64 = 0;
    let mut low: u64 = 0;
    for i in 0..8 {
        high = (high << 8) | octets[i] as u64;
        low = (low << 8) | octets[i + 8] as u64;
    }
    (high, low)
}

/// Closed set of typed cookie slots a Cascabel `Response` may emit. Ordinary handlers
/// cannot construct raw `Set-Cookie` headers; every cookie goes through one of these slots
/// and the centralized serializer (`Path=/`, `HttpOnly`, `SameSite=Lax`, and `__Host-` / `Secure`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CookieSlot {
    Session,
    Flash,
    OAuthFlow,
}

/// Cookie name for in-flight OAuth PKCE/state flows (always `__Host-`, `Secure`, `HttpOnly`,
/// `SameSite=Lax`, `Path=/`). Matches `cascabel_oauth::flow::COOKIE_NAME` (`__Host-oauth`).
pub const OAUTH_COOKIE_NAME: &str = "__Host-oauth";

fn is_valid_cookie_value(bytes: &[u8]) -> bool {
    for &b in bytes {
        if b <= 32 || b >= 127 || b == b';' || b == b',' || b == b'"' || b == b'\\' {
            return false;
        }
    }
    true
}

/// Centralized cookie serializer enforcing `Path=/`, `HttpOnly`, `SameSite=Lax`, and
/// `Secure` + `__Host-` prefix whenever `secure` is true.
pub(crate) fn format_cookie_header_value(
    name: &str,
    value: &str,
    max_age: u64,
    secure: bool,
) -> Result<HeaderValue, Error> {
    if secure && !name.starts_with("__Host-") {
        return Err(Error::internal("secure cookie must use __Host- prefix"));
    }
    if name.is_empty() || !is_valid_cookie_value(name.as_bytes()) {
        return Err(Error::internal("invalid cookie name"));
    }
    if !is_valid_cookie_value(value.as_bytes()) {
        return Err(Error::bad_request("invalid cookie value"));
    }
    let secure_attr = if secure { "; Secure" } else { "" };
    let text = format!(
        "{}={}; Path=/; Max-Age={}; HttpOnly{}; SameSite=Lax",
        name, value, max_age, secure_attr
    );
    HeaderValue::new(text.as_bytes())
        .ok_or_else(|| Error::internal("cookie header value contains control byte"))
}

/// A closed, typed response cookie for one `CookieSlot`. Its field is private so ordinary
/// handlers cannot craft raw `Set-Cookie` headers or weaken security attributes.
#[derive(Clone)]
pub struct ResponseCookie {
    slot: CookieSlot,
    value: HeaderValue,
}

impl ResponseCookie {
    pub fn slot(&self) -> CookieSlot {
        self.slot
    }

    pub fn as_bytes(&self) -> &[u8] {
        self.value.as_bytes()
    }

    pub fn write_header(&self, out: &mut Vec<u8>) {
        out.extend_from_slice(b"Set-Cookie: ");
        out.extend_from_slice(self.value.as_bytes());
        out.extend_from_slice(b"\r\n");
    }
}

/// Closed per-slot cookie output on a `Response`. At most one cookie per slot (`Session`,
/// `Flash`, `OAuthFlow`) may be emitted, preventing duplicate or conflicting `Set-Cookie`
/// lines and keeping raw `Set-Cookie` construction unavailable to handlers.
#[derive(Clone, Default)]
pub struct CookieJar {
    session: Option<crate::access::SessionCookie>,
    flash: Option<cascabel_flash::SetCookie>,
    oauth: Option<ResponseCookie>,
}

impl CookieJar {
    pub fn new() -> CookieJar {
        CookieJar::default()
    }

    pub fn is_empty(&self) -> bool {
        self.session.is_none() && self.flash.is_none() && self.oauth.is_none()
    }

    pub fn get(&self, slot: CookieSlot) -> Option<&[u8]> {
        match slot {
            CookieSlot::Session => self.session.as_ref().map(|c| c.value().as_bytes()),
            CookieSlot::Flash => self.flash.as_ref().map(|c| c.as_bytes()),
            CookieSlot::OAuthFlow => self.oauth.as_ref().map(|c| c.as_bytes()),
        }
    }

    pub(crate) fn session(&self) -> Option<&crate::access::SessionCookie> {
        self.session.as_ref()
    }

    pub(crate) fn set_session(&mut self, cookie: crate::access::SessionCookie) {
        self.session = Some(cookie);
    }

    pub fn flash(&self) -> Option<&cascabel_flash::SetCookie> {
        self.flash.as_ref()
    }

    pub(crate) fn set_flash(&mut self, cookie: cascabel_flash::SetCookie) {
        self.flash = Some(cookie);
    }

    pub fn oauth(&self) -> Option<&ResponseCookie> {
        self.oauth.as_ref()
    }

    pub(crate) fn set_oauth(&mut self, cookie: ResponseCookie) {
        self.oauth = Some(cookie);
    }

    pub fn write_headers(&self, out: &mut Vec<u8>) {
        if let Some(cookie) = &self.session {
            out.extend_from_slice(b"Set-Cookie: ");
            out.extend_from_slice(cookie.value().as_bytes());
            out.extend_from_slice(b"\r\n");
        }
        if let Some(cookie) = &self.flash {
            cookie.write_header(out);
        }
        if let Some(cookie) = &self.oauth {
            cookie.write_header(out);
        }
    }
}

/// A response. Header names come from `HeaderName`, values are
/// `HeaderValue`s, so no header can be split. `Content-Length`,
/// `Connection: close` and `X-Content-Type-Options: nosniff` are added when
/// it is written.
///
/// `stream` is set only by the event-stream endpoint: the server then writes
/// `stream_head` (no `Content-Length`) and hands the connection to `sse::run`
/// instead of writing `body`.
#[derive(Clone)]
pub struct Response {
    pub status: u16,
    pub headers: Vec<(HeaderName, HeaderValue)>,
    pub extra_headers: Vec<(&'static str, HeaderValue)>,
    pub body: Vec<u8>,
    pub stream: Option<Arc<EventStream>>,
    pub(crate) duplex: Option<Arc<std::sync::Mutex<Option<crate::duplex::Start>>>>,
    /// Closed, typed cookie slots (`Session`, `Flash`, `OAuthFlow`). Raw `Set-Cookie`
    /// construction is unavailable to ordinary handlers.
    cookies: CookieJar,
}

/// Error returned by the common final response write boundary before emitting any wire bytes.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ResponseSerializeError {
    InvalidStatus(u16),
    InvalidHeaderName(&'static str),
    ReservedHeader(&'static str),
    DuplexOutsideReactor,
}

/// The Content-Security-Policy on static bytes: nothing may load or run if
/// the file is opened as a document.
pub const STATIC_CSP: &str = "default-src 'none'; sandbox";

/// The content types that `Response::static_bytes` can send. A fixed list,
/// so a response's type never comes from a request or a file name.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum StaticType {
    JavaScript,
    Css,
    Json,
    PlainText,
    Svg,
    Png,
    Jpeg,
    Ico,
    Woff2,
}

impl StaticType {
    pub fn content_type(self) -> &'static str {
        match self {
            StaticType::JavaScript => "text/javascript; charset=utf-8",
            StaticType::Css => "text/css; charset=utf-8",
            StaticType::Json => "application/json",
            StaticType::PlainText => "text/plain; charset=utf-8",
            StaticType::Svg => "image/svg+xml",
            StaticType::Png => "image/png",
            StaticType::Jpeg => "image/jpeg",
            StaticType::Ico => "image/x-icon",
            StaticType::Woff2 => "font/woff2",
        }
    }
}

/// The Content-Security-Policy on every HTML response: no inline script or
/// style, no plugins, no framing, forms post only to this origin, and fetch,
/// EventSource and WebSocket connect only to this origin (`connect-src 'self'`:
/// under CSP Level 3, `'self'` also matches `ws:`/`wss:` on the page's own host and
/// port, and nothing else).
pub const HTML_CSP: &str = "default-src 'self'; script-src 'self'; style-src 'self'; connect-src 'self'; object-src 'none'; base-uri 'none'; frame-ancestors 'none'; form-action 'self'";

/// The page CSP with `'wasm-unsafe-eval'`: it allows compiling WebAssembly bytes, not `eval`.
pub const WASM_HTML_CSP: &str = "default-src 'self'; script-src 'self' 'wasm-unsafe-eval'; style-src 'self'; connect-src 'self'; object-src 'none'; base-uri 'none'; frame-ancestors 'none'; form-action 'self'";

fn trim_ascii_ows(s: &str) -> &str {
    let bytes = s.as_bytes();
    let mut start = 0;
    while start < bytes.len() && (bytes[start] == b' ' || bytes[start] == b'\t') {
        start += 1;
    }
    let mut end = bytes.len();
    while end > start && (bytes[end - 1] == b' ' || bytes[end - 1] == b'\t') {
        end -= 1;
    }
    &s[start..end]
}

fn value(text: &str) -> HeaderValue {
    match HeaderValue::new(text.as_bytes()) {
        Some(value) => value,
        None => panic!("header value with a control byte: {:?}", text),
    }
}

impl Response {
    pub fn new(status: u16) -> Response {
        Response { status, headers: Vec::new(), extra_headers: Vec::new(), body: Vec::new(), stream: None, duplex: None, cookies: CookieJar::new() }
    }

    /// A page, with the secure defaults: charset, CSP, Referrer-Policy and
    /// X-Frame-Options.
    pub fn html(markup: Html) -> Response {
        Response::markup(markup)
    }

    /// A Wasm-enabled page, with `WASM_HTML_CSP` (`'wasm-unsafe-eval'`).
    pub fn wasm_html(markup: Html) -> Response {
        Response::markup_with_csp(markup, WASM_HTML_CSP)
    }

    /// An HTML fragment: markup with no doctype or document around it, for
    /// a client runtime to put into the page. Same headers as `html` (the
    /// CSP and the rest still apply if someone opens it directly). The
    /// router answers pages with this when `cx.wants_fragment()`.
    pub fn fragment(markup: Html) -> Response {
        Response::markup(markup)
    }

    /// What a write handler answers: a 303 to `location` for a normal form
    /// post (POST/Redirect/GET), or, when the request carries
    /// `X-Cascabel-Fragment: 1`, a 200 fragment with `fragment`, plus
    /// `X-Cascabel-Location: location` so the client runtime can update the
    /// address bar. Either way the response varies on that request header.
    pub fn see_other_or_fragment(cx: &Cx, location: &Href, fragment: Html) -> Response {
        let response = if cx.wants_fragment() {
            Response::fragment(fragment).header(HeaderName::CascabelLocation, HeaderValue::from_href(location))
        } else {
            Response::see_other(location)
        };
        response.header(HeaderName::Vary, value(FRAGMENT_HEADER))
    }

    /// Bytes of one of a fixed set of content types, such as a script file
    /// for the client runtime. The type comes from `StaticType`, never from
    /// a string or a file name. A sandboxing CSP is added, so an SVG opened
    /// directly can't run script, and `Cache-Control: no-cache` (revalidate
    /// each time; use `static_bytes_cached` or `.cache_control(...)` to change it).
    pub fn static_bytes(kind: StaticType, bytes: &[u8]) -> Response {
        Response::static_bytes_cached(kind, bytes, "no-cache")
    }

    /// Like `Response::static_bytes`, with an explicit `Cache-Control` header value.
    pub fn static_bytes_cached(kind: StaticType, bytes: &[u8], cache_control: &str) -> Response {
        Response::new(200)
            .header(HeaderName::ContentType, value(kind.content_type()))
            .header(HeaderName::CacheControl, value(cache_control))
            .header(HeaderName::ContentSecurityPolicy, value(STATIC_CSP))
            .body(bytes.to_vec())
    }

    fn markup(markup: Html) -> Response {
        Response::markup_with_csp(markup, HTML_CSP)
    }

    fn markup_with_csp(markup: Html, csp: &str) -> Response {
        Response::new(200)
            .header(HeaderName::ContentType, value("text/html; charset=utf-8"))
            .header(HeaderName::ContentSecurityPolicy, value(csp))
            .header(HeaderName::ReferrerPolicy, value("strict-origin-when-cross-origin"))
            .header(HeaderName::XFrameOptions, value("DENY"))
            .body(markup.into_bytes())
    }

    pub fn json(json: &Json) -> Response {
        Response::new(200)
            .header(HeaderName::ContentType, value("application/json"))
            .body(json.to_bytes())
    }

    /// A decoded or built `cascabel_json` value, written by its iterative
    /// encoder (no recursion on the value's depth).
    pub fn json_value(json: &cascabel_json::Json) -> Response {
        Response::new(200)
            .header(HeaderName::ContentType, value("application/json"))
            .body(cascabel_json::encode(json))
    }

    /// A JSON body given as text (a library's reply such as `cascabel_accounts_shell::Reply`),
    /// with its status and, for a refusal that may be retried (429, 503), `Retry-After` in
    /// seconds. `no-store`. 500 (logged, not sent) if `body` is not one JSON value,
    /// so a caller cannot send something else under `application/json`.
    pub fn json_text(status: u16, body: &str, retry_after: Option<u64>) -> Result<Response, Error> {
        if cascabel_json::decode(body.as_bytes()).is_err() {
            return Err(Error::internal("json_text: the body is not JSON"));
        }
        if status < 200 || status > 599 {
            return Err(Error::internal("json_text: status out of range"));
        }
        let mut response = Response::new(status)
            .header(HeaderName::ContentType, value("application/json"))
            .header(HeaderName::CacheControl, value("no-store"))
            .body(body.as_bytes().to_vec());
        if let Some(seconds) = retry_after {
            response = response.extra_header("Retry-After", value(&seconds.to_string()));
        }
        Ok(response)
    }

    pub fn plain_text(text: &str) -> Response {
        Response::new(200)
            .header(HeaderName::ContentType, value("text/plain; charset=utf-8"))
            .body(text.as_bytes().to_vec())
    }

    /// 303 See Other to a same-origin `Href`, for POST/Redirect/GET. It takes
    /// no string, so it can't be an open redirect.
    pub fn see_other(location: &Href) -> Response {
        Response::new(303).header(HeaderName::Location, HeaderValue::from_href(location))
    }

    /// 308 Permanent Redirect, used for trailing-slash mismatches.
    pub fn permanent_redirect(location: &Href) -> Response {
        Response::new(308).header(HeaderName::Location, HeaderValue::from_href(location))
    }

    /// The answer to an error without a router's declared pages (a request that did not
    /// parse): the default page of its `ErrorKind` (`cascabel_flash::ErrorPages::defaults`),
    /// or its client text as plain text for a status with no page (400, 401, 408, 431...).
    /// An internal error's detail is never read: it is not reachable from here.
    pub fn from_error(error: &Error) -> Response {
        Response::for_error(error, &cascabel_flash::ErrorPages::defaults(), false)
    }

    /// The answer to `error` with `pages`: for a status with a declared kind, or any status
    /// from 500 up (kind `Internal`, or `Unavailable` for 503), the kind's page (HTML) or
    /// `{"err":CODE}` (JSON, when `json`), with the error's own status; for other client
    /// statuses its client text. Nothing else of the error is read.
    pub fn for_error(error: &Error, pages: &cascabel_flash::ErrorPages, json: bool) -> Response {
        let status = error.status();
        let kind = match cascabel_flash::kind_of_status(status) {
            Some(kind) => Some(kind),
            None if status >= 500 => Some(cascabel_flash::ErrorKind::Internal),
            None => None,
        };
        match kind {
            Some(kind) => {
                let page = if json { cascabel_flash::respond_json(kind) } else { pages.respond(kind) };
                Response::error_page(&page).status(status)
            }
            None => {
                if json {
                    let mut body = Vec::new();
                    body.extend_from_slice(b"{\"error\":{\"status\":");
                    body.extend_from_slice(status.to_string().as_bytes());
                    body.extend_from_slice(b",\"code\":");
                    crate::pure::push_json_string(&mut body, client_code(status).as_bytes());
                    body.extend_from_slice(b",\"message\":");
                    crate::pure::push_json_string(&mut body, error.client_text().as_bytes());
                    body.extend_from_slice(b"}}");
                    Response::new(status).header(HeaderName::ContentType, value("application/json")).body(body)
                } else {
                    Response::plain_text(error.client_text()).status(status)
                }
            }
        }
    }

    /// A `cascabel_flash` error page or JSON body as a response: its status and content type,
    /// and for HTML the same CSP and headers as `Response::html`.
    pub fn error_page(page: &cascabel_flash::ErrorResponse) -> Response {
        let response = if page.is_json() {
            Response::new(page.status()).header(HeaderName::ContentType, value("application/json"))
        } else {
            Response::new(page.status())
                .header(HeaderName::ContentType, value("text/html; charset=utf-8"))
                .header(HeaderName::ContentSecurityPolicy, value(HTML_CSP))
                .header(HeaderName::ReferrerPolicy, value("strict-origin-when-cross-origin"))
                .header(HeaderName::XFrameOptions, value("DENY"))
        };
        response.header(HeaderName::CacheControl, value("no-store")).body(page.body().to_vec())
    }

    pub fn status(mut self, status: u16) -> Response {
        self.status = status;
        self
    }

    pub fn header(mut self, name: HeaderName, value: HeaderValue) -> Response {
        self.headers.push((name, value));
        self
    }

    /// Sets or replaces the `Cache-Control` header on this response.
    pub fn cache_control(mut self, cache_control: &str) -> Response {
        let val = value(cache_control);
        let wanted = crate::pure::header_name(HeaderName::CacheControl);
        for (name, existing) in self.headers.iter_mut() {
            if crate::pure::header_name(*name) == wanted {
                *existing = val;
                return self;
            }
        }
        self.headers.push((HeaderName::CacheControl, val));
        self
    }

    /// Whether a response may carry `Vary: Accept` for caching: `false` if any
    /// `Cache-Control` header (in `headers` or `extra_headers`) contains the `no-store`
    /// directive (case-insensitive, trimmed of ASCII OWS; conservatively rejects `no-store=...`).
    pub(crate) fn is_cacheable_for_vary(&self) -> bool {
        let wanted = crate::pure::header_name(HeaderName::CacheControl);
        for (name, val) in self.headers.iter() {
            if crate::pure::header_name(*name) != wanted {
                continue;
            }
            let text = String::from_utf8_lossy(val.as_bytes());
            for directive in text.split(',') {
                let name_part = directive.split('=').next().unwrap_or("");
                if trim_ascii_ows(name_part).eq_ignore_ascii_case("no-store") {
                    return false;
                }
            }
        }
        for (name, val) in self.extra_headers.iter() {
            if !name.eq_ignore_ascii_case("cache-control") {
                continue;
            }
            let text = String::from_utf8_lossy(val.as_bytes());
            for directive in text.split(',') {
                let name_part = directive.split('=').next().unwrap_or("");
                if trim_ascii_ows(name_part).eq_ignore_ascii_case("no-store") {
                    return false;
                }
            }
        }
        true
    }

    /// Merges `token` into the response's `Vary` header:
    /// - Validates `token` up front; empty/OWS-only or invalid `HeaderValue` returns `self` untouched.
    /// - Splits existing `HeaderName::Vary` values on `,`, trims ASCII OWS, skips empties.
    /// - If any existing token is `"*"` or the trimmed `token` is `"*"`, collapses to `Vary: *`.
    /// - Otherwise deduplicates case-insensitively (preserving first-seen order and casing)
    ///   and appends `token` only if no existing token matches case-insensitively.
    /// - Builds and validates the merged `HeaderValue` before replacing `self.headers`, so
    ///   pre-existing `Vary` headers are never dropped on failure.
    pub fn add_vary(mut self, token: &str) -> Response {
        let new_tok = trim_ascii_ows(token);
        if new_tok.is_empty() || HeaderValue::new(new_tok.as_bytes()).is_none() {
            return self;
        }
        let wanted = crate::pure::header_name(HeaderName::Vary);
        let mut has_wildcard = new_tok == "*";
        let mut tokens: Vec<String> = Vec::new();
        for (name, val) in self.headers.iter() {
            if crate::pure::header_name(*name) == wanted {
                let text = String::from_utf8_lossy(val.as_bytes());
                for part in text.split(',') {
                    let tok = trim_ascii_ows(part);
                    if tok.is_empty() {
                        continue;
                    }
                    if tok == "*" {
                        has_wildcard = true;
                        continue;
                    }
                    let mut dup = false;
                    for existing in tokens.iter() {
                        if existing.eq_ignore_ascii_case(tok) {
                            dup = true;
                            break;
                        }
                    }
                    if !dup {
                        tokens.push(tok.to_string());
                    }
                }
            }
        }
        let merged = if has_wildcard {
            "*".to_string()
        } else {
            let mut present = false;
            for existing in tokens.iter() {
                if existing.eq_ignore_ascii_case(new_tok) {
                    present = true;
                    break;
                }
            }
            if !present {
                tokens.push(new_tok.to_string());
            }
            tokens.join(", ")
        };
        let hv = match HeaderValue::new(merged.as_bytes()) {
            Some(hv) => hv,
            None => return self,
        };
        let mut kept: Vec<(HeaderName, HeaderValue)> = Vec::with_capacity(self.headers.len());
        let mut inserted = false;
        for (name, val) in self.headers.into_iter() {
            if crate::pure::header_name(name) == wanted {
                if !inserted {
                    kept.push((HeaderName::Vary, hv.clone()));
                    inserted = true;
                }
            } else {
                kept.push((name, val));
            }
        }
        if !inserted {
            kept.push((HeaderName::Vary, hv));
        }
        self.headers = kept;
        self
    }

    /// Adds a fixed framework header not in `HeaderName`, returning an explicit error
    /// if the name is not a valid RFC 9110 header-name token or is reserved/serializer-owned.
    pub fn try_extra_header(mut self, name: &'static str, value: HeaderValue) -> Result<Response, ResponseSerializeError> {
        match crate::pure::classify_response_header_name(name.as_bytes()) {
            crate::pure::ResponseHeaderClass::Allowed => {
                self.extra_headers.push((name, value));
                Ok(self)
            }
            crate::pure::ResponseHeaderClass::InvalidName => Err(ResponseSerializeError::InvalidHeaderName(name)),
            crate::pure::ResponseHeaderClass::Reserved => Err(ResponseSerializeError::ReservedHeader(name)),
        }
    }

    /// Adds a fixed framework header not in `HeaderName` (such as `X-Cascabel-Stale`).
    /// Rejects invalid RFC 9110 header-name tokens and reserved/serializer-owned headers
    /// (`Content-Length`, `Transfer-Encoding`, `Connection`, `Upgrade`, `Trailer`, `Set-Cookie`).
    pub fn extra_header(self, name: &'static str, value: HeaderValue) -> Response {
        match self.try_extra_header(name, value) {
            Ok(resp) => resp,
            Err(ResponseSerializeError::InvalidHeaderName(bad)) => {
                panic!("invalid header name: {:?}", bad);
            }
            Err(ResponseSerializeError::ReservedHeader(bad)) => {
                panic!("reserved response header is forbidden: {:?}", bad);
            }
            Err(err) => panic!("cannot add header {:?}: {:?}", name, err),
        }
    }

    pub fn body(mut self, body: Vec<u8>) -> Response {
        self.body = body;
        self
    }

    /// Replaces only `Content-Type` and `body`, keeping status and all other headers
    /// (`Allow`, `WWW-Authenticate`, `Cache-Control`, `Vary`, CSP, HSTS, cookies, etc.).
    /// If the formatted `Content-Type` has essence `text/html`, ensures `Content-Security-Policy`,
    /// `Referrer-Policy`, and `X-Frame-Options` are present.
    pub(crate) fn apply_formatted_error(&mut self, content_type: HeaderValue, body: Vec<u8>) {
        let is_html = match std::str::from_utf8(content_type.as_bytes()) {
            Ok(text) => matches!(parse_request_content_type(Some(text)), RequestContentType::Valid(ct) if ct.is_essence("text", "html")),
            Err(_) => false,
        };
        let ct_name = crate::pure::header_name(HeaderName::ContentType);
        let mut kept: Vec<(HeaderName, HeaderValue)> = Vec::with_capacity(self.headers.len() + 1);
        let mut replaced = false;
        for (name, val) in std::mem::take(&mut self.headers).into_iter() {
            if crate::pure::header_name(name) == ct_name {
                if !replaced {
                    kept.push((HeaderName::ContentType, content_type.clone()));
                    replaced = true;
                }
            } else {
                kept.push((name, val));
            }
        }
        if !replaced {
            kept.push((HeaderName::ContentType, content_type));
        }
        self.headers = kept;
        self.extra_headers.retain(|(name, _)| !name.eq_ignore_ascii_case("content-type"));
        if is_html {
            if self.header_named("content-security-policy").is_none() {
                self.headers.push((HeaderName::ContentSecurityPolicy, value(HTML_CSP)));
            }
            if self.header_named("referrer-policy").is_none() {
                self.headers.push((HeaderName::ReferrerPolicy, value("strict-origin-when-cross-origin")));
            }
            if self.header_named("x-frame-options").is_none() {
                self.headers.push((HeaderName::XFrameOptions, value("DENY")));
            }
        }
        self.body = body;
    }

    /// Sets (or clears) the session cookie made by `Cx::start_session`/`end_session`, and
    /// marks the response `no-store` so no cache keeps it.
    pub fn with_session(mut self, cookie: crate::access::SessionCookie) -> Response {
        self.cookies.set_session(cookie);
        self.cache_control("no-store")
    }

    /// Sets (or clears) the flash cookie made by `cascabel_flash`, and marks the response
    /// `no-store`.
    pub(crate) fn with_flash(mut self, cookie: cascabel_flash::SetCookie) -> Response {
        self.cookies.set_flash(cookie);
        self.cache_control("no-store")
    }

    /// Sets the typed `OAuthFlow` cookie (`__Host-oauth`) with enforced `Path=/`,
    /// `Secure`, `HttpOnly`, `SameSite=Lax`, and `Cache-Control: no-store`.
    pub fn set_oauth_cookie(mut self, value: &str, max_age_seconds: u64) -> Result<Response, Error> {
        if value.is_empty() {
            return Err(Error::bad_request("empty oauth cookie value"));
        }
        let hv = format_cookie_header_value(OAUTH_COOKIE_NAME, value, max_age_seconds, true)?;
        self.cookies.set_oauth(ResponseCookie { slot: CookieSlot::OAuthFlow, value: hv });
        Ok(self.cache_control("no-store"))
    }

    /// Clears the typed `OAuthFlow` cookie (`__Host-oauth=; Path=/; Max-Age=0; ...`) and
    /// marks the response `no-store`.
    pub fn clear_oauth_cookie(mut self) -> Response {
        let hv = match format_cookie_header_value(OAUTH_COOKIE_NAME, "", 0, true) {
            Ok(hv) => hv,
            Err(_) => panic!("clearing oauth cookie failed"),
        };
        self.cookies.set_oauth(ResponseCookie { slot: CookieSlot::OAuthFlow, value: hv });
        self.cache_control("no-store")
    }

    /// The `Set-Cookie` value for the `Session` slot, if any (for tests and existing callers).
    pub fn set_cookie(&self) -> Option<String> {
        self.cookie(CookieSlot::Session)
    }

    /// The serialized `Set-Cookie` value for `slot`, if populated.
    pub fn cookie(&self, slot: CookieSlot) -> Option<String> {
        self.cookies.get(slot).map(|b| String::from_utf8_lossy(b).to_string())
    }

    /// The closed `CookieJar` for this response.
    pub fn cookies(&self) -> &CookieJar {
        &self.cookies
    }

    /// The `Flash` slot's `SetCookie`, if populated.
    pub fn flash_cookie(&self) -> Option<&cascabel_flash::SetCookie> {
        self.cookies.flash()
    }

    pub fn header_value(&self, name: HeaderName) -> Option<String> {
        let wanted = crate::pure::header_name(name);
        for (key, value) in self.headers.iter() {
            if crate::pure::header_name(*key) == wanted {
                return Some(String::from_utf8_lossy(value.as_bytes()).to_string());
            }
        }
        None
    }

    /// First header value matching `name` (case-insensitive), across `headers` and `extra_headers`.
    pub fn header_named(&self, name: &str) -> Option<String> {
        for (key, value) in self.headers.iter() {
            let key_str = String::from_utf8_lossy(crate::pure::header_name(*key));
            if key_str.eq_ignore_ascii_case(name) {
                return Some(String::from_utf8_lossy(value.as_bytes()).to_string());
            }
        }
        for (key, value) in self.extra_headers.iter() {
            if key.eq_ignore_ascii_case(name) {
                return Some(String::from_utf8_lossy(value.as_bytes()).to_string());
            }
        }
        None
    }

    fn validate_final_response(
        &self,
        head_only: bool,
        mode: crate::pure::ResponseMode,
    ) -> Result<crate::pure::ResponseFraming, ResponseSerializeError> {
        // Only the reactor can consume the pending upgrade and write its handshake.
        if self.duplex.is_some() {
            return Err(ResponseSerializeError::DuplexOutsideReactor);
        }
        let framing = crate::pure::decide_response_framing(self.status, self.body.len(), head_only, mode);
        if !framing.status_valid {
            return Err(ResponseSerializeError::InvalidStatus(self.status));
        }
        for (name, _) in self.extra_headers.iter() {
            match crate::pure::classify_response_header_name(name.as_bytes()) {
                crate::pure::ResponseHeaderClass::Allowed => {}
                crate::pure::ResponseHeaderClass::InvalidName => {
                    return Err(ResponseSerializeError::InvalidHeaderName(name));
                }
                crate::pure::ResponseHeaderClass::Reserved => {
                    return Err(ResponseSerializeError::ReservedHeader(name));
                }
            }
        }
        Ok(framing)
    }

    fn write_framed_head(&self, framing: crate::pure::ResponseFraming, out: &mut Vec<u8>) {
        self.push_status_and_headers(framing.status, out);
        out.extend_from_slice(b"X-Content-Type-Options: nosniff\r\n");
        if framing.emit_content_length {
            out.extend_from_slice(b"Content-Length: ");
            out.extend_from_slice(framing.content_length.to_string().as_bytes());
            out.extend_from_slice(b"\r\n");
        }
        out.extend_from_slice(b"Connection: close\r\n\r\n");
    }

    /// Validates and serializes the head of a streaming response before emitting any wire bytes.
    pub fn try_stream_head(&self) -> Result<Vec<u8>, ResponseSerializeError> {
        let framing = self.validate_final_response(false, crate::pure::ResponseMode::Stream)?;
        let mut out = Vec::new();
        self.write_framed_head(framing, &mut out);
        Ok(out)
    }

    /// Returns whether a streaming response may emit a preamble/body after its head.
    pub(crate) fn stream_allows_body(&self) -> bool {
        match self.validate_final_response(false, crate::pure::ResponseMode::Stream) {
            Ok(framing) => framing.emit_body,
            Err(_) => false,
        }
    }

    /// The head of a streaming response: status line, headers, nosniff and
    /// `Connection: close`, and no `Content-Length` (the body is read until close).
    /// Invalid final statuses or invalid/reserved `extra_headers` fail closed to a
    /// canonical empty `500`.
    pub fn stream_head(&self) -> Vec<u8> {
        match self.try_stream_head() {
            Ok(out) => out,
            Err(_) => canonical_500(false),
        }
    }

    fn push_status_and_headers(&self, status: u16, out: &mut Vec<u8>) {
        out.extend_from_slice(b"HTTP/1.1 ");
        out.extend_from_slice(status.to_string().as_bytes());
        out.push(b' ');
        out.extend_from_slice(reason_phrase(status).as_bytes());
        out.extend_from_slice(b"\r\n");
        for (name, value) in self.headers.iter() {
            crate::pure::push_header(out, *name, value);
        }
        for (name, value) in self.extra_headers.iter() {
            out.extend_from_slice(name.as_bytes());
            out.extend_from_slice(b": ");
            out.extend_from_slice(value.as_bytes());
            out.extend_from_slice(b"\r\n");
        }
        self.cookies.write_headers(out);
    }

    /// Validates and serializes a fixed HTTP/1.1 response before emitting any wire bytes.
    pub fn try_to_bytes(&self, head_only: bool) -> Result<Vec<u8>, ResponseSerializeError> {
        let framing = self.validate_final_response(head_only, crate::pure::ResponseMode::Fixed)?;
        let mut out = Vec::new();
        self.write_framed_head(framing, &mut out);
        if framing.emit_body {
            out.extend_from_slice(&self.body);
        }
        Ok(out)
    }

    /// The bytes on the wire. Delegates status normalization, `Content-Length`
    /// emission/value, and body emission to `cascabel_core::decide_response_framing`,
    /// and header-name validation/ownership to `cascabel_core::classify_response_header_name`.
    /// Invalid final statuses or invalid/reserved `extra_headers` fail closed to a
    /// canonical empty `500`.
    pub fn to_bytes(&self, head_only: bool) -> Vec<u8> {
        match self.try_to_bytes(head_only) {
            Ok(out) => out,
            // Only the reactor can consume the pending upgrade and write its handshake.
            Err(ResponseSerializeError::DuplexOutsideReactor) => Response::new(501).to_bytes(head_only),
            Err(_) => canonical_500(true),
        }
    }
}

fn canonical_500(emit_content_length: bool) -> Vec<u8> {
    let mut out = Vec::new();
    out.extend_from_slice(b"HTTP/1.1 500 Internal Server Error\r\nX-Content-Type-Options: nosniff\r\n");
    if emit_content_length {
        out.extend_from_slice(b"Content-Length: 0\r\n");
    }
    out.extend_from_slice(b"Connection: close\r\n\r\n");
    out
}

/// The stable code of a client status with no declared page, for JSON error bodies.
fn client_code(status: u16) -> &'static str {
    match status {
        400 => "bad_request",
        401 => "unauthenticated",
        408 => "request_timeout",
        409 => "conflict",
        415 => "unsupported_media_type",
        421 => "misdirected_request",
        426 => "upgrade_required",
        431 => "header_too_large",
        _ => "client_error",
    }
}

pub fn reason_phrase(status: u16) -> &'static str {
    match status {
        100 => "Continue",
        101 => "Switching Protocols",
        200 => "OK",
        201 => "Created",
        202 => "Accepted",
        204 => "No Content",
        205 => "Reset Content",
        303 => "See Other",
        304 => "Not Modified",
        307 => "Temporary Redirect",
        308 => "Permanent Redirect",
        400 => "Bad Request",
        401 => "Unauthorized",
        403 => "Forbidden",
        404 => "Not Found",
        405 => "Method Not Allowed",
        408 => "Request Timeout",
        409 => "Conflict",
        413 => "Content Too Large",
        415 => "Unsupported Media Type",
        421 => "Misdirected Request",
        422 => "Unprocessable Content",
        426 => "Upgrade Required",
        429 => "Too Many Requests",
        431 => "Request Header Fields Too Large",
        500 => "Internal Server Error",
        501 => "Not Implemented",
        502 => "Bad Gateway",
        503 => "Service Unavailable",
        504 => "Gateway Timeout",
        505 => "HTTP Version Not Supported",
        _ => "Unknown",
    }
}
