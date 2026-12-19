//! Handlers select the effect. Registration and references use the same typed path.
use cascabel::{Cx, Guard, Href, Html, InForm, Node, ReadFn, WriteFn, RoutePattern,
               SecureBuilder, Route0, Route1, Route2, Route3, PathParam};
use cascabel::secure::{GuardedReadFn, GuardedWriteFn, ObjectLoader};
use cascabel_link::{Linked, Links};

pub struct Get;
pub struct Inspect;
pub struct Change;

pub struct Destination<P, E> {
    route: P,
    effect: E,
}

impl<P, E> Destination<P, E> {
    pub fn route(&self) -> &P { &self.route }
}

pub trait Address<A>: RoutePattern {
    fn address(&self, args: A) -> Href;
}

impl Address<()> for Route0 {
    fn address(&self, _: ()) -> Href { self.href() }
}
impl<A: PathParam> Address<A> for Route1<A> {
    fn address(&self, a: A) -> Href { self.href(&a) }
}
impl<A: PathParam, B: PathParam> Address<(A, B)> for Route2<A, B> {
    fn address(&self, args: (A, B)) -> Href { self.href(&args.0, &args.1) }
}
impl<A: PathParam, B: PathParam, C: PathParam> Address<(A, B, C)> for Route3<A, B, C> {
    fn address(&self, args: (A, B, C)) -> Href { self.href(&args.0, &args.1, &args.2) }
}

impl<P> Destination<P, Get> {
    pub fn href<A>(&self, args: A) -> Href where P: Address<A> { self.route.address(args) }
}

impl<P> Destination<P, Change> {
    pub fn form<A>(&self, cx: &Cx, args: A, mut fields: Vec<Node<InForm>>) -> Html where P: Address<A> {
        cx.post_form(&self.route.address(args), fields)
    }
}

impl<P> Destination<P, Inspect> {
    pub fn action<A>(&self, args: A) -> Href where P: Address<A> { self.route.address(args) }
}

pub struct Endpoints<S> {
    builder: SecureBuilder<S>,
    links: Links,
    names: Vec<&'static str>,
    rows: Vec<String>,
}

impl<S: 'static> Endpoints<S> {
    pub fn new(builder: SecureBuilder<S>) -> Endpoints<S> {
        Endpoints { builder, links: Links::new(), names: Vec::new(), rows: Vec::new() }
    }

    fn add<P: RoutePattern, E, F: FnOnce(SecureBuilder<S>, &str) -> SecureBuilder<S>>(
        mut self, name: &'static str, route: P, effect: E, kind: &'static str,
        rule: String, install: F,
    ) -> Result<(Self, Destination<P, E>), String> {
        let path = route.pattern();
        let post = kind != "GET read";
        let method = if post { "POST" } else { "GET" };
        if name.is_empty() || self.names.contains(&name) || name.chars().any(|c| c.is_whitespace()) {
            return Err(format!("invalid or duplicate destination {}", name));
        }
        if self.builder.table().iter().any(|r| r.method == method && r.path == path) {
            return Err(format!("duplicate {} {}", method, path));
        }
        self.names.push(name);
        self.rows.push(format!("{} {} {} {}", name, kind, path, rule));
        self.links = self.links.endpoint(name, post, path.clone(), rule);
        self.builder = install(self.builder, &path);
        Ok((self, Destination { route, effect }))
    }

    pub fn get<P: RoutePattern>(self, name: &'static str, path: P, handler: ReadFn<S>)
        -> Result<(Self, Destination<P, Get>), String> {
        self.add(name, path, Get, "GET read", "public".to_string(), |b, p| b.public_get(p, handler))
    }

    pub fn read<P: RoutePattern>(self, name: &'static str, path: P, guard: Guard, handler: GuardedReadFn<S>)
        -> Result<(Self, Destination<P, Get>), String> {
        self.add(name, path, Get, "GET read", guard.label(), |b, p| b.get_for(p, guard, handler))
    }

    pub fn inspect<P: RoutePattern>(self, name: &'static str, path: P, handler: ReadFn<S>)
        -> Result<(Self, Destination<P, Inspect>), String> {
        self.add(name, path, Inspect, "POST read", "public".to_string(), |b, p| b.public_post_read(p, handler))
    }

    pub fn post<P: RoutePattern>(self, name: &'static str, path: P, handler: WriteFn<S>)
        -> Result<(Self, Destination<P, Change>), String> {
        self.add(name, path, Change, "POST write", "public".to_string(), |b, p| b.public_post(p, handler))
    }

    pub fn write<P: RoutePattern>(self, name: &'static str, path: P, guard: Guard, handler: GuardedWriteFn<S>)
        -> Result<(Self, Destination<P, Change>), String> {
        self.add(name, path, Change, "POST write", guard.label(), |b, p| b.post_for(p, guard, handler))
    }

    pub fn read_on<P: RoutePattern>(
        self,
        name: &'static str,
        path: P,
        guard: Guard,
        locate: ObjectLoader<S>,
        handler: GuardedReadFn<S>,
    ) -> Result<(Self, Destination<P, Get>), String> {
        self.add(
            name,
            path,
            Get,
            "GET read",
            format!("{} (on the object)", guard.label()),
            |b, p| b.get_on(p, guard, locate, handler),
        )
    }

    pub fn write_on<P: RoutePattern>(
        self,
        name: &'static str,
        path: P,
        guard: Guard,
        locate: ObjectLoader<S>,
        handler: GuardedWriteFn<S>,
    ) -> Result<(Self, Destination<P, Change>), String> {
        self.add(
            name,
            path,
            Change,
            "POST write",
            format!("{} (on the object)", guard.label()),
            |b, p| b.post_on(p, guard, locate, handler),
        )
    }

    pub fn form_on<P: RoutePattern>(
        self,
        name: &'static str,
        path: P,
        guard: Guard,
        locate: ObjectLoader<S>,
        handler: GuardedWriteFn<S>,
    ) -> Result<(Self, Destination<P, Change>), String> {
        self.write_on(name, path, guard, locate, handler)
    }

    /// Record a separately reviewed destination outside this router. No route evidence is issued.
    pub fn external(mut self, name: &'static str, url: &'static str) -> Result<Self, String> {
        if name.is_empty() || self.names.contains(&name) || !url.starts_with("https://") ||
            url.len() <= 8 || name.chars().chain(url.chars()).any(|c| c.is_whitespace()) {
            return Err("invalid external declaration".to_string());
        }
        self.names.push(name);
        self.rows.push(format!("{} external {}", name, url));
        Ok(self)
    }

    pub fn finish(self) -> Result<(Linked<S>, Vec<String>), Vec<String>> {
        let linked = self.links.link(self.builder)?;
        Ok((linked, self.rows))
    }
}
