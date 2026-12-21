"""Byte equality of two generated outputs: generate.py (CPython) against generate_ucd.py (UCD files).

Usage: python3 -I tests/ucd_tables.py REFERENCE_DIR CANDIDATE_DIR

Compares the eight transform tables and lib.rs, grapheme.txt and grapheme.rs when the reference
holds them, and word.txt and word.rs when the reference holds them, byte for byte. Exit status 0 means every file is identical. On a
difference it names the file and the first differing byte offset (and, for a fixed-width table,
the record), so a wrong table cannot pass unnoticed.
"""

from pathlib import Path
import sys

TABLES = ["props.txt", "pairs.txt", "nfkd.txt", "fold.txt", "values.txt", "nfd.txt", "nfd_values.txt",
          "digits.txt"]
GRAPHEME = ["grapheme.txt"]
WORD = ["word.txt"]
SOURCES = ["lib.rs", "LICENSE-UNICODE"]
WIDTH = {"props.txt": 9, "pairs.txt": 18, "nfkd.txt": 14, "fold.txt": 14, "nfd.txt": 14, "digits.txt": 6,
         "grapheme.txt": 8, "word.txt": 8}


def main():
    reference, candidate = Path(sys.argv[1]), Path(sys.argv[2])
    names = TABLES + SOURCES
    if (reference / "grapheme.txt").exists():
        names += GRAPHEME + ["grapheme.rs"]
    if (reference / "word.txt").exists():
        names += WORD + ["word.rs"]
    tables = 0
    for name in names:
        want = (reference / name).read_bytes()
        if not (candidate / name).exists():
            raise SystemExit(f"ucd_tables: {name} missing from {candidate.name}")
        got = (candidate / name).read_bytes()
        if want != got:
            offset = next((i for i, (a, b) in enumerate(zip(want, got)) if a != b), min(len(want), len(got)))
            where = ""
            if name in WIDTH:
                w = WIDTH[name]
                record = offset // w
                where = (f", record {record}: reference {want[record * w:record * w + w]!r}, "
                         f"candidate {got[record * w:record * w + w]!r}")
            raise SystemExit(f"ucd_tables: {name} differs at byte {offset} (lengths {len(want)} and "
                             f"{len(got)}){where}")
        tables += name.endswith(".txt")
    print(f"ucd_tables: all {tables} tables and {len(names) - tables} source files are byte-identical "
          f"({', '.join(names)})")


if __name__ == "__main__":
    main()
