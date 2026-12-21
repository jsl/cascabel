"""Cross-check of caseless matching against CPython. NOT independent: see below.

Usage: python3 -I tests/caseless_cpython.py CASELESS_CHECK [--identifier]

CPython 3.12's unicodedata (Unicode 15.0.0) is the data source of generate.py, so agreement here
shares the data source with the tables; the independent test is tests/caseless_ucd.py, against
the official files. CPython has equivalents for NFD and NFKD (unicodedata.normalize) and for
toCasefold (str.casefold, default full case folding), so the keys are, from the definitions:

  D144  s.casefold()
  D145  NFD(NFD(s).casefold())
  D146  NFKD(NFKD(NFD(s).casefold()).casefold())

CPython has no NFKC_Casefold, so D147 is not checked here (with --identifier, CASELESS_CHECK's
D147 output is read and skipped). Checked: every scalar and a seeded corpus of strings (hard
cases, scalars from the case-folding and combining-mark ranges in random combinations), with
caseless_check also checking every bounded form on each. Then the predicates (`--pairs`): each of
those strings against its upper-case, lower-case and swapped-case forms and against the next
string, and seeded pure-ASCII strings against their case variants and one-character changes (the
ASCII fast paths of the predicates); the D144 to D146 bits must equal the equality of the CPython
keys. It runs without any Unicode fixture.
"""

import io
import random
import subprocess
import sys
import unicodedata

SEED = 1220
STRINGS = 20000
ASCII_STRINGS = 2000


def keys(text):
    nfd = unicodedata.normalize("NFD", text)
    return (
        unicodedata.normalize("NFD", text),
        unicodedata.normalize("NFKD", text),
        text.casefold(),
        unicodedata.normalize("NFD", nfd.casefold()),
        unicodedata.normalize("NFKD", unicodedata.normalize("NFKD", nfd.casefold()).casefold()),
    )


def corpus():
    if unicodedata.unidata_version != "15.0.0":
        raise SystemExit(f"caseless_cpython: CPython has Unicode {unicodedata.unidata_version}, not 15.0.0")
    rng = random.Random(SEED)
    pool = [chr(c) for c in range(0x10FFFF) if not 0xD800 <= c <= 0xDFFF
            and (chr(c).casefold() != chr(c) or unicodedata.combining(chr(c))
                 or unicodedata.decomposition(chr(c)))]
    pool += list("aAiIsS\u0345\u0130\u0131\u00df\u1e9e\u200b\u00ad")
    texts = ["", "\u00df", "\u1e9e", "\u03a3\u0391\u03a3", "a\u0345\u0301", "\u0345\u0313", "\u03ab\u0301",
             "\u03b0", "S\u015a", "\u1e9e\u0301", "\u03a9\u1fd6", "\u1ffc\u0342", "\u0130", "\u0131", "\ufb03",
             "\u13f8", "\uab70", "\U00010400", "\U0001e900", "\uac01", "\uff21", "\u3392", "\ufdfa"]
    texts += ["".join(rng.choice(pool) for _ in range(rng.randint(1, 5))) for _ in range(STRINGS)]
    return pool, texts


def pairs(texts):
    """Pairs of strings for the predicates: case variants and neighbours of the corpus, and pure ASCII
    strings against case variants and near misses (its own seed, so the corpus above is unchanged)."""
    rng = random.Random(SEED + 1)
    out = []
    for index, text in enumerate(texts):
        out += [(text, text.upper()), (text, text.lower()), (text, text.swapcase()),
                (text, texts[(index + 1) % len(texts)])]
    letters = "abcdefghijklmnopqrstuvwxyzABCDEFGHIJKLMNOPQRSTUVWXYZ0123456789 @[`{-_~"
    for _ in range(ASCII_STRINGS):
        text = "".join(rng.choice(letters) for _ in range(rng.randint(0, 8)))
        swapped = "".join(c.swapcase() if rng.random() < 0.5 else c for c in text)
        out += [(text, swapped), (text, text.upper()), (text, swapped + rng.choice(letters))]
        if text:
            at = rng.randrange(len(text))
            out.append((text, swapped[:at] + rng.choice(letters) + swapped[at + 1:]))
    return out


def check_pairs(binary, texts):
    tested = pairs(texts)
    result = subprocess.run([binary, "--pairs"], input="\0".join(s for pair in tested for s in pair).encode(),
                            stdout=subprocess.PIPE, check=True, timeout=1800)
    if len(result.stdout) != len(tested):
        raise SystemExit("caseless_cpython: wrong number of pair results")
    matched = [0, 0, 0]
    for (a, b), bits in zip(tested, result.stdout):
        ka, kb = keys(a)[2:], keys(b)[2:]
        for k in range(3):
            if bool(bits >> k & 1) != (ka[k] == kb[k]):
                raise SystemExit(f"caseless_cpython: the D{144 + k} match of {a!r} and {b!r} is {bool(bits >> k & 1)}, "
                                 f"CPython's keys give {ka[k] == kb[k]}")
            matched[k] += ka[k] == kb[k]
    ascii_pairs = sum(a.isascii() and b.isascii() for a, b in tested)
    return len(tested), ascii_pairs, matched


def main():
    binary = sys.argv[1]
    outputs = 6 if "--identifier" in sys.argv[2:] else 5
    pool, texts = corpus()
    result = subprocess.run([binary, "--stream"], input="\0".join(texts).encode(), stdout=subprocess.PIPE,
                            check=True, timeout=1800)
    stream = io.BytesIO(result.stdout)
    names = ["nfd", "nfkd", "D144", "D145", "D146"]
    scalars = [chr(c) for c in range(0x110000) if not 0xD800 <= c <= 0xDFFF]
    for text in scalars + texts:
        got = []
        for _ in range(outputs):
            size = int.from_bytes(stream.read(4), "big")
            got.append(stream.read(size).decode())
        for name, g, w in zip(names, got, keys(text)):
            if g != w:
                raise SystemExit(f"caseless_cpython: {name} of {text!r} is {g!r}, CPython gives {w!r}")
    if stream.read(1):
        raise SystemExit("caseless_cpython: unexpected trailing bytes")
    print(f"caseless_cpython (shares generate.py's data source, not independent): nfd, nfkd and the keys of "
          f"D144 to D146 matched CPython {sys.version.split()[0]} (Unicode {unicodedata.unidata_version}) on "
          f"{len(scalars)} scalars and {len(texts)} strings (seed {SEED}, {len(pool)}-scalar pool); D147 not "
          f"checked (CPython has no NFKC_Casefold)")
    count, ascii_pairs, matched = check_pairs(binary, texts)
    print(f"caseless_cpython: {count} pairs ({ascii_pairs} of two ASCII strings): the D144 to D146 predicates "
          f"equal the equality of CPython's keys; matches per relation "
          f"{dict(zip(['D144', 'D145', 'D146'], matched))}")


if __name__ == "__main__":
    main()
