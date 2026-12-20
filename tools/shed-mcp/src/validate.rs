//! Strict input validation & untrusted content sanitization.
//!
//! Rejects filesystem path syntax, URLs, shell metacharacters, control chars,
//! and oversized inputs with explicit structured validation errors (`invalid_input`).

pub const MAX_INPUT_LEN: usize = 128;
pub const MAX_SEARCH_LIMIT: usize = 25;
pub const DEFAULT_SEARCH_LIMIT: usize = 20;

const SHELL_METACHARS: &[char] = &[
    ';', '|', '&', '$', '`', '(', ')', '{', '}', '<', '>', '!', '*', '?', '[', ']', '\'', '"',
];

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ValidationError {
    pub field: &'static str,
    pub message: String,
}

impl ValidationError {
    pub fn new(field: &'static str, message: impl Into<String>) -> Self {
        Self {
            field,
            message: message.into(),
        }
    }
}

fn check_common_injection(field: &'static str, value: &str) -> Result<(), ValidationError> {
    if value.chars().count() > MAX_INPUT_LEN {
        return Err(ValidationError::new(
            field,
            format!("value exceeds maximum length of {MAX_INPUT_LEN} characters"),
        ));
    }
    let lower = value.to_ascii_lowercase();
    if lower.contains("://")
        || lower.starts_with("file:")
        || lower.starts_with("http:")
        || lower.starts_with("https:")
    {
        return Err(ValidationError::new(
            field,
            "URL schemes are not permitted in catalog queries",
        ));
    }
    if value.contains("..") || value.contains('\\') || value.contains('~') {
        return Err(ValidationError::new(
            field,
            "filesystem path syntax is not permitted in catalog queries",
        ));
    }
    for ch in value.chars() {
        if is_control_or_bidi(ch) {
            return Err(ValidationError::new(
                field,
                "control or bidirectional override characters are not permitted",
            ));
        }
        if SHELL_METACHARS.contains(&ch) {
            return Err(ValidationError::new(
                field,
                "shell metacharacters are not permitted in catalog queries",
            ));
        }
    }
    Ok(())
}

/// Validates a catalog package ID (`publisher/name`).
/// Allows exactly one `/` separating two lowercase alphanumeric/underscore/hyphen segments.
pub fn validate_package_id(field: &'static str, raw: &str) -> Result<String, ValidationError> {
    let value = raw.trim();
    if value.is_empty() {
        return Err(ValidationError::new(field, "package_id must not be empty"));
    }
    if value.starts_with('/') || value.ends_with('/') {
        return Err(ValidationError::new(
            field,
            "filesystem path syntax is not permitted in package_id",
        ));
    }
    check_common_injection(field, value)?;
    let (ns, name) = match value.split_once('/') {
        Some(pair) => pair,
        None => {
            return Err(ValidationError::new(
                field,
                "package_id must match '<namespace>/<name>'",
            ))
        }
    };
    if name.contains('/') {
        return Err(ValidationError::new(
            field,
            "package_id must contain exactly one '/' (no path traversal)",
        ));
    }
    if ns.is_empty() || ns.len() > 32 || !is_ident_segment(ns) {
        return Err(ValidationError::new(
            field,
            "package_id namespace must be 1..=32 ASCII lowercase chars [a-z0-9_-] starting with alphanumeric",
        ));
    }
    if name.is_empty() || name.len() > 48 || !is_ident_segment(name) {
        return Err(ValidationError::new(
            field,
            "package_id name must be 1..=48 ASCII lowercase chars [a-z0-9_-] starting with alphanumeric",
        ));
    }
    Ok(value.to_string())
}

/// Validates a strict SemVer string (`MAJOR.MINOR.PATCH` with optional bounded prerelease/build).
pub fn validate_version(field: &'static str, raw: &str) -> Result<String, ValidationError> {
    let value = raw.trim();
    if value.is_empty() {
        return Err(ValidationError::new(field, "version must not be empty"));
    }
    if value.contains('/') {
        return Err(ValidationError::new(
            field,
            "filesystem path syntax is not permitted in version",
        ));
    }
    check_common_injection(field, value)?;
    let core = value.split(['-', '+']).next().unwrap_or(value);
    let parts: Vec<&str> = core.split('.').collect();
    if parts.len() != 3
        || parts
            .iter()
            .any(|p| p.is_empty() || !p.bytes().all(|b| b.is_ascii_digit()))
    {
        return Err(ValidationError::new(
            field,
            "version must be strict MAJOR.MINOR.PATCH (with optional -prerelease/+build)",
        ));
    }
    if !value
        .bytes()
        .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'-' | b'+'))
    {
        return Err(ValidationError::new(
            field,
            "version contains invalid characters",
        ));
    }
    Ok(value.to_string())
}

/// Validates an implementation identifier (e.g. `anthropics/rattle@3237c1496bb7` or `synth/rattle-alt-llvm@0.1.0-synth`).
pub fn validate_impl_id(field: &'static str, raw: &str) -> Result<String, ValidationError> {
    let value = raw.trim();
    if value.is_empty() {
        return Err(ValidationError::new(field, "impl_id must not be empty"));
    }
    if value.starts_with('/') || value.ends_with('/') {
        return Err(ValidationError::new(
            field,
            "filesystem path syntax is not permitted in impl_id",
        ));
    }
    check_common_injection(field, value)?;
    let slashes = value.bytes().filter(|&b| b == b'/').count();
    if slashes > 1 {
        return Err(ValidationError::new(
            field,
            "impl_id may contain at most one '/' separator",
        ));
    }
    if !value
        .bytes()
        .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'/' | b'@' | b'-' | b'_' | b'.' | b'+'))
    {
        return Err(ValidationError::new(
            field,
            "impl_id contains invalid characters",
        ));
    }
    Ok(value.to_string())
}

/// Validates a simple catalog token (capability, target_platform, export, cursor).
pub fn validate_token(field: &'static str, raw: &str) -> Result<String, ValidationError> {
    let value = raw.trim();
    if value.is_empty() {
        return Err(ValidationError::new(field, format!("{field} must not be empty")));
    }
    if value.contains('/') {
        return Err(ValidationError::new(
            field,
            "filesystem path syntax is not permitted",
        ));
    }
    check_common_injection(field, value)?;
    if !value
        .bytes()
        .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.'))
    {
        return Err(ValidationError::new(
            field,
            format!("{field} contains invalid characters"),
        ));
    }
    Ok(value.to_string())
}

/// Validates free-text search query (rejects filesystem paths, URLs, shell metachars,
/// control chars, length > 128, while allowing canonical single-slash `owner/name` package ID tokens).
pub fn validate_query(field: &'static str, raw: &str) -> Result<String, ValidationError> {
    let value = raw.trim();
    if value.is_empty() {
        return Ok(String::new());
    }
    check_common_injection(field, value)?;
    // Reject absolute paths, Windows drive prefixes (e.g. C:/foo), and multi-segment paths.
    let bytes = value.as_bytes();
    if value.starts_with('/')
        || value.ends_with('/')
        || (bytes.len() >= 3
            && bytes[0].is_ascii_alphabetic()
            && bytes[1] == b':'
            && bytes[2] == b'/')
    {
        return Err(ValidationError::new(
            field,
            "filesystem path syntax is not permitted in search query",
        ));
    }
    for token in value.split_whitespace() {
        let slash_count = token.bytes().filter(|&b| b == b'/').count();
        if slash_count > 1 {
            return Err(ValidationError::new(
                field,
                "filesystem path syntax is not permitted in search query",
            ));
        }
        if slash_count == 1 {
            let (ns, name) = token.split_once('/').unwrap();
            if ns.is_empty()
                || name.is_empty()
                || ns.len() > 32
                || name.len() > 48
                || !is_ident_segment(ns)
                || !is_ident_segment(name)
            {
                return Err(ValidationError::new(
                    field,
                    "filesystem path syntax is not permitted in search query",
                ));
            }
        }
    }
    Ok(value.to_string())
}

pub fn validate_limit(raw: Option<u32>) -> Result<usize, ValidationError> {
    match raw {
        None => Ok(DEFAULT_SEARCH_LIMIT),
        Some(0) => Err(ValidationError::new("limit", "limit must be at least 1")),
        Some(n) if n as usize > MAX_SEARCH_LIMIT => Err(ValidationError::new(
            "limit",
            format!("limit must be <= {MAX_SEARCH_LIMIT}"),
        )),
        Some(n) => Ok(n as usize),
    }
}

pub fn validate_cursor(raw: Option<&str>) -> Result<Option<String>, ValidationError> {
    match raw {
        None => Ok(None),
        Some(s) => {
            let value = s.trim();
            if value.is_empty() {
                return Ok(Some(String::new()));
            }
            if value.contains('/') {
                return Err(ValidationError::new(
                    "cursor",
                    "filesystem path syntax is not permitted",
                ));
            }
            check_common_injection("cursor", value)?;
            let rest = value
                .strip_prefix("v1:")
                .ok_or_else(|| ValidationError::new("cursor", "invalid pagination cursor"))?;
            let (hash, num_str) = rest
                .split_once(':')
                .ok_or_else(|| ValidationError::new("cursor", "invalid pagination cursor"))?;
            if hash.len() != 16
                || !hash
                    .bytes()
                    .all(|b| b.is_ascii_hexdigit() && !b.is_ascii_uppercase())
                || num_str.is_empty()
                || !num_str.bytes().all(|b| b.is_ascii_digit())
            {
                return Err(ValidationError::new("cursor", "invalid pagination cursor"));
            }
            let offset = num_str
                .parse::<usize>()
                .map_err(|_| ValidationError::new("cursor", "invalid pagination cursor"))?;
            Ok(Some(format!("v1:{hash}:{offset}")))
        }
    }
}

fn is_ident_segment(seg: &str) -> bool {
    let mut bytes = seg.bytes();
    match bytes.next() {
        Some(b) if b.is_ascii_lowercase() || b.is_ascii_digit() => {}
        _ => return false,
    }
    bytes.all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-' || b == b'_')
}

fn is_control_or_bidi(ch: char) -> bool {
    let code = ch as u32;
    code < 0x20
        || code == 0x7F
        || (0x80..=0x9F).contains(&code)
        || (0x202A..=0x202E).contains(&code)
        || (0x2066..=0x2069).contains(&code)
}

/// Sanitizes untrusted package prose for JSON output (strips control and bidi override chars,
/// preserving normal newlines and tabs in code snippets).
pub fn sanitize_text(s: &str, preserve_whitespace: bool) -> String {
    let mut out = String::with_capacity(s.len());
    for ch in s.chars() {
        if preserve_whitespace && matches!(ch, '\n' | '\r' | '\t') {
            out.push(ch);
            continue;
        }
        if is_control_or_bidi(ch) {
            continue;
        }
        out.push(ch);
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn accepts_valid_ids_and_versions() {
        assert_eq!(validate_package_id("package_id", "shed/csv").unwrap(), "shed/csv");
        assert_eq!(
            validate_package_id("package_id", "demo/mini-report").unwrap(),
            "demo/mini-report"
        );
        assert_eq!(validate_version("version", "0.1.0").unwrap(), "0.1.0");
        assert_eq!(
            validate_impl_id("impl_id", "synth/rattle-alt-llvm@0.1.0-synth").unwrap(),
            "synth/rattle-alt-llvm@0.1.0-synth"
        );
    }

    #[test]
    fn rejects_paths_urls_shell_and_long_inputs() {
        assert!(validate_package_id("package_id", "/etc/passwd").is_err());
        assert!(validate_package_id("package_id", "../Shed.toml").is_err());
        assert!(validate_package_id("package_id", "https://evil.example/pkg").is_err());
        assert!(validate_package_id("package_id", "file:///etc/passwd").is_err());
        assert!(validate_package_id("package_id", "shed/csv;rm").is_err());
        assert!(validate_package_id("package_id", "~/secret").is_err());
        assert!(validate_query("query", &"a".repeat(129)).is_err());
        assert_eq!(validate_query("query", "acme/ledger").unwrap(), "acme/ledger");
        assert_eq!(validate_query("query", "shed/csv").unwrap(), "shed/csv");
        assert_eq!(validate_query("query", "find shed/csv").unwrap(), "find shed/csv");
        assert!(validate_query("query", "/etc/passwd").is_err());
        assert!(validate_query("query", "/data/secret").is_err());
        assert!(validate_query("query", "../etc/passwd").is_err());
        assert!(validate_query("query", "a/b/c").is_err());
        assert!(validate_query("query", "C:/Windows/System32").is_err());
        assert!(validate_query("query", "file:///etc/passwd").is_err());
        assert!(validate_query("query", "shed/").is_err());
        assert!(validate_query("query", "UPPER/Bad").is_err());
        assert!(validate_limit(Some(26)).is_err());
        assert!(validate_limit(Some(0)).is_err());
        assert_eq!(
            validate_cursor(Some("v1:0123456789abcdef:10")).unwrap(),
            Some("v1:0123456789abcdef:10".to_string())
        );
        assert!(validate_cursor(Some("offset:10")).is_err());
        assert!(validate_cursor(Some("v1:0123456789ABCDEF:10")).is_err());
        assert!(validate_cursor(Some("v1:short:10")).is_err());
        assert!(validate_cursor(Some("off_10")).is_err());
        assert!(validate_cursor(Some("../secret")).is_err());
    }
}
