//! Collect distribution texts without interpreting the legal terms.
use super::{is_path_excluded, read_regular_no_symlink, PackageManifest, ShedError};
use std::collections::BTreeMap;
use std::fs;

#[derive(PartialEq)]
enum Kind {
    License,
    Attribution,
}

pub(crate) fn is_legal_file(name: &str) -> bool {
    !name.contains('/') && kind(name).is_some()
}

pub(crate) fn is_license_file(name: &str) -> bool {
    !name.contains('/') && kind(name) == Some(Kind::License)
}

// Recognize ordinary names and dual-license layouts. Don't glob arbitrary
// siblings such as license_check.sh or LICENSE.bak into a source archive.
fn kind(name: &str) -> Option<Kind> {
    let upper = name.to_ascii_uppercase();
    let stem = [".TXT", ".MD", ".RST"]
        .iter()
        .find_map(|ext| upper.strip_suffix(ext))
        .unwrap_or(&upper);
    if matches!(
        stem,
        "THIRD-PARTY-NOTICES" | "THIRD_PARTY_NOTICES" | "THIRD_PARTY_LICENSES"
    ) {
        return Some(Kind::Attribution);
    }
    let (base, suffix) = stem.split_once('-').unwrap_or((stem, ""));
    if !suffix.is_empty()
        && !suffix
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'.' || b == b'+')
    {
        return None;
    }
    // Dots in -Apache-2.0 are version separators, not file extensions.
    if suffix
        .split('.')
        .skip(1)
        .any(|s| !s.starts_with(|c: char| c.is_ascii_digit()))
    {
        return None;
    }
    match base {
        "LICENSE" | "LICENCE" | "COPYING" => Some(Kind::License),
        "NOTICE" | "COPYRIGHT" => Some(Kind::Attribution),
        _ => None,
    }
}

pub(super) fn collect(
    pkg: &PackageManifest,
    files: &mut BTreeMap<String, Vec<u8>>,
) -> Result<(), ShedError> {
    let mut has_license = false;
    let mut names = BTreeMap::new();
    for root in std::iter::once(&pkg.abs_dir).chain(pkg.legal_root.iter()) {
        let io = |e: std::io::Error| ShedError::Io {
            path: root.display().to_string(),
            message: e.to_string(),
        };
        for entry in fs::read_dir(root).map_err(io)? {
            let Ok(name) = entry.map_err(io)?.file_name().into_string() else {
                continue;
            };
            let Some(role) = kind(&name) else { continue };
            if is_path_excluded(&name, &pkg.exclude) {
                return Err(ShedError::ExcludedRequiredFile {
                    package_id: pkg.id.clone(),
                    field: "license or notice",
                    path: name,
                });
            }
            let invalid = |msg: &str| ShedError::UnexpectedSourceFile {
                package_id: pkg.id.clone(),
                path: name.clone(),
                reason: msg.to_string(),
            };
            let bytes = read_regular_no_symlink(root, &name, &pkg.id)?;
            if bytes.iter().all(u8::is_ascii_whitespace) || bytes.contains(&0) {
                return Err(invalid("expected nonempty text for license or notice"));
            }
            if let Some(previous) = names.insert(name.to_ascii_lowercase(), name.clone()) {
                if previous != name || files.get(&name) != Some(&bytes) {
                    return Err(invalid(
                        "conflicting license or notice names; use distinct filenames",
                    ));
                }
            }
            has_license |= role == Kind::License;
            files.insert(name, bytes);
        }
    }
    if !has_license {
        return Err(ShedError::UnexpectedSourceFile {
            package_id: pkg.id.clone(),
            path: "LICENSE".into(),
            reason: "missing license text; add a LICENSE, LICENCE or COPYING file before packing"
                .into(),
        });
    }
    Ok(())
}
