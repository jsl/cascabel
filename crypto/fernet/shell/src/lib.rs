//! cascabel_fernet_shell: the IO side of cascabel_fernet (Rust dialect): reading a declared
//! key list from its environment variable, the clock that freshness checks are given, and
//! the review table. Trusted, and tested by the example's self-check and check-with-rattle.sh.

use cascabel_crypto::{check as check_crypto, describe_markdown, KeyRow};
use cascabel_fernet::{check, describe_rows, FernetError, FernetKeyDecl, FernetKeys, FernetRow, Freshness, UnixTime};

/// Where the current time comes from. Injected, so tests choose the time and code that
/// checks a token's age never reads the system clock itself.
pub trait Clock {
    fn now(&self) -> UnixTime;

    /// `Freshness::max_age(ttl_seconds, self.now())`.
    fn max_age(&self, ttl_seconds: u64) -> Freshness {
        Freshness::max_age(ttl_seconds, self.now())
    }
}

/// The system clock (seconds since the Unix epoch; 0 if the clock is before it).
pub struct SystemClock;

impl Clock for SystemClock {
    fn now(&self) -> UnixTime {
        match std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH) {
            Ok(d) => UnixTime::from_seconds(d.as_secs()),
            Err(_) => UnixTime::from_seconds(0),
        }
    }
}

/// A clock that always says the same time, for tests.
pub struct FixedClock(pub u64);

impl Clock for FixedClock {
    fn now(&self) -> UnixTime {
        UnixTime::from_seconds(self.0)
    }
}

/// The declared key list from its environment variable: `MissingSetting` if unset or
/// empty, `BadKey` if set but not UTF-8 (a corrupt value is not reported as a missing
/// one), otherwise what `FernetKeyDecl::load` says. The value is wiped after use.
pub fn load(decl: &FernetKeyDecl) -> Result<FernetKeys, FernetError> {
    let mut value = match std::env::var(decl.setting()) {
        Ok(v) if !v.is_empty() => v.into_bytes(),
        Ok(_) => return Err(FernetError::MissingSetting),
        Err(std::env::VarError::NotPresent) => return Err(FernetError::MissingSetting),
        Err(std::env::VarError::NotUnicode(_)) => return Err(FernetError::BadKey),
    };
    let keys = decl.load(&value);
    for b in value.iter_mut() {
        *b = 0;
    }
    keys
}

/// `Ok` with one Markdown table of every key (cascabel_crypto's rows, then the Fernet
/// rows), or the first problem as `code: name`. Names and settings only, never a key.
pub fn review(rows: &[KeyRow], fernet: &[FernetRow]) -> Result<String, String> {
    if let Err((e, name)) = check_crypto(rows) {
        return Err(format!("{}: {}", e.code(), name));
    }
    if let Err((e, name)) = check(rows, fernet) {
        return Err(format!("{}: {}", e.code(), name));
    }
    let mut table = String::from_utf8(describe_markdown(rows)).unwrap_or_default();
    table.push_str(&String::from_utf8(describe_rows(fernet)).unwrap_or_default());
    Ok(table)
}
