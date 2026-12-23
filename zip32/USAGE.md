# `shed_zip32`: deterministic ZIP32 STORE archive writer and reader

`shed_zip32` is a standalone, std-only plain Rattle crate (`//zip32:shed_zip32`) implementing a strict, deterministic ZIP32 STORE archive writer, layout planner, IEEE 802.3 CRC-32 calculator, and in-memory archive reader. It has zero spreadsheet/XLSX dependencies and performs no filesystem I/O or extraction.

## Supported profile

- **Format**: ZIP32 (APPNOTE 6.3.x), **STORE** only (`compression_method = 0`, uncompressed bytes stored verbatim).
- **Deterministic headers**: writer emits `version_needed = 20`, `version_made_by = 20`, `flags = 0`, `dos_time = 0` (00:00:00), `dos_date = 33` (1980-01-01), no extra fields, no file/archive comments, no data descriptors, and zero external/internal attributes.
- **Reader interoperability**: `parse_archive` ignores `version_made_by`, `internal_attr`, and `external_attr` in central directory records so archives emitted by standard tools such as Python `zipfile` can be read, while still requiring `version_needed <= 20`, `flags = 0`, `method = 0`, `extra_len = 0`, `comment_len = 0`, and `disk = 0`.

### Explicit exclusions

Not supported (refused by the parser; never emitted by the writer):

- DEFLATE or any compression method other than STORE (`0`).
- ZIP64 extensions, sentinels (`0xFFFF` entry count, `0xFFFFFFFF` sizes or offsets), and archives exceeding 4,294,967,295 bytes.
- Encryption, general-purpose bit flags (including data descriptors and UTF-8 flag bit 11).
- Multi-disk / spanned archives (`disk != 0` or `cd_disk != 0`).
- Extra fields, file comments, archive comments, or trailing/gap bytes between sections.
- Filesystem extraction, path resolution, symlink handling, or archive modification in place.

## Limits

| Constant | Value | Meaning |
| --- | ---: | --- |
| `limits::MAX_ENTRIES` | `65534` | Maximum entry count (`< 0xFFFF`, avoiding the ZIP64 sentinel) |
| `limits::MAX_U16` | `65535` | Maximum entry name length in bytes |
| `limits::MAX_U32` | `4294967295` | Maximum total archive size (`<= 4294967295`); individual entry payload sizes, local offsets, CD size, and CD offset must be strictly `< 4294967295` (`0xFFFFFFFF` is rejected as the ZIP64 sentinel) |
| `limits::LOCAL_HEADER_FIXED` | `30` | Fixed local file header size before entry name |
| `limits::CENTRAL_HEADER_FIXED` | `46` | Fixed central directory header size before entry name |
| `limits::EOCD_FIXED` | `22` | Fixed end-of-central-directory record size |

The metadata helper and both header parsers reject equal sizes of `0xFFFFFFFF` as `UnsupportedProfile` for otherwise valid stored entries. Mismatched sizes still give `SizeMismatch` in the helper.

All layout arithmetic is widened to `u64` before checking limits so boundary calculations around `65534`, `65535`, and `4294967295` cannot overflow or wrap.

The reader materializes entry names and data in memory. Duplicate detection can
take quadratic work in the entry count. Callers handling external input should
bound archive bytes and entry counts before parsing. This version exposes no
caller-configurable resource budget. A successful parse gives no permission to
extract files or trust platform attributes.

## Relative-name byte semantics

`name::valid_entry_name(name: &[u8]) -> bool` accepts `name` if and only if:

- Byte length is `1..=65535`.
- Every byte is printable ASCII `33..=126`, excluding `\` (`92`) and `:` (`58`) (so no NUL/control bytes, space, DEL, non-ASCII, backslash separators, or Windows drive prefixes).
- `/` (`47`) separates **non-empty** segments (no leading `/`, no trailing `/`, no `//`).
- No segment is `.` or `..`.

Duplicate entry names (exact byte equality) are refused by `ZipWriter::add`, `write_archive`, and `parse_archive`.

## Error codes

Do not match on human-readable text; use `err.code() -> &'static str`:

| Variant (`error::Error`) | `code()` | Meaning |
| --- | --- | --- |
| `TooLarge` | `"zip32.too_large"` | Entry size or total archive size would exceed `4294967295` bytes |
| `TooManyEntries` | `"zip32.too_many_entries"` | Entry count would exceed `65534` |
| `NameTooLong` | `"zip32.name_too_long"` | Entry name length exceeds `65535` bytes |
| `BadEntryName` | `"zip32.bad_entry_name"` | Empty name, disallowed byte, leading/trailing/empty `/` segment, `.`, or `..` |
| `DuplicateEntryName` | `"zip32.duplicate_entry_name"` | Exact byte-equal entry name already present |
| `Truncated` | `"zip32.truncated"` | Input ends before required header, name, payload, or EOCD bytes |
| `BadSignature` | `"zip32.bad_signature"` | Unexpected local (`0x04034b50`), central (`0x02014b50`), or EOCD (`0x06054b50`) signature |
| `UnsupportedProfile` | `"zip32.unsupported_profile"` | Non-STORE method, non-zero flags/extra/comment/disk, `version_needed > 20`, or ZIP64 sentinel |
| `CrcMismatch` | `"zip32.crc_mismatch"` | Computed IEEE 802.3 CRC-32 does not match central/local header checksum |
| `HeaderMismatch` | `"zip32.header_mismatch"` | Local and central headers or entry names disagree |
| `TrailingBytes` | `"zip32.trailing_bytes"` | Unconsumed gap or trailing bytes before CD or EOCD |
| `SizeMismatch` | `"zip32.size_mismatch"` | Compressed size does not equal uncompressed size |
| `BadOffset` | `"zip32.bad_offset"` | `cd_offset + cd_size != eocd_pos` or central `local_offset` does not match sequential local cursor |

## Minimal usage

Adapted from `zip32/examples/archive_demo.rs` (standalone `std` + `shed_zip32`):

```rust
use shed_zip32::crc::{crc32, Crc32Hasher};
use shed_zip32::error::Error;
use shed_zip32::reader::parse_archive;
use shed_zip32::writer::ZipWriter;

fn build_and_verify() -> Result<Vec<u8>, Error> {
    let mut writer = ZipWriter::new();
    writer.add(b"manifest.txt", b"archive=shed_zip32_demo\nformat=store\n")?;
    writer.add(b"data/notes.txt", b"deterministic ZIP32 STORE demo payload\n")?;
    writer.add(b"data/empty.bin", b"")?;

    // Unsafe paths and duplicates fail with unchanged writer state.
    assert_eq!(writer.add(b"../escape.txt", b"blocked"), Err(Error::BadEntryName));
    assert_eq!(writer.add(b"manifest.txt", b"duplicate"), Err(Error::DuplicateEntryName));
    assert_eq!(writer.count(), 3);

    let bytes = writer.finish();
    let parsed = parse_archive(bytes.as_slice())?;
    assert_eq!(parsed.len(), 3);
    assert_eq!(parsed[0].crc32(), crc32(parsed[0].data()));

    let mut hasher = Crc32Hasher::new();
    let payload = parsed[1].data();
    hasher.update(&payload[..payload.len() / 2]);
    hasher.update(&payload[payload.len() / 2..]);
    assert_eq!(hasher.finish(), parsed[1].crc32());
    Ok(bytes)
}
```

Run the demo and self-check via:

```sh
tools/agent/build zip32
"$CASCABEL_AGENT_OUT/zip32_demo" --self-check
"$CASCABEL_AGENT_OUT/zip32_demo" "$CASCABEL_AGENT_OUT/demo.zip"
```

## What is proved, enforced by types, tested, and not covered

See `PROOF-STATUS.md` for the full inventory, named AnTT theorems, SHA-256 hashes, and verification logs.

| Claim | Status |
| --- | --- |
| All 117 `pub fn` items are `#[total]` (terminate; no arithmetic overflow, out-of-bounds access, or panic) | **Proved** (`//zip32:shed_zip32`) |
| All 117 public functions have checked `ensures` clauses | **Proved** (`//zip32:shed_zip32`) |
| Checked `u64` layout limits, contiguity, pairwise body disjointness, CD-after-bodies, and unique local offsets | **Proved** (`LayoutLemmas.antt`, `Lemmas.antt`, `limits.rt`, `layout.rt`) |
| Relative-name DFA equivalence to structural segment spec and exact duplicate-refusal semantics | **Proved** (`NameLemmas.antt`, `name.rt`) |
| Little-endian and strict header codec round-trips and truncation checks | **Proved** (`CodecLemmas.antt`, `codec.rt`) |
| IEEE 802.3 CRC-32 bit/byte step, append homomorphism, and check-vector proof | **Proved** (`CrcLemmas.antt`, `crc.rt`) |
| `ZipWriter`, `write_archive`, `parse_archive`, and `roundtrip_verify` exact write/parse equivalence & unchanged state on error | **Proved** (`RoundTripLemmas.antt`, `Invariants.antt`, `Lib.antt`, `writer.rt`, `reader.rt`) |
| Private struct fields prevent forging `LayoutCursor`, headers, `ZipWriter`, or `ParsedEntry` from outside the crate | **Enforced by types** (`broken/forge_*.rs`) |
| Interop with Python `zipfile` / `zlib`, 47 corruption mutations, XLSX byte-identity comparison, standalone demo | **Tested** (`self_check.rs`, `validate.py`, `compare_xlsx.rs`, `archive_demo.rs`) |
| Contract lock (`CONTRACTS.lock`) and Shed publication/admission | **Not covered** (`Shed.toml` is `candidate-unreviewed`; human review required) |
| Live 4 GiB buffer allocation / end-to-end 4 GiB archive test | **Not covered** (boundary arithmetic proved & tested in widened `u64`) |
| External GUI apps (Excel, LibreOffice, openpyxl) on `demo.zip` | **Not covered** |
| Filesystem extraction, DEFLATE, ZIP64, encryption, comments, extra fields, data descriptors | **Not covered** (excluded by profile) |
