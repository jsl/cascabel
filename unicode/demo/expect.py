"""What demo/neutral.rs must print for an input file, computed with CPython's unicodedata.

Usage: python3 -I demo/expect.py INPUT
"""

import sys
import unicodedata as u

LIMIT = 256
for line in open(sys.argv[1], encoding="utf-8").read().splitlines():
    key = u.normalize("NFKC", line).casefold()
    if len(line.encode()) > LIMIT:
        key = "refused: InputTooLong"
    elif len(key.encode()) > LIMIT:
        key = "refused: OutputTooLong"
    digits = "".join("-" if u.decimal(c, None) is None else str(u.decimal(c)) for c in line)
    print(f"{u.normalize('NFC', line)}\t{key}\t{digits}")
