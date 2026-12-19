//! cascabel_assets_shell: Rust-dialect static asset loader & HTTP serving shell
//! over `cascabel_assets`, `cascabel_crypto::sha256`, `cascabel_core::Href`, and
//! `cascabel::{Request, Response}`.
//!
//! - `AssetBundle::from_dir`: walks a static asset directory at startup, hashes each
//!   file with SHA-256, detects optional `.gz` sidecar files, and builds an `AssetManifest`.
//! - `AssetBundle::from_entries`: builds a bundle from in-memory `AssetSource` records.
//! - `AssetBundle::href`: maps a logical path (e.g. `"/app.css"`) to its fingerprinted
//!   same-origin `Href`.
//! - `AssetBundle::serve`: serves `GET`/`HEAD` requests with `ETag`, `Cache-Control`,
//!   `Vary: Accept-Encoding`, `Accept-Ranges: bytes`, `X-Content-Type-Options: nosniff`,
//!   `Content-Type`, `304 Not Modified`, `gzip` negotiation, and `206`/`416` byte ranges.

use std::fs;
use std::path::Path;

pub use cascabel_assets::*;
use cascabel::http::STATIC_CSP;
use cascabel::{Method, Request, Response};
use cascabel_core::{HeaderName, HeaderValue, Href};
use cascabel_crypto::sha256;

/// Maximum individual asset file size accepted by `AssetBundle::from_dir` (32 MiB).
pub const MAX_ASSET_FILE_BYTES: usize = 32 * 1024 * 1024;
/// Maximum directory recursion depth for `AssetBundle::from_dir`.
pub const MAX_DIR_DEPTH: usize = 16;

/// Error returned when constructing an `AssetBundle`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum BundleError {
    Asset(String),
    Io(String),
    TooLarge(String),
    InvalidHref(String),
}

impl BundleError {
    pub fn code(&self) -> &'static str {
        match self {
            BundleError::Asset(_) => "asset-error",
            BundleError::Io(_) => "io-error",
            BundleError::TooLarge(_) => "asset-too-large",
            BundleError::InvalidHref(_) => "invalid-href",
        }
    }

    pub fn message(&self) -> &str {
        match self {
            BundleError::Asset(m)
            | BundleError::Io(m)
            | BundleError::TooLarge(m)
            | BundleError::InvalidHref(m) => m.as_str(),
        }
    }
}

/// An in-memory static asset input for `AssetBundle::from_entries`.
#[derive(Clone, Debug)]
pub struct AssetSource {
    pub logical_path: String,
    pub bytes: Vec<u8>,
    pub gzip_bytes: Option<Vec<u8>>,
}

impl AssetSource {
    pub fn new(logical_path: &str, bytes: &[u8]) -> AssetSource {
        AssetSource {
            logical_path: logical_path.to_string(),
            bytes: bytes.to_vec(),
            gzip_bytes: None,
        }
    }

    pub fn with_gzip(mut self, gzip_bytes: &[u8]) -> AssetSource {
        self.gzip_bytes = Some(gzip_bytes.to_vec());
        self
    }
}

struct BundleData {
    bytes: Vec<u8>,
    gzip_bytes: Option<Vec<u8>>,
    href: Href,
}

/// Immutable startup bundle of fingerprinted static assets and optional `.gz` sidecars.
pub struct AssetBundle {
    manifest: AssetManifest,
    data: Vec<BundleData>,
}

fn header_val(bytes: &[u8]) -> HeaderValue {
    match HeaderValue::new(bytes) {
        Some(v) => v,
        None => panic!("invalid static asset header value"),
    }
}

fn read_regular_file(path: &Path) -> Result<Vec<u8>, BundleError> {
    let meta = fs::symlink_metadata(path)
        .map_err(|e| BundleError::Io(format!("{}: {}", path.display(), e)))?;
    if meta.file_type().is_symlink() {
        return Err(BundleError::Io(format!(
            "symlinks are not permitted in static asset directory: {}",
            path.display()
        )));
    }
    if !meta.file_type().is_file() {
        return Err(BundleError::Io(format!("not a regular file: {}", path.display())));
    }
    if meta.len() > MAX_ASSET_FILE_BYTES as u64 {
        return Err(BundleError::TooLarge(format!(
            "{}: {} bytes exceeds limit {}",
            path.display(),
            meta.len(),
            MAX_ASSET_FILE_BYTES
        )));
    }
    fs::read(path).map_err(|e| BundleError::Io(format!("{}: {}", path.display(), e)))
}

fn collect_dir(
    root: &Path,
    cur: &Path,
    depth: usize,
    out: &mut Vec<AssetSource>,
) -> Result<(), BundleError> {
    if depth > MAX_DIR_DEPTH {
        return Err(BundleError::Io(format!(
            "asset directory depth exceeds {}: {}",
            MAX_DIR_DEPTH,
            cur.display()
        )));
    }
    let read_dir = fs::read_dir(cur)
        .map_err(|e| BundleError::Io(format!("{}: {}", cur.display(), e)))?;
    let mut paths = Vec::new();
    for entry in read_dir {
        let entry = entry.map_err(|e| BundleError::Io(format!("{}: {}", cur.display(), e)))?;
        paths.push(entry.path());
    }
    paths.sort();

    for path in paths {
        let meta = fs::symlink_metadata(&path)
            .map_err(|e| BundleError::Io(format!("{}: {}", path.display(), e)))?;
        if meta.file_type().is_symlink() {
            return Err(BundleError::Io(format!(
                "symlinks are not permitted in static asset directory: {}",
                path.display()
            )));
        }
        if meta.file_type().is_dir() {
            collect_dir(root, &path, depth + 1, out)?;
        } else if meta.file_type().is_file() {
            let rel = path
                .strip_prefix(root)
                .map_err(|e| BundleError::Io(format!("{}: {}", path.display(), e)))?;
            let rel_str = rel
                .to_str()
                .ok_or_else(|| BundleError::Io(format!("non-UTF-8 path: {}", path.display())))?;
            // Skip `.gz` sidecars; they are attached to their uncompressed primary file.
            if rel_str.ends_with(".gz") {
                continue;
            }
            let logical = if rel_str.starts_with('/') {
                rel_str.to_string()
            } else {
                format!("/{}", rel_str.replace('\\', "/"))
            };
            let bytes = read_regular_file(&path)?;
            let gz_path = Path::new(&format!("{}.gz", path.display())).to_path_buf();
            let gzip_bytes = if gz_path.exists() {
                Some(read_regular_file(&gz_path)?)
            } else {
                None
            };
            out.push(AssetSource {
                logical_path: logical,
                bytes,
                gzip_bytes,
            });
        }
    }
    Ok(())
}

impl AssetBundle {
    /// Loads all files under `dir`, hashing each with SHA-256 and detecting optional `.gz`
    /// sidecars, mounted under `prefix` (e.g. `"/assets"`).
    pub fn from_dir(prefix: &str, dir: &Path) -> Result<AssetBundle, BundleError> {
        let meta = fs::symlink_metadata(dir)
            .map_err(|e| BundleError::Io(format!("{}: {}", dir.display(), e)))?;
        if !meta.file_type().is_dir() {
            return Err(BundleError::Io(format!("not a directory: {}", dir.display())));
        }
        let mut sources = Vec::new();
        collect_dir(dir, dir, 0, &mut sources)?;
        sources.sort_by(|a, b| a.logical_path.cmp(&b.logical_path));
        AssetBundle::from_entries(prefix, &sources)
    }

    /// Builds an `AssetBundle` from in-memory `AssetSource` records under `prefix`.
    pub fn from_entries(prefix: &str, entries: &[AssetSource]) -> Result<AssetBundle, BundleError> {
        let mut manifest = AssetManifest::new(prefix.as_bytes())
            .map_err(|e| BundleError::Asset(e.code().to_string()))?;
        let mut data = Vec::with_capacity(entries.len());
        for src in entries {
            let digest = sha256(&src.bytes);
            let (has_gzip, gzip_size) = match &src.gzip_bytes {
                Some(gz) => (true, gz.len() as u64),
                None => (false, 0),
            };
            let idx = manifest
                .register(
                    src.logical_path.as_bytes(),
                    &digest,
                    src.bytes.len() as u64,
                    has_gzip,
                    gzip_size,
                )
                .map_err(|e| BundleError::Asset(e.code().to_string()))?;
            let entry = manifest
                .get(idx)
                .ok_or_else(|| BundleError::Asset("missing registered entry".to_string()))?;
            let href = Href::parse(entry.fingerprinted_path().as_bytes()).ok_or_else(|| {
                BundleError::InvalidHref(format!(
                    "fingerprinted path is not a valid Href: {}",
                    src.logical_path
                ))
            })?;
            data.push(BundleData {
                bytes: src.bytes.clone(),
                gzip_bytes: src.gzip_bytes.clone(),
                href,
            });
        }
        Ok(AssetBundle { manifest, data })
    }

    pub fn manifest(&self) -> &AssetManifest {
        &self.manifest
    }

    pub fn len(&self) -> usize {
        self.manifest.len()
    }

    /// Maps a logical asset path (e.g. `"/app.css"`) to its fingerprinted same-origin `Href`.
    pub fn href(&self, logical_path: &str) -> Option<Href> {
        let idx = self.manifest.lookup_logical(logical_path.as_bytes())?;
        self.data.get(idx).map(|d| d.href.clone())
    }

    /// Serves `GET` / `HEAD` requests matching either a fingerprinted URL (`immutable` cache)
    /// or an un-fingerprinted mounted URL (`must-revalidate`, never `immutable`).
    pub fn serve(&self, req: &Request) -> Option<Response> {
        if req.method != Method::Get && req.method != Method::Head {
            return None;
        }
        let path_bytes = req.path.as_bytes();
        let (idx, fingerprinted) = match self.manifest.lookup_fingerprinted(path_bytes) {
            Some(i) => (i, true),
            None => match self.manifest.lookup_unfingerprinted_url(path_bytes) {
                Some(i) => (i, false),
                None => return None,
            },
        };
        let entry = self.manifest.get(idx)?;
        let payload = self.data.get(idx)?;

        let etag = entry.etag();
        let cache_control = select_cache_control(fingerprinted);
        let mime = entry.mime();

        // 1. RFC 9110 §13.2.2: Conditional GET (`If-None-Match`) takes precedence over Range.
        if let Some(inm) = req.header("if-none-match") {
            if etag_matches(inm.as_bytes(), etag) {
                return Some(
                    Response::new(304)
                        .header(HeaderName::CacheControl, header_val(cache_control))
                        .header(HeaderName::Vary, header_val(b"Accept-Encoding"))
                        .header(HeaderName::XContentTypeOptions, header_val(b"nosniff"))
                        .extra_header("ETag", header_val(etag)),
                );
            }
        }

        // 2. Content-Encoding negotiation (only when gzip sidecar exists AND MIME is compressible).
        let accept_enc = req.header("accept-encoding").map(|s| s.as_bytes());
        let encoding = select_encoding(accept_enc, entry.has_gzip(), entry.compressible());
        let rep_bytes: &[u8] = match encoding {
            Encoding::Gzip => match &payload.gzip_bytes {
                Some(gz) => gz.as_slice(),
                None => payload.bytes.as_slice(),
            },
            Encoding::Identity => payload.bytes.as_slice(),
        };

        // 3. HEAD -> 200 headers with empty body.
        if req.method == Method::Head {
            let mut resp = Response::new(200)
                .header(HeaderName::ContentType, header_val(mime))
                .header(HeaderName::CacheControl, header_val(cache_control))
                .header(HeaderName::Vary, header_val(b"Accept-Encoding"))
                .header(HeaderName::XContentTypeOptions, header_val(b"nosniff"))
                .header(HeaderName::ContentSecurityPolicy, header_val(STATIC_CSP.as_bytes()))
                .extra_header("ETag", header_val(etag))
                .extra_header("Accept-Ranges", header_val(b"bytes"));
            if encoding == Encoding::Gzip {
                resp = resp.extra_header("Content-Encoding", header_val(b"gzip"));
            }
            return Some(resp);
        }

        // 4. Range: bytes=... -> 206 Partial Content or 416 Range Not Satisfiable.
        let range_hdr = req.header("range").map(|s| s.as_bytes());
        match parse_single_range(range_hdr, rep_bytes.len() as u64) {
            RangeOutcome::Ignore => {
                let mut resp = Response::new(200)
                    .header(HeaderName::ContentType, header_val(mime))
                    .header(HeaderName::CacheControl, header_val(cache_control))
                    .header(HeaderName::Vary, header_val(b"Accept-Encoding"))
                    .header(HeaderName::XContentTypeOptions, header_val(b"nosniff"))
                    .header(HeaderName::ContentSecurityPolicy, header_val(STATIC_CSP.as_bytes()))
                    .extra_header("ETag", header_val(etag))
                    .extra_header("Accept-Ranges", header_val(b"bytes"))
                    .body(rep_bytes.to_vec());
                if encoding == Encoding::Gzip {
                    resp = resp.extra_header("Content-Encoding", header_val(b"gzip"));
                }
                Some(resp)
            }
            RangeOutcome::Unsatisfiable => {
                let cr = format_unsatisfiable_content_range(rep_bytes.len() as u64);
                Some(
                    Response::new(416)
                        .header(HeaderName::CacheControl, header_val(cache_control))
                        .header(HeaderName::Vary, header_val(b"Accept-Encoding"))
                        .header(HeaderName::XContentTypeOptions, header_val(b"nosniff"))
                        .extra_header("ETag", header_val(etag))
                        .extra_header("Accept-Ranges", header_val(b"bytes"))
                        .extra_header("Content-Range", header_val(&cr)),
                )
            }
            RangeOutcome::Satisfiable(r) => {
                let start = r.start() as usize;
                let end_excl = (r.end() as usize) + 1;
                let slice = rep_bytes[start..end_excl].to_vec();
                let cr = r.format_content_range();
                let mut resp = Response::new(206)
                    .header(HeaderName::ContentType, header_val(mime))
                    .header(HeaderName::CacheControl, header_val(cache_control))
                    .header(HeaderName::Vary, header_val(b"Accept-Encoding"))
                    .header(HeaderName::XContentTypeOptions, header_val(b"nosniff"))
                    .header(HeaderName::ContentSecurityPolicy, header_val(STATIC_CSP.as_bytes()))
                    .extra_header("ETag", header_val(etag))
                    .extra_header("Accept-Ranges", header_val(b"bytes"))
                    .extra_header("Content-Range", header_val(&cr))
                    .body(slice);
                if encoding == Encoding::Gzip {
                    resp = resp.extra_header("Content-Encoding", header_val(b"gzip"));
                }
                Some(resp)
            }
        }
    }
}
