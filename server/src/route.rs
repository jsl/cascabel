//! Typed routes: a route is declared once, as a value, and both the router
//! registration and the link builder come from it (an Ur/Web idea). So a
//! link can't name a path that no pattern has, can't leave a parameter out
//! or give one of the wrong type, and every parameter is percent-encoded.
//!
//! ```text
//! fn note() -> Route1<u64> { root().lit("notes").param("id") }
//!
//! Router::public().public_page(note(), show_note)    // registers /notes/{id}
//! note().href(&7)                               // the link /notes/7
//! let id: u64 = note().arg(cx)?;                // in the handler; 404 if bad
//! ```
//!
//! The arity is in the type (`Route0` .. `Route3`) and each parameter's type
//! is a `PathParam`, so the link function takes exactly those arguments.
//! The read/write split is untouched: a route value is only a path, and the
//! method still comes from `page`/`get` (`&S`) or `post`/... (`&mut S`).
//!
//! Not checked by the types: that a route value is registered at all (a
//! link to an unregistered route is still a 404), and that it is registered
//! under the method a link expects (an `<a>` to a POST-only route gets 405).

use std::marker::PhantomData;

use crate::cx::Cx;
use crate::error::Error;
use crate::pure;
use crate::pure::{Href, PathBuilder};

/// A value that can be a path parameter. `to_segment` must give a value
/// that `pure::is_segment_value` accepts (non-empty, not `.` or `..`, no `/`
/// or `\`), and `from_segment(to_segment(v))` must give `v` back; then links
/// built with it always reach their route. `u64` and `PathText` do.
pub trait PathParam: Sized {
    fn to_segment(&self) -> String;
    fn from_segment(text: &str) -> Option<Self>;
}

impl PathParam for u64 {
    fn to_segment(&self) -> String {
        self.to_string()
    }

    /// Any `u64` reads back (`pure::parse_u64` takes up to 20 digits).
    fn from_segment(text: &str) -> Option<u64> {
        pure::parse_u64(text.as_bytes())
    }
}

/// Text that can be a path parameter: non-empty, not `.` or `..`, with no
/// `/` or `\`. Those are exactly the values that survive a path segment
/// (the router refuses encoded slashes and dot segments), so a link built
/// from a `PathText` always reaches its route with the same text.
#[derive(Clone, Debug, PartialEq)]
pub struct PathText {
    text: String,
}

impl PathText {
    pub fn new(text: &str) -> Option<PathText> {
        if pure::is_segment_value(text.as_bytes()) {
            Some(PathText { text: text.to_string() })
        } else {
            None
        }
    }

    pub fn as_str(&self) -> &str {
        &self.text
    }
}

impl PathParam for PathText {
    fn to_segment(&self) -> String {
        self.text.clone()
    }

    fn from_segment(text: &str) -> Option<PathText> {
        PathText::new(text)
    }
}

#[derive(Clone, Debug)]
enum Piece {
    Literal(&'static str),
    Param(&'static str),
}

/// The pieces of a route, shared by every arity.
#[derive(Clone, Debug)]
struct Pieces {
    list: Vec<Piece>,
}

impl Pieces {
    fn literal(mut self, text: &'static str) -> Pieces {
        if !pure::is_literal_segment(text.as_bytes()) {
            panic!("bad literal route segment {:?}: use unreserved bytes, not '.' or '..'", text);
        }
        self.list.push(Piece::Literal(text));
        self
    }

    fn param(mut self, name: &'static str) -> Pieces {
        if name.is_empty() || name.contains('{') || name.contains('}') || name.contains('/') {
            panic!("bad route parameter name {:?}", name);
        }
        for piece in self.list.iter() {
            if let Piece::Param(other) = piece {
                if *other == name {
                    panic!("route parameter {:?} appears twice", name);
                }
            }
        }
        self.list.push(Piece::Param(name));
        self
    }

    /// The pattern text, such as `/notes/{id}`, for the router.
    fn pattern(&self) -> String {
        let mut out = String::new();
        for piece in self.list.iter() {
            out.push('/');
            match piece {
                Piece::Literal(text) => out.push_str(text),
                Piece::Param(name) => {
                    out.push('{');
                    out.push_str(name);
                    out.push('}');
                }
            }
        }
        if out.is_empty() {
            out.push('/');
        }
        out
    }

    /// The name of the `index`th parameter.
    fn param_name(&self, index: usize) -> &'static str {
        let mut seen = 0;
        for piece in self.list.iter() {
            if let Piece::Param(name) = piece {
                if seen == index {
                    return *name;
                }
                seen += 1;
            }
        }
        panic!("route has no parameter {}", index)
    }

    /// The path with the parameters' segments in order. Panics only if a
    /// `PathParam` impl breaks its contract (a value no route could match).
    fn build(&self, segments: &[String]) -> PathBuilder {
        let mut path = PathBuilder::root();
        let mut next = 0;
        for piece in self.list.iter() {
            let bytes: &[u8] = match piece {
                Piece::Literal(text) => text.as_bytes(),
                Piece::Param(_) => {
                    next += 1;
                    segments[next - 1].as_bytes()
                }
            };
            path = match path.push_segment(bytes) {
                Some(path) => path,
                None => panic!("path parameter {:?} is not a segment value", String::from_utf8_lossy(bytes)),
            };
        }
        path
    }

    fn arg<A: PathParam>(&self, cx: &Cx, index: usize) -> Result<A, Error> {
        match cx.param(self.param_name(index)) {
            Some(text) => match A::from_segment(text) {
                Some(value) => Ok(value),
                None => Err(Error::not_found()),
            },
            None => Err(Error::not_found()),
        }
    }
}

/// Something the router can register: a pattern string or a route value.
pub trait RoutePattern {
    fn pattern(&self) -> String;
}

impl RoutePattern for &str {
    fn pattern(&self) -> String {
        self.to_string()
    }
}

/// `/`, the start of every route.
pub fn root() -> Route0 {
    Route0 { pieces: Pieces { list: Vec::new() } }
}

/// A route with no parameters.
#[derive(Clone, Debug)]
pub struct Route0 {
    pieces: Pieces,
}

/// A route with one parameter, of type `A`.
#[derive(Clone, Debug)]
pub struct Route1<A> {
    pieces: Pieces,
    params: PhantomData<A>,
}

/// A route with two parameters.
#[derive(Clone, Debug)]
pub struct Route2<A, B> {
    pieces: Pieces,
    params: PhantomData<(A, B)>,
}

/// A route with three parameters (the most; a deeper route can use a
/// `PathParam` type of its own, or an untyped pattern).
#[derive(Clone, Debug)]
pub struct Route3<A, B, C> {
    pieces: Pieces,
    params: PhantomData<(A, B, C)>,
}

impl Route0 {
    /// Appends a literal segment. Panics on one that isn't unreserved bytes
    /// (a bug in the program).
    pub fn lit(self, text: &'static str) -> Route0 {
        Route0 { pieces: self.pieces.literal(text) }
    }

    /// Appends a `{name}` parameter of type `A`.
    pub fn param<A: PathParam>(self, name: &'static str) -> Route1<A> {
        Route1 { pieces: self.pieces.param(name), params: PhantomData }
    }

    /// The link to this route.
    pub fn href(&self) -> Href {
        self.path().finish()
    }

    /// The link's path, to add a query: `route.path().query().push(..).finish()`.
    pub fn path(&self) -> PathBuilder {
        self.pieces.build(&[])
    }
}

impl<A: PathParam> Route1<A> {
    pub fn lit(self, text: &'static str) -> Route1<A> {
        Route1 { pieces: self.pieces.literal(text), params: PhantomData }
    }

    pub fn param<B: PathParam>(self, name: &'static str) -> Route2<A, B> {
        Route2 { pieces: self.pieces.param(name), params: PhantomData }
    }

    pub fn href(&self, a: &A) -> Href {
        self.path(a).finish()
    }

    pub fn path(&self, a: &A) -> PathBuilder {
        self.pieces.build(&[a.to_segment()])
    }

    /// The parameter, read from the request; 404 if it doesn't parse.
    pub fn arg(&self, cx: &Cx) -> Result<A, Error> {
        self.pieces.arg(cx, 0)
    }
}

impl<A: PathParam, B: PathParam> Route2<A, B> {
    pub fn lit(self, text: &'static str) -> Route2<A, B> {
        Route2 { pieces: self.pieces.literal(text), params: PhantomData }
    }

    pub fn param<C: PathParam>(self, name: &'static str) -> Route3<A, B, C> {
        Route3 { pieces: self.pieces.param(name), params: PhantomData }
    }

    pub fn href(&self, a: &A, b: &B) -> Href {
        self.path(a, b).finish()
    }

    pub fn path(&self, a: &A, b: &B) -> PathBuilder {
        self.pieces.build(&[a.to_segment(), b.to_segment()])
    }

    pub fn args(&self, cx: &Cx) -> Result<(A, B), Error> {
        Ok((self.pieces.arg(cx, 0)?, self.pieces.arg(cx, 1)?))
    }
}

impl<A: PathParam, B: PathParam, C: PathParam> Route3<A, B, C> {
    pub fn lit(self, text: &'static str) -> Route3<A, B, C> {
        Route3 { pieces: self.pieces.literal(text), params: PhantomData }
    }

    pub fn href(&self, a: &A, b: &B, c: &C) -> Href {
        self.path(a, b, c).finish()
    }

    pub fn path(&self, a: &A, b: &B, c: &C) -> PathBuilder {
        self.pieces.build(&[a.to_segment(), b.to_segment(), c.to_segment()])
    }

    pub fn args(&self, cx: &Cx) -> Result<(A, B, C), Error> {
        Ok((self.pieces.arg(cx, 0)?, self.pieces.arg(cx, 1)?, self.pieces.arg(cx, 2)?))
    }
}

impl RoutePattern for Route0 {
    fn pattern(&self) -> String {
        self.pieces.pattern()
    }
}

impl RoutePattern for &Route0 {
    fn pattern(&self) -> String {
        self.pieces.pattern()
    }
}

impl<A> RoutePattern for Route1<A> {
    fn pattern(&self) -> String {
        self.pieces.pattern()
    }
}

impl<A> RoutePattern for &Route1<A> {
    fn pattern(&self) -> String {
        self.pieces.pattern()
    }
}

impl<A, B> RoutePattern for Route2<A, B> {
    fn pattern(&self) -> String {
        self.pieces.pattern()
    }
}

impl<A, B> RoutePattern for &Route2<A, B> {
    fn pattern(&self) -> String {
        self.pieces.pattern()
    }
}

impl<A, B, C> RoutePattern for Route3<A, B, C> {
    fn pattern(&self) -> String {
        self.pieces.pattern()
    }
}

impl<A, B, C> RoutePattern for &Route3<A, B, C> {
    fn pattern(&self) -> String {
        self.pieces.pattern()
    }
}
