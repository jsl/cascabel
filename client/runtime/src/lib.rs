//! Crate `client_runtime` (Rattle's Rust dialect): serves the hand-written browser
//! runtime and the compiled island files, and builds the markup that a page needs to
//! mount islands. See `../README.md` and `../../DESIGN.md` §7.
//!
//! Everything served from `/_cascabel/` is either the embedded `runtime.js` or a `Js`
//! value from `client_js::compile`; no request byte ever becomes script text.
//!
//! Typed procedures and channels (`../../DESIGN-SERVER-CALLS.md` §7.3): island JavaScript is
//! served only by a `Linked`, and the only way to get one is `Islands::link`, which fails
//! unless every procedure and channel an island uses is registered on the router with the
//! same signature hash. So an island that would call an unregistered procedure, or one whose
//! shape changed, is a start-up error and its code is never served.

use cascabel::{root, AttrName, Attrs, Cx, Error, Href, Html, PathParam, Response, Route0, Route1, Router, SecureBuilder, StaticType, Tag, VoidTag};
use cascabel::{InForm, Node, PathText, RoutePattern};
use client_expr::hole::{IntPath, TextPath};
use client_expr::wire::{ChanSig, ProcSig};
use client_expr::{model_json, render, Checked, Model, Name};
use client_js::{compile, Js};

/// The browser runtime, embedded at compile time.
pub const RUNTIME_JS: &str = include_str!("runtime.js");

/// One compiled island and the signatures it uses (`Checked::procs`/`chans`).
struct Compiled {
    name: Name,
    js: Js,
    procs: Vec<ProcSig>,
    chans: Vec<ChanSig>,
}

/// Compiled islands, not yet checked against a router. Build it once at start-up, then
/// `link` it; only the resulting `Linked` serves anything.
pub struct Islands {
    compiled: Vec<Compiled>,
}

impl Islands {
    pub fn new() -> Islands {
        Islands { compiled: Vec::new() }
    }

    /// Compiles `island` with `client_js::compile`. Panics on a duplicate name: two
    /// islands would be served from the same URL. Under Rattle a panic aborts the whole
    /// process (no unwinding), so call this at start-up only; `try_add` is the
    /// non-panicking form.
    pub fn add(&mut self, island: &Checked) {
        if let Err(name) = self.try_add(island) {
            panic!("client_runtime: island {:?} added twice", String::from_utf8_lossy(name.as_bytes()));
        }
    }

    /// Like `add`, but a duplicate name is returned as `Err(name)` and nothing is added.
    /// (Added for Rattle: `std::panic::catch_unwind` cannot observe a panic there, so the
    /// duplicate check must be testable without one.)
    pub fn try_add(&mut self, island: &Checked) -> Result<(), Name> {
        let name = island.name();
        for known in self.compiled.iter() {
            if known.name.as_bytes() == name.as_bytes() {
                return Err(name.clone());
            }
        }
        self.compiled.push(Compiled {
            name: name.clone(),
            js: compile(island),
            procs: island.procs().to_vec(),
            chans: island.chans().to_vec(),
        });
        Ok(())
    }

    /// Checks every island against `router`: each procedure an island calls must be
    /// registered there under the same name with the same signature hash (which covers the
    /// kind and both shapes), and each channel it listens to likewise. Every problem is
    /// reported, not just the first. Under Rattle a panic aborts the process, so this returns
    /// `Err` and the caller decides (an app treats it like a duplicate route: a start-up bug).
    pub fn link<S>(self, router: &Router<S>) -> Result<Linked, Vec<LinkError>> {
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
        if errors.is_empty() {
            Ok(Linked { islands: self })
        } else {
            Err(errors)
        }
    }
}

/// What `Islands::link` found wrong with one signature.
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

/// Islands checked against a router: the only value that serves island JavaScript. Only
/// `Islands::link` builds one.
pub struct Linked {
    islands: Islands,
}

impl Linked {
    /// GET handler body. `file` is `runtime.js` or `islands/NAME.js`; anything else is 404.
    pub fn respond(&self, file: &str) -> Result<Response, Error> {
        if file == "runtime.js" {
            return Ok(Response::static_bytes(StaticType::JavaScript, RUNTIME_JS.as_bytes()));
        }
        let rest = match file.strip_prefix("islands/") {
            Some(rest) => rest,
            None => return Err(Error::not_found()),
        };
        let stem = match rest.strip_suffix(".js") {
            Some(stem) => stem,
            None => return Err(Error::not_found()),
        };
        for island in self.islands.compiled.iter() {
            if island.name.as_bytes() == stem.as_bytes() {
                return Ok(Response::static_bytes(StaticType::JavaScript, island.js.as_bytes()));
            }
        }
        Err(Error::not_found())
    }
}

/// App state that holds the linked islands, so `routes` can serve them. (CHANGED in
/// DESIGN-SERVER-CALLS.md §7.3: was `&Islands`.)
pub trait HasIslands {
    fn islands(&self) -> &Linked;
}

/// `/_cascabel/runtime.js`, declared once: the route, its link and its handler use it.
pub fn runtime_route() -> Route0 {
    root().lit("_cascabel").lit("runtime.js")
}

/// `/_cascabel/islands/{file}`, where `file` is `NAME.js` for an island `Name`.
pub fn island_route() -> Route1<IslandFile> {
    root().lit("_cascabel").lit("islands").param("file")
}

/// The path parameter of `island_route`: an island `Name` followed by `.js`. A `Name`
/// is `[a-z][a-z0-9_]*`, so the segment never needs encoding and always reads back.
pub struct IslandFile {
    name: Name,
}

impl IslandFile {
    pub fn of(name: &Name) -> IslandFile {
        IslandFile { name: name.clone() }
    }

    pub fn name(&self) -> &Name {
        &self.name
    }
}

impl PathParam for IslandFile {
    fn to_segment(&self) -> String {
        let mut text = String::from_utf8_lossy(self.name.as_bytes()).to_string();
        text.push_str(".js");
        text
    }

    fn from_segment(text: &str) -> Option<IslandFile> {
        let stem = text.strip_suffix(".js")?;
        let name = Name::new(stem.as_bytes())?;
        Some(IslandFile { name })
    }
}

fn runtime_file<S: HasIslands>(_cx: &Cx, state: &S) -> Result<Response, Error> {
    state.islands().respond("runtime.js")
}

fn island_file<S: HasIslands>(cx: &Cx, state: &S) -> Result<Response, Error> {
    // 404 unless the segment is `NAME.js` with a valid island `Name`.
    let file = island_route().arg(cx)?;
    let mut path = String::from("islands/");
    path.push_str(&file.to_segment());
    state.islands().respond(&path)
}

/// Adds `GET /_cascabel/runtime.js` and `GET /_cascabel/islands/{file}` (typed routes).
pub fn routes<S: HasIslands>(builder: SecureBuilder<S>) -> SecureBuilder<S> {
    builder.public_get(runtime_route(), runtime_file::<S>).public_get(island_route(), island_file::<S>)
}

/// `/_cascabel/runtime.js`.
pub fn runtime_href() -> Href {
    runtime_route().href()
}

/// `/_cascabel/islands/NAME.js`, built from the same typed route the server registers.
pub fn island_href(name: &Name) -> Href {
    island_route().href(&IslandFile::of(name))
}

/// The one script element: `Html::script_src` (`<script src="HREF" defer></script>`),
/// the constructor DESIGN.md §7.2 called `Html::external_script`. No
/// `dangerous_raw_html` is used anywhere in this crate.
fn script_tag(src: &Href) -> Html {
    Html::script_src(src)
}

/// `<script src=… defer></script>` for the runtime, then one per island, in this order.
/// Put it in `<head>`. `defer` keeps the order and runs them before DOMContentLoaded,
/// which is when the runtime mounts.
pub fn scripts(islands: &[&Checked]) -> Html {
    let mut out = script_tag(&runtime_href());
    for island in islands.iter() {
        out.push(script_tag(&island_href(island.name())));
    }
    out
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

/// The placeholder of DESIGN.md §7.1: a wrapper `div.cascabel-island`, two hidden inputs
/// (the island's name and its model as JSON, both attribute-escaped by `Attrs`), then
/// `client_expr::render(island, model, slots)`. Do not put it inside a `<form>`.
pub fn embed(island: &Checked, model: &Model, slots: Vec<Html>) -> Html {
    let json = model_json(island, model);
    let mut inner = hidden(b"cascabel-island", island.name().as_bytes());
    inner.push(hidden(b"cascabel-model", &json));
    inner.push(render(island, model, slots));
    Html::element(Tag::Div, Attrs::new().set(AttrName::Class, b"cascabel-island"), inner)
}

/// True if the request came from a `Refresh` or `Reload` effect (`X-Cascabel-Fragment: 1`).
pub fn is_fragment_request(cx: &Cx) -> bool {
    cx.wants_fragment()
}

/// `<meta name="cascabel-cursor" content="EPOCH.SEQ">`, for `<head>`: the event cursor read
/// under the same state lock as the data the page shows, so the page's event stream replays
/// exactly the writes that happened after the render (DESIGN-SERVER-CALLS.md §5.3). The
/// cursor is digits and one dot; `Attrs` escapes it anyway.
pub fn cursor_meta(cx: &Cx) -> Html {
    Html::void_element(
        VoidTag::Meta,
        Attrs::new().set(AttrName::Name, b"cascabel-cursor").set(AttrName::Content, cx.event_cursor().as_bytes()),
    )
}

/// The typed path of a `Route1<u64>`, for `Builder::reload_int` (client/DESIGN.md §12.2): the
/// route value the router registers, read through its pattern, so the island's re-fetch path
/// and the handler's route are one declaration. Panics if the pattern has no hole the
/// builder can fill (a programming error at start-up, like a bad route literal).
pub fn int_path(route: &Route1<u64>) -> IntPath {
    match IntPath::from_pattern(route.pattern().as_bytes()) {
        Some(p) => p,
        None => panic!("route {:?} has no single integer hole", route.pattern()),
    }
}

/// The typed path of a `Route1<PathText>`, for `Builder::reload_text` (client/DESIGN.md §12.2).
pub fn text_path(route: &Route1<PathText>) -> TextPath {
    match TextPath::from_pattern(route.pattern().as_bytes()) {
        Some(p) => p,
        None => panic!("route {:?} has no single text hole", route.pattern()),
    }
}
