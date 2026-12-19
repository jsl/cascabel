# Static Assets, Content Negotiation & HTTP Range (`assets/`)

Cascabel's `assets/` module provides fingerprinted static asset serving with machine-checked
path safety, closed MIME classification, conditional GET (`ETag` / `If-None-Match`),
`Accept-Encoding` negotiation (`gzip` sidecars), and RFC 9110 single byte range serving
(`206 Partial Content` / `416 Range Not Satisfiable`).

## Architecture

- **`assets/` (`//assets:cascabel_assets`, pure plain Rattle, proved):**
  - `AssetPath`, `is_clean_asset_path`, `is_valid_prefix`, `has_asset_prefix`, `is_valid_asset_url`:
    validates asset paths (`/...`, `<= 512` bytes, no `..`, `.`, `//`, trailing `/`, `\`, `?`, `#`,
    `%`, spaces, or control bytes) and enforces `/` segment boundaries on mount prefixes.
  - `fingerprint_path(prefix, logical_path, sha256_bytes)`: encodes the first 8 SHA-256 bytes
    (16 lowercase hex characters via `cascabel_crypto::hex_encode`) as `-<16-hex>` before the
    final `.ext` (or appended when extensionless), proved clean and strictly prefixed.
  - `mime_for_ext`, `mime_for_path`, `is_compressible`: closed safe MIME table (`.css`, `.js`,
    `.mjs`, `.wasm`, `.svg`, `.png`, `.jpg`, `.jpeg`, `.webp`, `.woff2`, `.ico`, `.txt`, `.json`,
    `.map`). Unknown extensions (including `.html`) always map to `application/octet-stream`,
    never `text/html`. Binary/already-compressed formats (`.png`, `.jpg`, `.jpeg`, `.webp`,
    `.woff2`, `.ico`) are proved `is_compressible == false`.
  - `select_cache_control(fingerprinted)`: returns `public, max-age=31536000, immutable` when
    `fingerprinted == true`, and `public, max-age=60, must-revalidate` when `false` (proved:
    un-fingerprinted assets never receive `immutable`).
  - `format_etag`, `format_etag_from_sha256`, `etag_matches`: formats `"<16-hex>"` strong ETags
    and evaluates RFC 9110 `If-None-Match` (`*`, comma-separated lists, optional `W/` weak
    prefix, exact quoted opaque-tag match).
  - `accepts_gzip`, `select_encoding`: bounded RFC 9110 `Accept-Encoding` parser respecting
    `gzip;q=0` even when `*` is present; proved to return `Encoding::Identity` whenever
    `!has_gzip || !compressible`.
  - `ByteRange`, `RangeOutcome`, `parse_single_range`: parses `bytes=START-END`, `bytes=START-`,
    and `bytes=-SUFFIX` against `total_len: u64`. `ByteRange` enforces `(start <= end) && (end < total_len)`
    via private fields and a ghost invariant. Out-of-bounds or zero-length valid syntax returns
    `Unsatisfiable` (`416`); missing, malformed, non-`bytes`, multi-range, or `start > end`
    returns `Ignore` (`200`).
  - `AssetEntry`, `AssetManifest`: bounded (`<= 1024` entries) asset registry.

- **`assets/shell/` (`//assets/shell:cascabel_assets_shell`, Rust dialect, proved safe):**
  - `AssetBundle::from_dir(prefix, dir)`: walks a directory at startup (rejecting symlinks and
    files over 32 MiB), computes SHA-256 digests with `cascabel_crypto::sha256`, detects optional
    `<file>.gz` sidecar files, and builds deterministic `Href` mappings.
  - `AssetBundle::from_entries(prefix, sources)`: builds a bundle from in-memory `AssetSource`
    items.
  - `AssetBundle::href(logical_path) -> Option<Href>`: resolves a logical path (e.g. `"/app.css"`)
    to its fingerprinted same-origin `Href` for use in HTML `<link>` / `<script>` tags.
  - `AssetBundle::serve(&req) -> Option<Response>`: serves `GET` and `HEAD` requests:
    - Sets `ETag`, `Cache-Control`, `Vary: Accept-Encoding`, `Accept-Ranges: bytes`,
      `X-Content-Type-Options: nosniff`, `Content-Type`, and sandboxing `Content-Security-Policy`.
    - Returns `304 Not Modified` (empty body, preserving `ETag` & `Cache-Control`) on matching `If-None-Match`.
    - Returns `200` with empty body on `HEAD`.
    - Serves precompressed `.gz` sidecars with `Content-Encoding: gzip` when `Accept-Encoding`
      accepts `gzip` and MIME `is_compressible`.
    - Serves `206 Partial Content` with `Content-Range: bytes START-END/TOTAL`, or
      `416 Range Not Satisfiable` with `Content-Range: bytes */TOTAL`.

## Guarantees & Verification

See [assets/PROOF-STATUS.md](../assets/PROOF-STATUS.md) and [assets/USAGE.md](../assets/USAGE.md).

- **Verified proofs (Bazel):** `VERIFY_STRICT=1 ./verify.sh //assets:cascabel_assets //assets/shell:cascabel_assets_shell`
  proves all pure contracts, ghost invariants, and `#[total]` bounds with 0 axioms and 0 unproved modules.
- **Contract lock & planted bugs:** `assets/CONTRACTS.lock` and `assets/planted.json` verify
  that weakening path traversal, cache immutability, MIME safety, compression, ETag matching,
  or range bounds is refused by the theorem checker.
- **Self-checks:** `OUT=$CASCABEL_SCRATCH/assets-and-http/check ./assets/check-with-rattle.sh`
  runs pure tests, shell tests, example parity, must-not-compile demos, contract lock checks,
  and the strict verified build.
