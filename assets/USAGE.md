# cascabel_assets: usage for agents

Fingerprinted static assets, safe closed MIME classification, `Cache-Control` & `ETag`
conditional GET (`304 Not Modified`), `Accept-Encoding` negotiation (`gzip` vs `identity`),
and RFC 9110 HTTP byte range serving (`206 Partial Content` / `416 Range Not Satisfiable`).

Crates:
- `cascabel_assets` (pure plain Rattle, proved): `AssetPath`, `AssetEntry`, `AssetManifest`,
  `fingerprint_path`, `is_clean_asset_path`, `is_valid_asset_url`, `is_valid_prefix`,
  `mime_for_ext`, `mime_for_path`, `is_compressible`, `select_cache_control`,
  `format_etag`, `format_etag_from_sha256`, `etag_matches`, `Encoding`, `accepts_gzip`,
  `select_encoding`, `ByteRange`, `RangeOutcome`, `parse_single_range`,
  `format_unsatisfiable_content_range`, `AssetError`.
- `cascabel_assets_shell` (Rust dialect, proved safe): `AssetBundle`, `AssetSource`,
  `BundleError`.

## Key guarantees

| Primitive | Enforcement | Notes |
|---|---|---|
| `AssetPath` / `is_valid_asset_url` | Proved + types (`AssetPath` private fields) | Starts with `/`, `<= 512` bytes, rejects `..`, `.`, `//`, trailing `/`, `\`, `?`, `#`, `%`, spaces, and control bytes; enforces `/` prefix boundary. |
| `fingerprint_path` | Proved (`specs.clean_asset_path`, `specs.valid_asset_url`) | Inserts `-<16-hex>` (first 8 SHA-256 bytes via `cascabel_crypto::hex_encode`) before final `.ext` (or appends when extensionless). |
| `mime_for_ext` / `is_compressible` | Proved (`specs.is_html_mime ≡ false`, binary incompressible) | Closed safe table; unknown extensions (including `.html`) always return `application/octet-stream`, never `text/html`; `.png`/`.jpg`/`.webp`/`.woff2`/`.ico` always have `is_compressible == false`. |
| `select_cache_control` | Proved (`specs.has_immutable ≡ false`) | `fingerprinted == true` -> `public, max-age=31536000, immutable`; `false` -> `public, max-age=60, must-revalidate` (never `immutable`). |
| `etag_matches` | Proved (`specs.etag_matches`) | RFC 9110 `If-None-Match`: handles `*`, comma-separated quoted lists, optional `W/` weak prefix, and strong quoted comparison. |
| `select_encoding` | Proved (`specs.select_encoding`) | Returns `Encoding::Gzip` ONLY when `has_gzip && compressible && accepts_gzip(header)`; respects `gzip;q=0` even with `*`; always `Identity` when `!has_gzip || !compressible`. |
| `ByteRange` / `parse_single_range` | Proved + types (`ByteRange` private fields) | Ghost invariant `start <= end < total_len`; `416` when `total_len == 0`, `start >= total_len`, or `suffix == 0`; `Ignore` (`200`) on missing/malformed/non-bytes/multi-range/`start > end`. |

## A complete example

This is `examples/minimal.rs`; `check-with-rattle.sh` builds and runs it and checks this
block matches byte for byte.

```rust
// The example in ../USAGE.md, built and run by ../check-with-rattle.sh (which also checks
// that USAGE.md shows exactly this file).
use cascabel::{Method, Request};
use cascabel_assets_shell::{AssetBundle, AssetSource};

fn main() {
    let css = b"body { margin: 0 }";
    let css_gz = b"\x1f\x8b\x08\x00gz-css";
    let bundle = AssetBundle::from_entries(
        "/assets",
        &[
            AssetSource::new("/app.css", css).with_gzip(css_gz),
            AssetSource::new("/logo.png", b"\x89PNG\r\n\x1a\n"),
        ],
    )
    .ok()
    .unwrap();

    let href = bundle.href("/app.css").unwrap();
    let url = String::from_utf8_lossy(href.as_bytes()).to_string();

    let full = bundle.serve(&Request::new(Method::Get, &url)).unwrap();
    let etag = full.header_named("ETag").unwrap();
    let cc_fp = full.header_named("Cache-Control").unwrap();

    let cond = bundle
        .serve(&Request::new(Method::Get, &url).with_header("If-None-Match", &etag))
        .unwrap();
    let gz = bundle
        .serve(&Request::new(Method::Get, &url).with_header("Accept-Encoding", "gzip"))
        .unwrap();
    let ranged = bundle
        .serve(&Request::new(Method::Get, &url).with_header("Range", "bytes=0-5"))
        .unwrap();

    println!("fingerprinted={}", url);
    println!("cc_fp={}", cc_fp);
    println!("cond_status={}", cond.status);
    println!(
        "gzip_enc={}",
        gz.header_named("Content-Encoding").unwrap_or_else(|| "-".to_string())
    );
    println!(
        "range_status={} content_range={}",
        ranged.status,
        ranged.header_named("Content-Range").unwrap_or_else(|| "-".to_string())
    );
}
```

Expected output (digest prefix depends on `sha256(b"body { margin: 0 }")`):

```
fingerprinted=/assets/app-<16-hex>.css
cc_fp=public, max-age=31536000, immutable
cond_status=304
gzip_enc=gzip
range_status=206 content_range=bytes 0-5/18
```
