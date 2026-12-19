//! `cascabel_mfa_web`: how this library's sign-in flow starts a session on a router with the
//! server's second-factor gate (Rust dialect; run on main's secure router by
//! `tests/web_check.rs`).
//!
//! The router builder hands out the gate's key (`SecureBuilder::second_factor_gate`);
//! `Gate::new` takes it by value and keeps it private, so after start-up the only way to use
//! it is `Gate::start_session`, which takes the pure crate's `Authenticated`. Only
//! `Factor::password_only` (no factor enrolled and none required) and `Factor::complete` (a
//! fresh second factor on a live, single-use challenge) make an `Authenticated`: a
//! password-only `Verified` does not type-check here (`broken/session_without_factor.rs`).
//! On the gated router the server refuses every other session start (`Cx::mint`), so an
//! enrolled user's session needs the code.

use cascabel::{Cx, Error, GateKey, SessionCookie};
use cascabel_mfa::Authenticated;

/// The router's gate key, held where app code cannot attest with it. Not `Clone`.
pub struct Gate {
    key: GateKey,
}

impl Gate {
    /// Takes the key `SecureBuilder::second_factor_gate` returned. Give each gated router's
    /// key to one `Gate`; keep the `Gate` in the app state.
    pub fn new(key: GateKey) -> Gate {
        Gate { key }
    }

    /// Starts the session for `auth`: the principal is the user, the session carries the
    /// account's epoch (a later password reset ends it), `account` and `role` are the app's.
    /// Consumes `auth`: one sign-in, one session. 500 on a router without this gate.
    pub fn start_session(&self, cx: &Cx, auth: Authenticated, account: u64, role: &str) -> Result<SessionCookie, Error> {
        let verified = auth.verified();
        cx.start_session_gated(self.key.attest(&verified), account, role)
    }
}

/// Whether the session this would start rests on a second factor (for the app's audit row).
pub fn has_second_factor(auth: &Authenticated) -> bool {
    auth.second_factor()
}
