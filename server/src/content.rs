//! Forms and query strings (Topcoat's `content::Form`), and form fields
//! that are shared between the view that renders a form and the code that
//! parses it.

use crate::error::Error;
use crate::pure::{AttrName, Attrs, Html, InForm, Node};

/// Decoded key/value pairs from a query string or urlencoded body. At most
/// `crate::pure::MAX_PAIRS` pairs; more is a 400.
#[derive(Clone, Debug)]
pub struct Form {
    pairs: Vec<(String, String)>,
}

fn decode_text(raw: &[u8]) -> Result<String, Error> {
    match String::from_utf8(crate::pure::percent_decode(raw, true)) {
        Ok(text) => Ok(text),
        Err(_) => Err(Error::bad_request("form data is not UTF-8")),
    }
}

impl Form {
    /// Parses `a=1&b=x+y` with `+` as a space and `%XX` escapes.
    pub fn parse(input: &[u8]) -> Result<Form, Error> {
        let spans = match crate::pure::split_urlencoded(input) {
            Some(spans) => spans,
            None => return Err(Error::bad_request("too many form fields")),
        };
        let mut pairs = Vec::new();
        for pair in spans.iter() {
            let key = decode_text(&input[pair.key.start..pair.key.end])?;
            let value = decode_text(&input[pair.value.start..pair.value.end])?;
            pairs.push((key, value));
        }
        Ok(Form { pairs })
    }

    pub fn pairs(&self) -> &[(String, String)] {
        &self.pairs
    }

    /// The first value of a field, by its shared definition.
    pub fn get(&self, field: Field) -> Option<&str> {
        self.get_named(field.name)
    }

    pub fn get_named(&self, name: &str) -> Option<&str> {
        for (key, value) in self.pairs.iter() {
            if key == name {
                return Some(value.as_str());
            }
        }
        None
    }

    /// The field's value, or a 400 that names the field.
    pub fn require(&self, field: Field) -> Result<&str, Error> {
        match self.get(field) {
            Some(value) => Ok(value),
            None => Err(Error::bad_request(&format!("missing field {}", field.name))),
        }
    }

    /// The field as a non-empty trimmed string, with at most `max` bytes.
    pub fn require_text(&self, field: Field, max: usize) -> Result<String, Error> {
        let value = self.require(field)?.trim();
        if value.is_empty() {
            return Err(Error::bad_request(&format!("{} is empty", field.name)));
        }
        if value.len() > max {
            return Err(Error::bad_request(&format!("{} is too long", field.name)));
        }
        Ok(value.to_string())
    }

    /// The field as an unsigned number (any `u64`).
    pub fn require_u64(&self, field: Field) -> Result<u64, Error> {
        match crate::pure::parse_u64(self.require(field)?.trim().as_bytes()) {
            Some(n) => Ok(n),
            None => Err(Error::bad_request(&format!("{} is not a number", field.name))),
        }
    }
}

/// Shared form field for session-bound CSRF synchronizer tokens (`Cx::csrf_input`).
pub const CSRF_FIELD: Field = Field::new("_csrf", "CSRF Token");

/// One form field's definition. A form declares its fields once, as
/// constants, and both the view (`input`, `textarea`, `label`) and the parser
/// (`Form::get`) take the constant, so the two can't drift apart. Ur/Web gets
/// this from typing forms; here it is one name shared by both sides.
#[derive(Clone, Copy, Debug)]
pub struct Field {
    pub name: &'static str,
    pub label: &'static str,
}

impl Field {
    pub const fn new(name: &'static str, label: &'static str) -> Field {
        Field { name, label }
    }

    fn id(&self) -> String {
        format!("field-{}", self.name)
    }

    // The view side gives form items (`Node<InForm>`): they go in a form
    // (`view::post_form`), or in flow content with `.into_flow()`, but never
    // straight into a table or a row.

    /// `<label for=...>label</label>`.
    pub fn label(&self) -> Node<InForm> {
        Node::<InForm>::label(Attrs::new().set(AttrName::For, self.id().as_bytes()), Html::text(self.label.as_bytes()))
    }

    /// `<input name=... id=...>` with the caller's other attributes.
    pub fn input(&self, attrs: Attrs) -> Node<InForm> {
        Node::<InForm>::input(attrs.set(AttrName::Name, self.name.as_bytes()).set(AttrName::Id, self.id().as_bytes()))
    }

    /// `<input type="hidden" name=... value=...>`.
    pub fn hidden(&self, value: &str) -> Node<InForm> {
        Node::<InForm>::input(
            Attrs::new()
                .set(AttrName::Type, b"hidden")
                .set(AttrName::Name, self.name.as_bytes())
                .set(AttrName::Value, value.as_bytes()),
        )
    }

    /// `<textarea name=... id=...>value</textarea>`.
    pub fn textarea(&self, attrs: Attrs, value: &str) -> Node<InForm> {
        Node::<InForm>::textarea(
            attrs.set(AttrName::Name, self.name.as_bytes()).set(AttrName::Id, self.id().as_bytes()),
            value.as_bytes(),
        )
    }
}

/// Encodes fields as a browser would submit them, with the same `Field`
/// constants. `Form::parse(&encode_form(..))` gives the pairs back
/// (`decode-encode` in core/proofs/Safety.antt states it on the specs).
pub fn encode_form(fields: &[(Field, &str)]) -> Vec<u8> {
    let mut out = Vec::new();
    for (i, (field, value)) in fields.iter().enumerate() {
        if i > 0 {
            out.push(b'&');
        }
        out.extend_from_slice(&crate::pure::percent_encode(field.name.as_bytes()));
        out.push(b'=');
        out.extend_from_slice(&crate::pure::percent_encode(value.as_bytes()));
    }
    out
}
