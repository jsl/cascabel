"""Check an unproved Rattle build using pinned Unicode data, without unicodedata.

Usage: python3 tests/ucd.py UNICODE_CHECK UCD_DIR [VERSION]

This is the *independent reference test*: it parses the official Unicode files and never
imports unicodedata, which generate.py uses to build the tables. VERSION defaults to 15.0.0, whose
digests are pinned below. For another version (a build from generate_ucd.py) the digests come from
unicode/versions/VERSION/sources.sha256 and fixtures.sha256. CaseFolding.txt and UnicodeData.txt
are also inputs of generate_ucd.py, so for such a build those two checks share the data source
with generation (this script parses them on its own); NormalizationTest.txt never feeds
generation.

- NormalizationTest.txt: every row's NFC and NFKC conformance invariants, and the rule that each
  scalar not listed in Part 1 is unchanged by NFC and NFKC.
  unicode_check --ucd also asserts that `bounded` and `bounded_utf8` equal the unbounded
  functions on every one of those strings at exact limits, and refuse one byte under them.
- CaseFolding.txt: default full case folding (statuses C and F) of every scalar, and of each
  row's NFKC column.
- UnicodeData.txt: the decimal digit value (field 6) of every scalar, which must be present
  exactly for general category Nd.
"""

import hashlib
import io
from pathlib import Path
import subprocess
import sys

VERSION = "15.0.0"
BASE = "https://www.unicode.org/Public/15.0.0/ucd/"
PINS = {
    "NormalizationTest.txt": "fb9ac8cc154a80cad6caac9897af55a4e75176af6f4e2bb6edc2bf8b1d57f326",
    "CaseFolding.txt": "cdd49e55eae3bbf1f0a3f6580c974a0263cb86a6a08daa10fbf705b4808a56f7",
    "UnicodeData.txt": "806e9aed65037197f1ec85e12be6e8cd870fc5608b4de0fffd990f689f376a73",
}
# Completeness of the 15.0.0 fixtures: default folds, NormalizationTest.txt strings, Nd scalars.
EXPECTED_COUNTS = {"15.0.0": (1530, 95370, 680)}


def use_version(version):
    """Take the pins of another version from unicode/versions/VERSION."""
    global VERSION, BASE
    if version == VERSION:
        return
    VERSION, BASE = version, f"https://www.unicode.org/Public/{version}/ucd/"
    PINS.clear()
    for kind in ("sources", "fixtures"):
        path = Path(__file__).resolve().parent.parent / "versions" / version / f"{kind}.sha256"
        for line in path.read_text().splitlines():
            digest, name = line.split("  ")
            PINS[name] = digest


def lines(directory, name):
    contents = (directory / name).read_bytes()
    if hashlib.sha256(contents).hexdigest() != PINS[name]:
        raise ValueError(f"incorrect fixture digest for {BASE}{name}")
    return enumerate(contents.decode().splitlines(), 1)


def rows(directory, name):
    """Data rows as (line number, part, fields); `part` is the last @Part line seen."""
    part = None
    for number, line in lines(directory, name):
        line = line.partition("#")[0].strip()
        if line.startswith("@"):
            part = line
        elif line:
            yield number, part, [field.strip() for field in line.split(";")]


def chars(field):
    return "".join(chr(int(code, 16)) for code in field.split())


def expect(stream, wanted, location):
    raw = wanted.encode()
    if stream.read(4) != len(raw).to_bytes(4, "big") or stream.read(len(raw)) != raw:
        raise ValueError(f"Unicode mismatch at {location}")


def decimal_digits(directory):
    """Decimal digit value per code point from UnicodeData.txt; raises unless it is present
    exactly for general category Nd. Ranges (First/Last) are expanded."""
    digits, first = {}, None
    for _, _, fields in rows(directory, "UnicodeData.txt"):
        cp, name, category, decimal = int(fields[0], 16), fields[1], fields[2], fields[6]
        if name.endswith(", First>"):
            first = cp
            continue
        span = range(first, cp + 1) if name.endswith(", Last>") else range(cp, cp + 1)
        first = None
        if (category == "Nd") != (decimal != ""):
            raise ValueError(f"decimal field and Nd disagree at U+{cp:04X}")
        if decimal:
            if not 0 <= int(decimal) <= 9:
                raise ValueError(f"decimal digit out of range at U+{cp:04X}")
            for c in span:
                digits[c] = int(decimal)
    return digits


def check(binary, directory):
    # Full default folding selects common and full mappings, excluding
    # simple-only and Turkic alternatives. Unlisted scalars map to themselves.
    folds = {}
    for _, _, fields in rows(directory, "CaseFolding.txt"):
        if fields[1] in ("C", "F"):
            folds[chars(fields[0])] = chars(fields[2])
    digits = decimal_digits(directory)
    tests, part1 = [], {}
    for line, part, fields in rows(directory, "NormalizationTest.txt"):
        columns = [chars(f) for f in fields[:5]]
        if part == "@Part1":
            if len(columns[0]) != 1 or columns[0] in part1:
                raise ValueError(f"unexpected Part 1 row at line {line}")
            part1[columns[0]] = (columns[1], columns[3])
        nfc_expected = [columns[1]] * 3 + [columns[3]] * 2
        folded = "".join(folds.get(c, c) for c in columns[3])
        for col, text in enumerate(columns, 1):
            if "\0" in text:
                raise ValueError("fixture contains test stream separator")
            tests.append((text, columns[3], folded, nfc_expected[col - 1], line, col))
    if VERSION in EXPECTED_COUNTS and (len(folds), len(tests), len(digits)) != EXPECTED_COUNTS[VERSION]:
        raise ValueError(f"incomplete Unicode {VERSION} fixtures")
    result = subprocess.run(
        [binary, "--ucd"],
        input="\0".join(t[0] for t in tests).encode(),
        stdout=subprocess.PIPE,
        check=True,
        timeout=600,
    )
    stream = io.BytesIO(result.stdout)
    count = invariant = 0
    for cp in range(0x110000):
        if 0xD800 <= cp <= 0xDFFF:
            continue
        ch = chr(cp)
        value = digits.get(cp)
        if stream.read(1) != bytes([255 if value is None else value]):
            raise ValueError(f"decimal digit mismatch at U+{cp:04X}")
        expect(stream, folds.get(ch, ch), f"fold U+{cp:04X}")
        # NormalizationTest.txt: a scalar not listed in Part 1 is unchanged by every form.
        nfc, nfkc = part1.get(ch, (ch, ch))
        invariant += ch not in part1
        expect(stream, nfc, f"NFC U+{cp:04X}")
        expect(stream, nfkc, f"NFKC U+{cp:04X}")
        count += 1
    for _, nfkc, folded, nfc, line, col in tests:
        expect(stream, nfkc, f"NFKC line {line} column {col}")
        expect(stream, folded, f"folded NFKC line {line} column {col}")
        expect(stream, nfc, f"NFC line {line} column {col}")
    if stream.read(1):
        raise ValueError("unexpected trailing bytes")
    print(
        f"Unicode {VERSION} files matched {count} scalar folds, {count} decimal digit values "
        f"({len(digits)} Nd), {len(part1)} Part 1 scalars and {invariant} NFC/NFKC-invariant scalars, "
        f"and {len(tests)} NFC, NFKC and folded NFKC triples"
    )


if __name__ == "__main__":
    if len(sys.argv) > 3:
        use_version(sys.argv[3])
    check(sys.argv[1], Path(sys.argv[2]))
