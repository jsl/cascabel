# cascabel_assets: proof status

`assets/src/*.rt` is pure plain Rattle (`error.rt`, `path.rt`, `mime.rt`, `http_meta.rt`,
`range.rt`, `manifest.rt`, `lib.rt` — each well under 800 lines). Every core pure operation
is `#[total]` with contracts against `assets/specs/Lib.antt` and proofs in `assets/proofs/`.
There are **0 axioms**, **0 postulates**, and **0 unproved modules** in both
`//assets:cascabel_assets` and `//assets/shell:cascabel_assets_shell`.

## Verified build

```
VERIFY_STRICT=1 ./verify.sh //assets:cascabel_assets //assets/shell:cascabel_assets_shell
```

Both crates report `proved`, `axioms = none`, `unproved_modules = none`.

## What is proved

| Module / Item | Proved guarantee |
|---|---|
| `AssetPath` (ghost), `is_clean_asset_path` | `#[total]`; exact equivalence to `specs.clean_asset_path`: starts with `/`, length `2..=512`, no empty segments, no `.`/`..`, no `\`, `?`, `#`, `%`, spaces, or control bytes. |
| `is_valid_prefix`, `has_asset_prefix`, `is_valid_asset_url` | `#[total]`; exact equivalence to `specs.valid_prefix`, `specs.has_asset_prefix`, `specs.valid_asset_url` (enforces `/` segment boundary). |
| `fingerprint_path` | `#[total]`; output satisfies `AssetPath` ghost invariant (`clean_asset_path ≡ true`) and `valid_asset_url prefix out ≡ true`; deterministic error conditions for bad prefix/path/digest. |
| `mime_for_ext`, `mime_for_path`, `is_compressible` | `#[total]`; exact equivalence to closed table `specs.mime_for_ext` and `specs.is_compressible_mime`; **never returns `text/html`**; binary/already-compressed formats (`.png`, `.jpg`, `.jpeg`, `.webp`, `.woff2`, `.ico`) proved `is_compressible == false`. |
| `select_cache_control` | `#[total]`; exact equivalence to `specs.cache_control_for`; un-fingerprinted assets proved never to receive `immutable` (`specs.has_immutable ≡ false`). |
| `format_etag`, `format_etag_from_sha256`, `is_valid_strong_etag` | `#[total]`; strong quoted ETag `"<16-hex>"` with `length ≡ 18` and `specs.strong_etag_ok ≡ true`. |
| `etag_matches` | `#[total]`; exact equivalence to RFC 9110 `specs.etag_matches` (`*`, comma-separated quoted lists, optional `W/` weak prefix). |
| `accepts_gzip`, `select_encoding` | `#[total]`; exact equivalence to `specs.accepts_gzip` and `specs.select_encoding` (respects `gzip;q=0` even with `*`); proved `Encoding::Identity` whenever `!has_gzip \|\| !compressible`. |
| `ByteRange` (ghost), `parse_single_range` | `#[total]`; `ByteRange` ghost invariant `(start <= end) && (end < total_len)`; exact equivalence to RFC 9110 `specs.parse_range_header` (`Satisfiable` bounds, `Unsatisfiable` on `total_len == 0` / `start >= total_len` / `suffix == 0`, `Ignore` on missing/malformed/non-bytes/multi-range/`start > end`). |
| `AssetManifest` (ghost), `AssetEntry` (ghost), `lookup_*` | `#[total]`; manifest capacity `<= 1024`, valid prefix, strong ETag + non-HTML + compressibility consistency; `lookup_fingerprinted` / `lookup_unfingerprinted_url` return `None` on any invalid URL. |

## Enforced by types (Rust/Rattle visibility)

Checked in `assets/broken/*.rs`:
- `AssetPath` has private `bytes`: cannot be forged (`forge_asset_path.rs`) or mutated after validation (`mutate_asset_path.rs`).
- `ByteRange` has private `start`/`end`/`total_len`: cannot be forged (`forge_byte_range.rs`) or mutated past `total_len` (`mutate_byte_range.rs`).
- `AssetManifest` has private `prefix`/`entries`: cannot be forged with an invalid prefix (`forge_asset_manifest.rs`).

## Tested only (shell & runtime boundaries)

- `cascabel_assets_shell` (`assets/shell/src/lib.rs`) is proved memory/type-safe by Rattle's Rust dialect with 0 axioms, and tested functionally by `assets/shell/tests/shell_check.rs`: directory loading (`from_dir` with `.gz` sidecar detection and symlink refusal), in-memory `from_entries`, SHA-256 fingerprinting, `Href` lookup, `200`/`304`/`206`/`416`/`HEAD`, `gzip` negotiation, and traversal rejection.

## Trusted

- The Rattle compiler, AnTT proof checker, `@rattle//library/std`, and `//crypto:cascabel_crypto` (SHA-256 + `hex_encode`).
- OS filesystem metadata and reads (`std::fs::symlink_metadata`, `std::fs::read`) in `assets/shell/`.
