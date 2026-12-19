//! The second-factor gate (`SecureBuilder::second_factor_gate`): on a router that declares
//! it, a session starts only from a `GatePassed`, which only that router's `GateKey` makes.
//! The server does not know what a second factor is (it does not depend on any MFA crate):
//! the key is handed to the app's second-factor step (`cascabel_mfa_web::Gate`), which
//! attests a sign-in only after that step. `Cx::mint` decides what evidence is enough
//! (see `cx.rs`); this module only defines the two values.

use crate::access::random_bytes;

/// The capability to say "this sign-in passed the second-factor step" on one router. Made
/// only by `SecureBuilder::second_factor_gate`, bound to the router that builder makes (a
/// key from another builder is refused by `Cx::mint`). Not `Clone`, not `Copy`.
pub struct GateKey {
    gate: u64,
}

/// Evidence for `Cx::start_session_gated`: made only by `GateKey::attest`. No visible
/// field, not `Clone`: one attestation, one session.
pub struct GatePassed {
    pub(crate) gate: u64,
    pub(crate) user: u64,
    pub(crate) epoch: u64,
}

impl GateKey {
    /// A fresh key with a random router binding (never 0).
    pub(crate) fn new() -> GateKey {
        let bytes = random_bytes(8);
        let mut gate: u64 = 0;
        for b in bytes.iter() {
            gate = (gate << 8) | (*b as u64);
        }
        GateKey { gate: if gate == 0 { 1 } else { gate } }
    }

    /// The binding the router keeps (`Router::second_factor_gate`).
    pub(crate) fn binding(&self) -> u64 {
        self.gate
    }

    /// Attests that `verified` passed the second-factor step. Whoever holds the key decides
    /// that: give the key to the second-factor adapter only (`cascabel_mfa_web::Gate::new`
    /// consumes it, so app code cannot attest from a password alone afterwards).
    pub fn attest(&self, verified: &cascabel_accounts::Verified) -> GatePassed {
        GatePassed { gate: self.gate, user: verified.user(), epoch: verified.epoch() }
    }
}
