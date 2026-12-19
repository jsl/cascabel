//! Handler errors.
//!
//! An `Error` is one of two things, decided by its status when it is made:
//!
//! * a **client error** (status below 500): its text was written for the client
//!   (`Error::bad_request("title is empty")`) and may be shown, as plain text for the
//!   statuses that have no declared page, or replaced by the declared page (403, 404, 405,
//!   413, 422, 429);
//! * an **internal error** (500 and up): its text is a `Detail`, which has private fields and
//!   no accessor outside this crate. The router writes it to the log (`log_line`), never to a
//!   response: every 5xx answer is a declared `cascabel_flash` page or JSON body chosen by its
//!   `ErrorKind` alone, which carries no data. So "state lock poisoned" or a database error's
//!   text cannot reach a client, whatever the handler passed (docs/access-control.md §1).
//!
//! The fields are private, so an `Error` is made only through these constructors: there is no
//! struct literal that could put a 5xx detail where the client text goes. `Debug` prints the
//! status and the client text, never a detail.

/// What an internal error says, for the log only. No `Debug`, `Display` or public accessor:
/// outside this crate it cannot be read, formatted or turned into a body.
#[derive(Clone)]
struct Detail {
    text: String,
}

#[derive(Clone)]
pub struct Error {
    status: u16,
    /// Client-facing text; empty for an internal error.
    text: String,
    /// Set exactly when `status >= 500`.
    detail: Option<Detail>,
}

impl std::fmt::Debug for Error {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        if self.detail.is_some() {
            write!(f, "Error({}, internal)", self.status)
        } else {
            write!(f, "Error({}, {:?})", self.status, self.text)
        }
    }
}

/// The longest detail kept for the log; the rest is cut.
pub const MAX_DETAIL: usize = 300;

impl Error {
    /// An error with `status`. Below 500, `message` is client-facing text. From 500 up it is
    /// an internal detail that goes to the log only.
    pub fn new(status: u16, message: &str) -> Error {
        if status >= 500 {
            Error { status, text: String::new(), detail: Some(Detail { text: message.to_string() }) }
        } else {
            Error { status, text: message.to_string(), detail: None }
        }
    }

    pub fn bad_request(message: &str) -> Error {
        Error::new(400, message)
    }

    pub fn forbidden() -> Error {
        Error::new(403, "forbidden")
    }

    pub fn not_found() -> Error {
        Error::new(404, "not found")
    }

    /// A 500. `detail` is what went wrong, for the log; the client sees the declared
    /// internal-error page.
    pub fn internal(detail: &str) -> Error {
        Error::new(500, detail)
    }

    /// A 503 (overloaded, a dependency is down). `detail` goes to the log only.
    pub fn unavailable(detail: &str) -> Error {
        Error::new(503, detail)
    }

    /// The HTTP status.
    pub fn status(&self) -> u16 {
        self.status
    }

    /// Whether this is an internal error (status 500 or more): its detail is in the log only.
    pub fn is_internal(&self) -> bool {
        self.detail.is_some()
    }

    /// The text written for the client (empty for an internal error). This is the only text
    /// of an `Error` any response may carry.
    pub fn client_text(&self) -> &str {
        &self.text
    }

    /// The log line for this error: status, the request's method and path (never its query,
    /// headers or body: `format_request_log`), and for an internal error its detail with
    /// control bytes replaced and cut at `MAX_DETAIL` bytes. Crate-private: no code outside
    /// the server can read a detail.
    pub(crate) fn log_line(&self, request_line: &str) -> String {
        match &self.detail {
            Some(d) => format!("error {} {}: {}", self.status, request_line, clean_for_log(&d.text)),
            None => format!("error {} {}", self.status, request_line),
        }
    }
}

/// Replaces control bytes (CR and LF included, so a detail cannot forge log lines) and cuts
/// at `MAX_DETAIL` bytes on a character boundary.
fn clean_for_log(text: &str) -> String {
    let mut out = String::new();
    for ch in text.chars() {
        if out.len() + ch.len_utf8() > MAX_DETAIL {
            out.push_str("...");
            break;
        }
        if (ch as u32) < 32 || ch as u32 == 127 {
            out.push('?');
        } else {
            out.push(ch);
        }
    }
    out
}

/// Topcoat's `RouterErrorExt`: `option.ok_or_not_found()?`.
pub trait OptionExt<T> {
    fn ok_or_not_found(self) -> Result<T, Error>;
    fn ok_or_bad_request(self, message: &str) -> Result<T, Error>;
}

impl<T> OptionExt<T> for Option<T> {
    fn ok_or_not_found(self) -> Result<T, Error> {
        match self {
            Some(value) => Ok(value),
            None => Err(Error::not_found()),
        }
    }

    fn ok_or_bad_request(self, message: &str) -> Result<T, Error> {
        match self {
            Some(value) => Ok(value),
            None => Err(Error::bad_request(message)),
        }
    }
}
