"""Independent reference test of the optional word boundary crate against the official files.

Usage: python3 -I tests/word_ucd.py WORD_CHECK UCD_DIR [GRAPHEME_CHECK [VERSION]]

VERSION (default 15.0.0) is the Unicode version WORD_CHECK (and GRAPHEME_CHECK) was built for; it
must report that version and the version's word rule profile (--unicode-version, --profile), and
GRAPHEME_CHECK that version and its grapheme rule profile. UCD_DIR holds the pinned files of that
version listed in VERSIONS below. This script shares no code with generate_word.py or src/word.rs:
it parses the property files on its own (ranges looked up by bisection rather than an expanded
array) and never imports unicodedata.

- WordBreakProperty.txt and emoji-data.txt: the Word_Break and Extended_Pictographic property of
  every scalar, compared with the crate's public functions.
- WordBreakTest.txt (never used by generation): every test line. The crate must report exactly
  the boundaries the line marks with U+00F7, as UTF-8 byte offsets, and exactly as many
  segments. word_check --ucd-framed also checks, on each line, that every other way of reading the
  boundaries (segments, words, counts, next boundary and boundary test at every byte offset, the
  bounded entry points) agrees. (The 18.0.0 file has lines holding U+0000, so the strings are sent
  with a length before each, not separated by NUL.)
- A second reference, `rules` below, written from the annex's rules as stated (for every
  position, WB3 to WB999 in order, the WB4 view built by reading backwards and forwards from that
  position), not as the crate's forward state machine. Revisions 41 and 49 state the same rules,
  so one reference serves both profiles. It must reproduce every test line first; then the crate
  must equal it on a seeded sample of strings built from scalars of every Word_Break value (and
  Extended_Pictographic), with runs of Extend, Format and ZWJ, which the test file has few of.
- The word classification: each segment is a word exactly when it holds a scalar whose
  Word_Break value is ALetter, Hebrew_Letter, Numeric or Katakana (from this script's own parse).
- With GRAPHEME_CHECK (tests/grapheme.rs built against the grapheme crate of the same version):
  whether every word boundary is also an extended grapheme cluster boundary, on the test lines,
  the sample and the fixed texts below. It is not true of the default rules in general; the script
  reports how many texts have a word boundary inside a grapheme cluster, with examples. It also
  checks the minimal examples of tests/fixtures/word-in-grapheme-VERSION.txt: each one's word
  boundaries must be those of the cited WordBreakTest.txt line (or, where none is cited, of
  `rules`) and of the word crate, its grapheme boundaries those of the cited
  GraphemeBreakTest.txt line (or of tests/grapheme_ucd.py's rules reference) and of the grapheme
  crate, and at least one of its word boundaries must fall inside a grapheme cluster (so the
  report cannot silently go empty). The two crates are only compared: neither changes the other.
"""

import bisect
import hashlib
import importlib.util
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
        "grapheme_profile": "uax29-r41",
        "pins": {
            "auxiliary/WordBreakProperty.txt": "5188a56e91593467c2e912601ebc78750e6adc9b04541b8c5becb5441e388ce2",
            "emoji/emoji-data.txt": "29071dba22c72c27783a73016afb8ffaeb025866740791f9c2d0b55cc45a3470",
            "auxiliary/WordBreakTest.txt": "2a676130c71194245e7c74a837e58330f202600d8ddcf4518129dd476f26e18e",
        },
        "test_lines": 1823,
    },
    "18.0.0": {
        "profile": "uax29-r49",
        "grapheme_profile": "uax29-r49",
        "pins": {
            "auxiliary/WordBreakProperty.txt": "8dbfa17063e11084201f33c3e76d485d3b9166930c71db8e39ed1c9234171aec",
            "emoji/emoji-data.txt": "80d00f8e616a0ef27fd6b8de3b758c06383b5d917e2977709578e68baf733bf1",
            "auxiliary/WordBreakTest.txt": "3dd70c071781276067c680d87303f60434adce7b067bd063194af374edad86a5",
        },
        "test_lines": 1944,
    },
}
# The order of WordBreak in src/word.rs, as tests/word.rs reports it.
NAMES = ["Other", "CR", "LF", "Newline", "Extend", "ZWJ", "Regional_Indicator", "Format", "Katakana",
         "Hebrew_Letter", "ALetter", "Single_Quote", "Double_Quote", "MidNumLet", "MidLetter", "MidNum", "Numeric",
         "ExtendNumLet", "WSegSpace"]
WORD_VALUES = {"ALetter", "Hebrew_Letter", "Numeric", "Katakana"}
SAMPLE_SEED = 20261220
SAMPLE_STRINGS = 30000
ROW = re.compile(r"^([0-9A-F]{4,6})(?:\.\.([0-9A-F]{4,6}))?\s*;\s*([A-Za-z_]+)\s*(?:#.*)?$")


def read(directory, name, pins, version):
    contents = (directory / Path(name).name).read_bytes()
    if hashlib.sha256(contents).hexdigest() != pins[name]:
        raise ValueError(f"incorrect fixture digest for https://www.unicode.org/Public/{version}/ucd/{name}")
    return contents.decode()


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
    found.sort()
    for (_, last, _), (first, _, _) in zip(found, found[1:]):
        if first <= last:
            raise ValueError("overlapping ranges")
    return found


class Properties:
    def __init__(self, directory, version="15.0.0"):
        pins = VERSIONS[version]["pins"]
        self.wb = ranges(read(directory, "auxiliary/WordBreakProperty.txt", pins, version))
        self.wb_starts = [r[0] for r in self.wb]
        self.ep = ranges(read(directory, "emoji/emoji-data.txt", pins, version), "Extended_Pictographic")
        self.ep_starts = [r[0] for r in self.ep]

    @staticmethod
    def lookup(table, starts, cp, default):
        i = bisect.bisect_right(starts, cp) - 1
        if i >= 0 and table[i][0] <= cp <= table[i][1]:
            return table[i][2]
        return default

    def word_break(self, cp):
        return self.lookup(self.wb, self.wb_starts, cp, "Other")

    def pictographic(self, cp):
        return self.lookup(self.ep, self.ep_starts, cp, None) is not None


IGNORE = {"Extend", "Format", "ZWJ"}
HARD = {"CR", "LF", "Newline"}
AH = {"ALetter", "Hebrew_Letter"}
MIDQ = {"MidNumLet", "Single_Quote"}


def rules(props, text):
    """Boundary offsets (UTF-8 bytes) of `text` by the rules of UAX #29 revision 41, section 4.1.1
    (word for word the rules of revision 49, section 4.1.1), applied at each position in turn."""
    wb = [props.word_break(ord(ch)) for ch in text]
    ep = [props.pictographic(ord(ch)) for ch in text]
    n = len(text)

    def item_start(end):
        """Start index of the WB4 item that ends just before index `end`, or None at sot. An item is
        a scalar with the Extend, Format and ZWJ that follow it, except that those after sot, CR,
        LF or Newline are not attached: the first of them is then an item of its own."""
        if end <= 0:
            return None
        j = end - 1
        while j >= 0 and wb[j] in IGNORE:
            j -= 1
        if j < 0:
            return 0  # the run starts the text: its first scalar is an item
        if wb[j] in HARD and j + 1 < end:
            return j + 1  # the first ignorable after a line end is an item
        return j

    def before(end, count):
        """Properties of the `count` items before index `end`, nearest first (None past sot)."""
        out = []
        for _ in range(count):
            s = item_start(end)
            out.append(None if s is None else wb[s])
            end = 0 if s is None else s
        return out

    def after(start):
        """Property of the item after the one that starts at index `start` (None at eot)."""
        j = start + 1
        while j < n and wb[j] in IGNORE:
            j += 1
        return wb[j] if j < n else None

    def boundary(i):
        a, b = wb[i - 1], wb[i]
        if a == "CR" and b == "LF":
            return False  # WB3
        if a in HARD:
            return True  # WB3a
        if b in HARD:
            return True  # WB3b
        if a == "ZWJ" and ep[i]:
            return False  # WB3c
        if a == "WSegSpace" and b == "WSegSpace":
            return False  # WB3d
        if b in IGNORE:
            return False  # WB4
        l1, l2 = before(i, 2)
        r2 = after(i)
        if l1 in AH and b in AH:
            return False  # WB5
        if l1 in AH and b in {"MidLetter"} | MIDQ and r2 in AH:
            return False  # WB6
        if l2 in AH and l1 in {"MidLetter"} | MIDQ and b in AH:
            return False  # WB7
        if l1 == "Hebrew_Letter" and b == "Single_Quote":
            return False  # WB7a
        if l1 == "Hebrew_Letter" and b == "Double_Quote" and r2 == "Hebrew_Letter":
            return False  # WB7b
        if l2 == "Hebrew_Letter" and l1 == "Double_Quote" and b == "Hebrew_Letter":
            return False  # WB7c
        if l1 == "Numeric" and b == "Numeric":
            return False  # WB8
        if l1 in AH and b == "Numeric":
            return False  # WB9
        if l1 == "Numeric" and b in AH:
            return False  # WB10
        if l2 == "Numeric" and l1 in {"MidNum"} | MIDQ and b == "Numeric":
            return False  # WB11
        if l1 == "Numeric" and b in {"MidNum"} | MIDQ and r2 == "Numeric":
            return False  # WB12
        if l1 == "Katakana" and b == "Katakana":
            return False  # WB13
        if l1 in AH | {"Numeric", "Katakana", "ExtendNumLet"} and b == "ExtendNumLet":
            return False  # WB13a
        if l1 == "ExtendNumLet" and b in AH | {"Numeric", "Katakana"}:
            return False  # WB13b
        if b == "Regional_Indicator":
            # WB15, WB16: count the Regional_Indicator items directly before the position.
            count, end = 0, i
            while end > 0:
                s = item_start(end)
                if s is None or wb[s] != "Regional_Indicator":
                    break
                count += 1
                end = s
            if count % 2 == 1:
                return False
        return True  # WB999

    offsets, position = [0], 0
    for i, ch in enumerate(text):
        if i > 0 and boundary(i):
            offsets.append(position)
        position += len(ch.encode())
    if n:
        offsets.append(position)
    return offsets


def is_word(props, segment):
    return any(props.word_break(ord(ch)) in WORD_VALUES for ch in segment)


def test_lines(text):
    """(line number, string, boundary offsets in UTF-8 bytes) for every test line."""
    cases = []
    for number, line in enumerate(text.splitlines(), 1):
        line = line.partition("#")[0].strip()
        if not line:
            continue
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
        cases.append((number, string, offsets))
    return cases


def sample(props):
    """Seeded strings from a pool holding, for every Word_Break value, its first and last scalar
    and up to four more, plus Extended_Pictographic scalars of several values."""
    by_value = {}
    for first, last, name in props.wb:
        by_value.setdefault(name, []).extend([first, last])
    pool = []
    rng = random.Random(SAMPLE_SEED)
    for name, cps in sorted(by_value.items()):
        pool.extend(sorted(set(cps))[:2] + sorted(set(cps))[-1:] + rng.sample(sorted(set(cps)), min(3, len(set(cps)))))
    pool += [0x61, 0x5D0, 0x30A2, 0x31, 0x20, 0x41, 0x4E2D, 0x3042, 0x0E01, 0xA9, 0x1F469, 0x1F4BB, 0x24C2, 0x1F3FD,
             0xFE0F, 0x200D, 0xAD, 0x2060, 0x200B, 0x27, 0x22, 0x2E, 0x3A, 0x2C, 0x5F, 0x1F1E6, 0x1F1E7]
    # Scalars whose Word_Break or Extended_Pictographic value differs between 15.0.0 and 18.0.0
    # (USAGE.md, "Word rule profiles"), and the parts of Indic conjuncts (consonants, viramas and
    # other linkers, ZWNJ), in both versions' samples.
    pool += [0xB8, 0x600, 0x605, 0x6DD, 0x70F, 0x890, 0x110BD, 0xFE10, 0xFE14, 0x19DA, 0x2610, 0x1F000, 0x1FA00,
             0x915, 0x94D, 0x937, 0x93F, 0x995, 0x9CD, 0xD15, 0xD4D, 0x1000, 0x1039, 0x1001, 0x1780, 0x17D2, 0x1781,
             0x1CF5, 0x11A3A, 0x200C]
    pool = sorted({cp for cp in pool if not 0xD800 <= cp <= 0xDFFF and cp != 0})
    strings = []
    for _ in range(SAMPLE_STRINGS):
        length = rng.randint(0, 12)
        text = ""
        while len(text) < length:
            if rng.random() < 0.15:
                text += "".join(chr(rng.choice([0x301, 0xAD, 0x200D, 0x1F3FB])) for _ in range(rng.randint(1, 4)))
            else:
                text += chr(rng.choice(pool))
        strings.append(text)
    return strings, len(pool)


FIXED = ["", "The quick (\u201cbrown\u201d) fox can\u2019t jump 32.3 feet, right?", "can't", "e.g.", "1,234.56",
         "\u05e6\u05d4\"\u05dc", "\u05e6\u05d4\u05f4\u05dc", "\u30ab\u30bf\u30ab\u30ca\u3072\u3089\u304c\u306a",
         "foo_bar __init__ _", "a\r\nb", "\U0001f469\u200d\U0001f4bb", "a\u200d\U0001f4bb",
         "\U0001f1fa\U0001f1f8\U0001f1e9", "\U0001f1fa\u0301\U0001f1f8", "a\u00adb", "\u00ada",
         "\u0e20\u0e32\u0e29\u0e32\u0e44\u0e17\u0e22", "\u4e2d\u6587\u5b57", "\u65e5\u672c\u8a9e\u306e\u30c6\u30ad\u30b9\u30c8",
         "\u1797\u17b6\u179f\u17b6\u1781\u17d2\u1798\u17c2\u179a", "\u0e9e\u0eb2\u0eaa\u0eb2\u0ea5\u0eb2\u0ea7",
         "\ub098\ub294 Chicago\uc5d0 \uc0b0\ub2e4.",
         # Texts whose boundaries differ between the 15.0.0 and 18.0.0 data, and Indic conjuncts.
         "\u0600a", "\u070fa", "a\u00b8b", "1\ufe102", "1\ufe142", "\u19da\u19da", "a\u200d\u2610", "\u0915\u094d\u0937",
         "\u0915\u094d\u200d\u0937", "\u0915\u094d\u200c\u0937", "\u1000\u1039\u1001", "\u1780\u17d2\u1781",
         "\u0d15\u0d4d\u0d30 \u0995\u09cd\u09b7"]


def frame(strings):
    """The strings, each after its UTF-8 length as 4 bytes (big-endian): the input of --ucd-framed."""
    return b"".join(len(s.encode()).to_bytes(4, "big") + s.encode() for s in strings)


def run_check(binary, strings):
    result = subprocess.run([binary, "--ucd-framed"], input=frame(strings), stdout=subprocess.PIPE, check=True,
                            timeout=1800)
    return io.BytesIO(result.stdout)


def read_boundaries(stream):
    n = int.from_bytes(stream.read(4), "big")
    return [int.from_bytes(stream.read(4), "big") for _ in range(n)]


def reported(binary, flag):
    return subprocess.run([binary, flag], stdout=subprocess.PIPE, check=True, timeout=600).stdout.decode().strip()


def check_flags(binary, version, profile):
    for flag, want in (("--unicode-version", version), ("--profile", profile)):
        got = reported(binary, flag)
        if got != want:
            raise ValueError(f"{binary} {flag} reports {got!r}, not {want!r}")


def check(binary, directory, grapheme_binary=None, version="15.0.0"):
    if version not in VERSIONS:
        raise ValueError(f"no reference data for Unicode {version}")
    spec = VERSIONS[version]
    check_flags(binary, version, spec["profile"])
    if grapheme_binary:
        check_flags(grapheme_binary, version, spec["grapheme_profile"])
    props = Properties(directory, version)
    official = read(directory, "auxiliary/WordBreakTest.txt", spec["pins"], version)
    cases = test_lines(official)
    if len(cases) != spec["test_lines"]:
        raise ValueError(f"expected {spec['test_lines']} test lines, found {len(cases)}")
    # The rules reference must reproduce the official file before it is used as a reference.
    for number, string, offsets in cases:
        if rules(props, string) != offsets:
            raise ValueError(f"the rules reference fails WordBreakTest.txt line {number}: want {offsets}, "
                             f"got {rules(props, string)}")
    examples = fixture_examples(version, props, official, directory) if grapheme_binary else []
    texts, pool = sample(props)
    strings = [c[1] for c in cases] + texts + FIXED + [e["text"] for e in examples]
    stream = run_check(binary, strings)
    scalars = pictographic = 0
    per_value = {}
    for cp in range(0x110000):
        if 0xD800 <= cp <= 0xDFFF:
            continue
        name = props.word_break(cp)
        pict = props.pictographic(cp)
        want = NAMES.index(name) + (32 if pict else 0)
        got = stream.read(1)
        if got != bytes([want]):
            raise ValueError(f"property mismatch at U+{cp:04X}: want {want}, got {got!r}")
        per_value[name] = per_value.get(name, 0) + 1
        pictographic += pict
        scalars += 1
    boundaries = words = segments_total = 0
    found = []
    for index, string in enumerate(strings):
        got = read_boundaries(stream)
        flags = list(stream.read(len(got) - 1 if got else 0))
        count = int.from_bytes(stream.read(4), "big")
        word_count = int.from_bytes(stream.read(4), "big")
        if index < len(cases):
            number, _, want = cases[index]
            where = f"WordBreakTest.txt line {number}"
            boundaries += len(want)
        else:
            want = rules(props, string)
            where = f"string {string!r} (sample, fixed text or fixture example)"
        if got != want:
            raise ValueError(f"{where}: want {want}, got {got}")
        if count != len(want) - 1:
            raise ValueError(f"{where}: want {len(want) - 1} segments, got {count}")
        encoded = string.encode()
        want_flags = [int(is_word(props, encoded[a:b].decode())) for a, b in zip(want, want[1:])]
        if flags != want_flags:
            raise ValueError(f"{where}: word segments {flags}, want {want_flags}")
        if word_count != sum(want_flags):
            raise ValueError(f"{where}: word count {word_count}, want {sum(want_flags)}")
        words += sum(want_flags)
        segments_total += count
        found.append(got)
    if stream.read(1):
        raise ValueError("unexpected trailing bytes")
    for example, got in zip(examples, found[len(strings) - len(examples):]):
        if got != example["word"]:
            raise ValueError(f"{example['where']}: the word crate reports {got}, the fixture {example['word']}")
    print(f"Unicode {version} word files (profile {spec['profile']}) matched {scalars} scalar properties "
          f"({pictographic} Extended_Pictographic; " + ", ".join(f"{k} {v}" for k, v in sorted(per_value.items()))
          + f") and all {len(cases)} WordBreakTest.txt lines ({boundaries} boundaries, exact byte offsets and segment "
          f"counts); the rules reference reproduced every line, and the crate equalled it on {len(texts)} sampled "
          f"strings (seed {SAMPLE_SEED}, pool of {pool} scalars) and {len(FIXED)} fixed texts; word segments "
          f"({words} of {segments_total}) matched the classification on every text")
    if grapheme_binary:
        graphemes(grapheme_binary, strings, found, len(cases), examples, version)


def marks(line):
    """The scalars and marks of a line in the notation of the official test files, comment removed."""
    return line.partition("#")[0].split()


def fixture_examples(version, props, official, directory):
    """The examples of tests/fixtures/word-in-grapheme-VERSION.txt, checked against the official
    test files or the independent rules references (not against either crate)."""
    path = HERE / "fixtures" / f"word-in-grapheme-{version}.txt"
    lines = path.read_text().splitlines()
    grapheme_ucd = load_grapheme_ucd()
    gspec = grapheme_ucd.VERSIONS[version]
    gpins = gspec["pins"]
    base = f"https://www.unicode.org/Public/{version}/ucd/"
    gprops = grapheme_ucd.Properties(
        grapheme_ucd.ranges(grapheme_ucd.read(directory, "auxiliary/GraphemeBreakProperty.txt", gpins, base)),
        grapheme_ucd.ranges(grapheme_ucd.read(directory, "emoji/emoji-data.txt", gpins, base), "Extended_Pictographic"),
        grapheme_ucd.incb_ranges(grapheme_ucd.read(directory, "DerivedCoreProperties.txt", gpins, base))
        if gspec["gb9c"] else [])
    grapheme_official = grapheme_ucd.read(directory, "auxiliary/GraphemeBreakTest.txt", gpins, base)
    tests = {"WordBreakTest.txt": official.splitlines(), "GraphemeBreakTest.txt": grapheme_official.splitlines()}
    examples, note, pending = [], [], None
    for number, line in enumerate(lines, 1):
        if not line.strip():
            note = []
            continue
        if line.startswith("#"):
            if line.startswith("# "):
                note.append(line[2:])
            continue
        kind, _, body = line.partition(": ")
        if kind == "word" and pending is None:
            pending = (number, body, " ".join(note))
            continue
        if kind != "grapheme" or pending is None:
            raise ValueError(f"{path.name} line {number}: expected a \"word:\" line, then a \"grapheme:\" line")
        word_number, word_body, comment = pending
        pending, note = None, []
        word = grapheme_ucd.test_line(word_body, word_number)
        grapheme = grapheme_ucd.test_line(body, number)
        if word is None or grapheme is None or word[1] != grapheme[1]:
            raise ValueError(f"{path.name} lines {word_number} and {number}: not the same scalars")
        where = f"{path.name} line {word_number}"
        for name, kind_marks, reference in (("WordBreakTest.txt", word_body, rules(props, word[1])),
                                            ("GraphemeBreakTest.txt", body,
                                             grapheme_ucd.reference_breaks(gprops, word[1], gspec["gb9c"]))):
            cited = re.search(rf"{name} line (\d+)", comment)
            if cited:
                official_line = tests[name][int(cited.group(1)) - 1]
                if marks(official_line) != marks(kind_marks):
                    raise ValueError(f"{where}: does not match {name} line {cited.group(1)}")
            offsets = word[2] if name == "WordBreakTest.txt" else grapheme[2]
            if offsets != reference:
                raise ValueError(f"{where}: the {name.split('Break')[0].lower()} boundaries {offsets} are not those "
                                 f"of the rules reference, {reference}")
        inside = sorted(set(word[2]) - set(grapheme[2]))
        if not inside:
            raise ValueError(f"{where}: no word boundary inside a grapheme cluster")
        examples.append({"where": where, "text": word[1], "word": word[2], "grapheme": grapheme[2], "inside": inside,
                         "note": comment})
    if pending is not None or not examples:
        raise ValueError(f"{path.name}: no complete example, or a \"word:\" line without its \"grapheme:\" line")
    return examples


def load_grapheme_ucd():
    sys.dont_write_bytecode = True
    spec = importlib.util.spec_from_file_location("word_ucd_grapheme_ucd", HERE / "grapheme_ucd.py")
    module = importlib.util.module_from_spec(spec)
    spec.loader.exec_module(module)
    return module


def graphemes(binary, strings, found, test_lines_count, examples, version):
    """Report word boundaries that are not grapheme cluster boundaries (see the module doc)."""
    stream = run_check(binary, strings)
    stream.seek(0x110000 - 0x800)  # skip the per-scalar bytes of grapheme_check --ucd-framed
    inside, inside_tests, shown = 0, 0, []
    clusters_of = []
    for index, (string, words) in enumerate(zip(strings, found)):
        clusters = read_boundaries(stream)
        stream.read(4)
        clusters_of.append(clusters)
        extra = sorted(set(words) - set(clusters))
        if extra:
            inside += 1
            inside_tests += index < test_lines_count
            if len(shown) < 6:
                shown.append(f"{' '.join(f'U+{ord(c):04X}' for c in string)} at {extra}")
    if stream.read(1):
        raise ValueError("unexpected trailing bytes from grapheme_check")
    for example, clusters in zip(examples, clusters_of[len(strings) - len(examples):]):
        if clusters != example["grapheme"]:
            raise ValueError(f"{example['where']}: the grapheme crate reports {clusters}, the fixture "
                             f"{example['grapheme']}")
    print(f"word boundaries inside a grapheme cluster: in {inside} of {len(strings)} texts ({inside_tests} of "
          f"{test_lines_count} WordBreakTest.txt lines), so not every word boundary is a grapheme cluster boundary "
          f"under the default rules; examples: {'; '.join(shown)}")
    print(f"tests/fixtures/word-in-grapheme-{version}.txt: all {len(examples)} examples matched the official test "
          f"lines they cite or the rules references, and both crates; each has a word boundary inside a grapheme "
          f"cluster: " + "; ".join(f"{' '.join(f'U+{ord(c):04X}' for c in e['text'])} at {e['inside']}"
                                    for e in examples))


if __name__ == "__main__":
    if len(sys.argv) not in (3, 4, 5):
        raise SystemExit("usage: word_ucd.py WORD_CHECK UCD_DIR [GRAPHEME_CHECK [VERSION]]")
    check(sys.argv[1], Path(sys.argv[2]), sys.argv[3] if len(sys.argv) > 3 else None,
          sys.argv[4] if len(sys.argv) > 4 else "15.0.0")
