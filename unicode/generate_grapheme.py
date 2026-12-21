r"""Opt-in: build the grapheme cluster crate from the official property files of one Unicode version.

Usage: python3 unicode/generate_grapheme.py OUT_DIR UCD_DIR [VERSION]

VERSION defaults to 15.0.0. This step is separate from generate.py on purpose. A consumer who
does not want grapheme segmentation runs generate.py exactly as before and never needs these
files. This step reads the official files of the version's rule profile (CPython's unicodedata
has no Grapheme_Cluster_Break property), checks their pinned SHA-256 digests, and writes into
OUT_DIR:

- grapheme.txt      the Grapheme_Cluster_Break, Extended_Pictographic and (profile uax29-r49)
                    Indic_Conjunct_Break table (pinned in tests/data-grapheme.sha256 for
                    15.0.0, in versions/VERSION/tables-grapheme.sha256 otherwise);
- grapheme.rs       src/grapheme.rs, the crate root (core and std only): an unchanged copy for
                    15.0.0; for another version a copy whose UNICODE_VERSION,
                    GRAPHEME_RULE_PROFILE and GB9C lines state that version's profile;
- LICENSE-UNICODE   the Unicode notice, which travels with the derived table.

Rule profiles (PROFILES below). A profile names the rule set src/grapheme.rs implements for one
Unicode version and the official files that rule set reads:

- 15.0.0, "uax29-r41": UAX #29 revision 41, GB1 to GB999 (no GB9c). Reads
  GraphemeBreakProperty.txt and emoji-data.txt.
- 18.0.0, "uax29-r49": UAX #29 revision 49, the same rules plus GB9c
  (\p{InCB=Linker} \p{InCB=Extend}* x \p{InCB=Consonant}). Also reads Indic_Conjunct_Break
  from DerivedCoreProperties.txt.

A version with no profile is refused, and so is a profile whose inputs are not all present
with their pinned digests: nothing is written. A profile is listed here only after its
version's GraphemeBreakTest.txt passed in full against the built crate (tests/grapheme_ucd.py);
check-with-rattle.sh reruns that test for every profile whose files are present.

OUT_DIR may be the same directory generate.py (or generate_ucd.py) wrote for the same Unicode
version; no file of that step is touched. One output directory holds one Unicode data version:
when OUT_DIR already holds a lib.rs, grapheme.rs or word.rs that states another UNICODE_VERSION
(or the 15.0.0-only nfkc_cf.txt, for another version), this step refuses and writes nothing.

GraphemeBreakTest.txt is never read here. It is the independent reference that
tests/grapheme_ucd.py checks the built crate against.

Table format: fixed-width ASCII records of 8 hex digits, sorted by code point. Each record is
the first code point of a run (6 digits) and the run's value (2 digits): the property code in the
low four bits (the order of PROPERTIES below, which src/grapheme.rs states too), 16 when the
run is Extended_Pictographic, and the Indic_Conjunct_Break code (INCB below; 0 for None)
times 32. A record starts wherever the value changes; the first is at 0. A 15.0.0 table has no
Indic_Conjunct_Break, so its bytes are those of the table before profiles existed.
"""

import hashlib
from pathlib import Path
import re
import shutil
import sys

# The Unicode version src/grapheme.rs itself states, and the default.
VERSION = "15.0.0"
INCB_SOURCE = "DerivedCoreProperties.txt"
PROFILES = {
    "15.0.0": {
        "profile": "uax29-r41",
        "annex": "UAX #29 revision 41",
        "gb9c": False,
        "pins": {
            "GraphemeBreakProperty.txt": "5a0f8748575432f8ff95e1dd5bfaa27bda1a844809e17d6939ee912bba6568a1",
            "emoji-data.txt": "29071dba22c72c27783a73016afb8ffaeb025866740791f9c2d0b55cc45a3470",
        },
    },
    "18.0.0": {
        "profile": "uax29-r49",
        "annex": "UAX #29 revision 49",
        "gb9c": True,
        "pins": {
            "GraphemeBreakProperty.txt": "0839dcb79e4ac639ecd538b1abf7c9d22e3f9dd265b7e182d33627aa4d75b45a",
            "emoji-data.txt": "80d00f8e616a0ef27fd6b8de3b758c06383b5d917e2977709578e68baf733bf1",
            INCB_SOURCE: "09c928886a178fcafd93c29e4bd59073a058e5a100b716d425cb563ab50f68c9",
        },
    },
}
# The 15.0.0 pins, under the name earlier callers use.
PINS = PROFILES[VERSION]["pins"]

# Property codes. The default (the file's @missing line) is Other.
PROPERTIES = ["Other", "CR", "LF", "Control", "Extend", "ZWJ", "Regional_Indicator", "Prepend",
              "SpacingMark", "L", "V", "T", "LV", "LVT"]
EXTENDED_PICTOGRAPHIC = 16
# Indic_Conjunct_Break codes (None is 0) and their place in a table value.
INCB = {"Linker": 1, "Consonant": 2, "Extend": 3}
INCB_SHIFT = 5

VERSION_LINE = 'pub const UNICODE_VERSION: &str = "{}";'
PROFILE_LINE = 'pub const GRAPHEME_RULE_PROFILE: &str = "{}";'
GB9C_LINE = "const GB9C: bool = {};"


def read_pinned(path, pins):
    """The bytes of one input, after checking it is present and matches its pinned SHA-256."""
    if path.name not in pins:
        raise SystemExit(f"generate_grapheme: {path.name} is not an input of this profile")
    if not path.exists():
        raise SystemExit(f"generate_grapheme: {path} is missing")
    contents = path.read_bytes()
    if hashlib.sha256(contents).hexdigest() != pins[path.name]:
        raise SystemExit(f"generate_grapheme: {path.name} does not match its pinned SHA-256")
    return contents


def fields(contents):
    """(first, last, [fields after the code points]) for every data line of a UCD file."""
    for line in contents.decode().splitlines():
        line = line.partition("#")[0].strip()
        if not line:
            continue
        codes, *rest = (field.strip() for field in line.split(";"))
        first, _, last = codes.partition("..")
        yield int(first, 16), int(last or first, 16), rest


def data_lines(path, pins=PINS):
    """(first, last, value) for every data line of a two-field UCD property file."""
    for first, last, rest in fields(read_pinned(path, pins)):
        if len(rest) != 1:
            raise SystemExit(f"generate_grapheme: unexpected data line in {path.name}")
        yield first, last, rest[0]


def profile_of(version, profiles=None, tool="generate_grapheme", kind="grapheme"):
    """The rule profile of `version` in `profiles` (PROFILES by default); refuses a version with
    none. generate_word.py passes its own PROFILES, tool name and kind ("word"): one mechanism for
    both segmentation crates."""
    profiles = PROFILES if profiles is None else profiles
    if version not in profiles:
        raise SystemExit(
            f"{tool}: refusing Unicode {version}: no {kind} rule profile (src/{kind}.rs implements "
            + "; ".join(f"{v} as {p['profile']}, {p['annex']}" for v, p in profiles.items())
            + f"); no {kind} table is written.")
    return profiles[version]


# The generated crate roots that state the Unicode data version of their output directory
# (generate.py and generate_ucd.py write lib.rs, this step grapheme.rs, generate_word.py word.rs),
# and the generated table that states none but exists for one version only
# (generate_nfkc_casefold.py, Unicode 15.0.0).
STATING_FILES = ("lib.rs", "grapheme.rs", "word.rs")
VERSION_ONLY_TABLES = {"nfkc_cf.txt": "15.0.0"}


def mixed_versions(out, version):
    """Why writing Unicode `version` output into `out` would mix data versions, or None. One output
    directory holds one Unicode data version: every crate root already there must state exactly
    `version`, and a table made for one version only must be of `version`."""
    out = Path(out)
    for name in STATING_FILES:
        path = out / name
        if not path.exists():
            continue
        stated = re.findall(r'^pub const UNICODE_VERSION: &str = "([^"]*)";$', path.read_text(errors="replace"),
                            re.MULTILINE)
        if stated != [version]:
            return f"its {name} states Unicode {', '.join(stated) or 'no version'}"
    for name, only in VERSION_ONLY_TABLES.items():
        if (out / name).exists() and only != version:
            return f"its {name} is a Unicode {only} table"
    return None


def refuse_mixed_versions(out, version, tool):
    """Refuses, before anything is written, to add Unicode `version` output to an `out` that holds
    generated output of another version (mixed_versions)."""
    reason = mixed_versions(out, version)
    if reason:
        raise SystemExit(f"{tool}: refusing to write Unicode {version} output into {out}: {reason}. One "
                         "output directory holds one Unicode data version; use a separate directory. Nothing is "
                         "written.")


def check_inputs(version, ucd):
    """Every input of the version's profile is present and matches its pin (before any write)."""
    pins = profile_of(version)["pins"]
    for name in pins:
        read_pinned(Path(ucd) / name, pins)


def generate(out, ucd, version=VERSION):
    ucd = Path(ucd)
    profile = profile_of(version)
    refuse_mixed_versions(out, version, "generate_grapheme")
    pins = profile["pins"]
    check_inputs(version, ucd)
    source = Path(__file__).parent / "src/grapheme.rs"
    text = source.read_text()
    for code, name in enumerate(PROPERTIES):
        line = f"const {name.upper()}: u8 = {code};"
        if text.count(line) != 1:
            raise SystemExit(f"src/grapheme.rs does not state {line!r}")
    stated = [VERSION_LINE.format(VERSION), PROFILE_LINE.format(PROFILES[VERSION]["profile"]),
              GB9C_LINE.format("false"), f"const EXTENDED_PICTOGRAPHIC: u8 = {EXTENDED_PICTOGRAPHIC};",
              f"const INCB_SHIFT: u8 = {INCB_SHIFT};"]
    stated += [f"const INCB_{name.upper()}: u8 = {code};" for name, code in INCB.items()]
    for line in stated:
        if text.count(line) != 1:
            raise SystemExit(f"src/grapheme.rs does not state {line!r}")
    # The rule a GB9c profile turns on must be in the code (src/grapheme.rs marks it once).
    if profile["gb9c"] and text.count("return true; // GB9c") != 1:
        raise SystemExit("src/grapheme.rs does not implement rule GB9c")
    values = bytearray(0x110000)  # 0 = Other
    assigned = bytearray(0x110000)
    for first, last, name in data_lines(ucd / "GraphemeBreakProperty.txt", pins):
        if name not in PROPERTIES or name == "Other":
            raise SystemExit(f"generate_grapheme: unexpected property value {name!r}")
        for cp in range(first, last + 1):
            if assigned[cp]:
                raise SystemExit(f"generate_grapheme: U+{cp:04X} listed twice")
            assigned[cp] = 1
            values[cp] = PROPERTIES.index(name)
    pictographic = 0
    for first, last, name in data_lines(ucd / "emoji-data.txt", pins):
        if name != "Extended_Pictographic":
            continue
        for cp in range(first, last + 1):
            # The rules in src/grapheme.rs rely on this: no Extended_Pictographic scalar has a
            # Grapheme_Cluster_Break value other than Other (checked for this data, not assumed).
            if values[cp] != 0:
                raise SystemExit(f"generate_grapheme: Extended_Pictographic U+{cp:04X} is not Other")
            values[cp] |= EXTENDED_PICTOGRAPHIC
            pictographic += 1
    conjunct = {name: 0 for name in INCB}
    if profile["gb9c"]:
        listed = bytearray(0x110000)
        for first, last, rest in fields(read_pinned(ucd / INCB_SOURCE, pins)):
            if rest[0] != "InCB":
                continue
            if len(rest) != 2 or rest[1] not in INCB:
                raise SystemExit(f"generate_grapheme: unexpected Indic_Conjunct_Break line {rest!r}")
            for cp in range(first, last + 1):
                if listed[cp]:
                    raise SystemExit(f"generate_grapheme: U+{cp:04X} has two Indic_Conjunct_Break values")
                listed[cp] = 1
                # GB4 and GB5 come before GB9c; the code also checks this, the data must not need it.
                if values[cp] & 15 in (1, 2, 3):
                    raise SystemExit(f"generate_grapheme: Indic_Conjunct_Break U+{cp:04X} is CR, LF or Control")
                values[cp] |= INCB[rest[1]] << INCB_SHIFT
                conjunct[rest[1]] += 1
        if not conjunct["Linker"] or not conjunct["Consonant"]:
            raise SystemExit(f"generate_grapheme: {INCB_SOURCE} holds no Indic_Conjunct_Break data")
    for cp in range(0xD800, 0xE000):
        if values[cp] not in (0, PROPERTIES.index("Control")):
            raise SystemExit(f"generate_grapheme: unexpected property at surrogate U+{cp:04X}")
    rows, last = [], None
    for cp in range(0x110000):
        if values[cp] != last:
            rows.append(f"{cp:06x}{values[cp]:02x}")
            last = values[cp]
    out.mkdir(parents=True, exist_ok=True)
    (out / "grapheme.txt").write_bytes("".join(rows).encode("ascii"))
    shutil.copyfile(Path(__file__).parent / "LICENSE-UNICODE", out / "LICENSE-UNICODE")
    if version == VERSION:
        shutil.copyfile(source, out / "grapheme.rs")
    else:
        for old, new in ((VERSION_LINE.format(VERSION), VERSION_LINE.format(version)),
                         (PROFILE_LINE.format(PROFILES[VERSION]["profile"]), PROFILE_LINE.format(profile["profile"])),
                         (GB9C_LINE.format("false"), GB9C_LINE.format("true" if profile["gb9c"] else "false"))):
            text = text.replace(old, new)
        (out / "grapheme.rs").write_text(text)
    incb = (f", Indic_Conjunct_Break " + ", ".join(f"{k} {v}" for k, v in conjunct.items())) if profile["gb9c"] else ""
    print(f"generate_grapheme: Unicode {version}, profile {profile['profile']} ({profile['annex']}"
          f"{', GB9c' if profile['gb9c'] else ', no GB9c'}): {len(rows)} runs, {sum(assigned)} listed scalars, "
          f"{pictographic} Extended_Pictographic{incb}")


if __name__ == "__main__":
    if len(sys.argv) not in (3, 4):
        raise SystemExit("usage: generate_grapheme.py OUT_DIR UCD_DIR [VERSION]")
    generate(Path(sys.argv[1]), Path(sys.argv[2]), sys.argv[3] if len(sys.argv) == 4 else VERSION)
