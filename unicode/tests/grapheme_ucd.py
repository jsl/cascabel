"""Independent reference test of the optional grapheme crate against the official files.

Usage: python3 -I tests/grapheme_ucd.py GRAPHEME_CHECK UCD_DIR [VERSION]

VERSION (default 15.0.0) is the Unicode version GRAPHEME_CHECK was built for; it must report
that version and the version's rule profile (--unicode-version, --profile). UCD_DIR holds the
pinned files of that version listed in VERSIONS below. This script shares no code with
generate_grapheme.py: it parses the property files on its own (ranges looked up by bisection
rather than an expanded array) and never imports unicodedata.

- GraphemeBreakProperty.txt, emoji-data.txt and (18.0.0) DerivedCoreProperties.txt: the
  Grapheme_Cluster_Break, Extended_Pictographic and Indic_Conjunct_Break property of every
  scalar, compared with the crate's public functions (for 15.0.0, which has no
  Indic_Conjunct_Break, every scalar must report None).
- GraphemeBreakTest.txt (never used by generation): every test line. The crate must report
  exactly the boundaries the line marks with U+00F7, as UTF-8 byte offsets, and exactly as many
  clusters. grapheme_check --ucd also checks, on each line, that every other way of reading the
  boundaries (clusters, counts, next boundary and boundary test at every byte offset, the
  bounded entry points) agrees.
- A rules reference written here from the rule text of the version's annex (GB1 to GB999, and
  GB9c for profile uax29-r49), deciding each position by reading back over the prefix as each
  rule states rather than with a carried state. It must first agree with every
  GraphemeBreakTest.txt line; then the crate must agree with it on SAMPLES seeded pseudo-random
  strings drawn from scalars of every property combination the files contain, and (18.0.0) on
  the minimal examples in tests/fixtures/grapheme-gb9c-18.0.0.txt, which are lines copied
  verbatim from the official test file (checked here to be lines of the pinned file, and each
  to need GB9c).
"""

import bisect
import hashlib
import io
from pathlib import Path
import random
import re
import subprocess
import sys

HERE = Path(__file__).resolve().parent
VERSIONS = {
    "15.0.0": {
        "profile": "uax29-r41",
        "gb9c": False,
        "pins": {
            "auxiliary/GraphemeBreakProperty.txt": "5a0f8748575432f8ff95e1dd5bfaa27bda1a844809e17d6939ee912bba6568a1",
            "emoji/emoji-data.txt": "29071dba22c72c27783a73016afb8ffaeb025866740791f9c2d0b55cc45a3470",
            "auxiliary/GraphemeBreakTest.txt": "0d2080d0def294a4b7660801cc03ddfe5866ff300c789c2cc1b50fd7802b2d97",
        },
        "test_lines": 602,
    },
    "18.0.0": {
        "profile": "uax29-r49",
        "gb9c": True,
        "pins": {
            "auxiliary/GraphemeBreakProperty.txt": "0839dcb79e4ac639ecd538b1abf7c9d22e3f9dd265b7e182d33627aa4d75b45a",
            "emoji/emoji-data.txt": "80d00f8e616a0ef27fd6b8de3b758c06383b5d917e2977709578e68baf733bf1",
            "DerivedCoreProperties.txt": "09c928886a178fcafd93c29e4bd59073a058e5a100b716d425cb563ab50f68c9",
            "auxiliary/GraphemeBreakTest.txt": "b0cf047ee94485bbdc846de2b902f5f8a815f6b674f9d04223cddadd91c9df31",
        },
        "test_lines": 853,
        "fixture": "fixtures/grapheme-gb9c-18.0.0.txt",
    },
}
# The order of GraphemeClusterBreak in src/grapheme.rs, as tests/grapheme.rs reports it.
NAMES = ["Other", "CR", "LF", "Control", "Extend", "ZWJ", "Regional_Indicator", "Prepend",
         "SpacingMark", "L", "V", "T", "LV", "LVT"]
# Indic_Conjunct_Break codes as tests/grapheme.rs reports them (times 32 in the stream).
INCB_CODES = {"None": 0, "Linker": 1, "Consonant": 2, "Extend": 3}
SAMPLES = 30000
SEED = 20261220
ROW = re.compile(r"^([0-9A-F]{4,6})(?:\.\.([0-9A-F]{4,6}))?\s*;\s*([A-Za-z_]+)\s*(?:#.*)?$")
INCB_ROW = re.compile(r"^([0-9A-F]{4,6})(?:\.\.([0-9A-F]{4,6}))?\s*;\s*InCB\s*;\s*([A-Za-z]+)\s*(?:#.*)?$")


def read(directory, name, pins, base):
    contents = (directory / Path(name).name).read_bytes()
    if hashlib.sha256(contents).hexdigest() != pins[name]:
        raise ValueError(f"incorrect fixture digest for {base}{name}")
    return contents.decode()


def disjoint(found):
    found.sort()
    for (_, last, _), (first, _, _) in zip(found, found[1:]):
        if first <= last:
            raise ValueError("overlapping ranges")
    return found


def ranges(text, wanted=None):
    """Sorted (first, last, value) ranges; raises on overlap or an unparsable data line."""
    found = []
    for number, line in enumerate(text.splitlines(), 1):
        if not line.strip() or line.startswith("#"):
            continue
        match = ROW.match(line.strip())
        if not match:
            raise ValueError(f"unparsable line {number}: {line!r}")
        first = int(match.group(1), 16)
        last = int(match.group(2) or match.group(1), 16)
        if wanted is None or match.group(3) == wanted:
            found.append((first, last, match.group(3)))
    return disjoint(found)


def incb_ranges(text):
    """The Indic_Conjunct_Break ranges of DerivedCoreProperties.txt (its lines `X ; InCB; V`)."""
    found = []
    for number, line in enumerate(text.splitlines(), 1):
        data = [field.strip() for field in line.partition("#")[0].split(";")]
        if len(data) < 2 or data[1] != "InCB":
            continue
        match = INCB_ROW.match(line.strip())
        if not match or match.group(3) not in ("Linker", "Consonant", "Extend"):
            raise ValueError(f"unparsable Indic_Conjunct_Break line {number}: {line!r}")
        found.append((int(match.group(1), 16), int(match.group(2) or match.group(1), 16), match.group(3)))
    if not found:
        raise ValueError("no Indic_Conjunct_Break line in DerivedCoreProperties.txt")
    return disjoint(found)


def lookup(table, starts, cp, default):
    i = bisect.bisect_right(starts, cp) - 1
    if i >= 0 and table[i][0] <= cp <= table[i][1]:
        return table[i][2]
    return default


def test_line(line, number):
    """(line number, string, boundary offsets in UTF-8 bytes) of one test line, or None."""
    line = line.partition("#")[0].strip()
    if not line:
        return None
    tokens = line.split()
    if tokens[0] != "\u00f7" or tokens[-1] != "\u00f7" or len(tokens) % 2 == 0:
        raise ValueError(f"unexpected test line {number}")
    string, offsets, position = "", [], 0
    for i, token in enumerate(tokens):
        if i % 2 == 0:
            if token == "\u00f7":
                offsets.append(position)
            elif token != "\u00d7":
                raise ValueError(f"unexpected mark on line {number}")
        else:
            ch = chr(int(token, 16))
            string += ch
            position += len(ch.encode("utf-8"))
    return number, string, offsets


def test_lines(text):
    return [case for case in (test_line(line, n) for n, line in enumerate(text.splitlines(), 1)) if case]


class Properties:
    def __init__(self, gcb, pictographic, incb):
        self.gcb, self.gcb_starts = gcb, [r[0] for r in gcb]
        self.pict, self.pict_starts = pictographic, [r[0] for r in pictographic]
        self.incb, self.incb_starts = incb, [r[0] for r in incb]

    def of(self, cp):
        return (lookup(self.gcb, self.gcb_starts, cp, "Other"),
                lookup(self.pict, self.pict_starts, cp, None) is not None,
                lookup(self.incb, self.incb_starts, cp, "None"))


def reference_breaks(props, string, gb9c):
    """Boundary offsets (UTF-8 bytes) of `string` under GB1 to GB999 (with GB9c when `gb9c`),
    deciding each position in rule order by reading back over the prefix as each rule states."""
    cps = [ord(c) for c in string]
    p = [props.of(cp) for cp in cps]
    controls = ("Control", "CR", "LF")

    def joins(i):  # the position between cps[i - 1] and cps[i]
        a, b = p[i - 1][0], p[i][0]
        if a == "CR" and b == "LF":
            return True                                            # GB3
        if a in controls or b in controls:
            return False                                           # GB4, GB5
        if a == "L" and b in ("L", "V", "LV", "LVT"):
            return True                                            # GB6
        if a in ("LV", "V") and b in ("V", "T"):
            return True                                            # GB7
        if a in ("LVT", "T") and b == "T":
            return True                                            # GB8
        if b in ("Extend", "ZWJ"):
            return True                                            # GB9
        if b == "SpacingMark":
            return True                                            # GB9a
        if a == "Prepend":
            return True                                            # GB9b
        if gb9c and p[i][2] == "Consonant":                        # GB9c: Linker Extend* x Consonant
            j = i - 1
            while j >= 0 and p[j][2] == "Extend":
                j -= 1
            if j >= 0 and p[j][2] == "Linker":
                return True
        if p[i][1] and a == "ZWJ":                                 # GB11: ExtPict Extend* ZWJ x ExtPict
            j = i - 2
            while j >= 0 and p[j][0] == "Extend":
                j -= 1
            if j >= 0 and p[j][1]:
                return True
        if a == "Regional_Indicator" and b == "Regional_Indicator":  # GB12, GB13
            j, run = i - 1, 0
            while j >= 0 and p[j][0] == "Regional_Indicator":
                run += 1
                j -= 1
            if run % 2 == 1:
                return True
        return False                                               # GB999

    offsets, position = [0], 0
    for i, cp in enumerate(cps):
        if i and not joins(i):
            offsets.append(position)
        position += len(chr(cp).encode("utf-8"))
    if cps:
        offsets.append(position)
    return offsets


def sample_strings(props, seed, count):
    """Seeded pseudo-random strings of 1 to 12 scalars, drawn from up to three scalars (first,
    middle, last) of each (Grapheme_Cluster_Break, Extended_Pictographic, Indic_Conjunct_Break)
    combination present in the files."""
    groups = {}
    for cp in range(0x110000):
        if not 0xD800 <= cp <= 0xDFFF:
            groups.setdefault(props.of(cp), []).append(cp)
    alphabet = []
    for key in sorted(groups, key=str):
        members = groups[key]
        alphabet += sorted({members[0], members[len(members) // 2], members[-1]})
    rng = random.Random(seed)
    strings = ["".join(chr(rng.choice(alphabet)) for _ in range(rng.randint(1, 12))) for _ in range(count)]
    # For GB9c: longer strings drawn mostly from the scalars of the combinations with an
    # Indic_Conjunct_Break value, plus the first scalar of every combination without one (ZWNJ,
    # SpacingMark, controls, emoji...), so that runs of linkers and extenders, broken or not, are
    # frequent.
    conjunct = [cp for cp in alphabet if props.of(cp)[2] != "None"]
    if conjunct:
        breakers = sorted(groups[key][0] for key in groups if key[2] == "None")
        pool = conjunct * 3 + breakers
        strings += ["".join(chr(rng.choice(pool)) for _ in range(rng.randint(2, 24))) for _ in range(count // 3)]
    return strings, len(groups), len(alphabet)


def fixture_cases(path, official):
    """The fixture's test lines; each must be a line of the pinned official test file."""
    lines = set(official.splitlines())
    cases = []
    for number, line in enumerate(path.read_text().splitlines(), 1):
        case = test_line(line, number)
        if case is None:
            continue
        if line not in lines:
            raise ValueError(f"{path.name} line {number} is not a line of the pinned GraphemeBreakTest.txt")
        cases.append(case)
    if not cases:
        raise ValueError(f"{path.name} holds no test line")
    return cases


def check(binary, directory, version):
    if version not in VERSIONS:
        raise ValueError(f"no reference data for Unicode {version}")
    spec = VERSIONS[version]
    pins, base = spec["pins"], f"https://www.unicode.org/Public/{version}/ucd/"
    for flag, want in (("--unicode-version", version), ("--profile", spec["profile"])):
        got = subprocess.run([binary, flag], stdout=subprocess.PIPE, check=True, timeout=600).stdout.decode().strip()
        if got != want:
            raise ValueError(f"{binary} {flag} reports {got!r}, not {want!r}")
    gcb = ranges(read(directory, "auxiliary/GraphemeBreakProperty.txt", pins, base))
    pictographic = ranges(read(directory, "emoji/emoji-data.txt", pins, base), "Extended_Pictographic")
    incb = incb_ranges(read(directory, "DerivedCoreProperties.txt", pins, base)) if spec["gb9c"] else []
    props = Properties(gcb, pictographic, incb)
    official = read(directory, "auxiliary/GraphemeBreakTest.txt", pins, base)
    cases = test_lines(official)
    if len(cases) != spec["test_lines"]:
        raise ValueError(f"expected {spec['test_lines']} test lines, found {len(cases)}")
    for number, string, offsets in cases:
        if reference_breaks(props, string, spec["gb9c"]) != offsets:
            raise ValueError(f"the rules reference disagrees with GraphemeBreakTest.txt line {number}")
    fixture = []
    if spec.get("fixture"):
        fixture = fixture_cases(HERE / spec["fixture"], official)
        for number, string, offsets in fixture:
            if reference_breaks(props, string, False) == offsets:
                raise ValueError(f"{spec['fixture']} line {number} does not need GB9c")
    samples, combinations, alphabet = sample_strings(props, SEED, SAMPLES)
    texts = [c[1] for c in cases] + [c[1] for c in fixture] + samples
    framed = b"".join(len(s.encode()).to_bytes(4, "big") + s.encode() for s in texts)
    result = subprocess.run([binary, "--ucd-framed"], input=framed, stdout=subprocess.PIPE, check=True, timeout=1200)
    stream = io.BytesIO(result.stdout)
    scalars = counts = 0
    per_value, per_incb = {}, {}
    for cp in range(0x110000):
        if 0xD800 <= cp <= 0xDFFF:
            continue
        name, pict, conjunct = props.of(cp)
        want = NAMES.index(name) + (16 if pict else 0) + 32 * INCB_CODES[conjunct]
        got = stream.read(1)
        if got != bytes([want]):
            raise ValueError(f"property mismatch at U+{cp:04X}: want {want}, got {got!r}")
        per_value[name] = per_value.get(name, 0) + 1
        per_incb[conjunct] = per_incb.get(conjunct, 0) + 1
        counts += pict
        scalars += 1

    def read_case():
        n = int.from_bytes(stream.read(4), "big")
        got = [int.from_bytes(stream.read(4), "big") for _ in range(n)]
        return got, int.from_bytes(stream.read(4), "big")

    boundaries = 0
    for number, string, offsets in cases:
        got, count = read_case()
        if got != offsets:
            raise ValueError(f"GraphemeBreakTest.txt line {number}: want {offsets}, got {got}")
        if count != len(offsets) - 1:
            raise ValueError(f"GraphemeBreakTest.txt line {number}: want {len(offsets) - 1} clusters, got {count}")
        boundaries += len(offsets)
    for number, string, offsets in fixture:
        got, count = read_case()
        if got != offsets or count != len(offsets) - 1:
            raise ValueError(f"{spec['fixture']} line {number}: want {offsets}, got {got} ({count} clusters)")
    sample_boundaries = 0
    for string in samples:
        got, count = read_case()
        want = reference_breaks(props, string, spec["gb9c"])
        if got != want or count != len(want) - 1:
            raise ValueError(f"sample {[f'{ord(c):04X}' for c in string]}: reference {want}, crate {got}")
        sample_boundaries += len(want)
    if stream.read(1):
        raise ValueError("unexpected trailing bytes")
    conjunct = (", Indic_Conjunct_Break " + ", ".join(f"{k} {v}" for k, v in sorted(per_incb.items()))
                if spec["gb9c"] else "; Indic_Conjunct_Break None for every scalar")
    print(f"Unicode {version} grapheme files (profile {spec['profile']}) matched {scalars} scalar properties "
          f"({counts} Extended_Pictographic; " + ", ".join(f"{k} {v}" for k, v in sorted(per_value.items()))
          + f"{conjunct}) and all {len(cases)} GraphemeBreakTest.txt lines ({boundaries} boundaries, exact byte "
          f"offsets and cluster counts)")
    rules = "GB1 to GB999 with GB9c" if spec["gb9c"] else "GB1 to GB999, no GB9c"
    print(f"Unicode {version} rules reference ({rules}) agreed with all {len(cases)} test lines; the crate agreed "
          f"with it on {len(samples)} seeded strings (seed {SEED}; {combinations} property combinations, "
          f"{alphabet} scalars; {sample_boundaries} boundaries)"
          + (f" and matched the {len(fixture)} GB9c lines of {spec['fixture']}" if fixture else ""))


if __name__ == "__main__":
    if len(sys.argv) not in (3, 4):
        raise SystemExit("usage: grapheme_ucd.py GRAPHEME_CHECK UCD_DIR [VERSION]")
    check(sys.argv[1], Path(sys.argv[2]), sys.argv[3] if len(sys.argv) == 4 else "15.0.0")
