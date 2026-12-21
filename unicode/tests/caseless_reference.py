"""Independent reference for caseless matching, written from the definitions and the official files.

Imported by tests/caseless_ucd.py; never imports unicodedata and shares no code with the
generators (generate.py, generate_ucd.py, generate_nfkc_casefold.py). It parses the pinned
Unicode 15.0.0 files itself:

- UnicodeData.txt: canonical combining class (field 3) and decomposition mapping (field 5; a
  mapping with a <tag> is a compatibility mapping);
- DerivedNormalizationProps.txt: Full_Composition_Exclusion (which primary composites
  composition never produces) and NFKC_Casefold (NFKC_CF);
- CaseFolding.txt: Case_Folding(C), the mappings of status C and F (R4).

Normalization follows UAX #15 and section 3.11 of the core specification: full decomposition,
canonical ordering (a stable sort of each run of non-starters by combining class), canonical
composition with blocking, and the Hangul syllable arithmetic of section 3.12. The keys follow
section 3.13 literally:

  D144  toCasefold(X)
  D145  NFD(toCasefold(NFD(X)))
  D146  NFKD(toCasefold(NFKD(toCasefold(NFD(X)))))
  D147  toNFKC_Casefold(NFD(X)), where toNFKC_Casefold(X) maps each character C of X to
        NFKC_Casefold(C) and then normalizes the result to NFC (R5).

`Reference.self_check` tests the normalizer on every line of NormalizationTest.txt before any
key is trusted.
"""

import hashlib
import re

PINS = {
    "UnicodeData.txt": "806e9aed65037197f1ec85e12be6e8cd870fc5608b4de0fffd990f689f376a73",
    "CaseFolding.txt": "cdd49e55eae3bbf1f0a3f6580c974a0263cb86a6a08daa10fbf705b4808a56f7",
    "DerivedNormalizationProps.txt": "d5687a48c95c7d6e1ec59cb29c0f2e8b052018eb069a4371b7368d0561e12a29",
    "NormalizationTest.txt": "fb9ac8cc154a80cad6caac9897af55a4e75176af6f4e2bb6edc2bf8b1d57f326",
}
BASE = "https://www.unicode.org/Public/15.0.0/ucd/"
# Hangul syllable arithmetic, section 3.12.
S_BASE, L_BASE, V_BASE, T_BASE = 0xAC00, 0x1100, 0x1161, 0x11A7
L_COUNT, V_COUNT, T_COUNT = 19, 21, 28
N_COUNT = V_COUNT * T_COUNT
S_COUNT = L_COUNT * N_COUNT
PROPERTY_LINE = re.compile(r"^([0-9A-F]{4,6})(?:\.\.([0-9A-F]{4,6}))?\s*;\s*(\w+)\s*(?:;\s*([^#]*?))?\s*(?:#.*)?$")


def read(directory, name):
    contents = (directory / name).read_bytes()
    if hashlib.sha256(contents).hexdigest() != PINS[name]:
        raise ValueError(f"incorrect fixture digest for {BASE}{name}")
    return contents.decode()


def scalars(field):
    return "".join(chr(int(code, 16)) for code in field.split())


class Reference:
    def __init__(self, directory):
        self.ccc = {}
        self.mapping = {}  # code point -> (is_compatibility, mapped string)
        for line in read(directory, "UnicodeData.txt").splitlines():
            fields = line.split(";")
            cp = int(fields[0], 16)
            if int(fields[3]):
                self.ccc[cp] = int(fields[3])
            if fields[5]:
                tagged = fields[5].startswith("<")
                codes = fields[5].split(">")[-1] if tagged else fields[5]
                self.mapping[cp] = (tagged, scalars(codes))
        self.folding = {}
        for line in read(directory, "CaseFolding.txt").splitlines():
            parts = [p.strip() for p in line.partition("#")[0].split(";")]
            if len(parts) >= 3 and parts[1] in ("C", "F"):
                self.folding[chr(int(parts[0], 16))] = scalars(parts[2])
        self.excluded = set()
        self.nfkc_cf = {}
        for line in read(directory, "DerivedNormalizationProps.txt").splitlines():
            if not line or line.startswith("#"):
                continue
            match = PROPERTY_LINE.match(line)
            if not match:
                raise ValueError(f"unparsed line {line!r}")
            first = int(match.group(1), 16)
            last = int(match.group(2) or match.group(1), 16)
            if match.group(3) == "Full_Composition_Exclusion":
                self.excluded.update(range(first, last + 1))
            elif match.group(3) == "NFKC_CF":
                for cp in range(first, last + 1):
                    self.nfkc_cf[chr(cp)] = scalars(match.group(4) or "")
        # Primary composites: canonical mappings of two scalars not excluded from composition.
        self.composite = {}
        for cp, (tagged, mapped) in self.mapping.items():
            if not tagged and len(mapped) == 2 and cp not in self.excluded:
                self.composite[mapped] = chr(cp)
        self._full = ({}, {})

    def full_decomposition(self, ch, compatibility):
        cache = self._full[compatibility]
        if ch in cache:
            return cache[ch]
        cp = ord(ch)
        if S_BASE <= cp < S_BASE + S_COUNT:
            index = cp - S_BASE
            out = chr(L_BASE + index // N_COUNT) + chr(V_BASE + index % N_COUNT // T_COUNT)
            if index % T_COUNT:
                out += chr(T_BASE + index % T_COUNT)
        elif cp in self.mapping and (compatibility or not self.mapping[cp][0]):
            out = "".join(self.full_decomposition(c, compatibility) for c in self.mapping[cp][1])
        else:
            out = ch
        cache[ch] = out
        return out

    def order(self, text):
        out, run = [], []
        for ch in text:
            if self.ccc.get(ord(ch), 0) == 0:
                out.extend(sorted(run, key=lambda c: self.ccc[ord(c)]))
                run = []
                out.append(ch)
            else:
                run.append(ch)
        out.extend(sorted(run, key=lambda c: self.ccc[ord(c)]))
        return "".join(out)

    def nfd(self, text):
        return self.order("".join(self.full_decomposition(c, False) for c in text))

    def nfkd(self, text):
        return self.order("".join(self.full_decomposition(c, True) for c in text))

    def compose_pair(self, a, b):
        x, y = ord(a), ord(b)
        if L_BASE <= x < L_BASE + L_COUNT and V_BASE <= y < V_BASE + V_COUNT:
            return chr(S_BASE + ((x - L_BASE) * V_COUNT + y - V_BASE) * T_COUNT)
        if S_BASE <= x < S_BASE + S_COUNT and (x - S_BASE) % T_COUNT == 0 and T_BASE < y < T_BASE + T_COUNT:
            return chr(x + y - T_BASE)
        return self.composite.get(a + b)

    def compose(self, text):
        out = list(text)
        starter = None  # index in out of the last starter
        i = 0
        while i < len(out):
            ch = out[i]
            ccc = self.ccc.get(ord(ch), 0)
            if starter is not None:
                # Blocked if some character between the starter and ch has ccc 0 or >= ccc.
                between = [self.ccc.get(ord(c), 0) for c in out[starter + 1:i]]
                blocked = any(b == 0 or b >= ccc for b in between) if between else False
                if not blocked:
                    joined = self.compose_pair(out[starter], ch)
                    if joined is not None and not (ccc == 0 and between):
                        out[starter] = joined
                        del out[i]
                        continue
            if ccc == 0:
                starter = i
            i += 1
        return "".join(out)

    def nfc(self, text):
        return self.compose(self.nfd(text))

    def nfkc(self, text):
        return self.compose(self.nfkd(text))

    def to_casefold(self, text):
        return "".join(self.folding.get(c, c) for c in text)

    def to_nfkc_casefold(self, text):
        return self.nfc("".join(self.nfkc_cf.get(c, c) for c in text))

    def keys(self, text):
        """The keys of D144, D145, D146 and D147, in that order."""
        nfd = self.nfd(text)
        return (
            self.to_casefold(text),
            self.nfd(self.to_casefold(nfd)),
            self.nfkd(self.to_casefold(self.nfkd(self.to_casefold(nfd)))),
            self.to_nfkc_casefold(nfd),
        )

    def python_key(self, text):
        """Python's normalize("NFKC", s).casefold(), the existing nfkc_then_casefold."""
        return self.to_casefold(self.nfkc(text))

    def self_check(self, directory):
        """Every NormalizationTest.txt line: the conformance invariants for NFC, NFD, NFKC and
        NFKD, and invariance of every scalar not listed in Part 1. Returns (lines, strings)."""
        rows, part, part1 = [], None, set()
        for line in read(directory, "NormalizationTest.txt").splitlines():
            line = line.partition("#")[0].strip()
            if line.startswith("@"):
                part = line
            elif line:
                columns = [scalars(f) for f in line.split(";")[:5]]
                rows.append(columns)
                if part == "@Part1":
                    part1.add(columns[0])
        for number, (c1, c2, c3, c4, c5) in enumerate(rows, 1):
            for text in (c1, c2, c3):
                if self.nfc(text) != c2 or self.nfd(text) != c3:
                    raise ValueError(f"reference NFC/NFD fails NormalizationTest row {number}")
            for text in (c4, c5):
                if self.nfc(text) != c4 or self.nfd(text) != c5:
                    raise ValueError(f"reference NFC/NFD fails NormalizationTest row {number}")
            for text in (c1, c2, c3, c4, c5):
                if self.nfkc(text) != c4 or self.nfkd(text) != c5:
                    raise ValueError(f"reference NFKC/NFKD fails NormalizationTest row {number}")
        invariant = 0
        for cp in range(0x110000):
            if 0xD800 <= cp <= 0xDFFF or chr(cp) in part1:
                continue
            ch = chr(cp)
            if self.nfd(ch) != ch or self.nfkd(ch) != ch or self.nfc(ch) != ch or self.nfkc(ch) != ch:
                raise ValueError(f"reference changes U+{cp:04X}, not listed in Part 1")
            invariant += 1
        return rows, invariant
