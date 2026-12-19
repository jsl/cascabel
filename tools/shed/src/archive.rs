//! Deterministic canonical POSIX ustar `.tar` archive builder and strict reader.
//!
//! Guarantees:
//! - Entries are strictly sorted in lexicographical UTF-8 byte order (`BTreeMap`).
//! - Regular files only (`typeflag = '0'`); symlinks, hardlinks, devices, PAX headers are forbidden.
//! - Fixed canonical metadata: mode `0644`, uid `0`, gid `0`, mtime `0`, empty uname/gname.
//! - Strict reader rejects bad checksums, trailing bytes, non-zero padding, unsorted/duplicate
//!   paths, path traversal, or non-canonical metadata.

use std::collections::BTreeMap;

use crate::error::ShedError;

const BLOCK_SIZE: usize = 512;
const CANONICAL_MODE: u64 = 0o644;

/// Build a canonical POSIX ustar `.tar` archive from a sorted map of relative POSIX paths to bytes.
pub fn build_canonical_tar(
    entries: &BTreeMap<String, Vec<u8>>,
    display_path: &str,
) -> Result<Vec<u8>, ShedError> {
    let mut out = Vec::new();

    for (path, data) in entries {
        validate_archive_entry_path(path, display_path)?;
        let (prefix, name) = split_ustar_path(path, display_path)?;

        let mut header = [0u8; BLOCK_SIZE];
        header[0..name.len()].copy_from_slice(name.as_bytes());
        write_octal(&mut header[100..108], CANONICAL_MODE, display_path)?;
        write_octal(&mut header[108..116], 0, display_path)?;
        write_octal(&mut header[116..124], 0, display_path)?;
        write_octal(&mut header[124..136], data.len() as u64, display_path)?;
        write_octal(&mut header[136..148], 0, display_path)?;
        // Checksum field filled with ASCII spaces during calculation.
        header[148..156].fill(b' ');
        header[156] = b'0';
        header[257..263].copy_from_slice(b"ustar\0");
        header[263..265].copy_from_slice(b"00");
        if !prefix.is_empty() {
            header[345..345 + prefix.len()].copy_from_slice(prefix.as_bytes());
        }

        let checksum: u32 = header.iter().map(|&b| b as u32).sum();
        let chk_str = format!("{:06o}\0 ", checksum);
        header[148..156].copy_from_slice(chk_str.as_bytes());

        out.extend_from_slice(&header);
        out.extend_from_slice(data);

        let rem = data.len() % BLOCK_SIZE;
        if rem != 0 {
            let pad = BLOCK_SIZE - rem;
            out.resize(out.len() + pad, 0);
        }
    }

    // Standard POSIX ustar end-of-archive marker: two 512-byte zero blocks.
    out.resize(out.len() + BLOCK_SIZE * 2, 0);
    Ok(out)
}

/// Strictly parse and validate a canonical POSIX ustar `.tar` archive.
pub fn parse_canonical_tar(
    bytes: &[u8],
    display_path: &str,
) -> Result<BTreeMap<String, Vec<u8>>, ShedError> {
    if bytes.len() < BLOCK_SIZE * 2 || bytes.len() % BLOCK_SIZE != 0 {
        return Err(ShedError::InvalidArchive {
            path: display_path.to_string(),
            message: format!(
                "archive size {} is not a valid multiple of 512 bytes (minimum 1024)",
                bytes.len()
            ),
        });
    }

    let mut entries: BTreeMap<String, Vec<u8>> = BTreeMap::new();
    let mut prev_path: Option<String> = None;
    let mut offset = 0usize;
    let mut saw_eoa = false;

    while offset < bytes.len() {
        let header = &bytes[offset..offset + BLOCK_SIZE];
        if header.iter().all(|&b| b == 0) {
            // Expect exactly two consecutive zero blocks at end of archive and nothing after.
            if offset + BLOCK_SIZE * 2 != bytes.len() {
                return Err(ShedError::InvalidArchive {
                    path: display_path.to_string(),
                    message: "unexpected trailing data or extra zero blocks after end-of-archive"
                        .to_string(),
                });
            }
            let second_zero = &bytes[offset + BLOCK_SIZE..offset + BLOCK_SIZE * 2];
            if !second_zero.iter().all(|&b| b == 0) {
                return Err(ShedError::InvalidArchive {
                    path: display_path.to_string(),
                    message: "corrupt end-of-archive marker (second zero block is non-zero)"
                        .to_string(),
                });
            }
            saw_eoa = true;
            break;
        }

        // Validate ustar magic and version.
        if &header[257..263] != b"ustar\0" || &header[263..265] != b"00" {
            return Err(ShedError::InvalidArchive {
                path: display_path.to_string(),
                message: format!("non-ustar header at byte offset {}", offset),
            });
        }

        // Validate header checksum.
        let expected_chk = parse_octal(&header[148..156], "checksum", display_path)?;
        let mut computed_chk: u32 = 0;
        for (idx, &b) in header.iter().enumerate() {
            if (148..156).contains(&idx) {
                computed_chk += b' ' as u32;
            } else {
                computed_chk += b as u32;
            }
        }
        if expected_chk != computed_chk as u64 {
            return Err(ShedError::InvalidArchive {
                path: display_path.to_string(),
                message: format!(
                    "header checksum mismatch at byte offset {} (header={}, computed={})",
                    offset, expected_chk, computed_chk
                ),
            });
        }

        // Regular files only; refuse symlinks, hardlinks, directories, PAX headers, etc.
        let typeflag = header[156];
        if typeflag != b'0' {
            return Err(ShedError::InvalidArchive {
                path: display_path.to_string(),
                message: format!(
                    "forbidden tar entry typeflag 0x{:02x} at byte offset {} (only regular files '0' allowed)",
                    typeflag, offset
                ),
            });
        }

        // Canonical metadata checks.
        let mode = parse_octal(&header[100..108], "mode", display_path)?;
        let uid = parse_octal(&header[108..116], "uid", display_path)?;
        let gid = parse_octal(&header[116..124], "gid", display_path)?;
        let size = parse_octal(&header[124..136], "size", display_path)?;
        let mtime = parse_octal(&header[136..148], "mtime", display_path)?;

        if mode != CANONICAL_MODE || uid != 0 || gid != 0 || mtime != 0 {
            return Err(ShedError::InvalidArchive {
                path: display_path.to_string(),
                message: format!(
                    "non-canonical tar metadata at byte offset {} (mode={:o}, uid={}, gid={}, mtime={})",
                    offset, mode, uid, gid, mtime
                ),
            });
        }
        if !header[157..257].iter().all(|&b| b == 0)
            || !header[265..329].iter().all(|&b| b == 0)
            || !header[329..345].iter().all(|&b| b == 0)
            || !header[500..512].iter().all(|&b| b == 0)
        {
            return Err(ShedError::InvalidArchive {
                path: display_path.to_string(),
                message: format!("unexpected non-zero reserved/user/linkname header field at byte offset {}", offset),
            });
        }

        let name = read_c_string(&header[0..100], "name", display_path)?;
        let prefix = read_c_string(&header[345..500], "prefix", display_path)?;
        let full_path = if prefix.is_empty() {
            name
        } else {
            format!("{}/{}", prefix, name)
        };
        validate_archive_entry_path(&full_path, display_path)?;

        if let Some(ref prev) = prev_path {
            if full_path == *prev {
                return Err(ShedError::InvalidArchive {
                    path: display_path.to_string(),
                    message: format!("duplicate archive entry '{}'", full_path),
                });
            }
            if full_path < *prev {
                return Err(ShedError::InvalidArchive {
                    path: display_path.to_string(),
                    message: format!(
                        "archive entries are not in canonical sorted order ('{}' after '{}')",
                        full_path, prev
                    ),
                });
            }
        }
        prev_path = Some(full_path.clone());

        let size_usize = usize::try_from(size).map_err(|_| ShedError::InvalidArchive {
            path: display_path.to_string(),
            message: format!("entry '{}' size {} overflows usize", full_path, size),
        })?;
        let data_start = offset + BLOCK_SIZE;
        let data_end = data_start
            .checked_add(size_usize)
            .ok_or_else(|| ShedError::InvalidArchive {
                path: display_path.to_string(),
                message: format!("entry '{}' size overflow", full_path),
            })?;
        let padded_len = ((size_usize + BLOCK_SIZE - 1) / BLOCK_SIZE) * BLOCK_SIZE;
        let next_offset = data_start
            .checked_add(padded_len)
            .ok_or_else(|| ShedError::InvalidArchive {
                path: display_path.to_string(),
                message: format!("entry '{}' padded size overflow", full_path),
            })?;
        if next_offset > bytes.len() {
            return Err(ShedError::InvalidArchive {
                path: display_path.to_string(),
                message: format!("truncated entry '{}' in archive", full_path),
            });
        }

        let padding = &bytes[data_end..next_offset];
        if !padding.iter().all(|&b| b == 0) {
            return Err(ShedError::InvalidArchive {
                path: display_path.to_string(),
                message: format!("non-zero padding bytes after entry '{}'", full_path),
            });
        }

        entries.insert(full_path, bytes[data_start..data_end].to_vec());
        offset = next_offset;
    }

    if !saw_eoa {
        return Err(ShedError::InvalidArchive {
            path: display_path.to_string(),
            message: "missing POSIX ustar end-of-archive zero blocks".to_string(),
        });
    }

    Ok(entries)
}

pub fn validate_archive_entry_path(path: &str, display_path: &str) -> Result<(), ShedError> {
    if path.is_empty()
        || path.starts_with('/')
        || path.ends_with('/')
        || path.contains('\\')
        || path.contains('\0')
    {
        return Err(ShedError::InvalidArchive {
            path: display_path.to_string(),
            message: format!("invalid archive entry path '{}'", path),
        });
    }
    for seg in path.split('/') {
        if seg.is_empty() || seg == "." || seg == ".." {
            return Err(ShedError::InvalidArchive {
                path: display_path.to_string(),
                message: format!("unsafe archive entry path '{}'", path),
            });
        }
    }
    Ok(())
}

fn split_ustar_path<'a>(
    path: &'a str,
    display_path: &str,
) -> Result<(&'a str, &'a str), ShedError> {
    if path.len() <= 100 {
        return Ok(("", path));
    }
    // Split on '/' such that prefix <= 155 and name <= 100.
    for (idx, ch) in path.char_indices() {
        if ch == '/' {
            let prefix = &path[..idx];
            let name = &path[idx + 1..];
            if !prefix.is_empty() && !name.is_empty() && prefix.len() <= 155 && name.len() <= 100 {
                return Ok((prefix, name));
            }
        }
    }
    Err(ShedError::InvalidArchive {
        path: display_path.to_string(),
        message: format!("archive entry path '{}' exceeds POSIX ustar length limit", path),
    })
}

fn write_octal(field: &mut [u8], value: u64, display_path: &str) -> Result<(), ShedError> {
    let digits = field.len() - 1;
    let formatted = format!("{:0width$o}", value, width = digits);
    if formatted.len() > digits {
        return Err(ShedError::InvalidArchive {
            path: display_path.to_string(),
            message: format!("octal field overflow for value {}", value),
        });
    }
    field[..digits].copy_from_slice(formatted.as_bytes());
    field[digits] = 0;
    Ok(())
}

fn parse_octal(field: &[u8], name: &str, display_path: &str) -> Result<u64, ShedError> {
    let end = field
        .iter()
        .position(|&b| b == 0)
        .unwrap_or(field.len());
    let s = std::str::from_utf8(&field[..end])
        .map_err(|_| ShedError::InvalidArchive {
            path: display_path.to_string(),
            message: format!("non-UTF-8 octal field '{}'", name),
        })?
        .trim();
    if s.is_empty() {
        return Ok(0);
    }
    u64::from_str_radix(s, 8).map_err(|_| ShedError::InvalidArchive {
        path: display_path.to_string(),
        message: format!("invalid octal value '{}' in header field '{}'", s, name),
    })
}

fn read_c_string(field: &[u8], name: &str, display_path: &str) -> Result<String, ShedError> {
    let end = field.iter().position(|&b| b == 0).unwrap_or(field.len());
    // Ensure no hidden non-zero bytes after first NUL.
    if !field[end..].iter().all(|&b| b == 0) {
        return Err(ShedError::InvalidArchive {
            path: display_path.to_string(),
            message: format!("non-zero trailing bytes after NUL in header field '{}'", name),
        });
    }
    let s = std::str::from_utf8(&field[..end]).map_err(|_| ShedError::InvalidArchive {
        path: display_path.to_string(),
        message: format!("non-UTF-8 string in header field '{}'", name),
    })?;
    Ok(s.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn canonical_tar_round_trip_is_deterministic() {
        let mut entries = BTreeMap::new();
        entries.insert("Shed.toml".to_string(), b"schema = 1\n".to_vec());
        entries.insert("src/lib.rt".to_string(), b"pub fn hi() {}\n".to_vec());

        let a = build_canonical_tar(&entries, "test.tar").expect("build tar a");
        let b = build_canonical_tar(&entries, "test.tar").expect("build tar b");
        assert_eq!(a, b);

        let parsed = parse_canonical_tar(&a, "test.tar").expect("parse tar");
        assert_eq!(parsed, entries);
    }

    #[test]
    fn canonical_tar_rejects_tampered_checksum_trailing_bytes_and_symlinks() {
        let mut entries = BTreeMap::new();
        entries.insert("src/lib.rt".to_string(), b"hello".to_vec());
        let tar = build_canonical_tar(&entries, "test.tar").expect("build tar");

        // 1. Corrupt 1 byte of payload/header -> header checksum or trailing check catches it
        let mut bad_hdr = tar.clone();
        bad_hdr[0] = b'X';
        assert!(parse_canonical_tar(&bad_hdr, "test.tar").is_err());

        // 2. Trailing block after end-of-archive
        let mut trailing = tar.clone();
        trailing.resize(trailing.len() + 512, 0);
        assert!(parse_canonical_tar(&trailing, "test.tar").is_err());

        // 3. Symlink typeflag with recomputed valid checksum must still be rejected
        let mut sym = tar.clone();
        sym[156] = b'2';
        sym[148..156].fill(b' ');
        let chk: u32 = sym[0..512].iter().map(|&b| b as u32).sum();
        let chk_str = format!("{:06o}\0 ", chk);
        sym[148..156].copy_from_slice(chk_str.as_bytes());
        assert!(parse_canonical_tar(&sym, "test.tar").is_err());
    }
}
