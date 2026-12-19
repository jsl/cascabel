#!/usr/bin/env python3
"""Differential and roundtrip tests of shed_uuid against Python's standard library.

    python3 -I uuid/scripts/differential.py BINARY [--seed N] [--count N]

BINARY is the built `uuid_check`. Standard library only (uuid, re, random, subprocess).

The reference: Python's `uuid.UUID(s)` also accepts braces, a `urn:uuid:` prefix and the
32-digit form, so it is gated by a strict regular expression for the canonical 8-4-4-4-12
form (either case). For an accepted input the expected output is `str(uuid.UUID(s))` (lower
case); for a refused one the error code is derived here, independently, in the documented
order: length, then dashes, then hex digits.

Three sources of inputs, all seeded and so reproducible:
  1. vectors/good.txt and vectors/bad.txt (fixed vectors with the expected answers);
  2. Python-generated: random 128-bit values (and the nil and max values) as str() and
     upper-case text, with mutations, sent through `uuid_check --stdin`;
  3. Rattle-generated: `uuid_check --emit SEED N`, each line checked here.
Prints `N checks, M failed`; exits 1 on any failure.
"""
import os
import random
import re
import subprocess
import sys
import uuid

CANON = re.compile(rb"[0-9a-fA-F]{8}-[0-9a-fA-F]{4}-[0-9a-fA-F]{4}-[0-9a-fA-F]{4}-[0-9a-fA-F]{12}")
HEX = frozenset(b"0123456789abcdefABCDEF")
HERE = os.path.dirname(os.path.abspath(__file__))


def expected(raw: bytes) -> str:
    if len(raw) != 36:
        return "ERR:uuid.bad_length"
    if any(raw[i] != 45 for i in (8, 13, 18, 23)):
        return "ERR:uuid.bad_dash"
    if not CANON.fullmatch(raw):
        assert any(raw[i] not in HEX for i in range(36) if i not in (8, 13, 18, 23))
        return "ERR:uuid.bad_hex_digit"
    return str(uuid.UUID(raw.decode("ascii")))


def to_line(raw: bytes) -> str:
    return raw.hex() if raw else "-"


def from_line(h: str) -> bytes:
    return b"" if h == "-" else bytes.fromhex(h)


class Checks:
    def __init__(self):
        self.passed = 0
        self.failed = 0

    def check(self, ok, what):
        if ok:
            self.passed += 1
        else:
            self.failed += 1
            if self.failed <= 40:
                print("FAIL", what)


def mutate(rng: random.Random, raw: bytes) -> bytes:
    b = bytearray(raw)
    k = rng.randrange(8)
    if k == 0:
        b[rng.randrange(len(b))] = rng.randrange(256)
    elif k == 1:
        del b[rng.randrange(len(b))]
    elif k == 2:
        b.insert(rng.randrange(len(b) + 1), rng.choice(b"0123456789abcdef-"))
    elif k == 3:
        return b"{" + raw + b"}"
    elif k == 4:
        return b"urn:uuid:" + raw
    elif k == 5:
        return raw.replace(b"-", b"")
    elif k == 6:
        return raw + rng.choice([b" ", b"\n", b"\x00"])
    else:
        p = rng.choice([8, 13, 18, 23])
        b[p], b[p - 1] = b[p - 1], b[p]
    return bytes(b)


def run_stdin(binary, inputs):
    data = "".join(to_line(r) + "\n" for r in inputs)
    out = subprocess.run([binary, "--stdin"], input=data, capture_output=True, text=True, check=True).stdout
    lines = out.splitlines()
    if len(lines) != len(inputs):
        raise SystemExit(f"uuid_check --stdin answered {len(lines)} lines for {len(inputs)} inputs")
    return [ln.split(" ", 1) for ln in lines]


def main(argv):
    if len(argv) < 2:
        print(__doc__)
        return 2
    binary = argv[1]
    seed = 20261219
    count = 20000
    if "--seed" in argv:
        seed = int(argv[argv.index("--seed") + 1])
    if "--count" in argv:
        count = int(argv[argv.index("--count") + 1])
    c = Checks()

    # 1. Fixed vectors.
    inputs, wants = [], []
    for name in ("good.txt", "bad.txt"):
        with open(os.path.join(HERE, "..", "vectors", name), encoding="utf-8") as f:
            for line in f:
                if not line.strip() or line.startswith("#"):
                    continue
                inp, want = line.rstrip("\n").split("\t")
                raw = from_line(inp)
                c.check(expected(raw) == want, f"vector {inp!r}: Python reference says {expected(raw)}, file says {want}")
                inputs.append(raw)
                wants.append(want)
    for (h, got), want in zip(run_stdin(binary, inputs), wants):
        c.check(got == want, f"vector {h}: got {got}, want {want}")
    fixed = len(inputs)

    # 2. Python-generated values, roundtrips and mutations.
    rng = random.Random(seed)
    values = [uuid.UUID(int=0), uuid.UUID(int=(1 << 128) - 1)]
    values += [uuid.UUID(int=rng.getrandbits(128)) for _ in range(count)]
    inputs = []
    for u in values:
        s = str(u).encode()
        inputs.append(s)
        inputs.append(s.upper())
        inputs.append(bytes(ch - 32 if 97 <= ch <= 102 and rng.random() < 0.5 else ch for ch in s))
        inputs.append(mutate(rng, s))
    for (h, got), raw in zip(run_stdin(binary, inputs), inputs):
        c.check(got == expected(raw), f"python input {h}: got {got}, want {expected(raw)}")
        if not got.startswith("ERR:"):
            # format(parse(t)) is the lower-case text, and it names the same 128-bit value.
            c.check(uuid.UUID(got).int == uuid.UUID(raw.decode()).int and got == got.lower(), f"roundtrip {h}")

    # 3. Rattle-generated inputs.
    out = subprocess.run([binary, "--emit", str(seed), str(count)], capture_output=True, text=True, check=True).stdout
    emitted = out.splitlines()
    c.check(len(emitted) == count, "emit count")
    accepted = 0
    for line in emitted:
        h, got = line.split(" ", 1)
        want = expected(from_line(h))
        accepted += not got.startswith("ERR:")
        c.check(got == want, f"rattle input {h}: got {got}, want {want}")

    print(f"differential: {fixed} fixed vectors, {len(inputs)} Python inputs, {len(emitted)} Rattle inputs "
          f"({accepted} accepted), seed {seed}")
    print(f"{c.passed + c.failed} checks, {c.failed} failed")
    return 1 if c.failed else 0


if __name__ == "__main__":
    sys.exit(main(sys.argv))
