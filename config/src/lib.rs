//! cascabel_config: configuration as a declaration (docs/access-control.md §6).
//!
//! An app declares every setting once, with its type, default, and whether it is a secret.
//! `load` reads all of them into an immutable `Config` and reports *every* missing or invalid
//! setting at once; `load_env` prints that list (names and reasons, never values) and exits 1
//! before the server binds. Values are read back through typed keys, never by a string.
//!
//! A secret has no default (the method takes none), is always required, is given as hex, and
//! becomes a `cascabel_authz::Secret`, which has no `Debug`, `Display`, `Clone` or accessor.
//!
//! Rust dialect: it reads the environment. It has no contracts and is tested, not proved.

use cascabel_authz::{hex_decode, Secret};

/// The type of one setting.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Kind {
    /// Printable ASCII (0x20 to 0x7e), 1 to `max_len` bytes.
    Text { max_len: usize },
    /// A decimal integer in `min..=max`.
    Int { min: i64, max: i64 },
    /// `true`/`false`/`1`/`0`.
    Flag,
    /// Lowercase hex of at least `min_bytes` bytes. Always required; never has a default.
    Secret { min_bytes: usize },
    /// Comma-separated host allow-list entries (`host` or `host:port`, normalized to lowercase ASCII).
    Hosts,
}

/// One declared setting: what the reviewer reads in `ConfigDecl::table`.
#[derive(Clone, Debug)]
pub struct Setting {
    pub name: &'static str,
    pub kind: Kind,
    /// The default as it would be written in the environment; `None` means required.
    pub default: Option<String>,
    pub help: &'static str,
}

impl Setting {
    pub fn required(&self) -> bool {
        self.default.is_none()
    }
}

/// Handles: a value is read back through the handle its declaration returned.
#[derive(Clone, Copy, Debug)]
pub struct TextKey {
    index: usize,
    name: &'static str,
}
#[derive(Clone, Copy, Debug)]
pub struct IntKey {
    index: usize,
    name: &'static str,
}
#[derive(Clone, Copy, Debug)]
pub struct FlagKey {
    index: usize,
    name: &'static str,
}
#[derive(Clone, Copy, Debug)]
pub struct SecretKey {
    index: usize,
    name: &'static str,
}
#[derive(Clone, Copy, Debug)]
pub struct HostsKey {
    index: usize,
    name: &'static str,
}

/// Every setting the app reads, declared once.
pub struct ConfigDecl {
    settings: Vec<Setting>,
}

/// One problem found by `load`: the setting's name and the reason, never its value.
#[derive(Clone, Debug, PartialEq)]
pub struct ConfigIssue {
    pub name: String,
    pub reason: String,
}

enum Value {
    Text(String),
    Int(i64),
    Flag(bool),
    Secret,
    Hosts(Vec<String>),
}

/// The loaded configuration. Immutable but for `take_secret`, which moves each secret out once.
pub struct Config {
    names: Vec<&'static str>,
    values: Vec<Value>,
    secrets: Vec<Option<Secret>>,
}

impl ConfigDecl {
    pub fn new() -> ConfigDecl {
        ConfigDecl { settings: Vec::new() }
    }

    fn add(&mut self, name: &'static str, kind: Kind, default: Option<String>, help: &'static str) -> usize {
        self.settings.push(Setting { name, kind, default, help });
        self.settings.len() - 1
    }

    pub fn text(&mut self, name: &'static str, default: Option<&str>, max_len: usize, help: &'static str) -> TextKey {
        let index = self.add(name, Kind::Text { max_len }, default.map(|d| d.to_string()), help);
        TextKey { index, name }
    }

    pub fn int(&mut self, name: &'static str, min: i64, max: i64, default: Option<i64>, help: &'static str) -> IntKey {
        let index = self.add(name, Kind::Int { min, max }, default.map(|d| d.to_string()), help);
        IntKey { index, name }
    }

    pub fn flag(&mut self, name: &'static str, default: bool, help: &'static str) -> FlagKey {
        let text = if default { "true".to_string() } else { "false".to_string() };
        let index = self.add(name, Kind::Flag, Some(text), help);
        FlagKey { index, name }
    }

    /// A secret: required, no default, hex of at least `min_bytes` bytes.
    pub fn secret(&mut self, name: &'static str, min_bytes: usize, help: &'static str) -> SecretKey {
        let index = self.add(name, Kind::Secret { min_bytes }, None, help);
        SecretKey { index, name }
    }

    /// A comma-separated list of allowed HTTP `Host` entries (`host` or `host:port`).
    /// Each entry is validated and normalized to lowercase ASCII; `None` makes the setting required.
    pub fn hosts(&mut self, name: &'static str, default: Option<&str>, help: &'static str) -> HostsKey {
        let index = self.add(name, Kind::Hosts, default.map(|d| d.to_string()), help);
        HostsKey { index, name }
    }

    pub fn settings(&self) -> &[Setting] {
        &self.settings
    }

    /// The declaration as a Markdown table, for review. Defaults of secrets do not exist.
    pub fn table(&self) -> String {
        let mut out = String::from("| setting | type | default | required | help |\n|---|---|---|---|---|\n");
        for s in self.settings.iter() {
            let kind = match s.kind {
                Kind::Text { max_len } => format!("text, at most {} bytes", max_len),
                Kind::Int { min, max } => format!("integer {}..={}", min, max),
                Kind::Flag => "flag".to_string(),
                Kind::Secret { min_bytes } => format!("**secret**, hex, at least {} bytes", min_bytes),
                Kind::Hosts => "comma-separated hosts (`host` or `host:port`)".to_string(),
            };
            let default = match &s.default {
                Some(d) => format!("`{}`", d),
                None => "none".to_string(),
            };
            out.push_str(&format!("| `{}` | {} | {} | {} | {} |\n", s.name, kind, default, if s.required() { "yes" } else { "no" }, s.help));
        }
        out
    }

    /// Reads every setting through `lookup` (the environment, or a test's table). `Err` lists
    /// every problem: duplicate declarations, missing required settings, invalid values.
    pub fn load(&self, lookup: &dyn Fn(&str) -> Option<String>) -> Result<Config, Vec<ConfigIssue>> {
        let mut issues = Vec::new();
        let mut names = Vec::new();
        let mut values = Vec::new();
        let mut secrets = Vec::new();
        for (i, s) in self.settings.iter().enumerate() {
            let issue = |reason: &str| ConfigIssue { name: s.name.to_string(), reason: reason.to_string() };
            if self.settings[..i].iter().any(|t| t.name == s.name) {
                issues.push(issue("declared twice"));
            }
            if s.name.is_empty() || !s.name.bytes().all(|b| b.is_ascii_uppercase() || b.is_ascii_digit() || b == b'_') {
                issues.push(issue("a setting's name is upper-case letters, digits and _"));
            }
            names.push(s.name);
            let given = lookup(s.name);
            let raw = match (&given, &s.default) {
                (Some(v), _) => Some(v.clone()),
                (None, Some(d)) => Some(d.clone()),
                (None, None) => None,
            };
            let raw = match raw {
                Some(r) => r,
                None => {
                    issues.push(issue(if let Kind::Secret { .. } = s.kind { "required secret is not set" } else { "required setting is not set" }));
                    values.push(Value::Secret);
                    secrets.push(None);
                    continue;
                }
            };
            match s.kind {
                Kind::Text { max_len } => {
                    if raw.is_empty() || raw.len() > max_len || !raw.bytes().all(|b| (32..127).contains(&b)) {
                        issues.push(issue(&format!("must be 1 to {} printable ASCII bytes", max_len)));
                    }
                    values.push(Value::Text(raw));
                    secrets.push(None);
                }
                Kind::Int { min, max } => {
                    match parse_int(&raw) {
                        Some(n) if n >= min && n <= max => values.push(Value::Int(n)),
                        Some(_) => {
                            issues.push(issue(&format!("must be in {}..={}", min, max)));
                            values.push(Value::Int(min));
                        }
                        None => {
                            issues.push(issue("is not a decimal integer"));
                            values.push(Value::Int(min));
                        }
                    }
                    secrets.push(None);
                }
                Kind::Flag => {
                    match raw.as_str() {
                        "1" | "true" => values.push(Value::Flag(true)),
                        "0" | "false" => values.push(Value::Flag(false)),
                        _ => {
                            issues.push(issue("must be true, false, 1 or 0"));
                            values.push(Value::Flag(false));
                        }
                    }
                    secrets.push(None);
                }
                Kind::Secret { min_bytes } => {
                    match hex_decode(raw.as_bytes()) {
                        Some(bytes) if bytes.len() >= min_bytes => secrets.push(Some(Secret::new(bytes))),
                        Some(_) => {
                            issues.push(issue(&format!("must be at least {} bytes ({} hex digits)", min_bytes, 2 * min_bytes)));
                            secrets.push(None);
                        }
                        None => {
                            issues.push(issue("must be lowercase hex"));
                            secrets.push(None);
                        }
                    }
                    values.push(Value::Secret);
                }
                Kind::Hosts => {
                    match parse_host_list(&raw) {
                        Ok(hosts) => values.push(Value::Hosts(hosts)),
                        Err(reason) => {
                            issues.push(issue(reason));
                            values.push(Value::Hosts(Vec::new()));
                        }
                    }
                    secrets.push(None);
                }
            }
        }
        if issues.is_empty() {
            Ok(Config { names, values, secrets })
        } else {
            Err(issues)
        }
    }

    /// `load` from the process environment. On any problem, prints every one (name and
    /// reason; never a value) to standard error with `app`'s name, and exits 1.
    pub fn load_env(&self, app: &str) -> Config {
        match self.load(&|name: &str| std::env::var(name).ok()) {
            Ok(config) => config,
            Err(issues) => {
                eprintln!("{}: configuration refused, {} problem(s); not starting:", app, issues.len());
                for i in issues.iter() {
                    eprintln!("  {}: {}", i.name, i.reason);
                }
                std::process::exit(1);
            }
        }
    }
}

fn parse_int(text: &str) -> Option<i64> {
    let (negative, digits) = match text.strip_prefix('-') {
        Some(rest) => (true, rest),
        None => (false, text),
    };
    if digits.is_empty() || digits.len() > 18 || !digits.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    let mut n: i64 = 0;
    for b in digits.bytes() {
        n = n * 10 + (b - b'0') as i64;
    }
    Some(if negative { -n } else { n })
}

/// Parses and normalizes a comma-separated list of allowed `Host` values (`host` or `host:port`).
///
/// Trims ASCII spaces around commas, normalizes hostnames (and bracketed IPv6 literals) to
/// lowercase ASCII, and refuses empty lists, empty entries, schemes, paths, query/fragment
/// markers, userinfo, internal whitespace, wildcards, invalid ports, and control bytes.
pub fn parse_host_list(raw: &str) -> Result<Vec<String>, &'static str> {
    if raw.trim_matches(' ').is_empty() {
        return Err("must be a non-empty comma-separated list of hosts");
    }
    let mut out = Vec::new();
    for part in raw.split(',') {
        let entry = part.trim_matches(' ');
        if entry.is_empty() {
            return Err("contains an empty host entry");
        }
        out.push(parse_host_entry(entry)?);
    }
    Ok(out)
}

fn parse_host_entry(entry: &str) -> Result<String, &'static str> {
    for &b in entry.as_bytes() {
        if b <= 32 || b >= 127 {
            return Err("contains control bytes, whitespace, or non-ASCII characters");
        }
        if b == b'/' || b == b'\\' || b == b'?' || b == b'#' || b == b'@' || b == b'*' {
            return Err("host entry must not contain scheme, path, query, fragment, userinfo, or wildcard");
        }
    }
    if entry.starts_with('[') {
        let close = match entry.find(']') {
            Some(c) => c,
            None => return Err("invalid bracketed IPv6 host"),
        };
        let inner = &entry[1..close];
        if inner.is_empty()
            || !inner.contains(':')
            || !inner.as_bytes().iter().all(|&b| b.is_ascii_hexdigit() || b == b':' || b == b'.')
        {
            return Err("invalid bracketed IPv6 host");
        }
        let host = entry[..=close].to_ascii_lowercase();
        let rest = &entry[close + 1..];
        if rest.is_empty() {
            return Ok(host);
        }
        let port_str = match rest.strip_prefix(':') {
            Some(p) => p,
            None => return Err("invalid trailing characters after bracketed IPv6 host"),
        };
        let port = parse_host_port(port_str)?;
        return Ok(format!("{}:{}", host, port));
    }
    if entry.contains('[') || entry.contains(']') {
        return Err("unexpected bracket in host entry");
    }
    match entry.find(':') {
        Some(colon) => {
            let host_part = &entry[..colon];
            let port_str = &entry[colon + 1..];
            if port_str.contains(':') {
                return Err("invalid host:port syntax (use brackets for IPv6)");
            }
            if !is_valid_hostname(host_part) {
                return Err("invalid hostname");
            }
            let port = parse_host_port(port_str)?;
            Ok(format!("{}:{}", host_part.to_ascii_lowercase(), port))
        }
        None => {
            if !is_valid_hostname(entry) {
                return Err("invalid hostname");
            }
            Ok(entry.to_ascii_lowercase())
        }
    }
}

fn is_valid_hostname(s: &str) -> bool {
    !s.is_empty()
        && !s.starts_with('.')
        && !s.ends_with('.')
        && !s.contains("..")
        && s.as_bytes().iter().all(|&b| b.is_ascii_alphanumeric() || b == b'.' || b == b'-' || b == b'_')
}

fn parse_host_port(s: &str) -> Result<u16, &'static str> {
    if s.is_empty() || s.len() > 5 || !s.as_bytes().iter().all(|b| b.is_ascii_digit()) {
        return Err("contains an invalid port (must be 1..=65535)");
    }
    match s.parse::<u16>() {
        Ok(p) if p >= 1 => Ok(p),
        _ => Err("contains an invalid port (must be 1..=65535)"),
    }
}

impl Config {
    fn check(&self, index: usize, name: &str) {
        if self.names.get(index).copied() != Some(name) {
            panic!("configuration key {} belongs to another declaration", name);
        }
    }

    pub fn text(&self, key: TextKey) -> &str {
        self.check(key.index, key.name);
        match &self.values[key.index] {
            Value::Text(t) => t.as_str(),
            _ => panic!("configuration key {} is not text", key.name),
        }
    }

    pub fn int(&self, key: IntKey) -> i64 {
        self.check(key.index, key.name);
        match &self.values[key.index] {
            Value::Int(n) => *n,
            _ => panic!("configuration key {} is not an integer", key.name),
        }
    }

    pub fn flag(&self, key: FlagKey) -> bool {
        self.check(key.index, key.name);
        match &self.values[key.index] {
            Value::Flag(b) => *b,
            _ => panic!("configuration key {} is not a flag", key.name),
        }
    }

    /// Moves the secret out, to the one function that consumes it. A second take panics.
    pub fn take_secret(&mut self, key: SecretKey) -> Secret {
        self.check(key.index, key.name);
        match self.secrets[key.index].take() {
            Some(s) => s,
            None => panic!("secret {} was already taken", key.name),
        }
    }

    /// Returns the validated, lowercase-normalized allowed-host entries.
    pub fn hosts(&self, key: HostsKey) -> &[String] {
        self.check(key.index, key.name);
        match &self.values[key.index] {
            Value::Hosts(h) => h.as_slice(),
            _ => panic!("configuration key {} is not a host list", key.name),
        }
    }

    /// Returns `&str` slices of the validated allowed-host entries (for `SecureBuilder::allowed_hosts`).
    pub fn host_strs(&self, key: HostsKey) -> Vec<&str> {
        self.hosts(key).iter().map(|s| s.as_str()).collect()
    }
}
