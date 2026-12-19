//! The declaration an app writes, checked once (`build`), and what a reviewer reads
//! (`describe`, `describe_markdown`, `describe_json`).

use cascabel_mfa::{Algorithm, ChallengeLife, Freshness, Totp, MAX_CHALLENGE, MAX_FRESH, MIN_CHALLENGE, MIN_FRESH};
use cascabel_ratelimit::Params;

/// Whom this library's sign-in flow (`Mfa::sign_in`) asks for a second factor. It decides
/// what `sign_in` returns. On a router with the server's second-factor gate every session
/// starts from that decision (docs/mfa.md); without the gate the server does not require it.
#[derive(Clone, PartialEq)]
pub enum Requirement {
    /// Users who enrolled a factor (the default). For others `sign_in` returns `Step::Done`.
    Enrolled,
    /// Every user. For a user with no factor `sign_in` returns `Step::Enrol`.
    Always,
    /// NOT YET AVAILABLE: `MfaDecl::build` refuses it (`mfa.roles_unavailable`). Users of
    /// these roles, and every user who enrolled a factor. It returns when switching the
    /// account membership (`Cx::switch_account`) rechecks the factor requirement for the
    /// role in the new account; until then a role decided at sign-in would not follow the
    /// session into an account where the user holds a required role (docs/mfa.md).
    Roles(Vec<&'static str>),
}

/// Attempts at a code (sign-in, step-up, confirmation, recovery, disable): at most `per_user`
/// for one user and `per_ip` from one address, in any window of `window_seconds`.
#[derive(Clone, Copy, PartialEq)]
pub struct Limit {
    pub per_user: u32,
    pub per_ip: u32,
    pub window_seconds: u64,
}

impl Limit {
    pub fn new(per_user: u32, per_ip: u32, window_seconds: u64) -> Limit {
        Limit { per_user, per_ip, window_seconds }
    }
}

/// One problem with a declaration: which setting, and a stable code.
#[derive(Clone, PartialEq)]
pub struct DeclIssue {
    pub field: &'static str,
    pub code: &'static str,
}

/// The code of the issue `build` reports for `Requirement::Roles`, which is not yet
/// available (see `Requirement::Roles`).
pub const ROLES_UNAVAILABLE: &str = "mfa.roles_unavailable";

/// The longest issuer name (it is shown by authenticator apps; the URI percent-encodes it).
pub const MAX_ISSUER: usize = 64;

/// The declaration. Every setting has a safe default except the issuer, which `build` requires.
pub struct MfaDecl {
    pub(crate) user_entity: &'static str,
    pub(crate) issuer: Vec<u8>,
    pub(crate) algorithm: Algorithm,
    pub(crate) digits: u32,
    pub(crate) period: u64,
    pub(crate) skew: u64,
    pub(crate) challenge_seconds: u64,
    pub(crate) fresh_seconds: u64,
    pub(crate) requirement: Requirement,
    pub(crate) limit: Limit,
}

/// A checked declaration, ready to `open`.
pub struct MfaPlan {
    pub(crate) user_entity: &'static str,
    pub(crate) issuer: Vec<u8>,
    pub(crate) totp: Totp,
    pub(crate) life: ChallengeLife,
    pub(crate) fresh: Freshness,
    pub(crate) requirement: Requirement,
    pub(crate) limit: Limit,
    pub(crate) per_user: Params,
    pub(crate) per_ip: Params,
}

impl MfaDecl {
    /// Defaults: SHA-1, 6 digits, 30 s steps, one step of skew (what authenticator apps
    /// expect); a 5-minute sign-in challenge; a second factor counts as fresh for 5 minutes;
    /// `Requirement::Enrolled`; 5 attempts per user and 20 per address in 15 minutes.
    pub fn new(user_entity: &'static str) -> MfaDecl {
        MfaDecl {
            user_entity,
            issuer: Vec::new(),
            algorithm: Algorithm::Sha1,
            digits: 6,
            period: 30,
            skew: 1,
            challenge_seconds: 300,
            fresh_seconds: 300,
            requirement: Requirement::Enrolled,
            limit: Limit::new(5, 20, 900),
        }
    }

    /// The name authenticator apps show beside the account (the app's name).
    pub fn issuer(mut self, name: &[u8]) -> MfaDecl {
        self.issuer = name.to_vec();
        self
    }

    pub fn totp(mut self, algorithm: Algorithm, digits: u32, period: u64, skew: u64) -> MfaDecl {
        self.algorithm = algorithm;
        self.digits = digits;
        self.period = period;
        self.skew = skew;
        self
    }

    pub fn require(mut self, requirement: Requirement) -> MfaDecl {
        self.requirement = requirement;
        self
    }

    /// How long a sign-in may wait between the password and the code.
    pub fn challenge_within(mut self, seconds: u64) -> MfaDecl {
        self.challenge_seconds = seconds;
        self
    }

    /// How old a second factor may be to count for a step-up.
    pub fn fresh_within(mut self, seconds: u64) -> MfaDecl {
        self.fresh_seconds = seconds;
        self
    }

    pub fn limit(mut self, limit: Limit) -> MfaDecl {
        self.limit = limit;
        self
    }

    /// Every problem at once, or the plan.
    pub fn build(self) -> Result<MfaPlan, Vec<DeclIssue>> {
        let mut issues = Vec::new();
        if self.issuer.is_empty() || self.issuer.len() > MAX_ISSUER || self.issuer.iter().any(|b| *b < 32 || *b == 127) {
            issues.push(DeclIssue { field: "issuer", code: "mfa.issuer" });
        }
        let totp = match Totp::new(self.algorithm, self.digits, self.period, self.skew) {
            Ok(t) => Some(t),
            Err(e) => {
                issues.push(DeclIssue { field: "totp", code: e.code() });
                None
            }
        };
        let life = match ChallengeLife::new(self.challenge_seconds) {
            Ok(l) => Some(l),
            Err(e) => {
                issues.push(DeclIssue { field: "challenge_within", code: e.code() });
                None
            }
        };
        let fresh = match Freshness::new(self.fresh_seconds) {
            Ok(f) => Some(f),
            Err(e) => {
                issues.push(DeclIssue { field: "fresh_within", code: e.code() });
                None
            }
        };
        if let Requirement::Roles(_) = &self.requirement {
            issues.push(DeclIssue { field: "require", code: ROLES_UNAVAILABLE });
        }
        let window_ms = self.limit.window_seconds.saturating_mul(1000);
        let per_user = Params::sliding_window(self.limit.per_user, window_ms).ok();
        let per_ip = Params::sliding_window(self.limit.per_ip, window_ms).ok();
        if per_user.is_none() || per_ip.is_none() {
            issues.push(DeclIssue { field: "limit", code: "mfa.limit" });
        }
        match (totp, life, fresh, per_user, per_ip) {
            (Some(totp), Some(life), Some(fresh), Some(per_user), Some(per_ip)) if issues.is_empty() => Ok(MfaPlan {
                user_entity: self.user_entity,
                issuer: self.issuer,
                totp,
                life,
                fresh,
                requirement: self.requirement,
                limit: self.limit,
                per_user,
                per_ip,
            }),
            _ => Err(issues),
        }
    }
}

impl MfaPlan {
    pub fn totp(&self) -> Totp {
        self.totp
    }

    pub fn issuer(&self) -> &[u8] {
        &self.issuer
    }

    /// Whether `sign_in` asks a user of `role` for a second factor even without an enrolled
    /// factor.
    pub fn required_for(&self, role: &str) -> bool {
        match &self.requirement {
            Requirement::Enrolled => false,
            Requirement::Always => true,
            Requirement::Roles(roles) => roles.iter().any(|r| *r == role),
        }
    }

    /// What a reviewer reads: (setting, value, guarantee) rows.
    pub fn describe(&self) -> Vec<(String, String, String)> {
        let t = self.totp;
        let require = match &self.requirement {
            Requirement::Enrolled => String::from("users who enrolled"),
            Requirement::Always => String::from("every user (enrol at first sign-in)"),
            Requirement::Roles(r) => format!("roles {} and users who enrolled", r.join(", ")),
        };
        vec![
            (String::from("issuer"), String::from_utf8_lossy(&self.issuer).to_string(), String::from("percent-encoded in the otpauth URI (proved: no delimiter survives)")),
            (
                String::from("totp"),
                format!("{}, {} digits, {} s, skew {} step(s)", t.algorithm().code(), t.digits(), t.period(), t.skew()),
                String::from("RFC 6238 (SHA-1 proved equal to the RFCs; RFC 4226/6238 vectors tested)"),
            ),
            (String::from("replay"), String::from("a code once"), String::from("proved: only a step after the last accepted one, within the window")),
            (
                String::from("second factor asked of"),
                require,
                String::from("by this library's sign-in flow: its Authenticated has both factors when asked or enrolled (proved); required by the server only on a router with second_factor_gate (tested)"),
            ),
            (String::from("challenge_within"), format!("{} s", self.life.seconds()), String::from("signed single-purpose token, single-use (proved), bound to the password epoch")),
            (String::from("fresh_within"), format!("{} s", self.fresh.seconds()), String::from("re-enrolment and disabling need a second factor this fresh (proved)")),
            (String::from("recovery codes"), format!("{} x 80 bits, SHA-256 stored", cascabel_mfa::RECOVERY_CODES), String::from("single-use, a new set retires the old (proved)")),
            (
                String::from("limit"),
                format!("{} per user, {} per address, per {} s", self.limit.per_user, self.limit.per_ip, self.limit.window_seconds),
                String::from("ratelimit's proved sliding window; one answer whether or not a factor exists"),
            ),
            (String::from("secret at rest"), String::from("XChaCha20-Poly1305, bound to user and generation"), String::from("never logged: no event field can hold it (type)")),
        ]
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

/// Bounds a declaration may give, for documentation.
pub const CHALLENGE_BOUNDS: (u64, u64) = (MIN_CHALLENGE, MAX_CHALLENGE);
pub const FRESH_BOUNDS: (u64, u64) = (MIN_FRESH, MAX_FRESH);
