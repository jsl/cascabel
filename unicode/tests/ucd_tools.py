"""Fixed tests of the Python tools that read official UCD files: generate_ucd.py and version_diff.py.

Usage: python3 -I tests/ucd_tools.py ROOT UCD_DIR SCRATCH [--upgrade UPGRADE_UCD_DIR] [--only SECTION]

ROOT is the unicode/ directory whose generate_ucd.py and version_diff.py are tested (the
repository's, or a planted copy). UCD_DIR holds the official 15.0.0 files of
versions/15.0.0/sources.sha256 and fixtures.sha256 (WordBreakProperty.txt and WordBreakTest.txt
may be absent; see refusals); UPGRADE_UCD_DIR, when given, those of
versions/18.0.0. SCRATCH is a disk-backed directory for altered copies; this script creates and
removes SCRATCH/ucd_tools inside it. Exit status 0 means every section passed.

Sections:

- refusals: an input that fails its SHA-256 pin, a missing input and an input whose version
  header names another version are each refused, by generate_ucd.py (with --grapheme) and by
  version_diff.py, with the generate_ucd message, and generate_ucd.py leaves no output directory.
  Each altered file differs from the official one in one byte of a comment or a character name,
  so it still parses: only the digest check can refuse it. The header check is reached through a
  copy of ROOT whose test-only manifest for a version "15.0.1" pins the 15.0.0 files. With --word,
  an altered WordBreakProperty.txt or emoji-data.txt and a missing WordBreakProperty.txt are
  refused the same way (and the altered WordBreakProperty.txt by generate_word.py run on its
  own), and --word for a version with no word rule profile (17.0.0, and 15.0.1 in the copy; 17.0.0
  for generate_word.py) is refused before any input is read. The four --word cases that alter or
  remove WordBreakProperty.txt or emoji-data.txt run only when UCD_DIR holds WordBreakProperty.txt
  (only --word reads it); otherwise they are reported as skipped. Word rule profiles: with
  --upgrade, when UPGRADE_UCD_DIR holds the 18.0.0 WordBreakProperty.txt (otherwise these six
  cases are reported as skipped), --word for 18.0.0 is refused when WordBreakProperty.txt is
  altered or missing, generate_word.py 18.0.0 refuses the 15.0.0 WordBreakProperty.txt, and, in
  copies of ROOT, --word for 18.0.0 is refused when versions/18.0.0/sources.sha256 does not pin
  WordBreakProperty.txt or fixtures.sha256 does not pin WordBreakTest.txt (an incomplete profile),
  or when the profile's pin differs from the manifest's; generate_ucd.py leaves no output
  directory. Grapheme rule profiles: --grapheme for a version with no profile (15.0.1 in the copy,
  17.0.0 for generate_grapheme.py) is refused; with --upgrade, --grapheme for 18.0.0 is refused
  when DerivedCoreProperties.txt (which only its profile reads) is altered or missing, and, in
  copies of ROOT, when versions/18.0.0/sources.sha256 does not pin it or fixtures.sha256 does not
  pin GraphemeBreakTest.txt (an incomplete profile); generate_ucd.py leaves no output directory.
  One output directory, one Unicode data version: generate.py, generate_ucd.py,
  generate_grapheme.py and generate_word.py each refuse to write into a directory whose lib.rs
  states no version, and change none of its files; with --upgrade, also into a real 15.0.0
  grapheme crate (18.0.0 output, by generate_grapheme.py and generate_ucd.py with and without
  --grapheme, and, with the 18.0.0 WordBreakProperty.txt, by generate_word.py and generate_ucd.py
  --word), into a real 18.0.0 grapheme crate (15.0.0 output, by all four) and, for 18.0.0
  output, beside an nfkc_cf.txt (a 15.0.0-only table); a second run of the same version into the
  same directory is accepted.
- model: generate_ucd.py's Ucd.normalize, the string model version_diff.py imports, against every
  line of the pinned NormalizationTest.txt of 15.0.0 (and of 18.0.0 with --upgrade), as UAX #15
  states the conformance conditions: c2 == NFC(c1) == NFC(c2) == NFC(c3), c4 == NFC(c4) ==
  NFC(c5), and c4 == NFKC(c1..c5). These strings exercise composition blocking, canonical
  ordering and Hangul on sequences of several scalars, which the tables' generation never does.
- diff: version_diff.py's report (diff()), which no cross-check reaches.
  * Constructed case: two models of the official 15.0.0 files, the second altered in memory in
    known ways (an unassigned code point assigned, an assigned one unassigned, a property of a
    code point unassigned in both, folds, a combining class, two decomposition mappings, a
    decimal digit value, a Bidi_Class, a composition pair added from two 15.0.0 scalars, one
    added with an unassigned part, one removed and one retargeted). The altered values are test
    input, never shipped data; the expected report follows from the alterations alone: each
    one-scalar property lists exactly the altered scalars, in the class their assignment gives
    (or, for the normalizing forms, at least the altered scalars and nothing outside class
    changed), the four strings_of_old_scalars lists exactly the altered entries, and the
    invariants move as the alterations dictate (one decomposition of 7 scalars from 1 byte).
  * With --upgrade, the real 15.0.0 -> 18.0.0 report: every entry is in the class the two
    versions' general categories give, newly_assigned_scalars is that recount, and what the
    Unicode Character Encoding Stability Policies guarantee holds (no assigned character is
    removed; Normalization Stability: no class but newly_assigned for nfc and nfkc, and all four
    strings_of_old_scalars lists empty; Case Folding Stability: the same for casefold and
    nfkc_then_casefold). Its listing must match the SHA-256 in versions/18.0.0/reports.sha256.
"""

import hashlib
import importlib.util
from pathlib import Path
import shutil
import subprocess
import sys

SOURCES_150 = ["UnicodeData.txt", "CaseFolding.txt", "CompositionExclusions.txt", "DerivedNormalizationProps.txt",
               "GraphemeBreakProperty.txt", "emoji-data.txt"]
COPIED = ["generate.py", "generate_ucd.py", "generate_grapheme.py", "generate_word.py", "version_diff.py",
          "LICENSE-UNICODE", "src", "versions"]


class Failure(SystemExit):
    pass


def fail(section, message):
    raise Failure(f"ucd_tools: {section}: {message}")


def load(root, name):
    sys.dont_write_bytecode = True
    spec = importlib.util.spec_from_file_location(f"ucd_tools_{name}", Path(root) / f"{name}.py")
    module = importlib.util.module_from_spec(spec)
    spec.loader.exec_module(module)
    return module


def run(args):
    result = subprocess.run([sys.executable, "-I", *map(str, args)], stdout=subprocess.PIPE,
                            stderr=subprocess.STDOUT, timeout=1200)
    return result.returncode, result.stdout.decode(errors="replace")


def one_byte_changed(data):
    """The file with one byte changed where no parser looks: a letter of a character name in
    UnicodeData.txt (U+0041), otherwise a letter of the second comment line."""
    data = bytearray(data)
    name = data.find(b";LATIN CAPITAL LETTER A;")
    if name >= 0:
        at = name + len(b";LATIN CAPITAL LETTER ")
    else:
        lines = [i + 1 for i, b in enumerate(data) if b == 0x0A and data[i + 1:i + 3] == b"# "]
        if not lines:
            raise SystemExit("ucd_tools: no second comment line to alter")
        at = next(i for i in range(lines[0] + 2, len(data)) if chr(data[i]).isalpha())
    data[at] ^= 0x20
    return bytes(data)


def expect_refusal(section, what, args, message, out=None):
    status, text = run(args)
    if status == 0:
        fail(section, f"{what}: accepted (exit 0), expected the refusal {message!r}")
    if message not in text:
        fail(section, f"{what}: exit {status} without the refusal {message!r}; last output: "
                      f"{text.strip().splitlines()[-1:]}")
    if out is not None and out.exists():
        fail(section, f"{what}: refused, but the output directory {out.name} was left behind")


def word_input_refusals(section, root, ucd, scratch):
    """The --word cases that alter or remove WordBreakProperty.txt or emoji-data.txt; returns their count."""
    generator = root / "generate_ucd.py"
    count = 0
    for name in ["WordBreakProperty.txt", "emoji-data.txt"]:
        bad = scratch / f"bad-word-{name}"
        shutil.copytree(ucd, bad)
        (bad / name).write_bytes(one_byte_changed((bad / name).read_bytes()))
        out = scratch / f"out-word-{name}"
        expect_refusal(section, f"generate_ucd.py --word, {name} with one byte changed",
                       [generator, "15.0.0", out, bad, "--word"],
                       f"generate_ucd: {name} does not match its SHA-256 in versions/15.0.0/sources.sha256", out)
        shutil.rmtree(bad)
        count += 1
    missing = scratch / "missing-word"
    shutil.copytree(ucd, missing)
    (missing / "WordBreakProperty.txt").unlink()
    out = scratch / "out-missing-word"
    expect_refusal(section, "generate_ucd.py --word, WordBreakProperty.txt missing",
                   [generator, "15.0.0", out, missing, "--word"], "WordBreakProperty.txt is missing", out)
    shutil.rmtree(missing)
    count += 1
    # generate_word.py on its own refuses an altered input and writes nothing.
    bad = scratch / "bad-word-direct"
    shutil.copytree(ucd, bad)
    (bad / "WordBreakProperty.txt").write_bytes(one_byte_changed((bad / "WordBreakProperty.txt").read_bytes()))
    out = scratch / "out-word-direct"
    expect_refusal(section, "generate_word.py, WordBreakProperty.txt with one byte changed",
                   [root / "generate_word.py", out, bad],
                   "generate_word: WordBreakProperty.txt does not match its pinned SHA-256", out)
    shutil.rmtree(bad)
    count += 1
    return count


def snapshot(directory):
    return {path.name: path.read_bytes() for path in sorted(directory.iterdir())}


def expect_mixed_refusal(section, what, args, tool, version, out, reason):
    """A generator run into `out`, which holds output of another Unicode version, is refused with
    `reason` and leaves every file of `out` as it was (none added, removed or changed)."""
    before = snapshot(out)
    expect_refusal(section, what, args, f"{tool}: refusing to write Unicode {version} output into {out}: {reason}.")
    if snapshot(out) != before:
        fail(section, f"{what}: refused, but the files of {out.name} changed")


def mixed_version_refusals(section, root, ucd, scratch, upgrade):
    """One output directory, one Unicode data version: every generator refuses to add output of one
    version to a directory holding output of another (or a crate root stating no version), and
    writes nothing; adding output of the same version is accepted. Returns the number of
    refusals."""
    count = 0
    # A real 15.0.0 grapheme crate, then a lib.rs that states no version (test input standing for a
    # file the generators did not write).
    unstated = scratch / "mixed-unstated"
    status, text = run([root / "generate_grapheme.py", unstated, ucd])
    if status != 0:
        fail(section, f"generate_grapheme.py 15.0.0 into a new directory failed: {text.strip().splitlines()[-1:]}")
    (unstated / "lib.rs").write_text("// not written by generate.py\n")
    reason = "its lib.rs states Unicode no version"
    for what, args, tool in (("generate_grapheme.py 15.0.0", [root / "generate_grapheme.py", unstated, ucd],
                              "generate_grapheme"),
                             ("generate_word.py", [root / "generate_word.py", unstated, ucd], "generate_word"),
                             ("generate.py", [root / "generate.py", unstated], "generate"),
                             ("generate_ucd.py 15.0.0", [root / "generate_ucd.py", "15.0.0", unstated, ucd], "generate_ucd")):
        expect_mixed_refusal(section, f"{what} into a directory whose lib.rs states no version", args, tool,
                             "15.0.0", unstated, reason)
        count += 1
    if not upgrade:
        print(f"ucd_tools: {section}: the mixed-version cases with the 18.0.0 files skipped (no --upgrade)")
        return count
    # A real 15.0.0 grapheme crate: no 18.0.0 output may be added to it.
    old = scratch / "mixed-15.0.0"
    for attempt in (1, 2):  # the second run (same version, same directory) must be accepted too
        status, text = run([root / "generate_grapheme.py", old, ucd])
        if status != 0:
            fail(section, f"generate_grapheme.py 15.0.0 run {attempt} into {old.name} failed: "
                          f"{text.strip().splitlines()[-1:]}")
    reason = "its grapheme.rs states Unicode 15.0.0"
    for what, args, tool in (("generate_grapheme.py 18.0.0", [root / "generate_grapheme.py", old, upgrade, "18.0.0"],
                              "generate_grapheme"),
                             ("generate_ucd.py 18.0.0", [root / "generate_ucd.py", "18.0.0", old, upgrade],
                              "generate_ucd"),
                             ("generate_ucd.py 18.0.0 --grapheme",
                              [root / "generate_ucd.py", "18.0.0", old, upgrade, "--grapheme"], "generate_ucd")):
        expect_mixed_refusal(section, f"{what} into a 15.0.0 grapheme crate", args, tool, "18.0.0", old, reason)
        count += 1
    if (upgrade / "WordBreakProperty.txt").exists():
        for what, args, tool in (("generate_word.py 18.0.0", [root / "generate_word.py", old, upgrade, "18.0.0"],
                                  "generate_word"),
                                 ("generate_ucd.py 18.0.0 --word",
                                  [root / "generate_ucd.py", "18.0.0", old, upgrade, "--word"], "generate_ucd")):
            expect_mixed_refusal(section, f"{what} into a 15.0.0 grapheme crate", args, tool, "18.0.0", old, reason)
            count += 1
    else:
        print(f"ucd_tools: {section}: the 2 mixed-version cases of 18.0.0 word output skipped (UPGRADE_UCD_DIR lacks "
              "WordBreakProperty.txt)")
    # A real 18.0.0 grapheme crate: no 15.0.0 output may be added to it.
    new = scratch / "mixed-18.0.0"
    for attempt in (1, 2):
        status, text = run([root / "generate_grapheme.py", new, upgrade, "18.0.0"])
        if status != 0:
            fail(section, f"generate_grapheme.py 18.0.0 run {attempt} into {new.name} failed: "
                          f"{text.strip().splitlines()[-1:]}")
    reason = "its grapheme.rs states Unicode 18.0.0"
    for what, args, tool in (("generate_grapheme.py 15.0.0", [root / "generate_grapheme.py", new, ucd],
                              "generate_grapheme"),
                             ("generate_word.py", [root / "generate_word.py", new, ucd], "generate_word"),
                             ("generate.py", [root / "generate.py", new], "generate"),
                             ("generate_ucd.py 15.0.0", [root / "generate_ucd.py", "15.0.0", new, ucd], "generate_ucd")):
        expect_mixed_refusal(section, f"{what} into an 18.0.0 grapheme crate", args, tool, "15.0.0", new, reason)
        count += 1
    # The identifier table exists for 15.0.0 only and states no version itself.
    identifier = scratch / "mixed-nfkc-cf"
    identifier.mkdir()
    (identifier / "nfkc_cf.txt").write_bytes(b"")
    expect_mixed_refusal(section, "generate_grapheme.py 18.0.0 beside an nfkc_cf.txt",
                         [root / "generate_grapheme.py", identifier, upgrade, "18.0.0"], "generate_grapheme", "18.0.0",
                         identifier, "its nfkc_cf.txt is a Unicode 15.0.0 table")
    count += 1
    return count


def profile_refusals(section, root, upgrade, scratch, copy):
    """--grapheme for 18.0.0 (profile uax29-r49) with its Indic_Conjunct_Break input altered or
    missing, and with an incomplete profile in the copy of ROOT; returns the number of cases."""
    generator = root / "generate_ucd.py"
    name = "DerivedCoreProperties.txt"
    bad = scratch / "bad-incb"
    shutil.copytree(upgrade, bad)
    (bad / name).write_bytes(one_byte_changed((bad / name).read_bytes()))
    out = scratch / "out-bad-incb"
    expect_refusal(section, f"generate_ucd.py 18.0.0 --grapheme, {name} with one byte changed",
                   [generator, "18.0.0", out, bad, "--grapheme"],
                   f"generate_ucd: {name} does not match its SHA-256 in versions/18.0.0/sources.sha256", out)
    (bad / name).unlink()
    expect_refusal(section, f"generate_ucd.py 18.0.0 --grapheme, {name} missing",
                   [generator, "18.0.0", out, bad, "--grapheme"], f"{name} is missing", out)
    shutil.rmtree(bad)
    count = 2
    for kind, dropped in (("sources", name), ("fixtures", "GraphemeBreakTest.txt")):
        manifest = copy / "versions/18.0.0" / f"{kind}.sha256"
        original = manifest.read_text()
        kept = [line for line in original.splitlines() if not line.endswith(f"  {dropped}")]
        if len(kept) != len(original.splitlines()) - 1:
            fail(section, f"versions/18.0.0/{kind}.sha256 does not pin {dropped} once")
        manifest.write_text("".join(line + "\n" for line in kept))
        out = scratch / f"out-incomplete-{kind}"
        expect_refusal(section, f"generate_ucd.py 18.0.0 --grapheme, {dropped} not pinned in {kind}.sha256",
                       [copy / "generate_ucd.py", "18.0.0", out, upgrade, "--grapheme"],
                       f"generate_ucd: refusing --grapheme for Unicode 18.0.0: incomplete profile uax29-r49: "
                       f"{dropped} is not pinned in versions/18.0.0/{kind}.sha256", out)
        manifest.write_text(original)
        count += 1
    return count


def word_profile_refusals(section, root, ucd, upgrade, scratch, copy):
    """--word for 18.0.0 (word profile uax29-r49) with WordBreakProperty.txt altered or missing,
    generate_word.py 18.0.0 given the 15.0.0 file, and incomplete or inconsistent profiles in the
    copy of ROOT; returns the number of cases."""
    generator = root / "generate_ucd.py"
    name = "WordBreakProperty.txt"
    bad = scratch / "bad-word-18"
    shutil.copytree(upgrade, bad)
    (bad / name).write_bytes(one_byte_changed((bad / name).read_bytes()))
    out = scratch / "out-bad-word-18"
    expect_refusal(section, f"generate_ucd.py 18.0.0 --word, {name} with one byte changed",
                   [generator, "18.0.0", out, bad, "--word"],
                   f"generate_ucd: {name} does not match its SHA-256 in versions/18.0.0/sources.sha256", out)
    (bad / name).unlink()
    expect_refusal(section, f"generate_ucd.py 18.0.0 --word, {name} missing",
                   [generator, "18.0.0", out, bad, "--word"], f"{name} is missing", out)
    shutil.copyfile(ucd / name, bad / name)
    out = scratch / "out-word-direct-18"
    expect_refusal(section, f"generate_word.py 18.0.0 given the 15.0.0 {name}",
                   [root / "generate_word.py", out, bad, "18.0.0"],
                   f"generate_word: {name} does not match its pinned SHA-256", out)
    shutil.rmtree(bad)
    count = 3
    for kind, dropped in (("sources", name), ("fixtures", "WordBreakTest.txt")):
        manifest = copy / "versions/18.0.0" / f"{kind}.sha256"
        original = manifest.read_text()
        kept = [line for line in original.splitlines() if not line.endswith(f"  {dropped}")]
        if len(kept) != len(original.splitlines()) - 1:
            fail(section, f"versions/18.0.0/{kind}.sha256 does not pin {dropped} once")
        manifest.write_text("".join(line + "\n" for line in kept))
        out = scratch / f"out-incomplete-word-{kind}"
        expect_refusal(section, f"generate_ucd.py 18.0.0 --word, {dropped} not pinned in {kind}.sha256",
                       [copy / "generate_ucd.py", "18.0.0", out, upgrade, "--word"],
                       f"generate_ucd: refusing --word for Unicode 18.0.0: incomplete profile uax29-r49: "
                       f"{dropped} is not pinned in versions/18.0.0/{kind}.sha256", out)
        manifest.write_text(original)
        count += 1
    # The profile in generate_word.py and the manifest must pin the same file.
    word = copy / "generate_word.py"
    original = word.read_text()
    pin = load(root, "generate_word").PROFILES["18.0.0"]["pins"][name]
    if original.count(pin) != 1:
        fail(section, f"generate_word.py does not state the 18.0.0 {name} pin once")
    word.write_text(original.replace(pin, "0" * 64))
    out = scratch / "out-word-pin-differs"
    expect_refusal(section, f"generate_ucd.py 18.0.0 --word, generate_word.py pinning another {name}",
                   [copy / "generate_ucd.py", "18.0.0", out, upgrade, "--word"],
                   f"generate_ucd: {name} pin differs between generate_word.py and versions/18.0.0/sources.sha256",
                   out)
    word.write_text(original)
    return count + 1


def refusals(root, ucd, scratch, upgrade):
    section = "refusals"
    count = 0
    generator, differ = root / "generate_ucd.py", root / "version_diff.py"
    for name in SOURCES_150:
        bad = scratch / f"bad-{name}"
        shutil.copytree(ucd, bad)
        (bad / name).write_bytes(one_byte_changed((bad / name).read_bytes()))
        message = f"generate_ucd: {name} does not match its SHA-256 in versions/15.0.0/sources.sha256"
        out = scratch / f"out-{name}"
        expect_refusal(section, f"generate_ucd.py --grapheme, {name} with one byte changed",
                       [generator, "15.0.0", out, bad, "--grapheme"], message, out)
        expect_refusal(section, f"version_diff.py, {name} with one byte changed",
                       [differ, "15.0.0", bad, "15.0.0", ucd], message)
        shutil.rmtree(bad)
        count += 2
    missing = scratch / "missing"
    shutil.copytree(ucd, missing)
    (missing / "emoji-data.txt").unlink()
    out = scratch / "out-missing"
    expect_refusal(section, "generate_ucd.py --grapheme, emoji-data.txt missing",
                   [generator, "15.0.0", out, missing, "--grapheme"], "emoji-data.txt is missing", out)
    shutil.rmtree(missing)
    count += 1
    # --word: its inputs are checked before anything is written, and other versions are refused.
    # The cases that alter or remove WordBreakProperty.txt need it (only --word reads it); without
    # it they are reported as skipped, and the 18.0.0 refusal below still runs.
    if (ucd / "WordBreakProperty.txt").exists():
        count += word_input_refusals(section, root, ucd, scratch)
    else:
        print("ucd_tools: refusals: the 4 --word input cases skipped (UCD_DIR lacks WordBreakProperty.txt)")
    out = scratch / "out-word-17"
    expect_refusal(section, "generate_ucd.py 17.0.0 --word (no word rule profile)",
                   [generator, "17.0.0", out, ucd, "--word"],
                   "generate_ucd: refusing --word for Unicode 17.0.0: no word rule profile", out)
    out = scratch / "out-word-direct-17"
    expect_refusal(section, "generate_word.py 17.0.0 (no word rule profile)",
                   [root / "generate_word.py", out, ucd, "17.0.0"],
                   "generate_word: refusing Unicode 17.0.0: no word rule profile", out)
    count += 2
    # The header check: a manifest that (wrongly) pins the 15.0.0 files for another version.
    copy = scratch / "header" / "unicode"
    copy.mkdir(parents=True)
    for item in COPIED:
        (shutil.copytree if (root / item).is_dir() else shutil.copyfile)(root / item, copy / item)
    (copy / "versions/15.0.1").mkdir()
    shutil.copyfile(copy / "versions/15.0.0/sources.sha256", copy / "versions/15.0.1/sources.sha256")
    message = "generate_ucd: CaseFolding.txt is the file of Unicode 15.0.0, not 15.0.1"
    out = scratch / "out-header"
    expect_refusal(section, "generate_ucd.py 15.0.1 given the 15.0.0 files under a matching manifest",
                   [copy / "generate_ucd.py", "15.0.1", out, ucd], message, out)
    expect_refusal(section, "version_diff.py 15.0.1 given the 15.0.0 files under a matching manifest",
                   [copy / "version_diff.py", "15.0.1", ucd, "15.0.0", ucd], message)
    count += 2
    expect_refusal(section, "generate_ucd.py 15.0.1 --grapheme (no grapheme rule profile)",
                   [copy / "generate_ucd.py", "15.0.1", out, ucd, "--grapheme"],
                   "generate_ucd: refusing --grapheme for Unicode 15.0.1: no grapheme rule profile", out)
    expect_refusal(section, "generate_ucd.py 15.0.1 --word (no word rule profile)",
                   [copy / "generate_ucd.py", "15.0.1", out, ucd, "--word"],
                   "generate_ucd: refusing --word for Unicode 15.0.1: no word rule profile", out)
    count += 1
    out = scratch / "out-grapheme-direct"
    expect_refusal(section, "generate_grapheme.py 17.0.0 (no grapheme rule profile)",
                   [root / "generate_grapheme.py", out, ucd, "17.0.0"],
                   "generate_grapheme: refusing Unicode 17.0.0: no grapheme rule profile", out)
    count += 2
    if upgrade:
        count += profile_refusals(section, root, upgrade, scratch, copy)
        if (upgrade / "WordBreakProperty.txt").exists():
            count += word_profile_refusals(section, root, ucd, upgrade, scratch, copy)
        else:
            print("ucd_tools: refusals: the 6 cases of the 18.0.0 word rule profile skipped (UPGRADE_UCD_DIR lacks "
                  "WordBreakProperty.txt)")
        mixed = scratch / "mixed"
        shutil.copytree(upgrade, mixed)
        shutil.copyfile(ucd / "CaseFolding.txt", mixed / "CaseFolding.txt")
        out = scratch / "out-mixed"
        expect_refusal(section, "generate_ucd.py 18.0.0 given the 15.0.0 CaseFolding.txt",
                       [generator, "18.0.0", out, mixed],
                       "generate_ucd: CaseFolding.txt does not match its SHA-256 in versions/18.0.0/sources.sha256",
                       out)
        shutil.rmtree(mixed)
        count += 1
    mixed = mixed_version_refusals(section, root, ucd, scratch, upgrade)
    print(f"ucd_tools: refusals: all {count} altered, missing or wrong-version inputs were refused with the "
          "expected message, and generate_ucd.py left no output directory")
    print(f"ucd_tools: refusals: all {mixed} runs into a directory holding output of another Unicode version (or "
          "a lib.rs stating none) were refused and changed no file"
          + ("; the same version was accepted again" if upgrade else ""))


def model(root, ucd, scratch, upgrade):
    section = "model"
    ucdlib = load(root, "generate_ucd")
    for version, directory in [("15.0.0", ucd)] + ([("18.0.0", upgrade)] if upgrade else []):
        u = ucdlib.Ucd(version, directory)
        text = ucdlib.read_input(version, directory, "NormalizationTest.txt", "fixtures")
        lines = 0
        for number, line in enumerate(text.splitlines(), 1):
            line = line.partition("#")[0].strip()
            if not line or line.startswith("@"):
                continue
            lines += 1
            c = ["".join(chr(int(x, 16)) for x in column.split()) for column in line.split(";")[:5]]
            for i, source in enumerate(c):
                for form, compatibility, want in (("NFC", False, c[1] if i < 3 else c[3]), ("NFKC", True, c[3])):
                    got = u.normalize(source, compatibility)
                    if got != want:
                        fail(section, f"Unicode {version} NormalizationTest.txt line {number}: {form}(c{i + 1}) is "
                                      f"{' '.join(f'{ord(ch):04X}' for ch in got)}, the file says "
                                      f"{' '.join(f'{ord(ch):04X}' for ch in want)}")
        print(f"ucd_tools: model: Ucd.normalize matched all {lines} lines of the Unicode {version} "
              "NormalizationTest.txt (NFC and NFKC of all five columns)")


def expect(section, what, got, want):
    if got != want:
        fail(section, f"{what}: the report has {got!r}, expected {want!r}")


def only_class(section, report, prop, cls):
    for other in report["properties"][prop]:
        if other != cls and report["properties"][prop][other]:
            fail(section, f"{prop}: class {other} lists {report['properties'][prop][other][:3]}, expected only "
                          f"class {cls} to list anything")


def constructed(section, vd, ucd):
    old, new = vd.Model("15.0.0", ucd), vd.Model("15.0.0", ucd)
    new.version = "constructed"
    o, n = old.ucd, new.ucd
    # Preconditions on the official 15.0.0 data that the expectations below rely on.
    for cp, category in ((0x0378, "Cn"), (0x0379, "Cn"), (0x00B6, "Po"), (0x00B7, "Po"), (0x0660, "Nd")):
        if o.category[cp] != category:
            fail(section, f"precondition: U+{cp:04X} is {o.category[cp]} in 15.0.0, not {category}")
    if (o.ccc[0x05B0] != 10 or o.decomposition.get(0x00A8) != (True, (0x20, 0x308)) or 0x45 in o.decomposition
            or o.compose_pairs.get((0x41, 0x300)) != 0xC0 or o.compose_pairs.get((0x45, 0x301)) != 0xC9
            or (0x41, 0x42) in o.compose_pairs or o.fold.get(0x42) != "b" or o.fold.get(0x46) != "f"
            or any(0x05B0 in parts for _, parts in o.decomposition.values())):
        fail(section, "precondition: the 15.0.0 data is not as this test assumes")
    n.category[0x0378] = "Lo"                   # newly assigned
    n.category[0x00B6] = "Cn"                   # unassigned in new
    new.gcb[0x0379] = "Extend"                  # unassigned in both
    new.gcb[0x0041] = "Prepend"                 # changed
    n.fold[0x42] = "x"
    n.fold[0x46] = ""
    n.ccc[0x05B0] = 11
    n.decomposition[0x00A8] = (True, (0x20, 0x301))
    n.decomposition[0x0045] = (True, (0x41,) * 7)
    n.decimal[0x0660] = 5
    n.bidi[0x00B7] = "WS"
    n.compose_pairs[(0x41, 0x42)] = 0x43
    n.compose_pairs[(0x41, 0x0378)] = 0x44      # a part unassigned in 15.0.0: not listed
    del n.compose_pairs[(0x41, 0x300)]
    n.compose_pairs[(0x45, 0x301)] = 0xC8
    report = vd.diff(old, new)
    p = report["properties"]
    expect(section, "newly_assigned_scalars", report["newly_assigned_scalars"], 1)
    empty = {c: [] for c in vd.CLASSES}
    expect(section, "is_other", p["is_other"], {**empty, "newly_assigned": [["U+0378", True, False]],
                                                 "unassigned_in_new": [["U+00B6", False, True]]})
    expect(section, "is_python_whitespace", p["is_python_whitespace"], {**empty, "changed": [["U+00B7", False, True]]})
    expect(section, "decimal_digit_value", p["decimal_digit_value"], {**empty, "changed": [["U+0660", 0, 5]]})
    expect(section, "grapheme", p["grapheme"], {**empty, "changed": [["U+0041", "Other", "Prepend"]],
                                                 "unassigned_both": [["U+0379", "Other", "Extend"]]})
    expect(section, "casefold", p["casefold"], {**empty, "changed": [["U+0042", "b", "x"], ["U+0046", "f", ""]]})
    contains = {
        "nfc": [["U+00C0", "\u00c0", "A\u0300"], ["U+00C9", "\u00c9", "\u00c8"]],
        "nfkc": [["U+0045", "E", "AAAAAAA"], ["U+00A8", " \u0308", " \u0301"], ["U+00C0", "\u00c0", "A\u0300"]],
        "nfkc_then_casefold": [["U+0042", "b", "x"], ["U+FF22", "b", "x"], ["U+0046", "f", ""]],
    }
    for prop, entries in contains.items():
        only_class(section, report, prop, "changed")
        for entry in entries:
            if entry not in p[prop]["changed"]:
                fail(section, f"{prop}: class changed does not list {entry!r}")
    for entry in (["U+00A8"], ["U+0045"]):
        if any(e[0] == entry[0] for e in p["nfc"]["changed"]):
            fail(section, f"nfc: lists {entry[0]}, whose canonical decomposition did not change")
    expect(section, "strings_of_old_scalars", report["strings_of_old_scalars"], {
        "ccc_changed": ["U+05B0"],
        "decomposition_changed": ["U+0045", "U+00A8"],
        "new_pairs_of_old_scalars": [["U+0041", "U+0042", "U+0043"]],
        "pairs_removed": [["U+0041", "U+0300", "U+00C0"], ["U+0045", "U+0301", "U+00C9"]],
    })
    was, now = report["invariants"]["15.0.0"], report["invariants"]["constructed"]
    expect(section, "invariants: largest decomposition per UTF-8 byte", now["max_decomposed_scalars_per_utf8_byte"],
           {"scalars": 7, "bytes": 1, "at": "U+0045", "bound": was["max_decomposed_scalars_per_utf8_byte"]["bound"]})
    expect(section, "invariants: scalars folded to nothing", now["scalars_folded_to_nothing"],
           was["scalars_folded_to_nothing"] + 1)
    expect(section, "invariants: digit runs of ten", now["digit_runs_of_ten"], was["digit_runs_of_ten"] - 1)
    expect(section, "invariants: Nd scalars", now["nd_scalars"], was["nd_scalars"])
    print(f"ucd_tools: diff: the constructed 15.0.0 alteration gave the expected report (every class of "
          f"{len(vd.PROPERTIES)} properties, strings_of_old_scalars and invariants)")


def upgrade_report(section, vd, root, ucd, upgrade):
    old, new = vd.Model("15.0.0", ucd), vd.Model("18.0.0", upgrade)
    report = vd.diff(old, new)
    o, n = old.ucd, new.ucd
    recount = sum(1 for cp in vd.scalars() if o.category[cp] == "Cn" and n.category[cp] != "Cn")
    expect(section, "15.0.0 -> 18.0.0 newly_assigned_scalars against a recount", report["newly_assigned_scalars"],
           recount)
    for prop, classes in report["properties"].items():
        for cls, entries in classes.items():
            for entry in entries:
                cp = int(entry[0][2:], 16)
                was, now = o.category[cp] != "Cn", n.category[cp] != "Cn"
                want = {(False, True): "newly_assigned", (True, True): "changed", (True, False): "unassigned_in_new",
                        (False, False): "unassigned_both"}[was, now]
                if cls != want:
                    fail(section, f"15.0.0 -> 18.0.0 {prop}: {entry[0]} is listed as {cls}, its categories give {want}")
        if classes["unassigned_in_new"]:
            fail(section, f"15.0.0 -> 18.0.0 {prop}: lists unassigned_in_new {classes['unassigned_in_new'][:3]}, "
                          "but no assigned character is ever removed")
    for prop in ("nfc", "nfkc", "casefold", "nfkc_then_casefold"):
        only_class(section, report, prop, "newly_assigned")
    for key, entries in report["strings_of_old_scalars"].items():
        expect(section, f"15.0.0 -> 18.0.0 strings_of_old_scalars {key} (Normalization Stability)", entries, [])
    # Indic_Conjunct_Break: 15.0.0 has no such property, so every scalar with a value in 18.0.0 is
    # listed, from None, and nothing else is.
    incb = report["properties"]["indic_conjunct_break"]
    listed = {entry[0]: entry for cls in incb.values() for entry in cls}
    want = {f"U+{cp:04X}": ["U+%04X" % cp, "None", value] for cp, value in new.incb.items()}
    expect(section, "15.0.0 -> 18.0.0 indic_conjunct_break entries", listed, want)
    # Grapheme rules: both versions have a profile whose rules pass their own test file
    # (grapheme_rules.profiles), and the lines the 15.0.0 rules get wrong with 18.0.0 properties
    # are exactly the lines kept in tests/fixtures/grapheme-gb9c-18.0.0.txt (found there by
    # tests/grapheme_ucd.py's own rules reference). The keys the listing had before rule profiles
    # existed keep their names, shapes and meaning: rules (the 15.0.0 rules), 15.0.0.{lines,
    # wrong} (those rules on the 15.0.0 file) and 18.0.0.{lines, wrong, wrong_lines} (those rules
    # with the 18.0.0 properties on the 18.0.0 file).
    g = report["grapheme_rules"]
    expect(section, "grapheme_rules keys", sorted(g), ["15.0.0", "18.0.0", "profiles", "rules"])
    for version, name in (("15.0.0", "uax29-r41"), ("18.0.0", "uax29-r49")):
        r = g["profiles"][version]
        expect(section, f"grapheme rule profile of {version}", (r["profile"], r["supported"], r["wrong"]),
               (name, True, 0))
    fixture = (Path(__file__).resolve().parent / "fixtures/grapheme-gb9c-18.0.0.txt").read_text()
    lines = [int(line.split()[2]) for line in fixture.splitlines() if line.startswith("# line ")]
    expect(section, "grapheme_rules.rules (the rules of 15.0.0)", g["rules"], "UAX #29 revision 41, no GB9c")
    expect(section, "grapheme_rules.15.0.0 (the 15.0.0 rules on the 15.0.0 file)", g["15.0.0"],
           {"lines": g["profiles"]["15.0.0"]["lines"], "wrong": 0})
    expect(section, "grapheme_rules.18.0.0 keys", sorted(g["18.0.0"]), ["lines", "wrong", "wrong_lines"])
    expect(section, "grapheme rules gap (uax29-r41 rules, 18.0.0 properties): wrong lines",
           (g["18.0.0"]["wrong_lines"], g["18.0.0"]["wrong"], g["18.0.0"]["lines"]),
           (lines, len(lines), g["profiles"]["18.0.0"]["lines"]))
    data = vd.listing(report)
    manifest = (root / "versions/18.0.0/reports.sha256").read_text()
    pins = {name: digest for digest, name in (line.split("  ") for line in manifest.splitlines())}
    expect(section, "SHA-256 of the 15.0.0 -> 18.0.0 listing (versions/18.0.0/reports.sha256)",
           hashlib.sha256(data).hexdigest(), pins["version-diff-15.0.0.json"])
    print(f"ucd_tools: diff: the 15.0.0 -> 18.0.0 report put every entry in the class its categories give, counted "
          f"{recount} newly assigned scalars, kept the stability guarantees, listed the {len(listed)} scalars with "
          f"an Indic_Conjunct_Break value, reported both grapheme profiles supported (0 wrong lines) and the "
          f"{len(lines)} gap lines of the fixture, and its listing ({len(data)} bytes) matched its pin")


def diff_report(root, ucd, scratch, upgrade):
    section = "diff"
    vd = load(root, "version_diff")
    constructed(section, vd, ucd)
    if upgrade:
        upgrade_report(section, vd, root, ucd, upgrade)


SECTIONS = {"refusals": refusals, "model": model, "diff": diff_report}


def main(argv):
    only = None
    upgrade = None
    if "--only" in argv:
        i = argv.index("--only")
        only = argv[i + 1]
        argv = argv[:i] + argv[i + 2:]
    if "--upgrade" in argv:
        i = argv.index("--upgrade")
        upgrade = Path(argv[i + 1]).resolve()
        argv = argv[:i] + argv[i + 2:]
    if len(argv) != 3 or (only and only not in SECTIONS):
        raise SystemExit(__doc__.split("\n\n")[1])
    root, ucd, scratch = (Path(a).resolve() for a in argv)
    work = scratch / "ucd_tools"
    if work.exists():
        shutil.rmtree(work)
    work.mkdir(parents=True)
    for name, section in SECTIONS.items():
        if only in (None, name):
            section(root, ucd, work, upgrade)
    shutil.rmtree(work)


if __name__ == "__main__":
    main(sys.argv[1:])
