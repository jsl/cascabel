//! Expand standalone candidate manifests. No Starlark or shell is executed.
use super::*;
use toml::Value;

const DEFAULT_RATTLE: &str = "3237c1496bb7566637d2bacf51c67d8c984d4e56";

pub(super) fn unsupported(reason: &str) -> ShedError {
    ShedError::InvalidFieldValue {
        path: "Shed.toml".into(),
        section: "package".into(),
        field: "bazel_target".into(),
        message: format!("{reason}. Use the full schema = 1 manifest for other layouts"),
    }
}

pub(super) fn regular(path: &Path) -> Result<String, ShedError> {
    let io = |e: std::io::Error| ShedError::Io {
        path: path.display().to_string(),
        message: e.to_string(),
    };
    if !fs::symlink_metadata(path).map_err(io)?.is_file() {
        return Err(unsupported("Expected a regular metadata file"));
    }
    fs::read_to_string(path).map_err(io)
}

pub(super) fn present(path: &Path) -> Result<bool, ShedError> {
    match fs::symlink_metadata(path) {
        Ok(_) => Ok(true),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(false),
        Err(e) => Err(ShedError::Io {
            path: path.display().to_string(),
            message: e.to_string(),
        }),
    }
}

fn directory(path: &Path) -> Result<(), ShedError> {
    if !fs::symlink_metadata(path).is_ok_and(|m| m.is_dir()) {
        return Err(unsupported("Missing or symlinked package directory"));
    }
    Ok(())
}

fn compiler(root: &Path) -> Result<String, ShedError> {
    let module = regular(&root.join("MODULE.bazel"))?;
    let mut pin = module_pin(&module, "MODULE.bazel", true)?;
    let tools = root.join("toolchain");
    if present(&tools)? {
        directory(&tools)?;
        let file = tools.join("pin.env");
        if present(&file)? {
            let body = regular(&file)?;
            let mut pins = body
                .lines()
                .filter_map(|s| s.trim().strip_prefix("RATTLE_REV="));
            let rev = pins
                .next()
                .ok_or_else(|| unsupported("Expected RATTLE_REV in toolchain/pin.env"))?;
            if !is_valid_commit_sha(rev)
                || pins.next().is_some()
                || pin.as_deref().is_some_and(|v| v != rev)
            {
                return Err(unsupported("Invalid or conflicting Rattle revisions"));
            }
            pin = Some(rev.into());
        }
    }
    Ok(pin.unwrap_or_else(|| DEFAULT_RATTLE.into()))
}

// Recognize a single literal library and optional test rule. Refuse macros,
// computed attributes and unknown dependencies instead of guessing the graph.
fn uses_std(build: &str, name: &str) -> Option<bool> {
    simple_library(build).and_then(|(found, std)| (found == name).then_some(std))
}

/// Name of the single literal `rattle_library` and whether it uses the standard library.
pub(super) fn simple_library(build: &str) -> Option<(String, bool)> {
    let mut tokens = Vec::new();
    let mut i = 0;
    let bytes = build.as_bytes();
    loop {
        skip_ws_and_comments(bytes, &mut i);
        let Some(&b) = bytes.get(i) else { break };
        let start = i;
        if is_ident_start(b) {
            i += 1;
            while i < bytes.len() && is_ident_continue(bytes[i]) {
                i += 1;
            }
        } else if b == b'"' || b == b'\'' {
            i += 1;
            while *bytes.get(i)? != b {
                if matches!(bytes[i], b'\\' | b'\n' | b'"' | b'\'') {
                    return None;
                }
                i += 1;
            }
            tokens.push(format!("\"{}\"", &build[start + 1..i]));
            i += 1;
            continue;
        } else if b"()[]=,".contains(&b) {
            i += 1;
        } else {
            return None;
        }
        tokens.push(build[start..i].to_string());
    }
    let mut t = tokens.iter().map(String::as_str).peekable();
    let load_test = match (
        t.next()?,
        t.next()?,
        t.next()?,
        t.next()?,
        t.next()?,
        t.next()?,
    ) {
        ("load", "(", "\"@rattle//bazel:rules.bzl\"", ",", "\"rattle_library\"", ")") => false,
        ("load", "(", "\"@rattle//bazel:rules.bzl\"", ",", "\"rattle_library\"", ",")
            if t.next()? == "\"rattle_test\"" && t.next()? == ")" =>
        {
            true
        }
        _ => return None,
    };
    if t.next()? != "rattle_library" || t.next()? != "(" {
        return None;
    }
    let mut seen = BTreeSet::new();
    let mut std = false;
    let mut name = String::new();
    while t.peek() != Some(&")") {
        let key = t.next()?;
        if !seen.insert(key) || t.next()? != "=" {
            return None;
        }
        match key {
            "name" => {
                let v = t.next()?;
                name = v.strip_prefix('"')?.strip_suffix('"')?.to_owned();
            }
            "deps" | "visibility" => {
                if t.next()? != "[" {
                    return None;
                }
                if t.peek() != Some(&"]") {
                    let v = t.next()?;
                    match (key, v) {
                        ("deps", "\"@rattle//library/std\"") => std = true,
                        ("visibility", "\"//visibility:public\"") => (),
                        _ => return None,
                    }
                    t.next_if_eq(&",");
                }
                if t.next()? != "]" {
                    return None;
                }
            }
            _ => return None,
        }
        if t.next_if_eq(&",").is_none() && t.peek() != Some(&")") {
            return None;
        }
    }
    t.next()?;
    if !seen.contains("name") {
        return None;
    }
    if load_test && t.peek() == Some(&"rattle_test") {
        t.next()?;
        if t.next()? != "(" {
            return None;
        }
        while t.peek() != Some(&")") {
            if !matches!(t.next()?, "name" | "size" | "crate")
                || t.next()? != "="
                || !t.next()?.starts_with('"')
            {
                return None;
            }
            if t.next_if_eq(&",").is_none() && t.peek() != Some(&")") {
                return None;
            }
        }
        t.next()?;
    }
    t.next().is_none().then_some((name, std))
}

pub(super) fn expand(
    table: &mut toml::Table,
    root: &Path,
    on_disk: bool,
) -> Result<Vec<String>, ShedError> {
    let file = "Shed.toml";
    if on_disk && !fs::symlink_metadata(root.join(file)).is_ok_and(|m| m.is_file()) {
        return Err(unsupported("Expected a regular Shed.toml"));
    }
    reject_unknown_keys(table, &["package"], file, "root")?;
    let mut pkg = require_table(table, "package", file, "root")?.clone();
    reject_unknown_keys(
        &pkg,
        &["id", "version", "license", "bazel_target"],
        file,
        "package",
    )?;
    let target = require_str(&pkg, "bazel_target", file, "package")?;
    let (path, name) = target
        .strip_prefix("//")
        .and_then(|s| s.split_once(':'))
        .ok_or_else(|| unsupported("Expected //dir:crate"))?;
    validate_crate_name(name, file)?;
    validate_bazel_target(target, name, file)?;
    let mut dir = root.to_owned();
    let mut segments = vec![];
    if !path.is_empty() {
        for segment in path.split('/') {
            dir.push(segment);
            directory(&dir)?;
            segments.push(segment.to_owned());
        }
        if present(&dir.join(file))? {
            return Err(unsupported("Conflicting member manifest"));
        }
    }
    directory(&dir.join("src"))?;
    if !fs::symlink_metadata(dir.join("src/lib.rt")).is_ok_and(|m| m.is_file()) {
        return Err(unsupported("Expected src/lib.rt"));
    }
    let std = uses_std(&regular(&dir.join("BUILD.bazel"))?, name).ok_or_else(|| {
        unsupported("Expected one literal rattle_library with at most the standard library")
    })?;
    let name = name.to_owned();
    pkg.insert("crate_name".into(), name.into());
    pkg.insert("kind".into(), "pure-rattle".into());
    pkg.insert("source_root".into(), "src/lib.rt".into());
    pkg.insert("rattle_std".into(), std.into());
    pkg.insert("exclude".into(), Value::Array(vec!["tests".into()]));
    let bazel = regular(&root.join(".bazelversion"))?;
    let rev = compiler(root)?;
    *table = toml::toml! {
        schema = 1
        [toolchain]
        rattle_commit = (rev)
        bazel_version = (bazel.trim())
        bazelversion_file = ".bazelversion"
        [policy]
        require_contract_locks = true
        allowed_kinds = ["pure-rattle"]
        [contracts]
        status = "candidate-unreviewed"
    };
    table.insert("package".into(), Value::Table(pkg));
    Ok(segments)
}
