//! cascabel_mfa_shell: declared TOTP second-factor sign-in (Rust dialect, tested). The pure
//! crate `cascabel_mfa` (proved) decides; this crate stores (one row per user, the secret
//! sealed), generates secrets and recovery codes from the random source, signs the sign-in
//! challenge, throttles and logs.
//!
//! An app writes one `MfaDecl`, adds `entities(user entity)` to its schema, and calls the flows
//! inside its own write transaction:
//!
//! ```text
//! let plan = MfaDecl::new("member").issuer(b"Acme").require(Requirement::Enrolled).build()?;
//! let mfa = plan.open(db.schema(), secret_key, challenge_key, clock, random, log)?;
//! match mfa.sign_in(tx, &verified, role)? { Step::Done(auth) => .., Step::Challenge(token) => .., Step::Enrol(token) => .. }
//! let auth = mfa.complete_sign_in(tx, &who, token, &verified, Proof::Code(b"123456"))?;
//! ```
//!
//! What holds, and how (details in ../../PROOF-STATUS.md):
//! - a code is accepted once, only within the declared window, and never after a later one:
//!   proved on the pure model (`Factor::verify`); the row mirrors it (tested, memory and SQLite);
//! - the `Authenticated` that `sign_in` / `complete_sign_in` return has the second factor
//!   whenever the user enrolled or the declaration requires it: proved (`password_only`,
//!   `complete`). That is a fact about these flows only: the server does not yet require
//!   `Authenticated` to start a session, so an app (or main's `/account/sign-in`) that calls
//!   `Cx::start_session_verified` with a bare `Verified` bypasses them (docs/mfa.md);
//! - the sign-in challenge is single-use (proved), expiring, bound to the password epoch, and
//!   travels as an HMAC-signed single-purpose token;
//! - the secret is sealed at rest (XChaCha20-Poly1305 under the declared key, bound to the user
//!   and the secret's serial); recovery codes are stored only as SHA-256 hashes;
//! - log events carry numbers and literal codes only (`MfaEvent`): no code, secret or address.

pub mod decl;
pub mod flows;
pub mod log;
pub mod store;
pub mod throttle;

pub use cascabel_mfa as pure;
pub use cascabel_mfa::{Algorithm, Authenticated};
pub use decl::{json_text, DeclIssue, Limit, MfaDecl, MfaPlan, Requirement, ROLES_UNAVAILABLE};
pub use flows::{
    Clock, Enrolled, ManualClock, Mfa, MfaError, Proof, Provisioning, Random, RecoveryCodes, Requester, SeqRandom, Step, SystemClock,
    SystemRandom,
};
pub use log::{MemoryLog, MfaEvent, MfaLog, NoLog, ToLog};
pub use store::{entities, entity_name};
pub use throttle::{Refusal, Throttles};
