//! Mail declarations and `describe`.
//!
//! A `MailDecl<A>` is a plain value: a name, a sentence saying why the app sends it, and two
//! builders from typed arguments `A` to a subject and a body. `A` says what its parameters are
//! and gives an example, so `describe` can show a reviewer every mail the app can send, with
//! a real subject and body, without anyone reading the builders.

use cascabel_json::{encode, Json, Member, Number};
use cascabel_mail::{Body, ExtName, MailError, Mailbox, Message, Text};

use crate::deliver::Mailer;

/// What kind of value a parameter is (for the reviewer; the Rust type is the check).
#[derive(Clone, Copy, PartialEq)]
pub enum ParamKind {
    Text,
    Address,
    Link,
    Number,
    Date,
}

impl ParamKind {
    pub fn name(self) -> &'static str {
        match self {
            ParamKind::Text => "text",
            ParamKind::Address => "address",
            ParamKind::Link => "link",
            ParamKind::Number => "number",
            ParamKind::Date => "date",
        }
    }
}

/// One parameter of a mail.
#[derive(Clone, Copy)]
pub struct Param {
    pub name: &'static str,
    pub kind: ParamKind,
    pub note: &'static str,
}

/// The typed arguments of a mail.
pub trait MailArgs: Sized {
    /// The parameters, in order.
    fn params() -> Vec<Param>;
    /// A sample value; `describe` renders the mail with it.
    fn example() -> Self;
}

/// What the builders produce.
pub struct Content {
    pub subject: Text,
    pub body: Body,
}

/// One mail the app can send.
pub struct MailDecl<A: MailArgs> {
    /// A stable name: lowercase letters, digits and `_`. It is sent as `X-Cascabel-Mail`.
    pub name: &'static str,
    /// Why the app sends it, in one sentence.
    pub purpose: &'static str,
    pub subject: fn(&A) -> Option<Text>,
    pub body: fn(&A) -> Option<Body>,
}

/// Whether a declared name is lowercase letters, digits and `_`, 1 to 48 bytes.
fn good_name(name: &str) -> bool {
    let b = name.as_bytes();
    if b.is_empty() || b.len() > 48 {
        return false;
    }
    for &c in b {
        if !((c >= b'a' && c <= b'z') || (c >= b'0' && c <= b'9') || c == b'_') {
            return false;
        }
    }
    true
}

impl<A: MailArgs> MailDecl<A> {
    /// The message for these arguments, from `from` to `to`. Fails with `mail.invalid` when a
    /// builder gives `None` (text too long or not UTF-8, say) or the name is not valid.
    pub fn compose(&self, args: &A, from: Mailbox, to: Mailbox) -> Result<Message, MailError> {
        if !good_name(self.name) {
            return Err(MailError::Invalid);
        }
        let subject = match (self.subject)(args) {
            Some(s) => s,
            None => return Err(MailError::Invalid),
        };
        let body = match (self.body)(args) {
            Some(b) => b,
            None => return Err(MailError::Invalid),
        };
        let message = Message::new(from, to, subject, body);
        let header = match ExtName::parse(b"X-Cascabel-Mail") {
            Some(h) => h,
            None => return Err(MailError::Invalid),
        };
        let value = match Text::new(self.name.as_bytes()) {
            Some(v) => v,
            None => return Err(MailError::Invalid),
        };
        match message.header(header, value) {
            Some(m) => Ok(m),
            None => Err(MailError::Invalid),
        }
    }
}

/// Joins byte strings into a `Text`; `None` when the result is not valid header text (a
/// control byte such as CR or LF, more than 512 bytes, or not UTF-8).
pub fn text(parts: &[&[u8]]) -> Option<Text> {
    let mut all: Vec<u8> = Vec::new();
    for p in parts {
        all.extend_from_slice(p);
    }
    Text::new(&all)
}

/// One row of `describe`.
pub struct Row {
    pub name: &'static str,
    pub purpose: &'static str,
    pub params: Vec<Param>,
    pub subject: Vec<u8>,
    pub text: Vec<u8>,
    pub html: bool,
    /// Empty when the declaration is sound; else a stable code.
    pub problem: &'static str,
}

/// Anything `describe` can list.
pub trait Described {
    fn row(&self) -> Row;
}

impl<A: MailArgs> Described for MailDecl<A> {
    fn row(&self) -> Row {
        let example = A::example();
        let mut row = Row {
            name: self.name,
            purpose: self.purpose,
            params: A::params(),
            subject: Vec::new(),
            text: Vec::new(),
            html: false,
            problem: "",
        };
        if !good_name(self.name) {
            row.problem = "mail.decl.bad_name";
        }
        match (self.subject)(&example) {
            Some(s) => row.subject = s.as_bytes().to_vec(),
            None => row.problem = "mail.decl.example_subject",
        }
        match (self.body)(&example) {
            Some(b) => {
                row.text = b.plain().as_bytes().to_vec();
                row.html = b.has_html();
            }
            None => row.problem = "mail.decl.example_body",
        }
        row
    }
}

/// What `describe` found: every declared mail, and the transport.
pub struct Catalog {
    pub rows: Vec<Row>,
    pub transport: Vec<(&'static str, String)>,
    /// Whether the mailer is the in-memory test sink (nothing it sends is delivered).
    pub test_sink: bool,
}

/// Lists every mail in `mails` and, when given, how the mailer sends. Two mails with the same
/// name are a problem (`mail.decl.duplicate`).
pub fn describe(mails: &[&dyn Described], mailer: Option<&Mailer>) -> Catalog {
    let mut rows: Vec<Row> = Vec::new();
    for m in mails {
        let mut row = m.row();
        for earlier in &rows {
            if earlier.name == row.name {
                row.problem = "mail.decl.duplicate";
            }
        }
        rows.push(row);
    }
    let transport = match mailer {
        Some(m) => m.describe(),
        None => Vec::new(),
    };
    let test_sink = match mailer {
        Some(m) => m.is_test_sink(),
        None => false,
    };
    Catalog { rows, transport, test_sink }
}

/// The first `max` characters of `bytes` (whole UTF-8 characters), with line breaks shown as
/// ` / `, and `|` escaped, for a table cell.
fn cell(bytes: &[u8], max: usize) -> String {
    let s = String::from_utf8_lossy(bytes).to_string();
    let mut out = String::new();
    let mut count = 0;
    for ch in s.chars() {
        if count >= max {
            out.push_str("...");
            break;
        }
        if ch == '\r' {
            continue;
        }
        if ch == '\n' {
            out.push_str(" / ");
        } else if ch == '|' {
            out.push_str("\\|");
        } else {
            out.push(ch);
        }
        count += 1;
    }
    out
}

fn jstr(s: &[u8]) -> Json {
    Json::Str(s.to_vec())
}

fn member(key: &str, value: Json) -> Member {
    Member { key: key.as_bytes().to_vec(), value }
}

impl Catalog {
    /// Whether every declaration is sound.
    pub fn ok(&self) -> bool {
        self.rows.iter().all(|r| r.problem.is_empty())
    }

    /// The problems, as stable codes with the mail's name.
    pub fn problems(&self) -> Vec<(&'static str, &'static str)> {
        self.rows.iter().filter(|r| !r.problem.is_empty()).map(|r| (r.name, r.problem)).collect()
    }

    /// A Markdown table for a reviewer.
    pub fn markdown(&self) -> String {
        let mut out = String::new();
        out.push_str("| Mail | Purpose | Parameters | Example subject | Example text | HTML |\n");
        out.push_str("|---|---|---|---|---|---|\n");
        for r in &self.rows {
            let params: Vec<String> = r.params.iter().map(|p| format!("`{}`: {}", p.name, p.kind.name())).collect();
            let name = if r.problem.is_empty() { format!("`{}`", r.name) } else { format!("`{}` **{}**", r.name, r.problem) };
            out.push_str(&format!(
                "| {} | {} | {} | {} | {} | {} |\n",
                name,
                cell(r.purpose.as_bytes(), 200),
                params.join(", "),
                cell(&r.subject, 120),
                cell(&r.text, 120),
                if r.html { "yes" } else { "no" }
            ));
        }
        if self.test_sink {
            out.push_str("\n**TEST SINK: this mailer delivers to an in-memory sink; no mail leaves the process.**\n");
        }
        if !self.transport.is_empty() {
            out.push_str("\n| Transport | |\n|---|---|\n");
            for (k, v) in &self.transport {
                out.push_str(&format!("| {} | {} |\n", k, cell(v.as_bytes(), 200)));
            }
        }
        out
    }

    /// The same, as JSON (`cascabel_json`'s encoder).
    pub fn json(&self) -> Vec<u8> {
        let mut mails: Vec<Json> = Vec::new();
        for r in &self.rows {
            let mut params: Vec<Json> = Vec::new();
            for p in &r.params {
                params.push(Json::Object(vec![
                    member("name", jstr(p.name.as_bytes())),
                    member("kind", jstr(p.kind.name().as_bytes())),
                    member("note", jstr(p.note.as_bytes())),
                ]));
            }
            mails.push(Json::Object(vec![
                member("name", jstr(r.name.as_bytes())),
                member("purpose", jstr(r.purpose.as_bytes())),
                member("params", Json::Array(params)),
                member(
                    "example",
                    Json::Object(vec![
                        member("subject", jstr(&r.subject)),
                        member("text", jstr(&r.text)),
                        member("html", Json::Bool(r.html)),
                    ]),
                ),
                member("problem", if r.problem.is_empty() { Json::Null } else { jstr(r.problem.as_bytes()) }),
            ]));
        }
        let mut transport: Vec<Member> = Vec::new();
        for (k, v) in &self.transport {
            transport.push(member(k, jstr(v.as_bytes())));
        }
        let doc = Json::Object(vec![
            member("library", jstr(b"cascabel_mail")),
            member("count", Json::Number(Number::from_u64(self.rows.len() as u64))),
            member("mails", Json::Array(mails)),
            member("transport", Json::Object(transport)),
            member("test_sink", Json::Bool(self.test_sink)),
        ]);
        encode(&doc)
    }
}
