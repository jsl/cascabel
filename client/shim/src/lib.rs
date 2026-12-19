//! Crate `client_shim` (Rattle's Rust dialect): serves each island's WebAssembly module and
//! the fixed JavaScript shim, and builds the page markup that mounts them
//! (client/WASM-DESIGN.md §5.3, §7.1, §9.3). Everything served from `/_cascabel/wasm/` is a
//! `client_wasm::Wasm` value (only `client_wasm::compile` makes one); `/_cascabel/shim.js` is
//! the embedded `shim.js`. No request byte ever becomes module or script bytes.

use cascabel::http::STATIC_CSP;
use cascabel::{root, AttrName, Attrs, Cx, Error, HeaderName, HeaderValue, Href, Html, InForm, Node, PathParam, Response, Route0, Route1, Router, SecureBuilder, StaticType, Tag, VoidTag};
use client_expr::wire::{ChanSig, ProcSig};
use client_expr::{render, Checked, Model, Name};
use client_wasm::{compile, encode_model, push_hex, CompileError, Construct, Limits, Wasm};

/// The whole trusted JavaScript, embedded at compile time.
pub const SHIM_JS: &str = include_str!("shim.js");

/// The page CSP with `'wasm-unsafe-eval'`: it allows compiling WebAssembly bytes, not `eval`
/// (checked in headless Chromium, §0.2). Same as `cascabel::http::HTML_CSP` otherwise.
pub const WASM_HTML_CSP: &str = "default-src 'self'; script-src 'self' 'wasm-unsafe-eval'; style-src 'self'; connect-src 'self'; object-src 'none'; base-uri 'none'; frame-ancestors 'none'; form-action 'self'";

struct Compiled {
    name: Name,
    wasm: Wasm,
    digest: [u8; 32],
    procs: Vec<ProcSig>,
    chans: Vec<ChanSig>,
}

/// What `WasmIslands::link` found wrong with one signature.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum LinkProblem {
    /// The island calls a procedure that the router does not register.
    UnknownProcedure,
    /// The router registers a procedure of that name with another hash (kind or a shape differs).
    ProcedureChanged,
    /// The island listens to a channel that the router does not register.
    UnknownChannel,
    /// The router registers a channel of that name with another hash (its event shape differs).
    ChannelChanged,
}

#[derive(Clone, Debug)]
pub struct LinkError {
    pub island: String,
    pub name: String,
    pub problem: LinkProblem,
}

impl LinkError {
    fn new(island: &Name, name: &Name, problem: LinkProblem) -> LinkError {
        LinkError {
            island: String::from_utf8_lossy(island.as_bytes()).to_string(),
            name: String::from_utf8_lossy(name.as_bytes()).to_string(),
            problem,
        }
    }
}

/// Compiled modules plus the shim. Build once at start-up and keep in the app state.
pub struct WasmIslands {
    compiled: Vec<Compiled>,
}

/// Why `try_add` refused an island. Nothing is added in either case.
pub enum AddError {
    Duplicate(Name),
    Compile(CompileError),
}

// By hand: `Name` and `CompileError` need not implement Debug.
impl std::fmt::Debug for AddError {
    fn fmt(&self, f: &mut std::fmt::Formatter) -> std::fmt::Result {
        match self {
            AddError::Duplicate(name) => write!(f, "Duplicate({:?})", String::from_utf8_lossy(name.as_bytes())),
            AddError::Compile(CompileError::BadLimits) => write!(f, "Compile(BadLimits)"),
            AddError::Compile(CompileError::TooLarge) => write!(f, "Compile(TooLarge)"),
            AddError::Compile(CompileError::Unsupported) => write!(f, "Compile(Unsupported)"),
            AddError::Compile(CompileError::Refused(k)) => write!(f, "Compile(Refused({}))", construct_name(*k)),
        }
    }
}

fn construct_name(k: Construct) -> &'static str {
    match k {
        Construct::Call => "Call",
        Construct::Reload => "Reload",
        Construct::ReloadAt => "ReloadAt",
        Construct::Listen => "Listen",
        Construct::RecordPayload => "RecordPayload",
        Construct::ErrorPayload => "ErrorPayload",
        Construct::RecordRead => "RecordRead",
        Construct::ErrorRead => "ErrorRead",
    }
}

impl WasmIslands {
    pub fn new() -> WasmIslands {
        WasmIslands { compiled: Vec::new() }
    }

    /// Compiles `island` with `Limits::DEFAULT`.
    pub fn try_add(&mut self, island: &Checked) -> Result<(), AddError> {
        self.try_add_with(island, Limits::DEFAULT)
    }

    pub fn try_add_with(&mut self, island: &Checked, limits: Limits) -> Result<(), AddError> {
        let name = island.name();
        for c in self.compiled.iter() {
            if c.name.as_bytes() == name.as_bytes() {
                return Err(AddError::Duplicate(name.clone()));
            }
        }
        let wasm = match compile(island, limits) {
            Ok(wasm) => wasm,
            Err(e) => return Err(AddError::Compile(e)),
        };
        let digest = sha256(wasm.as_bytes());
        self.compiled.push(Compiled {
            name: name.clone(),
            wasm,
            digest,
            procs: island.procs().to_vec(),
            chans: island.chans().to_vec(),
        });
        Ok(())
    }

    /// Checks every island against `router`: each procedure an island calls must be
    /// registered there under the same name with the same signature hash, and each channel
    /// it listens to likewise. Every problem is reported, not just the first.
    pub fn link<S>(&self, router: &Router<S>) -> Result<(), Vec<LinkError>> {
        let procs = router.procedures();
        let chans = router.channels();
        let mut errors = Vec::new();
        for island in self.compiled.iter() {
            for sig in island.procs.iter() {
                let problem = match procs.iter().find(|p| p.name().as_bytes() == sig.name().as_bytes()) {
                    None => Some(LinkProblem::UnknownProcedure),
                    Some(p) if p.hash() != sig.hash() => Some(LinkProblem::ProcedureChanged),
                    Some(_) => None,
                };
                if let Some(problem) = problem {
                    errors.push(LinkError::new(&island.name, sig.name(), problem));
                }
            }
            for sig in island.chans.iter() {
                let problem = match chans.iter().find(|c| c.name().as_bytes() == sig.name().as_bytes()) {
                    None => Some(LinkProblem::UnknownChannel),
                    Some(c) if c.hash() != sig.hash() => Some(LinkProblem::ChannelChanged),
                    Some(_) => None,
                };
                if let Some(problem) = problem {
                    errors.push(LinkError::new(&island.name, sig.name(), problem));
                }
            }
        }
        if errors.is_empty() { Ok(()) } else { Err(errors) }
    }

    /// Panics on an error. Under Rattle a panic aborts the process, so call this at start-up.
    pub fn add(&mut self, island: &Checked) {
        if let Err(e) = self.try_add(island) {
            panic!("client_shim: island {:?} not added: {:?}", String::from_utf8_lossy(island.name().as_bytes()), e);
        }
    }

    fn find(&self, name: &[u8]) -> Option<&Compiled> {
        for c in self.compiled.iter() {
            if c.name.as_bytes() == name {
                return Some(c);
            }
        }
        None
    }

    /// GET handler body. `file` is `NAME.HASH16.wasm`; a wrong name or hash is 404. The
    /// headers are those of §7.1 exactly; `Content-Type` has no parameter (Chromium refuses
    /// `application/wasm; charset=…`, §0.2).
    pub fn respond(&self, file: &str) -> Result<Response, Error> {
        let stem = file.strip_suffix(".wasm").ok_or_else(Error::not_found)?;
        let dot = stem.rfind('.').ok_or_else(Error::not_found)?;
        let (name, hash) = (&stem[..dot], &stem[dot + 1..]);
        let c = self.find(name.as_bytes()).ok_or_else(Error::not_found)?;
        if hash.as_bytes() != hash16(&c.digest).as_bytes() {
            return Err(Error::not_found());
        }
        Ok(Response::new(200)
            .header(HeaderName::ContentType, value("application/wasm"))
            .header(HeaderName::CacheControl, value("public, max-age=31536000, immutable"))
            .header(HeaderName::ContentSecurityPolicy, value(STATIC_CSP))
            .body(c.wasm.as_bytes().to_vec()))
    }

    /// `NAME.HASH16.wasm`, or `None` if the island was not added.
    pub fn file_name(&self, name: &Name) -> Option<String> {
        let c = self.find(name.as_bytes())?;
        Some(format!("{}.{}.wasm", String::from_utf8_lossy(name.as_bytes()), hash16(&c.digest)))
    }

    /// `sha256-BASE64` of the module, for the `integrity` of its fetch.
    pub fn integrity(&self, name: &Name) -> Option<String> {
        let c = self.find(name.as_bytes())?;
        Some(format!("sha256-{}", base64(&c.digest)))
    }
}

/// App state that holds the compiled islands, so `routes` can serve them.
pub trait HasWasmIslands {
    fn wasm_islands(&self) -> &WasmIslands;
}

fn value(text: &str) -> HeaderValue {
    match HeaderValue::new(text.as_bytes()) {
        Some(v) => v,
        None => panic!("client_shim: header value with a control byte"),
    }
}

/// The first 16 hex digits of a digest (lower case).
fn hash16(digest: &[u8; 32]) -> String {
    let mut out = Vec::new();
    push_hex(&mut out, &digest[..8]);
    String::from_utf8_lossy(&out).to_string()
}

/// `/_cascabel/shim.js`.
pub fn shim_route() -> Route0 {
    root().lit("_cascabel").lit("shim.js")
}

/// `/_cascabel/wasm/{file}`, where `file` is `NAME.HASH16.wasm`.
pub fn wasm_route() -> Route1<WasmFile> {
    root().lit("_cascabel").lit("wasm").param("file")
}

/// The path parameter of `wasm_route`: an island `Name`, a dot, 16 lower-case hex digits,
/// `.wasm`. Nothing else reads back, so the segment never needs encoding.
pub struct WasmFile {
    name: Name,
    hash: String,
}

impl PathParam for WasmFile {
    fn to_segment(&self) -> String {
        format!("{}.{}.wasm", String::from_utf8_lossy(self.name.as_bytes()), self.hash)
    }

    fn from_segment(text: &str) -> Option<WasmFile> {
        let stem = text.strip_suffix(".wasm")?;
        let dot = stem.rfind('.')?;
        let hash = &stem[dot + 1..];
        if hash.len() != 16 || !hash.bytes().all(|b| (b >= b'0' && b <= b'9') || (b >= b'a' && b <= b'f')) {
            return None;
        }
        let name = Name::new(stem[..dot].as_bytes())?;
        Some(WasmFile { name, hash: hash.to_string() })
    }
}

fn shim_file<S: HasWasmIslands>(_cx: &Cx, _state: &S) -> Result<Response, Error> {
    Ok(Response::static_bytes(StaticType::JavaScript, SHIM_JS.as_bytes()))
}

fn wasm_file<S: HasWasmIslands>(cx: &Cx, state: &S) -> Result<Response, Error> {
    let file = wasm_route().arg(cx)?;
    state.wasm_islands().respond(&file.to_segment())
}

/// Adds `GET /_cascabel/shim.js` and `GET /_cascabel/wasm/{file}` (typed routes).
pub fn routes<S: HasWasmIslands + 'static>(builder: SecureBuilder<S>) -> SecureBuilder<S> {
    builder.public_get(shim_route(), shim_file::<S>).public_get(wasm_route(), wasm_file::<S>)
}

pub fn shim_href() -> Href {
    shim_route().href()
}

/// The one script element, `<script src="/_cascabel/shim.js" defer></script>`. Put it in `<head>`.
pub fn scripts() -> Html {
    Html::script_src(&shim_href())
}

fn hidden(name: &[u8], value: &[u8]) -> Html {
    Node::<InForm>::input(
        Attrs::new()
            .set(AttrName::Type, b"hidden")
            .set(AttrName::Name, name)
            .set(AttrName::Value, value)
            .set(AttrName::Autocomplete, b"off"),
    )
    .into_flow()
}

/// The markup of §5.3: a wrapper `div.cascabel-wasm`, three hidden inputs (`NAME.HASH16`,
/// `sha256-BASE64`, the lower-case hex of the model blob), then `client_expr::render`.
/// `None` if no island of this name was added. Do not put it inside a `<form>`.
pub fn embed(islands: &WasmIslands, island: &Checked, model: &Model, slots: Vec<Html>) -> Option<Html> {
    let c = islands.find(island.name().as_bytes())?;
    let file = format!("{}.{}", String::from_utf8_lossy(island.name().as_bytes()), hash16(&c.digest));
    let sri = format!("sha256-{}", base64(&c.digest));
    let mut model_hex = Vec::new();
    push_hex(&mut model_hex, &encode_model(island, model));
    let mut inner = hidden(b"cascabel-wasm", file.as_bytes());
    inner.push(hidden(b"cascabel-sri", sri.as_bytes()));
    inner.push(hidden(b"cascabel-model", &model_hex));
    inner.push(render(island, model, slots));
    Some(Html::element(Tag::Div, Attrs::new().set(AttrName::Class, b"cascabel-wasm"), inner))
}

/// `<meta name="cascabel-cursor" content="EPOCH.SEQ">`, for `<head>` (§5.3).
pub fn cursor_meta(cursor: &str) -> Html {
    Html::void_element(
        VoidTag::Meta,
        Attrs::new().set(AttrName::Name, b"cascabel-cursor").set(AttrName::Content, cursor.as_bytes()),
    )
}

/// Replaces the response's Content-Security-Policy by `WASM_HTML_CSP` (§7.1). Wasm is opt-in
/// per page: `cascabel::http::HTML_CSP` deliberately keeps `script-src 'self'` (docs/wasm.md, "CSP").
pub fn allow_wasm(mut response: Response) -> Response {
    let csp = cascabel::pure::header_name(HeaderName::ContentSecurityPolicy);
    let old = std::mem::take(&mut response.headers);
    for (name, v) in old.into_iter() {
        if cascabel::pure::header_name(name) != csp {
            response.headers.push((name, v));
        }
    }
    response.header(HeaderName::ContentSecurityPolicy, value(WASM_HTML_CSP))
}

const K: [u32; 64] = [
    0x428a2f98, 0x71374491, 0xb5c0fbcf, 0xe9b5dba5, 0x3956c25b, 0x59f111f1, 0x923f82a4, 0xab1c5ed5,
    0xd807aa98, 0x12835b01, 0x243185be, 0x550c7dc3, 0x72be5d74, 0x80deb1fe, 0x9bdc06a7, 0xc19bf174,
    0xe49b69c1, 0xefbe4786, 0x0fc19dc6, 0x240ca1cc, 0x2de92c6f, 0x4a7484aa, 0x5cb0a9dc, 0x76f988da,
    0x983e5152, 0xa831c66d, 0xb00327c8, 0xbf597fc7, 0xc6e00bf3, 0xd5a79147, 0x06ca6351, 0x14292967,
    0x27b70a85, 0x2e1b2138, 0x4d2c6dfc, 0x53380d13, 0x650a7354, 0x766a0abb, 0x81c2c92e, 0x92722c85,
    0xa2bfe8a1, 0xa81a664b, 0xc24b8b70, 0xc76c51a3, 0xd192e819, 0xd6990624, 0xf40e3585, 0x106aa070,
    0x19a4c116, 0x1e376c08, 0x2748774c, 0x34b0bcb5, 0x391c0cb3, 0x4ed8aa4a, 0x5b9cca4f, 0x682e6ff3,
    0x748f82ee, 0x78a5636f, 0x84c87814, 0x8cc70208, 0x90befffa, 0xa4506ceb, 0xbef9a3f7, 0xc67178f2,
];

fn rotr(x: u32, n: u32) -> u32 {
    (x >> n) | (x << (32 - n))
}

/// SHA-256, FIPS 180-4 §6.2. Tested on the published vectors and against Node's crypto.
pub fn sha256(bytes: &[u8]) -> [u8; 32] {
    let mut h: [u32; 8] = [0x6a09e667, 0xbb67ae85, 0x3c6ef372, 0xa54ff53a, 0x510e527f, 0x9b05688c, 0x1f83d9ab, 0x5be0cd19];
    let mut msg = bytes.to_vec();
    let bits = (bytes.len() as u64).wrapping_mul(8);
    msg.push(0x80);
    while msg.len() % 64 != 56 {
        msg.push(0);
    }
    let mut k = 0;
    while k < 8 {
        msg.push(((bits >> (56 - 8 * k)) & 255) as u8);
        k += 1;
    }
    let mut w = [0u32; 64];
    let mut block = 0;
    while block < msg.len() {
        let mut t = 0;
        while t < 16 {
            let i = block + 4 * t;
            w[t] = ((msg[i] as u32) << 24) | ((msg[i + 1] as u32) << 16) | ((msg[i + 2] as u32) << 8) | (msg[i + 3] as u32);
            t += 1;
        }
        while t < 64 {
            let s0 = rotr(w[t - 15], 7) ^ rotr(w[t - 15], 18) ^ (w[t - 15] >> 3);
            let s1 = rotr(w[t - 2], 17) ^ rotr(w[t - 2], 19) ^ (w[t - 2] >> 10);
            w[t] = w[t - 16].wrapping_add(s0).wrapping_add(w[t - 7]).wrapping_add(s1);
            t += 1;
        }
        let (mut a, mut b, mut c, mut d) = (h[0], h[1], h[2], h[3]);
        let (mut e, mut f, mut g, mut hh) = (h[4], h[5], h[6], h[7]);
        t = 0;
        while t < 64 {
            let s1 = rotr(e, 6) ^ rotr(e, 11) ^ rotr(e, 25);
            let ch = (e & f) ^ (!e & g);
            let t1 = hh.wrapping_add(s1).wrapping_add(ch).wrapping_add(K[t]).wrapping_add(w[t]);
            let s0 = rotr(a, 2) ^ rotr(a, 13) ^ rotr(a, 22);
            let maj = (a & b) ^ (a & c) ^ (b & c);
            let t2 = s0.wrapping_add(maj);
            hh = g;
            g = f;
            f = e;
            e = d.wrapping_add(t1);
            d = c;
            c = b;
            b = a;
            a = t1.wrapping_add(t2);
            t += 1;
        }
        h[0] = h[0].wrapping_add(a);
        h[1] = h[1].wrapping_add(b);
        h[2] = h[2].wrapping_add(c);
        h[3] = h[3].wrapping_add(d);
        h[4] = h[4].wrapping_add(e);
        h[5] = h[5].wrapping_add(f);
        h[6] = h[6].wrapping_add(g);
        h[7] = h[7].wrapping_add(hh);
        block += 64;
    }
    let mut out = [0u8; 32];
    let mut i = 0;
    while i < 8 {
        out[4 * i] = (h[i] >> 24) as u8;
        out[4 * i + 1] = ((h[i] >> 16) & 255) as u8;
        out[4 * i + 2] = ((h[i] >> 8) & 255) as u8;
        out[4 * i + 3] = (h[i] & 255) as u8;
        i += 1;
    }
    out
}

/// Base64, RFC 4648 §4 (standard alphabet), padded.
pub fn base64(bytes: &[u8]) -> String {
    let alphabet = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut out = Vec::new();
    let mut i = 0;
    while i < bytes.len() {
        let b0 = bytes[i] as u32;
        let b1 = if i + 1 < bytes.len() { bytes[i + 1] as u32 } else { 0 };
        let b2 = if i + 2 < bytes.len() { bytes[i + 2] as u32 } else { 0 };
        let n = (b0 << 16) | (b1 << 8) | b2;
        out.push(alphabet[((n >> 18) & 63) as usize]);
        out.push(alphabet[((n >> 12) & 63) as usize]);
        out.push(if i + 1 < bytes.len() { alphabet[((n >> 6) & 63) as usize] } else { b'=' });
        out.push(if i + 2 < bytes.len() { alphabet[(n & 63) as usize] } else { b'=' });
        i += 3;
    }
    String::from_utf8_lossy(&out).to_string()
}
