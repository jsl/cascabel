//! Flash messages and error pages in the router (flash/USAGE.md, "Wiring into the server").
//!
//! An app declares its catalogue and flash key on the builder
//! (`SecureBuilder::flash_messages(catalogue, key)`) and may override error pages
//! (`error_page(kind, html)`). The router reads and clears the flash cookie around classic
//! HTTP handlers, binds every flash to the session that will read it, and answers every
//! error with a declared page or JSON body chosen by its kind. The guarantees themselves
//! (signing, binding, expiry, kinds without data) are `cascabel_flash`'s, proved there.

use cascabel_flash::{Binding, Catalogue, FlashKey};

/// The declared catalogue and key, shared by the router and each request's `Cx`.
pub struct FlashSetup {
    pub(crate) catalogue: Catalogue,
    pub(crate) key: FlashKey,
}

impl FlashSetup {
    pub(crate) fn new(catalogue: Catalogue, key: FlashKey) -> FlashSetup {
        FlashSetup { catalogue, key }
    }
}

/// The binding a flash read by this request must carry: its live session, or anonymous.
pub(crate) fn binding_of(identity: &Option<crate::access::Identity>) -> Binding {
    match identity {
        Some(id) => Binding::session(&id.nonce),
        None => Binding::anonymous(),
    }
}

/// The binding of the request that will read a flash set on `response`: the new session if
/// the handler started one, anonymous if it ended one, else the request's own.
pub(crate) fn binding_after(response: &crate::http::Response, current: &Option<crate::access::Identity>) -> Binding {
    match response.cookies().session() {
        Some(cookie) => match cookie.nonce() {
            Some(nonce) => Binding::session(nonce),
            None => Binding::anonymous(),
        },
        None => binding_of(current),
    }
}
