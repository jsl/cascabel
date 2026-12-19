//! cascabel_accounts_shell: declared sign-up, email verification and password reset (Rust
//! dialect, tested). The pure crate `cascabel_accounts` (proved) decides; this crate stores,
//! mails, throttles and logs.
//!
//! An app writes one `AccountsDecl` (which flows are on, token lifetimes, password rules, the
//! sender, the link base, the mails, the limits, the user entity's name), adds `entities()` to
//! its schema, and calls the flows inside its own write transaction:
//!
//! ```text
//! let plan = AccountsDecl::new("member").sender(b"noreply@example.com").links(b"https://example.com").build()?;
//! let accounts = plan.open(db.schema(), jobs, mail_key, clock, random, log)?;
//! db.transaction(move |tx| accounts.sign_up(tx, b"ann@example.org", b"correct horse battery").map_err(..))
//! ```
//!
//! What holds, and how (details in ../../PROOF-STATUS.md):
//! - tokens are single-use, expiring, purpose- and user-bound, superseded by a newer token and
//!   revoked by a completed reset: the pure model (`Account::issue`, `Account::redeem`) is
//!   proved; the rows mirror it (tested on memory and real SQLite);
//! - sign-up, resend and forgot-password answer `Ack` whatever the address (type and proof:
//!   `acknowledge`), post exactly one mail in either case, and hash a password either way;
//! - a token row and its mail commit together: both are written through the caller's `WriteTx`;
//! - the mail parcel is sealed (XChaCha20-Poly1305 under the declared key) because it holds a
//!   live token: a database dump does not reveal one;
//! - log events carry numbers, flags and literal codes only (`AccountEvent`).

pub mod decl;
pub mod flows;
pub mod handlers;
pub mod log;
pub mod mail;
pub mod store;
pub mod throttle;

pub use cascabel_accounts as pure;
pub use cascabel_accounts::{
    Ack, Known, Lifetime, Moment, Outcome, PasswordProblem, PasswordRules, Plan, Purpose, SignInPolicy, TokenState,
    Verified,
};
pub use decl::{AccountsDecl, AccountsPlan, DeclIssue, Flows, Limit};
pub use flows::{
    AccountError, Accounts, Clock, Confirmed, ManualClock, Random, ResetDone, SeqRandom, SessionRevoker, SystemClock,
    SystemRandom,
};
pub use handlers::{Reply, Requester};
pub use log::{AccountEvent, AccountLog, MemoryLog, NoLog, ToLog};
pub use mail::{
    default_mails, deliver, mail_outbox, AccountMail, MailSet, SealedMail, SendsAccountMail, MAIL_CONTEXT,
};
pub use store::{entities, token_entity_name};
pub use throttle::{Refusal, Throttles};
