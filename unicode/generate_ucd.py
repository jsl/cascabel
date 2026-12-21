"""Build every table from official Unicode Character Database files, for one named version.

Usage: python3 -I unicode/generate_ucd.py VERSION OUT_DIR UCD_DIR [--grapheme] [--word]

This is the explicit, version-parameterized alternative to generate.py. It never imports
unicodedata, so the host's Python has no say in which Unicode version the tables hold. Moving to
another version is an explicit act: name it, supply its files, and the files must match the
digests in unicode/versions/VERSION/sources.sha256.

UCD_DIR is a flat directory holding the official files below, under their own names. Each is
published at https://www.unicode.org/Public/VERSION/ucd/ plus the subdirectory in
OFFICIAL_PATH (for example auxiliary/GraphemeBreakProperty.txt).

- UnicodeData.txt: general category, canonical combining class, bidirectional class,
  decomposition mapping and decimal digit value (range lines "<..., First>" and "<..., Last>"
  are expanded to every code point between them);
- CaseFolding.txt: default full case folding (statuses C and F);
- CompositionExclusions.txt: the script-specific and post-composition-version exclusions;
- DerivedNormalizationProps.txt: Full_Composition_Exclusion, used only to check the derivation
  from the three conditions of UAX #15 (exclusions, singletons, non-starter decompositions);
- with --grapheme only: GraphemeBreakProperty.txt and emoji-data.txt, and for a version whose
  rule profile has GB9c (18.0.0) DerivedCoreProperties.txt (Indic_Conjunct_Break);
- with --word only: WordBreakProperty.txt and emoji-data.txt.

Version identity is checked twice: every input must match the manifest's digest, and every input
whose first line names a version ("# CaseFolding-15.0.0.txt") must name VERSION. Every input,
the --grapheme and --word ones included, is checked before anything is written, so a refused input leaves no
output directory (tests/ucd_tools.py, section refusals, tests both checks). The generated
lib.rs states `pub const UNICODE_VERSION: &str = "VERSION";`.

It writes the eight transform tables, lib.rs and LICENSE-UNICODE in exactly the format of
generate.py. For 15.0.0 the output is byte-for-byte the output of generate.py (check-with-rattle.sh
checks this with tests/ucd_tables.py). The same assertions as generate.py stop generation when a
version's data breaks an invariant the code relies on.

--grapheme also writes grapheme.txt and grapheme.rs, by calling generate_grapheme.py, but only for
a version with a grapheme rule profile (generate_grapheme.PROFILES; GRAPHEME_RULES below), and only
when the profile is complete: every input it reads pinned in versions/VERSION/sources.sha256 with
the digest the profile states, and its GraphemeBreakTest.txt pinned in fixtures.sha256. For any
other version, or an incomplete profile, it refuses before anything is written: a table is never
emitted for rules the code does not implement.

--word likewise writes word.txt and word.rs, by calling generate_word.py, only for a version with a
word rule profile (generate_word.PROFILES; WORD_RULES below), and only when the profile is complete:
both inputs pinned in versions/VERSION/sources.sha256 with the digests the profile states, and its
WordBreakTest.txt pinned in fixtures.sha256. For any other version, or an incomplete profile, it
refuses before anything is written.

This module is also imported by version_diff.py (by path) for its per-scalar model.
"""

import hashlib
import importlib.util
from pathlib import Path
import re
import shutil
import sys

HERE = Path(__file__).resolve().parent

# Must equal generate.py and src/lib.rs (generation checks src/lib.rs states the same lines).
MAX_SCALARS_PER_INPUT_BYTE = 6
MAX_DECOMPOSED_PER_OUTPUT_SCALAR = 4

TRANSFORM_SOURCES = ["UnicodeData.txt", "CaseFolding.txt", "CompositionExclusions.txt",
                     "DerivedNormalizationProps.txt"]
GRAPHEME_SOURCES = ["GraphemeBreakProperty.txt", "emoji-data.txt"]
WORD_SOURCES = ["WordBreakProperty.txt", "emoji-data.txt"]
OFFICIAL_PATH = {
    "UnicodeData.txt": "", "CaseFolding.txt": "", "CompositionExclusions.txt": "",
    "DerivedNormalizationProps.txt": "", "NormalizationTest.txt": "", "DerivedCoreProperties.txt": "",
    "GraphemeBreakProperty.txt": "auxiliary/", "GraphemeBreakTest.txt": "auxiliary/",
    "emoji-data.txt": "emoji/",
    "WordBreakProperty.txt": "auxiliary/", "WordBreakTest.txt": "auxiliary/",
}

# Versions whose default grapheme cluster rules src/grapheme.rs implements, each with its rule
# profile (generate_grapheme.PROFILES, which this must equal; check_grapheme_sources checks it):
# 15.0.0 as uax29-r41 (UAX #29 revision 41, no GB9c), 18.0.0 as uax29-r49 (revision 49, GB9c and
# Indic_Conjunct_Break). Unicode 15.1.0 to 17.0.0 have no profile: revisions 43 to 47 state GB9c
# in another form (a consonant before the linker), which src/grapheme.rs does not implement.
GRAPHEME_RULES = {"15.0.0": "UAX #29 revision 41", "18.0.0": "UAX #29 revision 49"}
# Versions whose default word boundary rules src/word.rs implements, each with its word rule
# profile (generate_word.PROFILES, which this must equal; check_word_sources checks it): 15.0.0 as
# uax29-r41 (UAX #29 revision 41), 18.0.0 as uax29-r49 (revision 49, the same rules WB1 to WB999
# with 18.0.0 data). A version is listed only after its rules were compared with revision 41 and
# its WordBreakTest.txt passed in full; 15.1.0 to 17.0.0 have no profile.
WORD_RULES = {"15.0.0": "UAX #29 revision 41", "18.0.0": "UAX #29 revision 49"}

VERSION_LINE = 'pub const UNICODE_VERSION: &str = "{}";'
HEADER = re.compile(r"^# ([A-Za-z]+)-(\d+\.\d+\.\d+)\.txt$")

S_BASE, L_BASE, V_BASE, T_BASE = 0xAC00, 0x1100, 0x1161, 0x11A7
V_COUNT, T_COUNT, S_COUNT = 21, 28, 11172


class UcdError(SystemExit):
    pass


def manifest(version, kind):
    """{file name: SHA-256} from unicode/versions/VERSION/KIND.sha256 (sha256sum format)."""
    if not re.fullmatch(r"\d+\.\d+\.\d+", version):
        raise UcdError(f"generate_ucd: {version!r} is not a Unicode version number")
    path = HERE / "versions" / version / f"{kind}.sha256"
    if not path.exists():
        raise UcdError(f"generate_ucd: no manifest for Unicode {version} ({path.relative_to(HERE.parent)})")
    pins = {}
    for line in path.read_text().splitlines():
        digest, name = line.split("  ")
        pins[name] = digest
    return pins


def read_input(version, directory, name, kind="sources"):
    """The text of one official file after checking its digest and its version header."""
    pins = manifest(version, kind)
    if name not in pins:
        raise UcdError(f"generate_ucd: {name} is not listed in versions/{version}/{kind}.sha256")
    path = Path(directory) / name
    if not path.exists():
        raise UcdError(f"generate_ucd: {path} is missing (https://www.unicode.org/Public/{version}/ucd/"
                       f"{OFFICIAL_PATH[name]}{name})")
    contents = path.read_bytes()
    if hashlib.sha256(contents).hexdigest() != pins[name]:
        raise UcdError(f"generate_ucd: {name} does not match its SHA-256 in versions/{version}/{kind}.sha256")
    text = contents.decode("utf-8")
    header = HEADER.match(text.partition("\n")[0])
    if header and header.group(2) != version:
        raise UcdError(f"generate_ucd: {name} is the file of Unicode {header.group(2)}, not {version}")
    return text


def data_rows(text):
    """Fields of every data line (comment and blank lines skipped)."""
    for line in text.splitlines():
        line = line.partition("#")[0].strip()
        if line:
            yield [field.strip() for field in line.split(";")]


def code_range(field):
    first, _, last = field.partition("..")
    return range(int(first, 16), int(last or first, 16) + 1)


class Ucd:
    """The properties of every code point that the library uses, from one version's files."""

    def __init__(self, version, directory):
        self.version = version
        n = 0x110000
        self.category = ["Cn"] * n
        self.ccc = bytearray(n)
        self.bidi = [""] * n
        self.decimal = [None] * n
        self.decomposition = {}  # code point -> (compatibility, parts)
        first = None
        for fields in data_rows(read_input(version, directory, "UnicodeData.txt")):
            cp, name = int(fields[0], 16), fields[1]
            if name.endswith(", First>"):
                first = cp
                continue
            span = range(first, cp + 1) if name.endswith(", Last>") else range(cp, cp + 1)
            if first is not None and not name.endswith(", Last>"):
                raise UcdError(f"generate_ucd: range opened before U+{cp:04X} is not closed")
            first = None
            if fields[5] and len(span) != 1:
                raise UcdError(f"generate_ucd: decomposition on the range ending at U+{cp:04X}")
            for c in span:
                self.category[c] = fields[2]
                self.ccc[c] = int(fields[3])
                self.bidi[c] = fields[4]
                self.decimal[c] = int(fields[6]) if fields[6] else None
            if fields[5]:
                raw = fields[5].split()
                compatibility = raw[0].startswith("<")
                parts = tuple(int(p, 16) for p in (raw[1:] if compatibility else raw))
                self.decomposition[cp] = (compatibility, parts)
        self.fold = {}
        for fields in data_rows(read_input(version, directory, "CaseFolding.txt")):
            if fields[1] in ("C", "F"):
                cp = int(fields[0], 16)
                if cp in self.fold:
                    raise UcdError(f"generate_ucd: two default foldings of U+{cp:04X}")
                self.fold[cp] = "".join(chr(int(p, 16)) for p in fields[2].split())
        # Full_Composition_Exclusion (UAX #15): the listed exclusions, singletons and non-starter
        # decompositions. Checked against the derived property file.
        excluded = set()
        for fields in data_rows(read_input(version, directory, "CompositionExclusions.txt")):
            excluded.update(code_range(fields[0]))
        for cp, (compatibility, parts) in self.decomposition.items():
            if not compatibility and (len(parts) == 1 or self.ccc[parts[0]] != 0 or self.ccc[cp] != 0):
                excluded.add(cp)
        derived = set()
        for fields in data_rows(read_input(version, directory, "DerivedNormalizationProps.txt")):
            if fields[1] == "Full_Composition_Exclusion":
                derived.update(code_range(fields[0]))
        if excluded != derived:
            wrong = sorted(excluded ^ derived)[:5]
            raise UcdError("generate_ucd: derived Full_Composition_Exclusion differs from "
                           f"DerivedNormalizationProps.txt at {', '.join(f'U+{c:04X}' for c in wrong)}")
        self.full_composition_exclusion = excluded
        self.compose_pairs = {}
        for cp, (compatibility, parts) in self.decomposition.items():
            if not compatibility and len(parts) == 2 and cp not in excluded:
                self.compose_pairs[parts] = cp
        self._full = {}

    def assigned(self, cp):
        return self.category[cp] != "Cn"

    def is_other(self, cp):
        """General category C* (Cc, Cf, Cs, Co, Cn), as is_other."""
        return self.category[cp][0] == "C"

    def is_python_whitespace(self, cp):
        """CPython's str.isspace, from UCD data: general category Zs, or bidirectional class WS, B
        or S. CPython's makeunicodedata.py sets its space flag on exactly this condition, and its
        ASCII table marks the same ASCII scalars (U+0009..U+000D, U+001C..U+001F, U+0020)."""
        return self.category[cp] == "Zs" or self.bidi[cp] in ("WS", "B", "S")

    def full_decomposition(self, cp, compatibility):
        """Full (recursive) decomposition of one scalar, canonically ordered, as a list."""
        key = (cp, compatibility)
        if key in self._full:
            return self._full[key]
        if S_BASE <= cp < S_BASE + S_COUNT:
            index = cp - S_BASE
            out = [L_BASE + index // (V_COUNT * T_COUNT), V_BASE + (index % (V_COUNT * T_COUNT)) // T_COUNT]
            if index % T_COUNT:
                out.append(T_BASE + index % T_COUNT)
        else:
            entry = self.decomposition.get(cp)
            if entry is None or (entry[0] and not compatibility):
                out = [cp]
            else:
                out = [c for part in entry[1] for c in self.full_decomposition(part, compatibility)]
        out = self.canonical_order(out)
        self._full[key] = out
        return out

    def canonical_order(self, scalars):
        """Stable sort of every run of non-starters by canonical combining class."""
        out, run = [], []
        for c in scalars:
            if self.ccc[c] == 0:
                out.extend(sorted(run, key=lambda x: self.ccc[x]))
                run = []
                out.append(c)
            else:
                run.append(c)
        out.extend(sorted(run, key=lambda x: self.ccc[x]))
        return out

    def compose(self, a, b):
        if L_BASE <= a < L_BASE + 19 and V_BASE <= b < V_BASE + V_COUNT:
            return S_BASE + ((a - L_BASE) * V_COUNT + b - V_BASE) * T_COUNT
        if S_BASE <= a < S_BASE + S_COUNT and (a - S_BASE) % T_COUNT == 0 and T_BASE < b < T_BASE + T_COUNT:
            return a + b - T_BASE
        return self.compose_pairs.get((a, b))

    def normalize(self, text, compatibility):
        """NFC (compatibility False) or NFKC (True) of a string (UAX #15). Generation calls it only on
        two-scalar pairs and version_diff.py on one-scalar strings; tests/ucd_tools.py (section
        model) checks it on every line of NormalizationTest.txt."""
        scalars = self.canonical_order(
            [c for ch in text for c in self.full_decomposition(ord(ch), compatibility)])
        out, starter, last = [], None, 0
        for c in scalars:
            cls = self.ccc[c]
            if starter is not None and (len(out) - 1 == starter or (last != 0 and last < cls)):
                joined = self.compose(out[starter], c)
                if joined is not None:
                    out[starter] = joined
                    continue
            if cls == 0:
                starter = len(out)
            last = cls
            out.append(c)
        return "".join(map(chr, out))

    def casefold(self, text):
        return "".join(self.fold.get(ord(ch), ch) for ch in text)


def utf8_len(text):
    return len(text.encode())


def check_source_states(path, lines):
    text = path.read_text()
    for line in lines:
        if text.count(line) != 1:
            raise UcdError(f"generate_ucd: {path.name} does not state {line!r}")
    return text


def generate(version, out, directory, grapheme=False, word=False):
    if word and version not in WORD_RULES:
        raise UcdError(
            f"generate_ucd: refusing --word for Unicode {version}: no word rule profile. src/word.rs implements "
            f"the default word boundary rules of Unicode {', '.join(WORD_RULES)} only "
            f"({', '.join(WORD_RULES.values())}); no word table is written.")
    if grapheme and version not in GRAPHEME_RULES:
        raise UcdError(
            f"generate_ucd: refusing --grapheme for Unicode {version}: no grapheme rule profile. "
            f"src/grapheme.rs implements the grapheme cluster rules of Unicode {', '.join(GRAPHEME_RULES)} only "
            f"({', '.join(GRAPHEME_RULES.values())}); no grapheme table is written.")
    source = check_source_states(HERE / "src/lib.rs", [
        f"pub const MAX_SCALARS_PER_INPUT_BYTE: usize = {MAX_SCALARS_PER_INPUT_BYTE};",
        f"const MAX_DECOMPOSED_PER_OUTPUT_SCALAR: usize = {MAX_DECOMPOSED_PER_OUTPUT_SCALAR};",
        VERSION_LINE.format("15.0.0"),
    ])
    ucd = Ucd(version, directory)
    grapheme_module = check_grapheme_sources(version, directory) if grapheme else None
    word_module = check_word_sources(version, directory) if word else None
    # One output directory holds one Unicode data version (generate_grapheme.mixed_versions).
    mixed = load("generate_grapheme").mixed_versions(out, version)
    if mixed:
        raise UcdError(f"generate_ucd: refusing to write Unicode {version} output into {out}: {mixed}. One output "
                       "directory holds one Unicode data version; use a separate directory. Nothing is written.")
    # Every input has passed its digest and version checks: a refused input leaves no output.
    out.mkdir(parents=True, exist_ok=True)
    props, pairs, decompositions, folds = [], [], [], []
    canonical, digit_zeros, nd_count = [], [], 0
    values = bytearray()
    canonical_values = bytearray()
    last = None

    def mapping(rows, store, code, text):
        data = text.encode()
        if len(store) >= 1 << 24 or len(data) >= 256:
            raise UcdError("generate_ucd: Unicode mapping exceeds record width")
        rows.append(f"{code:06x}{len(store):06x}{len(data):02x}")
        store.extend(data)

    def string(scalars):
        return "".join(map(chr, scalars))

    # The same loop, order and assertions as generate.py.
    for cp in range(0x110000):
        ch = chr(cp)
        flags = ucd.ccc[cp] | (ucd.is_other(cp) << 8) | (ucd.is_python_whitespace(cp) << 9)
        if flags != last:
            props.append(f"{cp:06x}{flags:03x}")
            last = flags
        if ucd.category[cp] == "Nd":
            nd_count += 1
            if ucd.decimal[cp] is None:
                raise UcdError(f"generate_ucd: Nd without decimal value at U+{cp:04X}")
            if ucd.decimal[cp] == 0:
                digit_zeros.append(cp)
        elif ucd.decimal[cp] is not None:
            raise UcdError(f"generate_ucd: decimal value outside Nd at U+{cp:04X}")
        if 0xD800 <= cp <= 0xDFFF:
            continue
        nfd = string(ucd.full_decomposition(cp, False))
        nfkd = string(ucd.full_decomposition(cp, True))
        for form, text in (("NFD", nfd), ("NFKD", nfkd)):
            if len(text) > MAX_SCALARS_PER_INPUT_BYTE * utf8_len(ch):
                raise UcdError(f"generate_ucd: {form} expansion bound {MAX_SCALARS_PER_INPUT_BYTE} exceeded "
                               f"at U+{cp:04X} ({len(text)} scalars from {utf8_len(ch)} bytes)")
        folded = ucd.casefold(ch)
        if not folded:
            raise UcdError(f"generate_ucd: case folding deletes U+{cp:04X}")
        if S_BASE <= cp < S_BASE + S_COUNT:
            if len(nfd) > MAX_DECOMPOSED_PER_OUTPUT_SCALAR:
                raise UcdError(f"generate_ucd: composite decomposition bound exceeded at U+{cp:04X}")
            continue
        if nfkd != ch:
            mapping(decompositions, values, cp, nfkd)
        if folded != ch:
            mapping(folds, values, cp, folded)
        entry = ucd.decomposition.get(cp)
        if entry and not entry[0] and len(entry[1]) == 2 and cp not in ucd.full_composition_exclusion:
            parts = entry[1]
            # generate.py's condition: NFC of the two parts is the scalar itself.
            if ucd.normalize(string(parts), False) != ch:
                raise UcdError(f"generate_ucd: primary composite U+{cp:04X} does not compose from its parts")
            pairs.append(f"{parts[0]:06x}{parts[1]:06x}{cp:06x}")
            if len(nfd) > MAX_DECOMPOSED_PER_OUTPUT_SCALAR:
                raise UcdError(f"generate_ucd: composite decomposition bound {MAX_DECOMPOSED_PER_OUTPUT_SCALAR} "
                               f"exceeded at U+{cp:04X} ({len(nfd)} scalars)")
            if utf8_len(ch) > utf8_len(chr(parts[0])) + utf8_len(chr(parts[1])):
                raise UcdError(f"generate_ucd: composition lengthens UTF-8 at U+{cp:04X}")
        if nfd != ch:
            mapping(canonical, canonical_values, cp, nfd)

    covered = set()
    for zero in digit_zeros:
        for k in range(10):
            if ucd.category[zero + k] != "Nd" or ucd.decimal[zero + k] != k or zero + k in covered:
                raise UcdError(f"generate_ucd: decimal digits at U+{zero:04X} are not one run of ten")
            covered.add(zero + k)
    if len(covered) != nd_count:
        raise UcdError("generate_ucd: decimal digit runs do not cover every Nd scalar")

    for name, rows in [
        ("props", props),
        ("pairs", sorted(pairs)),
        ("nfkd", decompositions),
        ("fold", folds),
        ("nfd", canonical),
        ("digits", [f"{zero:06x}" for zero in digit_zeros]),
    ]:
        (out / f"{name}.txt").write_bytes("".join(rows).encode("ascii"))
    (out / "values.txt").write_bytes(values)
    (out / "nfd_values.txt").write_bytes(canonical_values)
    shutil.copyfile(HERE / "LICENSE-UNICODE", out / "LICENSE-UNICODE")
    (out / "lib.rs").write_text(source.replace(VERSION_LINE.format("15.0.0"), VERSION_LINE.format(version)))
    print(f"generate_ucd: Unicode {version}: {len(props)} property runs, {len(pairs)} composition pairs, "
          f"{len(decompositions)} NFKD and {len(canonical)} NFD mappings, {len(folds)} folds, "
          f"{len(digit_zeros)} digit runs ({nd_count} Nd)")
    if grapheme_module:
        grapheme_module.generate(out, Path(directory), version)
    if word_module:
        word_module.generate(out, Path(directory), version)


def check_grapheme_sources(version, directory):
    """generate_grapheme.py, after checking that the version's rule profile is complete (the same
    versions and annexes as GRAPHEME_RULES, every input it reads pinned in the manifest with the
    profile's digest, its GraphemeBreakTest.txt pinned as a fixture) and that every input passes
    read_input. Called before anything is written."""
    pins = manifest(version, "sources")
    module = load("generate_grapheme")
    if {v: p["annex"] for v, p in module.PROFILES.items()} != GRAPHEME_RULES:
        raise UcdError("generate_ucd: GRAPHEME_RULES and generate_grapheme.PROFILES differ")
    profile = module.PROFILES[version]
    if "GraphemeBreakTest.txt" not in manifest(version, "fixtures"):
        raise UcdError(f"generate_ucd: refusing --grapheme for Unicode {version}: incomplete profile "
                       f"{profile['profile']}: GraphemeBreakTest.txt is not pinned in versions/{version}/fixtures.sha256")
    for name in grapheme_sources(version):
        if name not in pins:
            raise UcdError(f"generate_ucd: refusing --grapheme for Unicode {version}: incomplete profile "
                           f"{profile['profile']}: {name} is not pinned in versions/{version}/sources.sha256")
        if profile["pins"][name] != pins[name]:
            raise UcdError(f"generate_ucd: {name} pin differs between generate_grapheme.py and "
                           f"versions/{version}/sources.sha256")
        read_input(version, directory, name)
    return module


def grapheme_sources(version):
    """The official files the grapheme rule profile of `version` reads (GRAPHEME_SOURCES, plus
    DerivedCoreProperties.txt for a profile with GB9c)."""
    profile = load("generate_grapheme").PROFILES[version]
    names = list(profile["pins"])
    if sorted(n for n in names if n != "DerivedCoreProperties.txt") != sorted(GRAPHEME_SOURCES) or (
            ("DerivedCoreProperties.txt" in names) != profile["gb9c"]):
        raise UcdError(f"generate_ucd: unexpected inputs of grapheme profile {profile['profile']}: {names}")
    return names


def check_word_sources(version, directory):
    """generate_word.py, after the same checks as check_grapheme_sources: the version's word rule
    profile is complete (the same versions and annexes as WORD_RULES, both inputs pinned in the
    manifest with the profile's digests, its WordBreakTest.txt pinned as a fixture) and every input
    passes read_input. Called before anything is written."""
    pins = manifest(version, "sources")
    module = load("generate_word")
    if {v: p["annex"] for v, p in module.PROFILES.items()} != WORD_RULES:
        raise UcdError("generate_ucd: WORD_RULES and generate_word.PROFILES differ")
    profile = module.PROFILES[version]
    if sorted(profile["pins"]) != sorted(WORD_SOURCES):
        raise UcdError(f"generate_ucd: unexpected inputs of word profile {profile['profile']}: {list(profile['pins'])}")
    if "WordBreakTest.txt" not in manifest(version, "fixtures"):
        raise UcdError(f"generate_ucd: refusing --word for Unicode {version}: incomplete profile "
                       f"{profile['profile']}: WordBreakTest.txt is not pinned in versions/{version}/fixtures.sha256")
    for name in WORD_SOURCES:
        if name not in pins:
            raise UcdError(f"generate_ucd: refusing --word for Unicode {version}: incomplete profile "
                           f"{profile['profile']}: {name} is not pinned in versions/{version}/sources.sha256")
        if profile["pins"][name] != pins[name]:
            raise UcdError(f"generate_ucd: {name} pin differs between generate_word.py and "
                           f"versions/{version}/sources.sha256")
        read_input(version, directory, name)
    return module


def load(name):
    sys.dont_write_bytecode = True
    spec = importlib.util.spec_from_file_location(name, HERE / f"{name}.py")
    module = importlib.util.module_from_spec(spec)
    spec.loader.exec_module(module)
    return module


if __name__ == "__main__":
    args = [a for a in sys.argv[1:] if a not in ("--grapheme", "--word")]
    if len(args) != 3:
        raise SystemExit("usage: generate_ucd.py VERSION OUT_DIR UCD_DIR [--grapheme] [--word]")
    generate(args[0], Path(args[1]), Path(args[2]), grapheme="--grapheme" in sys.argv[1:],
             word="--word" in sys.argv[1:])
