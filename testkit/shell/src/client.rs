//! The in-process test client: a built `Router` and its state, driven through
//! `Router::handle` (the same function the socket server calls after parsing a request), as
//! a signed-in principal or anonymously. No socket, no thread, no browser.
//!
//! Sessions are real: the kit signs in through the app's own public sign-in route and keeps
//! the cookie the router minted, so the session registry, signatures and expiry are the
//! production ones. (The router has no test-only way to mint a session, and the kit does not
//! add one.)

use std::sync::RwLock;

use cascabel::client_expr::wire::{record_json, ChanSig, ProcSig, Record, Shape};
use cascabel::client_expr::Value;
use cascabel::{encode_form, Field, HeaderName, Href, Method, Request, Response, Router};

use crate::error::{ensure, Failure, KitError};
use crate::html::Doc;

/// How the app signs people in: its public sign-in POST, its two form fields, and the test
/// password every test principal shares.
#[derive(Clone)]
pub struct SignIn {
    pub path: Href,
    pub user: Field,
    pub password: Field,
    pub secret: String,
}

/// A signed-in principal's cookie. The value is private: a test cannot make one up, only
/// receive it from the app's sign-in route.
#[derive(Clone, Debug)]
pub struct Session {
    pub user: String,
    cookie: String,
}

/// Arguments for one procedure call, checked against its declared argument shape before
/// anything is sent.
#[derive(Clone)]
pub struct Args {
    shape: Shape,
    proc: String,
    values: Vec<Option<Value>>,
    issues: Vec<String>,
}

impl Args {
    /// Empty arguments for `sig`; set every field by name.
    pub fn for_proc(sig: &ProcSig) -> Args {
        let shape = sig.args().clone();
        let n = shape.fields().len();
        Args { shape, proc: String::from_utf8_lossy(sig.name().as_bytes()).to_string(), values: vec![None; n], issues: Vec::new() }
    }

    pub fn set(mut self, name: &str, value: Value) -> Args {
        match self.shape.index_of(name.as_bytes()) {
            Some(i) => self.values[i] = Some(value),
            None => self.issues.push(format!("{} has no argument {:?}", self.proc, name)),
        }
        self
    }

    pub fn int(self, name: &str, v: i64) -> Args {
        self.set(name, Value::Int(v))
    }

    pub fn str(self, name: &str, v: &str) -> Args {
        self.set(name, Value::Str(v.as_bytes().to_vec()))
    }

    pub fn bool(self, name: &str, v: bool) -> Args {
        self.set(name, Value::Bool(v))
    }

    /// The record, or `ArgsShape` naming every unset, unknown or out-of-bounds argument.
    pub fn record(&self) -> Result<Record, Failure> {
        let mut issues = self.issues.clone();
        let mut values = Vec::new();
        for (i, v) in self.values.iter().enumerate() {
            match v {
                Some(v) => values.push(v.clone()),
                None => issues.push(format!("{}: argument {:?} not set", self.proc, String::from_utf8_lossy(self.shape.fields()[i].name.as_bytes()))),
            }
        }
        if !issues.is_empty() {
            return Err(Failure::new(KitError::ArgsShape, issues.join("; ")));
        }
        match Record::new(&self.shape, values) {
            Ok(r) => Ok(r),
            Err(issues) => Err(Failure::new(KitError::ArgsShape, format!("{}: {} argument(s) outside the declared bounds", self.proc, issues.len()))),
        }
    }

    /// The JSON body the browser runtime would send.
    pub fn body(&self) -> Result<Vec<u8>, Failure> {
        let record = self.record()?;
        let mut out = Vec::new();
        record_json(&self.shape, &record, &mut out);
        Ok(out)
    }
}

/// A router and its state, driven in process.
pub struct TestClient<S> {
    router: Router<S>,
    state: RwLock<S>,
}

impl<S> TestClient<S> {
    pub fn new(router: Router<S>, state: S) -> TestClient<S> {
        TestClient { router, state: RwLock::new(state) }
    }

    pub fn router(&self) -> &Router<S> {
        &self.router
    }

    pub fn state(&self) -> &RwLock<S> {
        &self.state
    }

    /// Requests with no session.
    pub fn anonymous(&self) -> As<'_, S> {
        As { client: self, cookie: None }
    }

    /// Requests as the principal `session` belongs to.
    pub fn as_<'a>(&'a self, session: &'a Session) -> As<'a, S> {
        As { client: self, cookie: Some(session.cookie.as_str()) }
    }

    /// Signs `user` in through the app's own route; `SignIn` unless a session cookie came back.
    pub fn sign_in(&self, how: &SignIn, user: &str) -> Result<Session, Failure> {
        let r = self.anonymous().post_form(&how.path, &[(how.user, user), (how.password, how.secret.as_str())]);
        match r.response.set_cookie() {
            Some(set) => {
                let cookie = set.split(';').next().unwrap_or("").to_string();
                if cookie.ends_with('=') || cookie.is_empty() {
                    return Err(Failure::new(KitError::SignIn, format!("{}: sign-in cleared the cookie (status {})", user, r.status())));
                }
                Ok(Session { user: user.to_string(), cookie })
            }
            None => Err(Failure::new(KitError::SignIn, format!("{}: no session cookie (status {})", user, r.status()))),
        }
    }

    fn send(&self, request: Request, cookie: Option<&str>) -> TestResponse {
        let request = request.with_header("Host", "localhost");
        let request = match cookie {
            Some(c) => request.with_header("Cookie", c),
            None => request,
        };
        TestResponse { response: self.router.handle(self.router.with_csrf(request), &self.state) }
    }
}

/// Requests sent as one principal (or none).
pub struct As<'a, S> {
    client: &'a TestClient<S>,
    cookie: Option<&'a str>,
}

impl<'a, S> As<'a, S> {
    /// GET a typed link.
    pub fn get(&self, href: &Href) -> TestResponse {
        self.client.send(Request::new(Method::Get, &String::from_utf8_lossy(href.as_bytes())), self.cookie)
    }

    /// GET a fragment (the island runtime's `X-Cascabel-Fragment: 1` refresh).
    pub fn fragment(&self, href: &Href) -> TestResponse {
        let r = Request::new(Method::Get, &String::from_utf8_lossy(href.as_bytes())).with_header(cascabel::FRAGMENT_HEADER, "1");
        self.client.send(r, self.cookie)
    }

    /// GET a raw target, for probing what is NOT a route (404s, malformed paths).
    pub fn get_raw(&self, target: &str) -> TestResponse {
        self.client.send(Request::new(Method::Get, target), self.cookie)
    }

    /// POST a form (`application/x-www-form-urlencoded`) built from the app's `Field`s.
    pub fn post_form(&self, href: &Href, fields: &[(Field, &str)]) -> TestResponse {
        let r = Request::new(Method::Post, &String::from_utf8_lossy(href.as_bytes()))
            .with_header("Content-Type", "application/x-www-form-urlencoded")
            .with_body(&encode_form(fields));
        self.client.send(r, self.cookie)
    }

    /// Calls a procedure with arguments checked against its declared shape; `ArgsShape`
    /// (nothing sent) when they do not conform.
    pub fn call(&self, sig: &ProcSig, args: &Args) -> Result<TestResponse, Failure> {
        let body = args.body()?;
        Ok(self.call_body(sig, &body))
    }

    /// Calls a procedure with a raw JSON body, for negative tests of the wire decoder.
    pub fn call_raw_json(&self, sig: &ProcSig, json: &str) -> TestResponse {
        self.call_body(sig, json.as_bytes())
    }

    fn call_body(&self, sig: &ProcSig, body: &[u8]) -> TestResponse {
        let r = Request::new(Method::Post, &String::from_utf8_lossy(&sig.path()))
            .with_header("Content-Type", "application/json")
            .with_header("X-Cascabel-Sig", &String::from_utf8_lossy(sig.hash()))
            .with_body(body);
        self.client.send(r, self.cookie)
    }

    /// Opens an event stream on `chan` from the hub's current cursor.
    pub fn open_stream(&self, chan: &ChanSig) -> TestResponse {
        let since = self.client.router.hub().cursor().text();
        let target = format!("/_cascabel/events?ch={}.{}&since={}", String::from_utf8_lossy(chan.name().as_bytes()), String::from_utf8_lossy(chan.hash()), since);
        self.client.send(Request::new(Method::Get, &target), self.cookie)
    }
}

/// A response with assertions. Every assertion returns `Result<_, Failure>`, so a case is a
/// closure that uses `?`, and a failure carries the counterexample.
pub struct TestResponse {
    pub response: Response,
}

impl TestResponse {
    pub fn status(&self) -> u16 {
        self.response.status
    }

    pub fn body_text(&self) -> String {
        String::from_utf8_lossy(&self.response.body).to_string()
    }

    pub fn header(&self, name: HeaderName) -> Option<String> {
        self.response.header_value(name)
    }

    pub fn expect_status(&self, want: u16) -> Result<&TestResponse, Failure> {
        ensure(self.status() == want, KitError::Status, || format!("status {} (expected {}): {}", self.status(), want, clip(&self.body_text())))?;
        Ok(self)
    }

    pub fn expect_header(&self, name: HeaderName, want: &str) -> Result<&TestResponse, Failure> {
        let got = self.header(name);
        ensure(got.as_deref() == Some(want), KitError::Header, || format!("header {} is {:?}, expected {:?}", String::from_utf8_lossy(cascabel::pure::header_name(name)), got, want))?;
        Ok(self)
    }

    /// `303 See Other` to exactly `href`.
    pub fn expect_redirect(&self, href: &Href) -> Result<&TestResponse, Failure> {
        self.expect_status(303)?;
        self.expect_header(HeaderName::Location, &String::from_utf8_lossy(href.as_bytes()))
    }

    /// The body as an HTML tree.
    pub fn html(&self) -> Result<Doc, Failure> {
        Doc::parse(&self.response.body)
    }

    /// The body as JSON (the hardened decoder).
    pub fn json(&self) -> Result<cascabel::cascabel_json::Json, Failure> {
        match cascabel::cascabel_json::decode(&self.response.body) {
            Ok(j) => Ok(j),
            Err(_) => Err(Failure::new(KitError::NotJson, format!("not JSON: {}", clip(&self.body_text())))),
        }
    }

    /// A procedure's `{"ok": …}` result, decoded against its declared result shape.
    pub fn proc_ok(&self, sig: &ProcSig) -> Result<Record, Failure> {
        ensure(self.status() == 200, KitError::Procedure, || format!("{} answered {} {}", String::from_utf8_lossy(sig.name().as_bytes()), self.status(), clip(&self.body_text())))?;
        let json = self.json()?;
        let ok = member(&json, "ok").ok_or_else(|| Failure::new(KitError::Json, format!("no \"ok\" in {}", clip(&self.body_text()))))?;
        match cascabel::proc::record_from_json(sig.result(), ok) {
            Ok(r) => Ok(r),
            Err(_) => Err(Failure::new(KitError::Json, format!("result does not conform to the declared shape: {}", clip(&self.body_text())))),
        }
    }

    /// A procedure's refusal name (`forbidden`, `not_found`, `invalid`, …) and status.
    pub fn proc_err(&self) -> Result<String, Failure> {
        let json = self.json()?;
        match member(&json, "err") {
            Some(cascabel::cascabel_json::Json::Str(s)) => Ok(String::from_utf8_lossy(s).to_string()),
            _ => Err(Failure::new(KitError::Procedure, format!("expected a refusal, got {} {}", self.status(), clip(&self.body_text())))),
        }
    }

    /// `Procedure` unless the call was refused with exactly `name` (`forbidden`, …).
    pub fn expect_refused(&self, name: &str) -> Result<(), Failure> {
        let got = self.proc_err()?;
        ensure(got == name, KitError::Procedure, || format!("refused with {:?}, expected {:?}", got, name))
    }

    /// The `(field, code)` pairs of a 422 `invalid` refusal.
    pub fn issues(&self) -> Result<Vec<(String, String)>, Failure> {
        use cascabel::cascabel_json::Json;
        let json = self.json()?;
        let mut out = Vec::new();
        if let Some(Json::Array(items)) = member(&json, "issues") {
            for item in items.iter() {
                if let Json::Array(t) = item {
                    if let (Some(Json::Str(f)), Some(Json::Str(c))) = (t.get(0), t.get(1)) {
                        out.push((String::from_utf8_lossy(f).to_string(), String::from_utf8_lossy(c).to_string()));
                    }
                }
            }
            return Ok(out);
        }
        Err(Failure::new(KitError::Procedure, format!("expected 422 issues, got {} {}", self.status(), clip(&self.body_text()))))
    }

    /// Whether an event stream was refused in-band (`denied`) or not opened at all.
    pub fn stream_denied(&self) -> bool {
        match &self.response.stream {
            Some(s) => s.subscription.is_none() && String::from_utf8_lossy(&s.preamble).contains("denied"),
            None => true,
        }
    }
}

/// Member `key` of a JSON object.
pub fn member<'a>(json: &'a cascabel::cascabel_json::Json, key: &str) -> Option<&'a cascabel::cascabel_json::Json> {
    match json {
        cascabel::cascabel_json::Json::Object(members) => members.iter().find(|m| m.key.as_slice() == key.as_bytes()).map(|m| &m.value),
        _ => None,
    }
}

/// At most 200 characters, for failure details.
pub fn clip(text: &str) -> String {
    if text.len() <= 200 {
        return text.to_string();
    }
    let mut end = 200;
    while !text.is_char_boundary(end) {
        end -= 1;
    }
    format!("{}…", &text[..end])
}
