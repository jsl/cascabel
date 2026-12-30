//! Cascabel: a small server-side web framework for Rattle, influenced by
//! Topcoat (pages, layouts, request context, components as functions) and
//! Ur/Web (injection, dead links, mutating GETs and mismatched forms made
//! unrepresentable). This crate is the shell, in Rattle's Rust dialect: sockets, threads, the
//! router table and the request context. The pure parts, and the types that
//! make injection unrepresentable (`Html`, `Attrs`, `Href`, `HeaderValue`),
//! are plain Rattle in the core crate, with contracts.
//!
//! No macros: views are built with functions, routes with an explicit table,
//! forms with shared field constants. See ../README.md.

// The one place in this crate that names the core crate. Everything else
// refers to it as `crate::pure`.
pub use cascabel_core as pure;
/// The hardened JSON decoder/encoder (`json/`); `cascabel::json` re-exports its parts.
pub use cascabel_json;
/// The WebSocket frame codec (`ws/`, plain Rattle): accept key, headers, reassembly.
pub use cascabel_ws;
/// Pure concurrency, lock ordering, linear tokens, and cursor parsing (`concurrency/`, proved).
pub use cascabel_concurrency;
/// Access control's pure half (`authz/`): the decision, evidence, sessions, passwords.
pub use cascabel_authz;
/// The island language's crate; the server uses only `wire` (procedure and channel
/// signatures, shapes, records) and `Value`/`Name`.
pub use client_expr;

pub mod access;
pub mod content;
pub mod cx;
pub mod error;
pub mod client_ip;
mod closing;
pub mod csrf;
pub mod flashes;
pub mod gate;
pub mod http;
pub mod json;
pub mod proc;
pub mod push;
pub mod reactor;
pub mod route;
pub mod router;
pub mod secure;
pub mod server;
pub mod sse;
pub mod tests;
pub mod tests_calls;
pub mod tests_safety;
pub mod tests_ws;
pub(crate) mod tests_ws_liveness;
pub mod view;
pub mod ws;
pub mod duplex;

pub use access::{Access, Audience, Guard, Located, Object, ObjectGuard, PolicyDecl, RevokedSessions, SessionConfig, SessionCookie, SessionId, Who};
pub use cascabel_authz::{Allowed, Tenant};
/// Keys and MACs (`crypto/`, proved): an app makes its `FlashKey` from a `HmacKey`.
pub use cascabel_crypto;
/// Flash messages and typed error pages (`flash/`, proved): the router reads, clears and sets
/// the flash cookie and answers errors with these pages.
pub use cascabel_flash;
pub use cascabel_accounts;
pub use cascabel_flash::{Catalogue, Entry as FlashEntry, ErrorKind, ErrorPages, FlashKey, Level as FlashLevel, MessageKey};
pub use content::{encode_form, Field, Form, CSRF_FIELD};
pub use cx::Cx;
pub use gate::{GateKey, GatePassed};
pub use error::{Error, OptionExt};
pub use cx::FRAGMENT_HEADER;
pub use http::{CookieJar, CookieSlot, Method, Request, Response, ResponseCookie, StaticType, OAUTH_COOKIE_NAME};
pub use json::Json;
pub use pure::{
    AttrName, Attrs, Flag, HeaderName, HeaderValue, Href, Html, InForm, InRow, InRowGroup, InSelect, InTable, Node,
    PathBuilder, QueryBuilder, Tag, UrlAttr, VoidTag,
};
pub use route::{root, PathParam, PathText, Route0, Route1, Route2, Route3, RoutePattern};
pub use proc::{
    codec, Codec, Issue, ProcError, ProcFormat, ProcReadFn, ProcWriteFn, Procedure, ReadProc, WriteProc,
    ERROR_CONTENT_TYPE, RECORD_CONTENT_TYPE, STALE_HEADER,
};
pub use push::{default_push_config, Channel, Cursor, Delivery, EventFormat, Hub, HubStats, Outbox, PushConfig, Subscription};
pub use router::{
    AllowFn, ErrorContext, ErrorFormatter, ErrorMedia, FormattedError, HostPolicy, HttpErrorKind, LayoutFn,
    OriginPolicy, PageFn, PubWriteFn, ReadFn, Router, WriteFn,
};
pub use sse::EventStream;
pub use secure::{
    registration_table, GuardedPageFn, GuardedProcReadFn, GuardedProcWriteFn, GuardedReadFn, GuardedWriteFn,
    ObjectLoader, Registration, SecureBuilder,
};
#[cfg(feature = "supervise")]
pub use server::serve_supervised;
pub use server::{format_request_log, serve, start};
