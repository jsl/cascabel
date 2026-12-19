use std::fs;
use std::path::{Component, Path, PathBuf};

use crate::error::ShedError;

/// Normalize a relative POSIX path against `base_segments`, refusing absolute paths,
/// backslashes, NUL bytes, or `..` segments that escape the boundary root.
pub fn normalize_relative_path(
    base_segments: &[String],
    raw: &str,
    manifest_display: &str,
    field: &str,
    boundary: &'static str,
    allow_empty_result: bool,
) -> Result<Vec<String>, ShedError> {
    if raw.trim().is_empty()
        || raw.contains('\0')
        || raw.contains('\\')
        || raw.starts_with('/')
        || Path::new(raw).is_absolute()
    {
        return Err(ShedError::PathEscapesBoundary {
            path: manifest_display.to_string(),
            field: field.to_string(),
            value: raw.to_string(),
            boundary,
        });
    }

    let mut stack: Vec<String> = base_segments.to_vec();
    for component in Path::new(raw).components() {
        match component {
            Component::Prefix(_) | Component::RootDir => {
                return Err(ShedError::PathEscapesBoundary {
                    path: manifest_display.to_string(),
                    field: field.to_string(),
                    value: raw.to_string(),
                    boundary,
                });
            }
            Component::CurDir => {}
            Component::ParentDir => {
                if stack.pop().is_none() {
                    return Err(ShedError::PathEscapesBoundary {
                        path: manifest_display.to_string(),
                        field: field.to_string(),
                        value: raw.to_string(),
                        boundary,
                    });
                }
            }
            Component::Normal(seg) => {
                let Some(s) = seg.to_str() else {
                    return Err(ShedError::PathEscapesBoundary {
                        path: manifest_display.to_string(),
                        field: field.to_string(),
                        value: raw.to_string(),
                        boundary,
                    });
                };
                stack.push(s.to_string());
            }
        }
    }

    if stack.is_empty() && !allow_empty_result {
        return Err(ShedError::InvalidFieldValue {
            path: manifest_display.to_string(),
            section: field.to_string(),
            field: field.to_string(),
            message: format!("path '{}' resolves to the {} root instead of a subpath", raw, boundary),
        });
    }

    Ok(stack)
}

pub fn segments_to_posix(segments: &[String]) -> String {
    segments.join("/")
}

pub fn join_segments(root: &Path, segments: &[String]) -> PathBuf {
    let mut out = root.to_path_buf();
    for seg in segments {
        out.push(seg);
    }
    out
}

/// Verify that a resolved path (including any symlinks along existing prefixes or dangling
/// symlinks at the target itself) cannot escape `boundary_abs`.
pub fn check_symlink_containment(
    boundary_abs: &Path,
    segments: &[String],
    manifest_display: &str,
    field: &str,
    raw: &str,
    boundary: &'static str,
) -> Result<PathBuf, ShedError> {
    let canon_boundary = fs::canonicalize(boundary_abs).map_err(|e| ShedError::Io {
        path: boundary_abs.display().to_string(),
        message: e.to_string(),
    })?;

    let mut current = boundary_abs.to_path_buf();
    for seg in segments {
        current.push(seg);
        if current.exists() {
            let canon = fs::canonicalize(&current).map_err(|e| ShedError::Io {
                path: current.display().to_string(),
                message: e.to_string(),
            })?;
            if !canon.starts_with(&canon_boundary) {
                return Err(ShedError::PathEscapesBoundary {
                    path: manifest_display.to_string(),
                    field: field.to_string(),
                    value: raw.to_string(),
                    boundary,
                });
            }
        } else if let Ok(meta) = fs::symlink_metadata(&current) {
            if meta.file_type().is_symlink() {
                // A dangling symlink is rejected if its target is absolute or cannot be proven
                // to stay inside `canon_boundary`.
                let link_target = fs::read_link(&current).map_err(|e| ShedError::Io {
                    path: current.display().to_string(),
                    message: e.to_string(),
                })?;
                if link_target.is_absolute() {
                    return Err(ShedError::PathEscapesBoundary {
                        path: manifest_display.to_string(),
                        field: field.to_string(),
                        value: raw.to_string(),
                        boundary,
                    });
                }
                let parent = current.parent().unwrap_or(boundary_abs);
                let canon_parent = fs::canonicalize(parent).map_err(|e| ShedError::Io {
                    path: parent.display().to_string(),
                    message: e.to_string(),
                })?;
                if !canon_parent.starts_with(&canon_boundary) {
                    return Err(ShedError::PathEscapesBoundary {
                        path: manifest_display.to_string(),
                        field: field.to_string(),
                        value: raw.to_string(),
                        boundary,
                    });
                }
                let rel_parent = canon_parent
                    .strip_prefix(&canon_boundary)
                    .unwrap_or_else(|_| Path::new(""));
                let mut rel_parent_segs = Vec::new();
                for comp in rel_parent.components() {
                    if let Component::Normal(s) = comp {
                        if let Some(st) = s.to_str() {
                            rel_parent_segs.push(st.to_string());
                        }
                    }
                }
                let Some(target_str) = link_target.to_str() else {
                    return Err(ShedError::PathEscapesBoundary {
                        path: manifest_display.to_string(),
                        field: field.to_string(),
                        value: raw.to_string(),
                        boundary,
                    });
                };
                // Normalize the dangling link target relative to `rel_parent_segs`; if it escapes
                // `canon_boundary`, refuse it.
                let _ = normalize_relative_path(
                    &rel_parent_segs,
                    target_str,
                    manifest_display,
                    field,
                    boundary,
                    true,
                )?;
            }
        }
    }

    Ok(join_segments(boundary_abs, segments))
}
