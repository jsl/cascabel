//! `shed init`: write the four-field `Shed.toml` for one simple Bazel Rattle library.
//!
//! Inference reads only literal metadata (`MODULE.bazel`, `BUILD.bazel`) with the same
//! token-level parsers used by the compact loader. No Starlark, shell or network is used.
//! The generated text is validated by the normal loader before the file is created, and
//! the file is created with `create_new`, so an existing file or symlink is never replaced.
use super::compact::{present, regular, simple_library};
use super::*;
use std::io::Write;

const MAX_DIRS: usize = 10_000;

#[derive(Debug, Clone, Default)]
pub struct InitOptions {
    /// Repository root that receives `Shed.toml`.
    pub dir: PathBuf,
    /// Full `publisher/name` identity.
    pub id: Option<String>,
    /// Publisher only. The name comes from the literal `module(name = ...)`.
    pub publisher: Option<String>,
    pub license: Option<String>,
    /// Package directory relative to `dir`. Discovered when unset.
    pub package_dir: Option<String>,
    /// Exact version, required only when `MODULE.bazel` has no literal version.
    pub version: Option<String>,
}

#[derive(Debug, Clone)]
pub struct InitReport {
    pub manifest_path: PathBuf,
    pub content: String,
    pub workspace: LoadedWorkspace,
}

fn refuse(message: impl Into<String>) -> ShedError {
    ShedError::Refused {
        command: "init",
        message: message.into(),
    }
}

pub fn init_manifest(opts: &InitOptions) -> Result<InitReport, ShedError> {
    let io = |p: &Path, e: std::io::Error| ShedError::Io {
        path: p.display().to_string(),
        message: e.to_string(),
    };
    for prefix in opts.dir.ancestors().filter(|p| !p.as_os_str().is_empty()) {
        if fs::symlink_metadata(prefix)
            .map_err(|e| io(prefix, e))?
            .is_symlink()
        {
            return Err(refuse("repository path contains a symlink (symlinks are not followed)"));
        }
    }
    if !fs::symlink_metadata(&opts.dir)
        .map_err(|e| io(&opts.dir, e))?
        .is_dir()
    {
        return Err(refuse(format!(
            "'{}' is not a directory (symlinks are not followed)",
            opts.dir.display()
        )));
    }
    let root = fs::canonicalize(&opts.dir).map_err(|e| io(&opts.dir, e))?;
    let target_file = root.join("Shed.toml");
    if present(&target_file)? {
        return Err(refuse(format!(
            "'{}' already exists; shed init never overwrites files",
            target_file.display()
        )));
    }

    let license = match opts.license.as_deref().map(str::trim) {
        Some(l) if !l.is_empty() && !l.chars().any(char::is_control) => l.to_owned(),
        Some(_) => {
            return Err(refuse(
                "--license must be a non-empty single-line SPDX expression",
            ))
        }
        None => {
            return Err(refuse(
                "--license <SPDX> is required; Shed never guesses a license",
            ))
        }
    };

    let module = module_metadata(&regular(&root.join("MODULE.bazel"))?)?;

    let id = match (&opts.id, &opts.publisher) {
        (Some(_), Some(_)) => return Err(refuse("pass either --id or --publisher, not both")),
        (Some(id), None) => id.clone(),
        (None, Some(publisher)) => {
            let name = module.name.as_deref().ok_or_else(|| {
                refuse("MODULE.bazel has no literal module(name = ...); pass --id <publisher/name>")
            })?;
            format!("{publisher}/{name}")
        }
        (None, None) => {
            return Err(refuse(
                "an explicit identity is required: pass --id <publisher/name> or --publisher <publisher>",
            ))
        }
    };
    let id_source = if opts.id.is_some() {
        "--id"
    } else {
        "--publisher + module(name)"
    };
    validate_package_id(&id, id_source)?;

    let version = match (module.version.as_deref(), opts.version.as_deref()) {
        (Some(m), Some(v)) if m != v => {
            return Err(refuse(format!(
                "--version {v} conflicts with module(version = \"{m}\") in MODULE.bazel"
            )))
        }
        (Some(v), _) | (None, Some(v)) => v.to_owned(),
        (None, None) => return Err(refuse(
            "MODULE.bazel has no literal module(version = ...); pass --version <MAJOR.MINOR.PATCH>",
        )),
    };
    Version::parse(&version, "--version")?;

    let package_dir = match &opts.package_dir {
        Some(raw) => {
            let segs = normalize_relative_path(
                &[],
                raw,
                "--package-dir",
                "package_dir",
                "workspace",
                true,
            )?;
            let mut dir = root.clone();
            for seg in &segs {
                dir.push(seg);
                if !fs::symlink_metadata(&dir)
                    .map_err(|e| io(&dir, e))?
                    .is_dir()
                {
                    return Err(refuse("expected a package directory without symlinks"));
                }
            }
            segments_to_posix(&segs)
        }
        None => discover_package(&root)?,
    };
    let package_dir = if package_dir == "." {
        String::new()
    } else {
        package_dir
    };
    let build_rel = if package_dir.is_empty() {
        "BUILD.bazel".to_owned()
    } else {
        format!("{package_dir}/BUILD.bazel")
    };
    // `regular` refuses a symlinked BUILD.bazel; `expand` below checks each directory.
    let build = regular(&root.join(&build_rel)).map_err(|err| match err {
        ShedError::Io { .. } => refuse(format!("cannot read {build_rel}: {err}")),
        other => other,
    })?;
    let (crate_name, _) = simple_library(&build).ok_or_else(|| {
        refuse(format!(
            "{build_rel} is not one literal rattle_library with at most @rattle//library/std; \
             use the full schema = 1 manifest"
        ))
    })?;

    let quote = |s: &str| toml::Value::String(s.to_owned()).to_string();
    let content = format!(
        "[package]\nid = {}\nversion = {}\nlicense = {}\nbazel_target = {}\n",
        quote(&id),
        quote(&version),
        quote(&license),
        quote(&format!("//{package_dir}:{crate_name}")),
    );

    // Same validation as `shed plan`, before anything is written.
    let workspace = load_workspace_content(root.clone(), "Shed.toml", &content, false)?;

    let mut file = fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(&target_file)
        .map_err(|e| match e.kind() {
            std::io::ErrorKind::AlreadyExists => refuse(format!(
                "'{}' already exists; shed init never overwrites files",
                target_file.display()
            )),
            _ => io(&target_file, e),
        })?;
    file.write_all(content.as_bytes())
        .and_then(|()| file.sync_all())
        .map_err(|e| io(&target_file, e))?;
    Ok(InitReport {
        manifest_path: target_file,
        content,
        workspace,
    })
}

#[derive(Debug, Default)]
struct ModuleMetadata {
    name: Option<String>,
    version: Option<String>,
}

/// Read `name` and `version` from the single top-level `module(...)` call. Non-literal
/// values or repeated calls are refused rather than guessed.
fn module_metadata(content: &str) -> Result<ModuleMetadata, ShedError> {
    let bad = |m: &str| refuse(format!("MODULE.bazel: {m}"));
    let bytes = content.as_bytes();
    let mut i = 0usize;
    let mut found: Option<ModuleMetadata> = None;
    while i < bytes.len() {
        skip_ws_and_comments(bytes, &mut i);
        if i >= bytes.len() {
            break;
        }
        if bytes[i] == b'"' || bytes[i] == b'\'' {
            parse_starlark_string(bytes, &mut i).map_err(|m| bad(&m))?;
            continue;
        }
        if !is_ident_start(bytes[i]) {
            i += 1;
            continue;
        }
        let start = i;
        while i < bytes.len() && is_ident_continue(bytes[i]) {
            i += 1;
        }
        if &content[start..i] != "module" {
            continue;
        }
        skip_ws_and_comments(bytes, &mut i);
        if bytes.get(i) != Some(&b'(') {
            continue;
        }
        i += 1;
        if found.is_some() {
            return Err(bad("more than one module(...) call"));
        }
        let mut meta = ModuleMetadata::default();
        loop {
            skip_ws_and_comments(bytes, &mut i);
            match bytes.get(i) {
                None => return Err(bad("unterminated module(...) call")),
                Some(b')') => {
                    i += 1;
                    break;
                }
                Some(b',') => {
                    i += 1;
                    continue;
                }
                _ => {}
            }
            let key_start = i;
            while i < bytes.len() && is_ident_continue(bytes[i]) {
                i += 1;
            }
            let key = &content[key_start..i];
            skip_ws_and_comments(bytes, &mut i);
            if matches!(key, "name" | "version") && bytes.get(i) == Some(&b'=') {
                i += 1;
                skip_ws_and_comments(bytes, &mut i);
                let literal = matches!(bytes.get(i), Some(b'"' | b'\''));
                let value = if literal {
                    Some(parse_starlark_string(bytes, &mut i).map_err(|m| bad(&m))?)
                } else {
                    None
                };
                skip_ws_and_comments(bytes, &mut i);
                if !matches!(bytes.get(i), Some(b',' | b')')) || value.is_none() {
                    return Err(bad(&format!(
                        "module({key} = ...) must be a plain string literal"
                    )));
                }
                let slot = if key == "name" {
                    &mut meta.name
                } else {
                    &mut meta.version
                };
                if slot.replace(value.unwrap_or_default()).is_some() {
                    return Err(bad(&format!("module({key} = ...) is repeated")));
                }
                continue;
            }
            // Any other argument is skipped without being interpreted.
            skip_balanced_arg_tail(bytes, &mut i, "MODULE.bazel")?;
        }
        found = Some(meta);
    }
    Ok(found.unwrap_or_default())
}

/// Find the one `BUILD.bazel` that mentions `rattle_library`. Symlinks, hidden directories
/// and Bazel output links are skipped; several candidates require `--package-dir`.
fn discover_package(root: &Path) -> Result<String, ShedError> {
    let mut stack = vec![(root.to_path_buf(), String::new())];
    let mut found = Vec::new();
    let mut visited = 0usize;
    while let Some((dir, rel)) = stack.pop() {
        visited += 1;
        if visited > MAX_DIRS {
            return Err(refuse(format!(
                "more than {MAX_DIRS} directories to search; pass --package-dir"
            )));
        }
        let entries = fs::read_dir(&dir).map_err(|e| ShedError::Io {
            path: dir.display().to_string(),
            message: e.to_string(),
        })?;
        let mut children = Vec::new();
        for entry in entries {
            let entry = entry.map_err(|e| ShedError::Io {
                path: dir.display().to_string(),
                message: e.to_string(),
            })?;
            let Ok(name) = entry.file_name().into_string() else {
                continue;
            };
            // `file_type` does not follow symlinks.
            let kind = entry.file_type().map_err(|e| ShedError::Io {
                path: entry.path().display().to_string(),
                message: e.to_string(),
            })?;
            if kind.is_dir() && !name.starts_with('.') && !name.starts_with("bazel-") {
                let child = if rel.is_empty() {
                    name.clone()
                } else {
                    format!("{rel}/{name}")
                };
                children.push((entry.path(), child));
            } else if kind.is_file() && name == "BUILD.bazel" {
                let text = regular(&entry.path())?;
                if text.contains("rattle_library") {
                    found.push(if rel.is_empty() {
                        ".".to_owned()
                    } else {
                        rel.clone()
                    });
                }
            }
        }
        children.sort();
        stack.extend(children.into_iter().rev());
    }
    found.sort();
    match found.len() {
        1 => Ok(found.remove(0)),
        0 => Err(refuse(
            "no BUILD.bazel with a rattle_library was found; pass --package-dir or use the full schema",
        )),
        _ => Err(refuse(format!(
            "several BUILD.bazel files declare rattle_library ({}); pass --package-dir <dir>",
            found.join(", ")
        ))),
    }
}
