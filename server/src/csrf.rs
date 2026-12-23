//! CSRF protection, on by default on a secure router (docs/access-control.md, "CSRF").
//!
//! Every request with an unsafe method (POST, PUT, PATCH, DELETE) that presents a live
//! session must carry the session's token: the `X-Cascabel-Csrf` header (procedures and
//! islands, `client/runtime`, `client/shim`), or a `_csrf` field in a urlencoded or
//! multipart body (classic forms). The router inserts the field into every POST form of
//! an HTML page it serves in a session (`insert_token`), and a `<meta name="cascabel-csrf">`
//! the client runtimes read. Whatever the request, the router strips the `_csrf` field from
//! urlencoded and multipart bodies before any handler or library sees the body
//! (`strip_body`). A route opts out only with `SecureBuilder::dangerously_skip_csrf`.
//!
//! The pure parts are proved in `cascabel_csrf` (server/csrf): the signed message, the
//! constant-time check, which urlencoded segments are stripped, and the HTML token/meta
//! insertion state machine (`insert_token`). The split and join around urlencoded segments
//! and multipart stripping are tested (`tests_safety.rs`).

use crate::content::Form;

/// The header procedures and islands send the token in.
pub const HEADER: &str = "x-cascabel-csrf";

/// The body's kind, from its `Content-Type`.
pub(crate) enum BodyKind {
    Urlencoded,
    Multipart(Vec<u8>),
    Other,
}

impl BodyKind {
    pub(crate) fn into_multipart_boundary(self) -> Option<Vec<u8>> {
        match self {
            BodyKind::Multipart(boundary) => Some(boundary),
            _ => None,
        }
    }
}

/// RFC 2046 §5.1.1 multipart boundary check: 1..=70 bytes of `bchars`, not ending in space.
pub(crate) fn is_rfc2046_boundary(bytes: &[u8]) -> bool {
    if bytes.is_empty() || bytes.len() > 70 {
        return false;
    }
    if bytes[bytes.len() - 1] == b' ' {
        return false;
    }
    bytes.iter().all(|&b| {
        matches!(
            b,
            b'0'..=b'9'
                | b'A'..=b'Z'
                | b'a'..=b'z'
                | b'\''
                | b'('
                | b')'
                | b'+'
                | b'_'
                | b','
                | b'-'
                | b'.'
                | b'/'
                | b':'
                | b'='
                | b'?'
                | b' '
        )
    })
}

/// Parses `Content-Type` into a `BodyKind` for CSRF handling and multipart dispatch.
/// Parses `multipart/form-data` once via `shed_media_type::ContentType::parse` and
/// validates its decoded `boundary` against RFC 2046 §5.1.1; falls back to
/// `http::parse_request_content_type` only to recognize `application/x-www-form-urlencoded`
/// with legal unconsumed parameters (or empty quoted non-`charset`/non-`boundary` values)
/// so CSRF and `Cx::form` stay aligned.
pub(crate) fn parse_body_kind(content_type: &str) -> BodyKind {
    match shed_media_type::ContentType::parse(content_type.as_bytes()) {
        Ok(ct) => {
            if ct.is_essence(b"application", b"x-www-form-urlencoded") {
                BodyKind::Urlencoded
            } else if ct.is_essence(b"multipart", b"form-data") {
                match ct.boundary() {
                    Some(boundary) if is_rfc2046_boundary(boundary) => {
                        BodyKind::Multipart(boundary.to_vec())
                    }
                    _ => BodyKind::Other,
                }
            } else {
                BodyKind::Other
            }
        }
        Err(shed_media_type::Error::UnsupportedParameter)
        | Err(shed_media_type::Error::MalformedParameter) => {
            match crate::http::parse_request_content_type(Some(content_type)) {
                crate::http::RequestContentType::Valid(ct)
                    if ct.is_essence("application", "x-www-form-urlencoded") =>
                {
                    BodyKind::Urlencoded
                }
                _ => BodyKind::Other,
            }
        }
        Err(_) => BodyKind::Other,
    }
}

fn split_segments(body: &[u8]) -> Vec<Vec<u8>> {
    body.split(|b| *b == b'&').map(|s| s.to_vec()).collect()
}

fn join_segments(segments: &[Vec<u8>]) -> Vec<u8> {
    let mut out = Vec::with_capacity(segments.iter().map(|s| s.len() + 1).sum());
    for (i, s) in segments.iter().enumerate() {
        if i > 0 {
            out.push(b'&');
        }
        out.extend_from_slice(s);
    }
    out
}

/// One multipart part: where it starts (its delimiter line) and ends (the next delimiter),
/// and its field name.
struct Part {
    start: usize,
    end: usize,
    name: Option<Vec<u8>>,
    content: (usize, usize),
}

fn find(hay: &[u8], needle: &[u8], from: usize) -> Option<usize> {
    if needle.is_empty() || hay.len() < needle.len() {
        return None;
    }
    let mut i = from;
    while i + needle.len() <= hay.len() {
        if &hay[i..i + needle.len()] == needle {
            return Some(i);
        }
        i += 1;
    }
    None
}

/// The parts of a multipart body, or `None` if it is not well-formed enough to tell.
fn parts(body: &[u8], boundary: &[u8]) -> Option<Vec<Part>> {
    let mut delim = b"--".to_vec();
    delim.extend_from_slice(boundary);
    let mut out = Vec::new();
    let mut at = find(body, &delim, 0)?;
    loop {
        let after = at + delim.len();
        if body.len() >= after + 2 && &body[after..after + 2] == b"--" {
            return Some(out);
        }
        let head_start = after + 2;
        let head_end = find(body, b"\r\n\r\n", head_start)?;
        let mut next_delim = b"\r\n".to_vec();
        next_delim.extend_from_slice(&delim);
        let next = find(body, &next_delim, head_end + 4)?;
        let head = &body[head_start..head_end];
        out.push(Part { start: at, end: next + 2, name: part_name(head), content: (head_end + 4, next) });
        at = next + 2;
    }
}

/// The `name` of a part's `Content-Disposition: form-data; name="..."` header.
fn part_name(head: &[u8]) -> Option<Vec<u8>> {
    let text = String::from_utf8_lossy(head).to_string();
    for line in text.split("\r\n") {
        let lower = line.to_ascii_lowercase();
        if !lower.starts_with("content-disposition:") {
            continue;
        }
        for param in line.split(';').skip(1) {
            let param = param.trim();
            // Compared as bytes: position 5 can be inside a character of an unknown parameter.
            if param.len() > 5 && param.as_bytes()[..5].eq_ignore_ascii_case(b"name=") {
                return Some(param[5..].trim_matches('"').as_bytes().to_vec());
            }
        }
    }
    None
}

/// The token in a body, given a pre-parsed `BodyKind`.
pub(crate) fn token_from_body_with(kind: &BodyKind, body: &[u8]) -> Option<String> {
    match kind {
        BodyKind::Urlencoded => {
            for segment in split_segments(body) {
                if cascabel_csrf::names_field(&segment) {
                    let form = Form::parse(&segment).ok()?;
                    return form.pairs().first().map(|(_, v)| v.clone());
                }
            }
            None
        }
        BodyKind::Multipart(boundary) => {
            for part in parts(body, boundary)? {
                if part.name.as_deref() == Some(cascabel_csrf::FIELD) {
                    let (a, b) = part.content;
                    return Some(String::from_utf8_lossy(&body[a..b]).to_string());
                }
            }
            None
        }
        BodyKind::Other => None,
    }
}

/// The token in a body: the first `_csrf` field of a urlencoded body (decoded as `Form`
/// does), or the content of the first multipart part named `_csrf`.
pub fn token_from_body(content_type: &str, body: &[u8]) -> Option<String> {
    token_from_body_with(&parse_body_kind(content_type), body)
}

/// The body without its `_csrf` field, given a pre-parsed `BodyKind`.
pub(crate) fn strip_body_with(kind: &BodyKind, body: Vec<u8>) -> Vec<u8> {
    match kind {
        BodyKind::Urlencoded => join_segments(&cascabel_csrf::strip_segments(&split_segments(&body))),
        BodyKind::Multipart(boundary) => match parts(&body, boundary) {
            Some(all) => {
                let mut out = Vec::with_capacity(body.len());
                let mut from = 0;
                for part in all.iter() {
                    if part.name.as_deref() == Some(cascabel_csrf::FIELD) {
                        out.extend_from_slice(&body[from..part.start]);
                        from = part.end;
                    }
                }
                out.extend_from_slice(&body[from..]);
                out
            }
            None => body,
        },
        BodyKind::Other => body,
    }
}

/// The body without its `_csrf` field: every urlencoded segment whose decoded key is
/// `_csrf` (`cascabel_csrf::strip_segments`), every multipart part named `_csrf`. Other
/// bodies are returned as they are.
pub fn strip_body(content_type: &str, body: Vec<u8>) -> Vec<u8> {
    strip_body_with(&parse_body_kind(content_type), body)
}

/// The page with the session's token in it: a hidden `_csrf` input as the first child of
/// every `<form method="post">` that does not already have one (first, so a multipart body
/// carries it before any file), and `<meta name="cascabel-csrf" content="T">` after `<head>`
/// for the client runtimes (if not already present).
/// Delegates to the proved plain-Rattle implementation in `cascabel_csrf::insert_token`.
pub fn insert_token(html: &[u8], token: &str) -> Vec<u8> {
    cascabel_csrf::insert_token(html, token.as_bytes())
}
