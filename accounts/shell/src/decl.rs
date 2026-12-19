//! The declaration an app writes, checked once (`build`), and what a reviewer reads
//! (`describe_markdown`, `describe_json`).

use cascabel_accounts::{Lifetime, PasswordRules, SignInPolicy, MAX_LIFETIME, MIN_LIFETIME, PASSWORD_CEILING, PASSWORD_FLOOR};
use cascabel_mailer::{Address, Text};
use cascabel_ratelimit::Params;

use crate::mail::{default_mails, MailSet};

/// Which flows are on. Off means the function refuses with `accounts.disabled`.
#[derive(Clone, Copy, PartialEq)]
pub struct Flows {
    pub sign_up: bool,
    pub verification: bool,
    pub reset: bool,
}

impl Flows {
    pub fn all() -> Flows {
        Flows { sign_up: true, verification: true, reset: true }
    }
}

/// A request limit: at most `per_ip` requests from one address and `per_address` requests
/// naming one email address, in any window of `window_seconds`.
#[derive(Clone, Copy, PartialEq)]
pub struct Limit {
    pub per_ip: u32,
    pub per_address: u32,
    pub window_seconds: u64,
}

impl Limit {
    pub fn new(per_ip: u32, per_address: u32, window_seconds: u64) -> Limit {
        Limit { per_ip, per_address, window_seconds }
    }
}

/// The request kinds that are limited, in the order of `AccountsDecl::limits`.
pub const LIMITED: [&str; 5] = ["sign_up", "resend", "forgot", "redeem", "sign_in"];

/// One problem with a declaration: which setting, and a stable code.
#[derive(Clone, PartialEq)]
pub struct DeclIssue {
    pub field: &'static str,
    pub code: &'static str,
}

/// The declaration. Every setting has a safe default except the sender and the link base,
/// which `build` requires.
pub struct AccountsDecl {
    pub(crate) user_entity: &'static str,
    pub(crate) flows: Flows,
    pub(crate) verify_within: u64,
    pub(crate) reset_within: u64,
    pub(crate) password_min: usize,
    pub(crate) password_max: usize,
    pub(crate) sign_in: SignInPolicy,
    pub(crate) sender: Vec<u8>,
    pub(crate) app_name: Vec<u8>,
    pub(crate) link_base: Vec<u8>,
    pub(crate) mails: MailSet,
    pub(crate) limits: [Limit; 5],
    pub(crate) unknown_limit: bool,
}

impl AccountsDecl {
    /// A declaration whose user entity is called `user_entity` (its tokens go in
    /// `<user_entity>_token`). Defaults: every flow on; verification links live 24 hours,
    /// reset links 30 minutes; passwords of 12 to 128 bytes; only verified accounts sign in;
    /// the default mails; limits per 15 minutes of 10 requests per IP and 3 per address for
    /// sign-up, resend and forgot, 30 per IP for redeeming tokens, 20 per IP and 10 per
    /// address for sign-in.
    pub fn new(user_entity: &'static str) -> AccountsDecl {
        AccountsDecl {
            user_entity,
            flows: Flows::all(),
            verify_within: 86400,
            reset_within: 1800,
            password_min: 12,
            password_max: 128,
            sign_in: SignInPolicy::VerifiedOnly,
            sender: Vec::new(),
            app_name: b"your account".to_vec(),
            link_base: Vec::new(),
            mails: default_mails(),
            limits: [
                Limit::new(10, 3, 900),
                Limit::new(10, 3, 900),
                Limit::new(10, 3, 900),
                Limit::new(30, 30, 900),
                Limit::new(20, 10, 900),
            ],
            unknown_limit: false,
        }
    }

    pub fn flows(mut self, flows: Flows) -> AccountsDecl {
        self.flows = flows;
        self
    }

    /// How long a verification link works, in seconds (60 s to 30 days).
    pub fn verify_within(mut self, seconds: u64) -> AccountsDecl {
        self.verify_within = seconds;
        self
    }

    /// How long a reset link works, in seconds (60 s to 30 days).
    pub fn reset_within(mut self, seconds: u64) -> AccountsDecl {
        self.reset_within = seconds;
        self
    }

    /// Password length in bytes: at least `PASSWORD_FLOOR` (8), at most `PASSWORD_CEILING` (1024).
    pub fn passwords(mut self, min: usize, max: usize) -> AccountsDecl {
        self.password_min = min;
        self.password_max = max;
        self
    }

    pub fn sign_in(mut self, policy: SignInPolicy) -> AccountsDecl {
        self.sign_in = policy;
        self
    }

    /// The `From` address of every account mail.
    pub fn sender(mut self, address: &[u8]) -> AccountsDecl {
        self.sender = address.to_vec();
        self
    }

    /// The name mails call the app by (header text: no control byte, at most 64 bytes).
    pub fn app_name(mut self, name: &[u8]) -> AccountsDecl {
        self.app_name = name.to_vec();
        self
    }

    /// Where links point: `https://host[:port][/path]` (or `http://localhost...` /
    /// `http://127.0.0.1...` for development), no query, no fragment, no trailing slash. Links
    /// are `BASE/account/verify?t=TOKEN`, `BASE/account/reset?t=TOKEN`, `BASE/account/sign-in`.
    pub fn links(mut self, base: &[u8]) -> AccountsDecl {
        self.link_base = base.to_vec();
        self
    }

    pub fn mails(mut self, mails: MailSet) -> AccountsDecl {
        self.mails = mails;
        self
    }

    /// The limit for one request kind: `"sign_up"`, `"resend"`, `"forgot"`, `"redeem"` or
    /// `"sign_in"`. An unknown kind is reported by `build`.
    pub fn limit(mut self, kind: &'static str, limit: Limit) -> AccountsDecl {
        match LIMITED.iter().position(|k| *k == kind) {
            Some(i) => self.limits[i] = limit,
            None => self.unknown_limit = true,
        }
        self
    }

    /// Checks everything at once; every problem is reported.
    pub fn build(self) -> Result<AccountsPlan, Vec<DeclIssue>> {
        let mut issues: Vec<DeclIssue> = Vec::new();
        let mut issue = |field: &'static str, code: &'static str| issues.push(DeclIssue { field, code });
        if !good_entity_name(self.user_entity) {
            issue("user_entity", "accounts.bad_entity_name");
        }
        let verify = Lifetime::new(self.verify_within);
        if let Err(e) = &verify {
            issue("verify_within", e.code());
        }
        let reset = Lifetime::new(self.reset_within);
        if let Err(e) = &reset {
            issue("reset_within", e.code());
        }
        let rules = PasswordRules::new(self.password_min, self.password_max);
        if let Err(e) = &rules {
            issue("passwords", e.code());
        }
        if self.flows.sign_up && !self.flows.verification {
            // Sign-up's answer is a verification mail; without it a new address could not be
            // told apart from a taken one by what arrives.
            issue("flows", "accounts.sign_up_needs_verification");
        }
        if self.unknown_limit {
            issue("limit", "accounts.unknown_limit_kind");
        }
        let sender = Address::parse(&self.sender);
        if sender.is_none() {
            issue("sender", "accounts.bad_sender");
        }
        let app_name = if self.app_name.len() <= 64 { Text::new(&self.app_name) } else { None };
        if app_name.is_none() {
            issue("app_name", "accounts.bad_app_name");
        }
        if !good_link_base(&self.link_base) {
            issue("links", "accounts.bad_link_base");
        }
        let mut params: Vec<(Params, Params)> = Vec::new();
        for (i, l) in self.limits.iter().enumerate() {
            let window = l.window_seconds.saturating_mul(1000);
            match (Params::sliding_window(l.per_ip, window), Params::sliding_window(l.per_address, window)) {
                (Ok(a), Ok(b)) => params.push((a, b)),
                (Err(e), _) | (_, Err(e)) => {
                    issue(LIMITED[i], e.code());
                }
            }
        }
        for m in self.mails.problems() {
            issue("mails", m);
        }
        drop(issue);
        if !issues.is_empty() {
            return Err(issues);
        }
        match (verify, reset, rules, sender, app_name) {
            (Ok(verify), Ok(reset), Ok(rules), Some(sender), Some(app_name)) => Ok(AccountsPlan {
                user_entity: self.user_entity,
                flows: self.flows,
                verify,
                reset,
                rules,
                sign_in: self.sign_in,
                sender,
                app_name,
                link_base: String::from_utf8_lossy(&self.link_base).to_string(),
                mails: self.mails,
                limits: self.limits,
                params,
            }),
            _ => Err(vec![DeclIssue { field: "declaration", code: "accounts.internal" }]),
        }
    }
}

fn good_entity_name(name: &str) -> bool {
    let b = name.as_bytes();
    !b.is_empty()
        && b.len() <= 40
        && b[0].is_ascii_lowercase()
        && b.iter().all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || *c == b'_')
}

/// `https://` + host and path bytes (letters, digits, `-._~/:%`), or the same over `http://`
/// for localhost and 127.0.0.1 only; no query, fragment, user info or trailing slash.
pub fn good_link_base(base: &[u8]) -> bool {
    let rest = if let Some(r) = base.strip_prefix(b"https://") {
        r
    } else if base.starts_with(b"http://localhost") || base.starts_with(b"http://127.0.0.1") {
        &base[7..]
    } else {
        return false;
    };
    if rest.is_empty() || rest.len() > 200 || rest.ends_with(b"/") {
        return false;
    }
    rest.iter().all(|c| c.is_ascii_alphanumeric() || b"-._~/:%".contains(c))
}

/// A checked declaration.
pub struct AccountsPlan {
    pub(crate) user_entity: &'static str,
    pub(crate) flows: Flows,
    pub(crate) verify: Lifetime,
    pub(crate) reset: Lifetime,
    pub(crate) rules: PasswordRules,
    pub(crate) sign_in: SignInPolicy,
    pub(crate) sender: Address,
    pub(crate) app_name: Text,
    pub(crate) link_base: String,
    pub(crate) mails: MailSet,
    pub(crate) limits: [Limit; 5],
    pub(crate) params: Vec<(Params, Params)>,
}

fn duration(seconds: u64) -> String {
    if seconds % 86400 == 0 {
        format!("{} d", seconds / 86400)
    } else if seconds % 3600 == 0 {
        format!("{} h", seconds / 3600)
    } else if seconds % 60 == 0 {
        format!("{} min", seconds / 60)
    } else {
        format!("{} s", seconds)
    }
}

fn on(b: bool) -> &'static str {
    if b { "on" } else { "off" }
}

impl AccountsPlan {
    pub fn user_entity(&self) -> &'static str {
        self.user_entity
    }

    pub fn rules(&self) -> PasswordRules {
        self.rules
    }

    /// The rows a reviewer reads: (setting, value, guarantee).
    pub fn describe(&self) -> Vec<(String, String, &'static str)> {
        let policy = match self.sign_in {
            SignInPolicy::VerifiedOnly => "verified accounts only",
            SignInPolicy::AllowUnverified => "any account with the right password",
        };
        let mut rows: Vec<(String, String, &'static str)> = vec![
            (String::from("user entity"), format!("`{}`, tokens in `{}`", self.user_entity, crate::store::token_entity_name(self.user_entity)), "declared with db_schema"),
            (String::from("sign-up"), String::from(on(self.flows.sign_up)), "same answer and one mail whether or not the address has an account (proved: `acknowledge`, plans)"),
            (String::from("email verification"), format!("{}, links work {}", on(self.flows.verification), duration(self.verify.seconds())), "single use, expiring, superseded by a newer link (proved)"),
            (String::from("password reset"), format!("{}, links work {}", on(self.flows.reset), duration(self.reset.seconds())), "single use; completing one revokes every session and token of the user (proved on the model)"),
            (String::from("passwords"), format!("{} to {} bytes, PBKDF2-HMAC-SHA-256 (authz)", self.rules.min(), self.rules.max()), "length rule proved; hashing tested"),
            (String::from("sign-in"), String::from(policy), "`Verified` evidence only from `Account::sign_in` (proved)"),
            (String::from("sender"), String::from_utf8_lossy(&self.sender.to_bytes()).to_string(), "mail posted in the same transaction as the token (type)"),
            (String::from("links"), format!("{}/account/verify?t=…, …/account/reset?t=…", self.link_base), "token: 16-byte selector + 32-byte secret; only SHA-256 of the secret stored"),
        ];
        for (i, l) in self.limits.iter().enumerate() {
            rows.push((
                format!("limit `{}`", LIMITED[i]),
                format!("{} per IP, {} per address, per {}", l.per_ip, l.per_address, duration(l.window_seconds)),
                "sliding window, at most n in any window (proved in cascabel_ratelimit)",
            ));
        }
        for m in self.mails.names() {
            rows.push((String::from("mail"), format!("`{}`", m), "rendered at post time, sealed in the outbox"));
        }
        rows
    }

    pub fn describe_markdown(&self) -> String {
        let mut out = String::from("| setting | value | guarantee |\n|---|---|---|\n");
        for (k, v, g) in self.describe() {
            out.push_str(&format!("| {} | {} | {} |\n", k, v, g));
        }
        out
    }

    pub fn describe_json(&self) -> String {
        let mut out = String::from("[");
        for (i, (k, v, g)) in self.describe().iter().enumerate() {
            if i > 0 {
                out.push(',');
            }
            out.push_str(&format!("{{\"setting\":{},\"value\":{},\"guarantee\":{}}}", json_text(k), json_text(v), json_text(g)));
        }
        out.push(']');
        out
    }
}

/// A JSON string: quotes, backslashes and control bytes escaped.
pub fn json_text(s: &str) -> String {
    let mut out = String::from("\"");
    for ch in s.chars() {
        match ch {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            c if (c as u32) < 0x20 => out.push_str(&format!("\\u{:04x}", c as u32)),
            c => out.push(c),
        }
    }
    out.push('"');
    out
}

/// The default lifetimes' bounds, for documentation.
pub const LIFETIME_BOUNDS: (u64, u64) = (MIN_LIFETIME, MAX_LIFETIME);
/// The password bounds, for documentation.
pub const PASSWORD_BOUNDS: (usize, usize) = (PASSWORD_FLOOR, PASSWORD_CEILING);
