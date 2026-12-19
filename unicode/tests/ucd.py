"""Check an unproved Rattle build using pinned Unicode data, without unicodedata."""

import hashlib
import io
from pathlib import Path
import subprocess
import sys

BASE = "https://www.unicode.org/Public/15.0.0/ucd/"
PINS = {
    "NormalizationTest.txt": "fb9ac8cc154a80cad6caac9897af55a4e75176af6f4e2bb6edc2bf8b1d57f326",
    "CaseFolding.txt": "cdd49e55eae3bbf1f0a3f6580c974a0263cb86a6a08daa10fbf705b4808a56f7",
}


def rows(directory, name):
    contents = (directory / name).read_bytes()
    if hashlib.sha256(contents).hexdigest() != PINS[name]:
        raise ValueError(f"incorrect fixture digest for {BASE}{name}")
    for number, line in enumerate(contents.decode().splitlines(), 1):
        line = line.partition("#")[0].strip()
        if line and not line.startswith("@"):
            yield number, [field.strip() for field in line.split(";")]


def chars(field):
    return "".join(chr(int(code, 16)) for code in field.split())


def expect(stream, wanted, location):
    raw = wanted.encode()
    if stream.read(4) != len(raw).to_bytes(4, "big") or stream.read(len(raw)) != raw:
        raise ValueError(f"Unicode mismatch at {location}")


def check(binary, directory):
    # Full default folding selects common and full mappings, excluding
    # simple-only and Turkic alternatives. Unlisted scalars map to themselves.
    folds = {}
    for _, fields in rows(directory, "CaseFolding.txt"):
        if fields[1] in ("C", "F"):
            folds[chars(fields[0])] = chars(fields[2])
    tests = []
    for line, fields in rows(directory, "NormalizationTest.txt"):
        columns = [chars(f) for f in fields[:5]]
        expected = columns[3]
        folded = "".join(folds.get(c, c) for c in expected)
        for col, text in enumerate(columns, 1):
            if "\0" in text:
                raise ValueError("fixture contains test stream separator")
            tests.append((text, expected, folded, line, col))
    if len(folds) != 1530 or len(tests) != 95370:
        raise ValueError("incomplete Unicode 15.0.0 fixtures")
    result = subprocess.run(
        [binary, "--ucd"],
        input="\0".join(t[0] for t in tests).encode(),
        stdout=subprocess.PIPE,
        check=True,
        timeout=120,
    )
    stream = io.BytesIO(result.stdout)
    count = 0
    for cp in range(0x110000):
        if not 0xD800 <= cp <= 0xDFFF:
            ch = chr(cp)
            expect(stream, folds.get(ch, ch), f"U+{cp:04X}")
            count += 1
    for _, expected, folded, line, col in tests:
        expect(stream, expected, f"NFKC line {line} column {col}")
        expect(stream, folded, f"folded NFKC line {line} column {col}")
    if stream.read(1):
        raise ValueError("unexpected trailing bytes")
    print(f"Unicode 15.0.0 files matched {count} scalar folds and {len(tests)} NFKC and folded pairs")


if __name__ == "__main__":
    check(sys.argv[1], Path(sys.argv[2]))
