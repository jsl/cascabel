"""Opt-in: build the word boundary crate from the official property files of one Unicode version.

Usage: python3 unicode/generate_word.py OUT_DIR UCD_DIR [VERSION]

VERSION defaults to 15.0.0. This step is separate from generate.py and generate_grapheme.py on
purpose. A consumer who does not want word boundaries runs those steps exactly as before and never
needs these files. This step reads the two official files of the version's word rule profile
(CPython's unicodedata has no Word_Break property), checks their pinned SHA-256 digests, and writes
into OUT_DIR:

- word.txt          the Word_Break and Extended_Pictographic table (pinned in
                    tests/data-word.sha256 for 15.0.0, in versions/VERSION/tables-word.sha256
                    otherwise);
- word.rs           src/word.rs, the crate root (core and std only): an unchanged copy for
                    15.0.0; for another version a copy whose UNICODE_VERSION and
                    WORD_RULE_PROFILE lines state that version's profile;
- LICENSE-UNICODE   the Unicode notice, which travels with the derived table.

Rule profiles (PROFILES below), the mechanism generate_grapheme.py introduced (its profile_of is
reused here). A profile names the rule set src/word.rs implements for one Unicode version and the
official files that rule set reads:

- 15.0.0, "uax29-r41": UAX #29 revision 41, WB1 to WB999.
- 18.0.0, "uax29-r49": UAX #29 revision 49. Its rules WB1 to WB999 are word for word those of
  revision 41 (USAGE.md, "Word rule profiles", lists every difference between the two revisions'
  word sections; none is in the rules), so the code is the same and only the data differs.

Both read WordBreakProperty.txt and emoji-data.txt. A version with no profile is refused, and so
is a profile whose inputs are not all present with their pinned digests: nothing is written. A
profile is listed here only after its version's WordBreakTest.txt passed in full against the built
crate (tests/word_ucd.py); check-with-rattle.sh reruns that test for every profile whose files are
present.

OUT_DIR may be the same directory the other steps wrote for the same Unicode version; none of
their files is touched. When OUT_DIR already holds a lib.rs, grapheme.rs or word.rs that states
another UNICODE_VERSION, this step refuses and writes nothing (one output directory, one Unicode
data version; generate_grapheme.mixed_versions).

WordBreakTest.txt is never read here. It is the independent reference that tests/word_ucd.py
checks the built crate against.

Table format, as for grapheme.txt: fixed-width ASCII records of 8 hex digits, sorted by code
point. Each record is the first code point of a run (6 digits) and the run's value (2 digits):
the property code in the low five bits (the order of PROPERTIES below, which src/word.rs states
too) and 32 when the run is Extended_Pictographic. A record starts wherever the value changes; the
first is at 0.
"""

import hashlib
import importlib.util
from pathlib import Path
import shutil
import sys

# The Unicode version src/word.rs itself states, and the default.
VERSION = "15.0.0"
PROFILES = {
    "15.0.0": {
        "profile": "uax29-r41",
        "annex": "UAX #29 revision 41",
        "pins": {
            "WordBreakProperty.txt": "5188a56e91593467c2e912601ebc78750e6adc9b04541b8c5becb5441e388ce2",
            "emoji-data.txt": "29071dba22c72c27783a73016afb8ffaeb025866740791f9c2d0b55cc45a3470",
        },
    },
    "18.0.0": {
        "profile": "uax29-r49",
        "annex": "UAX #29 revision 49",
        "pins": {
            "WordBreakProperty.txt": "8dbfa17063e11084201f33c3e76d485d3b9166930c71db8e39ed1c9234171aec",
            "emoji-data.txt": "80d00f8e616a0ef27fd6b8de3b758c06383b5d917e2977709578e68baf733bf1",
        },
    },
}
# The 15.0.0 pins, under the name earlier callers use.
PINS = PROFILES[VERSION]["pins"]

# Property codes. The default (the file's @missing line) is Other. The obsolete values E_Base,
# E_Modifier, Glue_After_Zwj and E_Base_GAZ are not listed: data that assigns them is refused.
PROPERTIES = ["Other", "CR", "LF", "Newline", "Extend", "ZWJ", "Regional_Indicator", "Format", "Katakana",
              "Hebrew_Letter", "ALetter", "Single_Quote", "Double_Quote", "MidNumLet", "MidLetter", "MidNum",
              "Numeric", "ExtendNumLet", "WSegSpace"]
EXTENDED_PICTOGRAPHIC = 32
# What src/word.rs answers for ASCII without the table (ascii_value): every other ASCII scalar is
# Other, and none is Extended_Pictographic. The data of every profile must agree, or nothing is
# written.
ASCII = {**{c: "ALetter" for c in b"abcdefghijklmnopqrstuvwxyzABCDEFGHIJKLMNOPQRSTUVWXYZ"},
         **{c: "Numeric" for c in b"0123456789"}, 0x20: "WSegSpace", 0x0A: "LF", 0x0D: "CR", 0x0B: "Newline",
         0x0C: "Newline", 0x27: "Single_Quote", 0x22: "Double_Quote", 0x2E: "MidNumLet", 0x3A: "MidLetter",
         0x2C: "MidNum", 0x3B: "MidNum", 0x5F: "ExtendNumLet"}

VERSION_LINE = 'pub const UNICODE_VERSION: &str = "{}";'
PROFILE_LINE = 'pub const WORD_RULE_PROFILE: &str = "{}";'


def grapheme_module():
    sys.dont_write_bytecode = True
    spec = importlib.util.spec_from_file_location("generate_grapheme", Path(__file__).parent / "generate_grapheme.py")
    module = importlib.util.module_from_spec(spec)
    spec.loader.exec_module(module)
    return module


def profile_of(version):
    """The word rule profile of `version`; refuses a version with none (generate_grapheme.profile_of)."""
    return grapheme_module().profile_of(version, PROFILES, "generate_word", "word")


def read_pinned(path, pins):
    """The bytes of one input, after checking it is present and matches its pinned SHA-256."""
    if path.name not in pins:
        raise SystemExit(f"generate_word: {path.name} is not an input of this profile")
    if not path.exists():
        raise SystemExit(f"generate_word: {path} is missing")
    contents = path.read_bytes()
    if hashlib.sha256(contents).hexdigest() != pins[path.name]:
        raise SystemExit(f"generate_word: {path.name} does not match its pinned SHA-256")
    return contents


def data_lines(contents):
    """(first, last, value) for every data line of a UCD property file."""
    for line in contents.decode().splitlines():
        line = line.partition("#")[0].strip()
        if not line:
            continue
        codes, value = (field.strip() for field in line.split(";"))
        first, _, last = codes.partition("..")
        yield int(first, 16), int(last or first, 16), value


def refuse_mixed_versions(out, version, tool):
    """generate_grapheme.refuse_mixed_versions: one output directory, one Unicode data version."""
    grapheme_module().refuse_mixed_versions(out, version, tool)


def check_source(text):
    for code, name in enumerate(PROPERTIES):
        line = f"const {name.upper()}: u8 = {code};"
        if text.count(line) != 1:
            raise SystemExit(f"src/word.rs does not state {line!r}")
    for line in (VERSION_LINE.format(VERSION), PROFILE_LINE.format(PROFILES[VERSION]["profile"]),
                 f"const EXTENDED_PICTOGRAPHIC: u8 = {EXTENDED_PICTOGRAPHIC};"):
        if text.count(line) != 1:
            raise SystemExit(f"src/word.rs does not state {line!r}")


def generate(out, ucd, version=VERSION):
    out, ucd = Path(out), Path(ucd)
    profile = profile_of(version)
    pins = profile["pins"]
    source = Path(__file__).parent / "src/word.rs"
    text = source.read_text()
    check_source(text)
    refuse_mixed_versions(out, version, "generate_word")
    # Both inputs are read and checked before anything is written.
    word = list(data_lines(read_pinned(ucd / "WordBreakProperty.txt", pins)))
    emoji = list(data_lines(read_pinned(ucd / "emoji-data.txt", pins)))
    values = bytearray(0x110000)  # 0 = Other
    assigned = bytearray(0x110000)
    for first, last, name in word:
        if name not in PROPERTIES or name == "Other":
            raise SystemExit(f"generate_word: unexpected property value {name!r}")
        for cp in range(first, last + 1):
            if assigned[cp]:
                raise SystemExit(f"generate_word: U+{cp:04X} listed twice")
            assigned[cp] = 1
            values[cp] = PROPERTIES.index(name)
    pictographic = 0
    for first, last, name in emoji:
        if name != "Extended_Pictographic":
            continue
        for cp in range(first, last + 1):
            if values[cp] & EXTENDED_PICTOGRAPHIC:
                raise SystemExit(f"generate_word: U+{cp:04X} listed twice as Extended_Pictographic")
            values[cp] |= EXTENDED_PICTOGRAPHIC
            pictographic += 1
    for cp in range(0xD800, 0xE000):
        if values[cp] != 0:
            raise SystemExit(f"generate_word: unexpected property at surrogate U+{cp:04X}")
    for cp in range(0x80):
        if values[cp] != PROPERTIES.index(ASCII.get(cp, "Other")):
            raise SystemExit(f"generate_word: U+{cp:04X} is not what src/word.rs answers for it without the table")
    rows, last = [], None
    for cp in range(0x110000):
        if values[cp] != last:
            rows.append(f"{cp:06x}{values[cp]:02x}")
            last = values[cp]
    out.mkdir(parents=True, exist_ok=True)
    (out / "word.txt").write_bytes("".join(rows).encode("ascii"))
    shutil.copyfile(Path(__file__).parent / "LICENSE-UNICODE", out / "LICENSE-UNICODE")
    if version == VERSION:
        shutil.copyfile(source, out / "word.rs")
    else:
        for old, new in ((VERSION_LINE.format(VERSION), VERSION_LINE.format(version)),
                         (PROFILE_LINE.format(PROFILES[VERSION]["profile"]), PROFILE_LINE.format(profile["profile"]))):
            text = text.replace(old, new)
        (out / "word.rs").write_text(text)
    # The first words of this line are the ones earlier logs show for 15.0.0.
    print(f"generate_word: {len(rows)} runs, {sum(assigned)} listed scalars, {pictographic} Extended_Pictographic "
          f"(Unicode {version}, profile {profile['profile']}, {profile['annex']})")


if __name__ == "__main__":
    if len(sys.argv) not in (3, 4):
        raise SystemExit("usage: generate_word.py OUT_DIR UCD_DIR [VERSION]")
    generate(Path(sys.argv[1]), Path(sys.argv[2]), sys.argv[3] if len(sys.argv) == 4 else VERSION)
