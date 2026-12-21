"""Opt-in: the NFKC_Casefold table for identifier caseless matching (D147), from the official file.

Usage: python3 -I unicode/generate_nfkc_casefold.py OUT_DIR UCD_DIR

This step is separate from generate.py on purpose. CPython's unicodedata has no NFKC_Casefold
property, and a consumer who does not use identifier caseless matching runs generate.py exactly
as before and never needs this file. OUT_DIR must already hold the lib.rs that generate.py (or
generate_ucd.py 15.0.0) wrote, stating UNICODE_VERSION 15.0.0; no file of that step is touched.

It reads only DerivedNormalizationProps.txt from UCD_DIR, after checking the SHA-256 pinned in
versions/15.0.0/sources.sha256 and the version named in the file's header, and writes:

- nfkc_cf.txt         fixed-width ASCII records of 20 hex digits, sorted by first code point: the
                      first and last code point of a data line's range (6 digits each), the offset
                      of its mapping in nfkc_cf_values.txt (6 digits) and the mapping's UTF-8
                      length (2 digits; 0 when the line maps to nothing);
- nfkc_cf_values.txt  the distinct mappings, UTF-8, concatenated in order of first use;
- LICENSE-UNICODE     the Unicode license, which these derived tables carry (a copy of
                      unicode/LICENSE-UNICODE, the file generate.py also writes).

Both are pinned in tests/data-nfkc-cf.sha256. Build lib.rs with the feature `nfkc_casefold` to
compile the functions that read them. Scalars in no record map to themselves (the file's
`@missing` line for NFKC_CF). Every check runs before anything is written: a refusal writes no
file.
"""

import hashlib
from pathlib import Path
import shutil
import sys

HERE = Path(__file__).resolve().parent
VERSION = "15.0.0"
NAME = "DerivedNormalizationProps.txt"
LIB_LINES = [
    f'pub const UNICODE_VERSION: &str = "{VERSION}";',
    'const NFKC_CF: &str = include_str!("nfkc_cf.txt");',
    'const NFKC_CF_VALUES: &str = include_str!("nfkc_cf_values.txt");',
]


def refuse(message):
    raise SystemExit(f"generate_nfkc_casefold: {message}")


def pinned_digest():
    for line in (HERE / "versions" / VERSION / "sources.sha256").read_text().splitlines():
        digest, name = line.split("  ")
        if name == NAME:
            return digest
    refuse(f"versions/{VERSION}/sources.sha256 pins no {NAME}")


def records(ucd):
    """(first, last, mapping) for every NFKC_CF data line, sorted, after the input checks."""
    contents = (ucd / NAME).read_bytes()
    if hashlib.sha256(contents).hexdigest() != pinned_digest():
        refuse(f"{NAME} does not match its pinned SHA-256")
    text = contents.decode()
    if f"# DerivedNormalizationProps-{VERSION}.txt" not in text.splitlines()[0]:
        refuse(f"{NAME} does not name Unicode {VERSION} in its header")
    if "# @missing: 0000..10FFFF; NFKC_CF; <code point>" not in text.splitlines():
        refuse("the NFKC_CF default is not <code point>")
    found = []
    for line in text.splitlines():
        fields = [field.strip() for field in line.partition("#")[0].split(";")]
        if len(fields) < 2 or fields[1] != "NFKC_CF":
            continue
        if len(fields) != 3:
            refuse(f"unexpected NFKC_CF line {line!r}")
        first, _, last = fields[0].partition("..")
        mapping = "".join(chr(int(code, 16)) for code in fields[2].split())
        found.append((int(first, 16), int(last or first, 16), mapping))
    found.sort()
    for (_, last, _), (first, _, _) in zip(found, found[1:]):
        if first <= last:
            refuse(f"overlapping NFKC_CF ranges at U+{first:04X}")
    for first, last, mapping in found:
        if not 0 <= first <= last <= 0x10FFFF:
            refuse(f"NFKC_CF range out of bounds at U+{first:04X}")
        if any(0xD800 <= ord(c) <= 0xDFFF for c in mapping):
            refuse(f"NFKC_CF of U+{first:04X} holds a surrogate")
        if len(mapping.encode()) > 0xFF:
            refuse(f"NFKC_CF of U+{first:04X} is longer than 255 bytes")
    return found


def generate(out, ucd):
    lib = out / "lib.rs"
    if not lib.is_file():
        refuse(f"{out} holds no lib.rs; run generate.py first")
    source = lib.read_text()
    for line in LIB_LINES:
        if source.count(line) != 1:
            refuse(f"{lib} does not state {line!r}")
    found = records(ucd)
    values, offsets, rows = bytearray(), {}, []
    for first, last, mapping in found:
        raw = mapping.encode()
        if raw not in offsets:
            offsets[raw] = len(values)
            values += raw
        rows.append(f"{first:06x}{last:06x}{offsets[raw]:06x}{len(raw):02x}")
    if len(values) > 0xFFFFFF:
        refuse("nfkc_cf_values.txt is too long for 6-digit offsets")
    (out / "nfkc_cf.txt").write_bytes("".join(rows).encode("ascii"))
    (out / "nfkc_cf_values.txt").write_bytes(bytes(values))
    shutil.copyfile(HERE / "LICENSE-UNICODE", out / "LICENSE-UNICODE")
    removed = sum(last - first + 1 for first, last, mapping in found if not mapping)
    mapped = sum(last - first + 1 for first, last, _ in found)
    print(f"generate_nfkc_casefold: Unicode {VERSION}: {len(found)} NFKC_CF lines, {mapped} scalars mapped "
          f"({removed} to nothing), {len(offsets)} distinct mappings ({len(values)} bytes)")


if __name__ == "__main__":
    if len(sys.argv) != 3:
        raise SystemExit(__doc__)
    generate(Path(sys.argv[1]), Path(sys.argv[2]))
