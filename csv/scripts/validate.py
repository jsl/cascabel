"""Reads cascabel_csv output back with Python's csv module, a reader that is not ours.

    python3 -I csv/scripts/validate.py DIR      check the files `csv_check --write DIR` wrote
    python3 -I csv/scripts/validate.py --model  check specs/Lib.antt (transcribed below as
                                                `spec_*`) against csv.reader, no compiler needed

For each delimiter (comma, tab, semicolon, pipe):
  * cases-NAME.csv must equal, byte for byte, the spec applied to CASES (this file's own copy
    of the fixed rows), and csv.reader must give CASES back (UTF-8, empty fields, quotes, CR,
    LF, delimiters inside fields);
  * random-NAME.csv must read back, through csv.reader, as the rows in random-NAME.hex, and
    must equal the spec applied to those rows.
Bytes are decoded as Latin-1 for the random files (one character per byte, so every byte
value round-trips) and as UTF-8 for the fixed cases. Reader settings: strict=True, the
default doublequote and quotechar, newline='' so CR and LF inside quotes are kept.
Exits 1 on any mismatch. Standard library only.
"""
import csv
import io
import random
import sys

DELIMS = {"comma": 44, "tab": 9, "semicolon": 59, "pipe": 124}

CASES = [
    ["id", "name", "note"],
    ["1", "plain", "ok"],
    ["2", "comma, inside", 'say "hi"'],
    ["3", "line\nbreak", "cr\rhere"],
    ["4", "", "trailing empty", ""],
    [""],
    [],
    ["5", "Ünïcødé – 日本語 🎉", "crlf\r\nend"],
    ["6", " leading space", "trailing space "],
    ["7", "=SUM(A1:A2)", "@cmd"],
    ["8", '"', '""'],
    ["9", "tab\there", "semi;colon", "pipe|bar"],
]


# --- specs/Lib.antt, transcribed (bytes in, bytes out) ---------------------------------

def spec_has_special(d, text):
    return any(c == 34 or c == d or c == 13 or c == 10 for c in text)


def spec_needs_quotes(d, text):
    return len(text) == 0 or spec_has_special(d, text)


def spec_doubled(text):
    out = bytearray()
    for c in text:
        out += b'""' if c == 34 else bytes([c])
    return bytes(out)


def spec_field(d, text):
    return b'"' + spec_doubled(text) + b'"' if spec_needs_quotes(d, text) else bytes(text)


def spec_row(d, fields):
    return bytes([d]).join(spec_field(d, f) for f in fields) + b"\r\n"


def spec_table(d, rows):
    return b"".join(spec_row(d, r) for r in rows)


# --- reading back -------------------------------------------------------------------------

def read(data, d, encoding):
    text = data.decode(encoding)
    return list(csv.reader(io.StringIO(text, newline=""), delimiter=chr(d), strict=True))


def read_hex(data):
    rows = []
    for line in data.decode("ascii").split("\n")[:-1]:
        rows.append([] if line == "" else [b"" if f == "-" else bytes.fromhex(f) for f in line.split(" ")])
    return rows


class Result:
    def __init__(self):
        self.checks = 0
        self.failed = 0

    def check(self, ok, what):
        self.checks += 1
        if not ok:
            self.failed += 1
            if self.failed <= 20:
                print("FAIL", what)


def compare_rows(res, got, want, what):
    res.check(len(got) == len(want), f"{what}: {len(got)} records read, {len(want)} written")
    for i, (g, w) in enumerate(zip(got, want)):
        res.check(g == w, f"{what}: record {i}: read {g!r}, wrote {w!r}")


def check_cases(res, name, d, data):
    want_bytes = [[f.encode("utf-8") for f in r] for r in CASES]
    res.check(data == spec_table(d, want_bytes), f"cases-{name}: bytes equal the spec")
    compare_rows(res, read(data, d, "utf-8"), CASES, f"cases-{name}")


def check_random(res, name, d, data, rows):
    res.check(data == spec_table(d, rows), f"random-{name}: bytes equal the spec")
    want = [[f.decode("latin-1") for f in r] for r in rows]
    compare_rows(res, read(data, d, "latin-1"), want, f"random-{name}")


def random_rows(rng, n):
    alphabet = [34, 44, 9, 59, 124, 13, 10, 32, 0, 97, 98, 122, 48, 200, 255, 39]
    rows = []
    for _ in range(n):
        rows.append([bytes(rng.choice(alphabet) if rng.random() < 0.67 else rng.randrange(256)
                           for _ in range(rng.randrange(9)))
                     for _ in range(rng.randrange(6))])
    return rows


def main(argv):
    res = Result()
    if argv == ["--model"]:
        rng = random.Random(20261219)
        for name, d in DELIMS.items():
            check_cases(res, name, d, spec_table(d, [[f.encode("utf-8") for f in r] for r in CASES]))
            rows = random_rows(rng, 3000)
            check_random(res, name, d, spec_table(d, rows), rows)
        label = "model (specs/Lib.antt transcribed)"
    elif len(argv) == 1:
        directory = argv[0]
        for name, d in DELIMS.items():
            with open(f"{directory}/cases-{name}.csv", "rb") as fh:
                check_cases(res, name, d, fh.read())
            with open(f"{directory}/random-{name}.csv", "rb") as fh:
                data = fh.read()
            with open(f"{directory}/random-{name}.hex", "rb") as fh:
                rows = read_hex(fh.read())
            res.check(len(rows) == 3000, f"random-{name}.hex has 3000 rows")
            check_random(res, name, d, data, rows)
        label = directory
    else:
        print(__doc__)
        return 2
    print(f"validate.py {label}: {res.checks} checks, {res.failed} failed")
    return 1 if res.failed else 0


if __name__ == "__main__":
    sys.exit(main(sys.argv[1:]))
