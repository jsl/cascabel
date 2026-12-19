//! The account mails: their declarations (one per plan), the sealed parcel the outbox stores,
//! and the sender a jobs worker runs.
//!
//! A verification or reset mail carries a live token, and the jobs library's rule is that a
//! parcel must not hold a secret (it is stored in the app's database). So the parcel is the
//! rendered message (`cascabel_mail_queue::Rendered`) sealed with XChaCha20-Poly1305 under the
//! app's `encrypt_at_rest` key and the context `MAIL_CONTEXT`; the sender opens it just before
//! it hands it to the mailer. A database dump shows ciphertext; a row edited by hand fails to
//! open and the job fails permanently (nothing is sent).

use cascabel_crypto::{random, XKey};
use cascabel_jobs_worker::{Backoff, Claim, Delivery, FailReason, JobError, OutboxDecl, Parcel, Settled};
use cascabel_mail_queue::{Attempt, Rendered};
use cascabel_mailer::{text, Body, MailArgs, MailDecl, Param, ParamKind, PlainBody, Text};

/// The associated data every sealed account mail binds.
pub const MAIL_CONTEXT: &[u8] = b"cascabel accounts mail v1";

/// The arguments of every account mail: the app's name and one link (a token link for
/// verification and reset, the sign-in page otherwise).
pub struct AccountMail {
    pub app: Text,
    pub link: Text,
}

impl MailArgs for AccountMail {
    fn params() -> Vec<Param> {
        vec![
            Param { name: "app", kind: ParamKind::Text, note: "the app's declared name" },
            Param { name: "link", kind: ParamKind::Link, note: "a token link, or the sign-in page" },
        ]
    }
    fn example() -> AccountMail {
        AccountMail {
            app: Text::new(b"Example").unwrap_or_else(|| panic!("example")),
            link: Text::new(b"https://app.example.com/account/verify?t=0123abcd").unwrap_or_else(|| panic!("example")),
        }
    }
}

fn plain(parts: &[&[u8]]) -> Option<Body> {
    Some(Body::text(PlainBody::new(&parts.concat())?))
}

/// One declaration per plan. Each must send to the address given and nothing else.
pub struct MailSet {
    /// `CreateAndVerify` and `SendVerification`: the verification link.
    pub verify: MailDecl<AccountMail>,
    /// `AlreadyRegistered`: sign-up for an address that has a verified account.
    pub already_registered: MailDecl<AccountMail>,
    /// `AlreadyVerified`: a resend for a verified account.
    pub already_verified: MailDecl<AccountMail>,
    /// `SendReset`: the reset link.
    pub reset: MailDecl<AccountMail>,
    /// `NoAccount`: a resend or a reset for an address with no account.
    pub no_account: MailDecl<AccountMail>,
}

impl MailSet {
    pub fn names(&self) -> [&'static str; 5] {
        [self.verify.name, self.already_registered.name, self.already_verified.name, self.reset.name, self.no_account.name]
    }

    pub fn all(&self) -> [&MailDecl<AccountMail>; 5] {
        [&self.verify, &self.already_registered, &self.already_verified, &self.reset, &self.no_account]
    }

    /// Codes of what is wrong: a mail that does not render with the example, or a name used twice.
    pub fn problems(&self) -> Vec<&'static str> {
        let mut out = Vec::new();
        let names = self.names();
        for (i, n) in names.iter().enumerate() {
            if names[..i].contains(n) {
                out.push("accounts.duplicate_mail_name");
            }
        }
        let from = cascabel_mailer::Mailbox::new(cascabel_mailer::Address::parse(b"a@example.com").unwrap_or_else(|| panic!("address")));
        for m in self.all() {
            if m.compose(&AccountMail::example(), from.clone(), from.clone()).is_err() {
                out.push("accounts.mail_does_not_render");
            }
        }
        out
    }
}

/// The default mails: short, plain text, no tracking, and nothing that says more than the
/// recipient already knows.
pub fn default_mails() -> MailSet {
    MailSet {
        verify: MailDecl {
            name: "account_verify",
            purpose: "Confirms the address of a new account.",
            subject: |a| text(&[b"Confirm your address for ", a.app.as_bytes()]),
            body: |a| {
                plain(&[
                    b"Open this link to confirm your address:\r\n\r\n",
                    a.link.as_bytes(),
                    b"\r\n\r\nIf you did not ask for an account, ignore this message.\r\n",
                ])
            },
        },
        already_registered: MailDecl {
            name: "account_exists",
            purpose: "Tells the owner of an address that someone tried to sign up with it again.",
            subject: |a| text(&[b"You already have an account with ", a.app.as_bytes()]),
            body: |a| {
                plain(&[
                    b"Someone tried to sign up with this address, which already has an account.\r\n",
                    b"To sign in, or to reset your password, go to:\r\n\r\n",
                    a.link.as_bytes(),
                    b"\r\n\r\nIf it was not you, you can ignore this message.\r\n",
                ])
            },
        },
        already_verified: MailDecl {
            name: "account_already_verified",
            purpose: "Answers a request to resend verification for an address already confirmed.",
            subject: |a| text(&[b"Your address is already confirmed for ", a.app.as_bytes()]),
            body: |a| plain(&[b"Your address is already confirmed. Sign in at:\r\n\r\n", a.link.as_bytes(), b"\r\n"]),
        },
        reset: MailDecl {
            name: "account_reset",
            purpose: "Lets the owner of an account choose a new password.",
            subject: |a| text(&[b"Reset your password for ", a.app.as_bytes()]),
            body: |a| {
                plain(&[
                    b"Open this link to choose a new password:\r\n\r\n",
                    a.link.as_bytes(),
                    b"\r\n\r\nChoosing a new password signs you out everywhere.\r\n",
                    b"If you did not ask for this, ignore this message; your password is unchanged.\r\n",
                ])
            },
        },
        no_account: MailDecl {
            name: "account_none",
            purpose: "Answers a request about an address that has no account.",
            subject: |a| text(&[b"About your request to ", a.app.as_bytes()]),
            body: |a| {
                plain(&[
                    b"Someone asked about an account for this address, but there is none.\r\n",
                    b"To create one, go to:\r\n\r\n",
                    a.link.as_bytes(),
                    b"\r\n\r\nIf it was not you, you can ignore this message.\r\n",
                ])
            },
        },
    }
}

/// A rendered mail, sealed for storage.
#[derive(Clone)]
pub struct SealedMail(Vec<u8>);

impl SealedMail {
    /// Seals `rendered` (its parcel bytes) under `key` with a fresh random nonce.
    pub fn seal(key: &XKey, rendered: &Rendered) -> Option<SealedMail> {
        let mut plain: Vec<u8> = Vec::new();
        rendered.encode(&mut plain);
        let nonce = random::nonce().ok()?;
        key.seal(nonce, MAIL_CONTEXT, &plain).ok().map(SealedMail)
    }

    /// The rendered mail, if `key` opens it and it decodes (addresses re-parsed).
    pub fn open(&self, key: &XKey) -> Option<Rendered> {
        let plain = key.open(MAIL_CONTEXT, &self.0).ok()?;
        Rendered::decode(&plain)
    }

    pub fn as_bytes(&self) -> &[u8] {
        &self.0
    }
}

impl Parcel for SealedMail {
    fn encode(&self, out: &mut Vec<u8>) {
        out.extend_from_slice(&self.0);
    }

    fn decode(bytes: &[u8]) -> Option<SealedMail> {
        if bytes.len() < 40 {
            return None;
        }
        Some(SealedMail(bytes.to_vec()))
    }
}

/// The outbox kind for account mails: `cascabel_mail_queue`'s defaults (8 attempts,
/// exponential 30 s to 1 h, a 10-minute lease) under the name `name`.
pub fn mail_outbox(name: &'static str) -> Result<OutboxDecl<SealedMail>, JobError> {
    OutboxDecl::new(name, 8, Backoff::exponential(30_000, 3_600_000)?, 600_000)
}

/// What the sender needs from the app's state: the key the parcels were sealed with, and a
/// way to send a rendered message. In production `send` is `cascabel_mail_queue::attempt(self,
/// rendered)` (the app's `SendsMail` mailer); a test sends to a sink in memory.
pub trait SendsAccountMail {
    fn mail_key(&self) -> &XKey;
    fn send(&self, rendered: &Rendered) -> Attempt;
}

/// The sender to register: `Registry::new().deliver(&mail_outbox("accounts_mail")?, deliver::<App>)`.
/// A parcel that does not open under the key fails at once; transient failures retry on the
/// kind's backoff; a delivered parcel is never handed here again (`cascabel_jobs`, proved).
pub fn deliver<S: SendsAccountMail>(state: &S, delivery: Delivery<SealedMail>, claim: Claim) -> Settled {
    let rendered = match delivery.item().open(state.mail_key()) {
        Some(r) => r,
        None => return claim.fail(FailReason::Permanent),
    };
    match state.send(&rendered) {
        Attempt::Accepted(_) => claim.complete(),
        Attempt::Transient(_) => claim.retry(),
        Attempt::Permanent(_) => claim.fail(FailReason::Permanent),
    }
}
