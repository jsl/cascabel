// expect: `GatePassed` has no visible field `gate`
// deps: core std cascabel cascabel_accounts
//! `GatePassed`, the only evidence a gated router mints from, has no visible field: app code
//! cannot build one for a user without the router's `GateKey`.
use cascabel::{Cx, GatePassed};

fn start(cx: &Cx) {
    let _ = cx.start_session_gated(GatePassed { gate: 1, user: 1, epoch: 0 }, 1, "member");
}

fn main() {}
