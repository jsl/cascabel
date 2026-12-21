"""Qualification of unicode/: three passes that can run on their own, and a strict release check.

Usage: python3 -I unicode/qualify.py PASS [--out DIR] [--keep]
       python3 -I unicode/qualify.py restore

PASS is one of:

  smoke   generation of both Unicode versions (15.0.0 from CPython and the official files, 18.0.0
          from the official files alone), every table pin, the UNICODE_VERSION each generated crate
          states, the build and fixed tests (--tiny) of unicode_check, grapheme_check and word_check
          of both versions with their reported Unicode version and rule profiles, the build and
          --tiny of caseless_check with and without nfkc_casefold for 15.0.0 only (no caseless
          check of 18.0.0 is built anywhere), and the neutral import demonstration. Under a minute
          on an idle host.
  full    check-with-rattle.sh in its strict mode (UNICODE_CHECK_STRICT=1: every step for both
          versions, the planted bugs included, and a skipped step stops it), then the tests of this
          qualification itself: tests/qualify_fixed.py, the qualification plants of
          tests/planted.py --qualify, tests/qualify_negative.py (the strict check refuses a missing
          18.0.0 file, a missing word file and mismatched versions) and tests/bench_refusal.py.
          About 20 minutes.
  proof   the verified build of //unicode/proved:unicode_bounds, VERIFY_STRICT=1 verify.sh for it,
          and the scripted false variants (each applied to the tree in place, in one file or
          several, built, which must fail at its theorem with exactly one error naming the item
          that refuses it, and restored; the restored tree must build again). Needs Bazel; refuses to run when the
          git-ignored .bazelrc.user exists, and starts Bazel with --nosystem_rc --nohome_rc, so
          only the committed .bazelrc configures it. Shuts its server down at the end. A few
          minutes with a warm output base, more cold.
  strict  the release check: the tree must be clean, then smoke, full and proof in that order,
          all three required.
  restore after a proof pass was killed (SIGKILL, power loss) while a false variant was applied:
          puts back every file the restore record names that still holds the variant (none if
          any holds neither), and removes the record. Every pass, and check-with-rattle.sh, refuses to start while the record
          exists.

Interruption: SIGTERM, SIGHUP and SIGINT stop a pass as an exception, so the false variant is
restored, the Bazel server shut down, the work directory removed and failed.json written; the exit
status is then 128 plus the signal number. Before a false variant is written, a restore record
holding the original bytes is written to the git directory (unicode-qualify-restore.json, see
restore_record_path) and it is removed only once the original is back.

The tree: HEAD and git status --porcelain are read at the start and again after every pass; if
either changed, the run fails (the manifest would otherwise name a tree that was not the one
tested).

Every pass first checks its preconditions and inputs, before anything runs: smoke, full and strict
need UNICODE_UCD_DIR (the Unicode 15.0.0 files) and UNICODE_UPGRADE_UCD_DIR (the 18.0.0 files),
each holding every file of versions/VERSION/sources.sha256 and fixtures.sha256, each file
stating no other Unicode version in its header and matching its pinned SHA-256; proof and strict
need BAZEL, BAZEL_OUTPUT_BASE and BAZEL_REPOSITORY_CACHE and a Rattle checkout at the commit
MODULE.bazel pins. All need RATTLE (or RATTLE_CHECKOUT) and CASCABEL_SCRATCH (disk-backed).

The run directory (--out, which must not exist; default $CASCABEL_SCRATCH/qualify/PASS-TIME-PID)
receives one log per pass (smoke.log, full.log, proof.log). The manifest is derived from those
logs and nothing else: each step marks its start with a line "@@ section NAME"; a section passes
only when it started, the run went on past it, no step reported itself skipped and every result
line the section must print was printed (its counts are read from those lines), and every count
it must reach (EXPECTATIONS: exact values for the pinned fixtures, floors for planted controls and
self-test cases, equalities such as crates proved = crates) was reached. A pass passes only when
every section it requires passed. When everything passed, manifest.json and
manifest.json.sha256 are written; otherwise failed.json (same form, "result": "failed", and the
reasons) and never manifest.json. The exit status is 0 only for a passed run. Bulky build output is
removed at the end unless --keep is given.
"""

import base64
import contextlib
import datetime
import hashlib
import json
import os
from pathlib import Path
import platform
import re
import shutil
import signal
import subprocess
import sys
import time

HERE = Path(__file__).resolve().parent
REPO = HERE.parent
FORMAT = "cascabel-unicode-qualification/1"
PASSES = ("smoke", "full", "proof", "strict")
# The two data versions a qualification builds, the variable naming each one's files, and the rule
# profiles each version's grapheme and word crates must report.
VERSIONS = {"15.0.0": "UNICODE_UCD_DIR", "18.0.0": "UNICODE_UPGRADE_UCD_DIR"}
PROFILES = {"15.0.0": "uax29-r41", "18.0.0": "uax29-r49"}
DEFAULT_VERSION = "15.0.0"
PIN_KINDS = ("sources", "fixtures")
HEADER = re.compile(r"^# ([A-Za-z]+)-(\d+\.\d+\.\d+)\.txt$")
EMOJI_HEADER = re.compile(r"^# Used with Emoji Version (\d+)\.(\d+)\b", re.M)
VERSION_CONST = re.compile(r'^pub const UNICODE_VERSION: &str = "([^"]*)";$', re.M)
PROFILE_CONST = {"grapheme.rs": re.compile(r'^pub const GRAPHEME_RULE_PROFILE: &str = "([^"]*)";$', re.M),
                 "word.rs": re.compile(r'^pub const WORD_RULE_PROFILE: &str = "([^"]*)";$', re.M)}
MARK = "@@ section "
COMPLETE = "@@ complete"
# A line of tests/planted.py's table: name, exit status, verdict.
PLANT_LINE = re.compile(r"^(\S+)\s+exit\s+(-?\d+)\s+(caught|NOT CAUGHT|passes|FAILS)\s")
SKIP_LINE = re.compile(r"\bskip(s|ped|ping)?\b", re.I)
RESTORE_NAME = "unicode-qualify-restore.json"
INTERRUPTS = (signal.SIGTERM, signal.SIGHUP, signal.SIGINT)
BAZEL_STARTUP = ("--nosystem_rc", "--nohome_rc")


class Refusal(Exception):
    """A precondition or input is wrong: the run stops before (or instead of) the next step."""


class Interrupted(BaseException):
    """A signal (SIGTERM, SIGHUP, SIGINT) stopped the run; raised so every finally block runs."""

    def __init__(self, signum):
        super().__init__(f"interrupted by {signal.Signals(signum).name}")
        self.signum = signum


def on_signal(signum, frame):
    # Later signals are ignored, so the restore and the shutdown the first one started can finish.
    for interrupt in INTERRUPTS:
        signal.signal(interrupt, signal.SIG_IGN)
    raise Interrupted(signum)


def install_signal_handlers():
    for interrupt in INTERRUPTS:
        signal.signal(interrupt, on_signal)


# ---------------------------------------------------------------------------------------------
# The restore record: a false variant is never in the tree without one


def restore_record_path():
    """Where the restore record of this checkout lives: in its git directory (so it is never part of
    the tree and git status), or beside qualify.py when this is not a git checkout."""
    path = git("rev-parse", "--path-format=absolute", "--git-path", RESTORE_NAME)
    return Path(path) if path else HERE / f".{RESTORE_NAME}"


def refuse_if_restore_record(record):
    if Path(record).exists():
        raise Refusal(f"{record} exists: an interrupted proof pass may have left a false variant in "
                      f"unicode/proved. Run python3 -I unicode/qualify.py restore first")


def write_atomically(path, data):
    temporary = Path(f"{path}.tmp-{os.getpid()}")
    with open(temporary, "xb") as f:
        f.write(data)
        f.flush()
        os.fsync(f.fileno())
    if Path(path).exists():
        shutil.copymode(path, temporary)
    os.replace(temporary, path)


def variant_contents(edits):
    """{file: (original bytes, variant bytes)} for EDITS, [(file, old, new)]: in each file every OLD
    of its edits is replaced by NEW once, in the order given."""
    contents = {}
    for target, old, new in edits:
        target = Path(target)
        original, variant = contents.get(target, (target.read_bytes(), None))
        text = (variant if variant is not None else original).decode()
        contents[target] = (original, text.replace(old, new, 1).encode())
    return contents


@contextlib.contextmanager
def variant_applied(edits, record, root):
    """The files of EDITS ([(file, old, new)], one or more files) hold the false variant (each OLD
    replaced by NEW once) inside the block and their original bytes after it, however the block
    ends. The restore record (for each file its relative path, both digests and the original bytes)
    is written before any file changes and removed only after every original is back; the restore
    runs with SIGTERM, SIGHUP and SIGINT blocked. A record that already exists is refused, and so is
    a variant that leaves a file it edits unchanged."""
    record = Path(record)
    refuse_if_restore_record(record)
    contents = variant_contents(edits)
    for target, (original, variant) in contents.items():
        if variant == original:
            raise Refusal(f"the false variant changes nothing in {target}")
    entry = {"files": [{"file": str(target.resolve().relative_to(Path(root).resolve())),
                        "original_sha256": hashlib.sha256(original).hexdigest(),
                        "variant_sha256": hashlib.sha256(variant).hexdigest(),
                        "original": base64.b64encode(original).decode()}
                       for target, (original, variant) in contents.items()]}
    write_atomically(record, (json.dumps(entry, indent=1) + "\n").encode())
    try:
        for target, (original, variant) in contents.items():
            target.write_bytes(variant)
        yield
    finally:
        blocked = signal.pthread_sigmask(signal.SIG_BLOCK, INTERRUPTS)
        try:
            for target, (original, variant) in contents.items():
                write_atomically(target, original)
            record.unlink()
        finally:
            signal.pthread_sigmask(signal.SIG_SETMASK, blocked)


def repair_variant(record, root):
    """Put back every file a restore record names that holds its variant, and remove the record.
    Every file is checked before any is written: when one holds neither its variant nor its
    original, Refusal is raised and nothing changes. A record of one file (written before false
    variants could edit several files) is read as a list of one. Returns what was done."""
    record = Path(record)
    entry = json.loads(record.read_text())
    files = entry["files"] if "files" in entry else [entry]
    restore = []
    for item in files:
        target = Path(root) / item["file"]
        original = base64.b64decode(item["original"])
        if hashlib.sha256(original).hexdigest() != item["original_sha256"]:
            raise Refusal(f"{record} is damaged: the original bytes of {item['file']} do not match its digest")
        if not target.is_file():
            raise Refusal(f"{target}, named by {record}, does not exist")
        current = hashlib.sha256(target.read_bytes()).hexdigest()
        if current == item["original_sha256"]:
            continue
        if current != item["variant_sha256"]:
            raise Refusal(f"{item['file']} holds neither the false variant nor the original (it changed since): "
                          f"restore it by hand (git checkout or git diff) and then remove {record}; nothing was "
                          f"restored")
        restore.append((target, original, item["file"]))
    for target, original, name in restore:
        write_atomically(target, original)
    record.unlink()
    if not restore:
        return f"{', '.join(item['file'] for item in files)} already hold(s) the original; removed {record}"
    return (f"restored {', '.join(name for _, _, name in restore)} from the false variant to the original; "
            f"removed {record}")


# ---------------------------------------------------------------------------------------------
# Inputs


def read_pins(path):
    """[(file name, SHA-256)] of a sha256sum-format pin file, in its order."""
    pins = []
    for line in Path(path).read_text().splitlines():
        digest, name = line.split("  ")
        pins.append((name, digest))
    return pins


def stated_version(name, data):
    """The Unicode version a file's header states ("15.0.0"), or for emoji-data.txt its emoji version
    ("15.0"), or None when the file states none (UnicodeData.txt)."""
    first = data.split(b"\n", 1)[0].decode("utf-8", "replace")
    header = HEADER.match(first)
    if header:
        return header.group(2)
    emoji = EMOJI_HEADER.search(data[:4096].decode("utf-8", "replace"))
    if emoji:
        return f"{emoji.group(1)}.{emoji.group(2)}"
    return None


def version_agrees(stated, version):
    """Whether a stated version ("15.0.0", or an emoji version "15.0") is the selected version."""
    if stated is None:
        return True
    if stated.count(".") == 1:
        return version.split(".")[:2] == stated.split(".")
    return stated == version


def check_inputs(selections, pin_root=HERE / "versions"):
    """Verify every pinned input of every selected version before anything runs.

    selections: [(version, variable, directory or None)]. Every file of
    PIN_ROOT/VERSION/{sources,fixtures}.sha256 must be in its directory, must state no other
    Unicode version and must match its pin. Returns one record per verified file; raises Refusal
    naming every problem otherwise."""
    problems, verified = [], []
    for version, variable, directory in selections:
        if not directory:
            problems.append(f"{variable} is not set: it must name the official Unicode {version} files of "
                            f"versions/{version}/sources.sha256 and fixtures.sha256")
            continue
        root = Path(directory)
        if not root.is_dir():
            problems.append(f"{variable} ({directory}) is not a directory")
            continue
        for kind in PIN_KINDS:
            pin_file = Path(pin_root) / version / f"{kind}.sha256"
            if not pin_file.exists():
                problems.append(f"no pin file versions/{version}/{kind}.sha256 for Unicode {version}")
                continue
            pins = read_pins(pin_file)
            missing = [name for name, _ in pins if not (root / name).is_file()]
            if missing:
                problems.append(f"{variable} ({directory}) lacks {' '.join(missing)} "
                                f"(listed in versions/{version}/{kind}.sha256)")
            for name, pinned in pins:
                if name in missing:
                    continue
                data = (root / name).read_bytes()
                stated = stated_version(name, data)
                if not version_agrees(stated, version):
                    problems.append(f"{variable}/{name} is the file of Unicode {stated}, but {variable} is "
                                    f"selected as Unicode {version}")
                    continue
                digest = hashlib.sha256(data).hexdigest()
                if digest != pinned:
                    problems.append(f"{variable}/{name} does not match its SHA-256 in "
                                    f"versions/{version}/{kind}.sha256 (pinned {pinned}, found {digest})")
                    continue
                verified.append({"version": version, "file": name, "pin": f"versions/{version}/{kind}.sha256",
                                 "sha256": digest, "stated_version": stated})
    if problems:
        raise Refusal("inputs refused before anything ran:\n  " + "\n  ".join(problems))
    return verified


def check_generated(directory, version, files=("lib.rs",)):
    """The UNICODE_VERSION (and rule profile) each generated crate in DIRECTORY states must be the
    selected VERSION's. Returns {file: stated version}; raises Refusal otherwise."""
    stated, problems = {}, []
    for name in files:
        path = Path(directory) / name
        if not path.is_file():
            problems.append(f"{name} was not generated in {directory}")
            continue
        text = path.read_text()
        found = VERSION_CONST.findall(text)
        if len(found) != 1:
            problems.append(f"{name} states UNICODE_VERSION {len(found)} times, not once")
            continue
        if found[0] != version:
            problems.append(f"{name} states UNICODE_VERSION {found[0]}, but Unicode {version} was selected "
                            f"(the build would not match its data)")
            continue
        if name in PROFILE_CONST:
            profile = PROFILE_CONST[name].findall(text)
            if profile != [PROFILES[version]]:
                problems.append(f"{name} states rule profile {profile}, not {PROFILES[version]} of Unicode {version}")
                continue
        stated[name] = found[0]
    if problems:
        raise Refusal("generated output disagrees with the selected Unicode version:\n  " + "\n  ".join(problems))
    return stated


# ---------------------------------------------------------------------------------------------
# What each section must print. Each entry: (pattern, required). Named groups become counts.

def ok_lines(pin_files):
    """The "NAME: OK" lines sha256sum -c prints for the given pin files."""
    names = [name for f in pin_files for name, _ in read_pins(HERE / f)]
    return [rf"^{re.escape(name)}: OK$" for name in names]


def smoke_requirements():
    t15 = ["tests/data.sha256", "tests/data-extra.sha256", "tests/data-grapheme.sha256",
           "tests/data-word.sha256", "tests/data-nfkc-cf.sha256"]
    t18 = ["versions/18.0.0/tables.sha256", "versions/18.0.0/tables-grapheme.sha256",
           "versions/18.0.0/tables-word.sha256"]
    return {
        "smoke-generate-15.0.0": ok_lines(t15) + [
            r"^generated 15\.0\.0: lib\.rs, grapheme\.rs, word\.rs state UNICODE_VERSION (?P<version>15\.0\.0)",
            r"^pins 15\.0\.0: (?P<tables>\d+) tables matched"],
        "smoke-generate-18.0.0": ok_lines(t18) + [
            r"^generated 18\.0\.0: lib\.rs, grapheme\.rs, word\.rs state UNICODE_VERSION (?P<version>18\.0\.0)",
            r"^pins 18\.0\.0: (?P<tables>\d+) tables matched"],
        "smoke-tiny-15.0.0": [
            r"^unicode_check 15\.0\.0: --tiny passed, UNICODE_VERSION (?P<unicode_check>15\.0\.0)$",
            r"^grapheme_check 15\.0\.0: --tiny passed, UNICODE_VERSION (?P<grapheme_check>15\.0\.0), "
            r"profile (?P<grapheme_profile>uax29-r41)$",
            r"^word_check 15\.0\.0: --tiny passed, UNICODE_VERSION (?P<word_check>15\.0\.0), "
            r"profile (?P<word_profile>uax29-r41)$",
            r"^caseless_check 15\.0\.0: --tiny passed$",
            r"^caseless_check 15\.0\.0 \(nfkc_casefold\): --tiny passed$",
            r"^tiny regression tests passed$", r"^grapheme tiny regression tests passed$",
            r"^word tiny regression tests passed$", r"^caseless tiny regression tests passed$"],
        "smoke-tiny-18.0.0": [
            r"^unicode_check 18\.0\.0: --tiny passed, UNICODE_VERSION (?P<unicode_check>18\.0\.0)$",
            r"^grapheme_check 18\.0\.0: --tiny passed, UNICODE_VERSION (?P<grapheme_check>18\.0\.0), "
            r"profile (?P<grapheme_profile>uax29-r49)$",
            r"^word_check 18\.0\.0: --tiny passed, UNICODE_VERSION (?P<word_check>18\.0\.0), "
            r"profile (?P<word_profile>uax29-r49)$"],
        "smoke-demo": [r"^neutral demo: unicode_core \(core, std only\) matched CPython on (?P<sample_lines>\d+) "
                       r"sample lines$"],
    }


def grapheme_transitions(version, profile):
    """The result lines of check-with-rattle.sh's grapheme_proved_transitions for one version."""
    return [rf"^grapheme bridge: Unicode {version}, rule profile {profile}, GB9c (?:on|off), the crate's own copies$",
            r"^copies: (?P<copy_comparisons>\d+) comparisons of conjunct_step, conjunct_joins, pictographic_step "
            r"and pictographic_joins with unicode_bounds agreed \(every input\)$",
            r"^extra_copies: (?P<extra_copy_comparisons>\d+) comparisons of pair_joins, regional_step, "
            r"regional_joins, is_utf8_continuation, scalar_start and next_scalar_boundary with unicode_bounds agreed$",
            r"^states: production advance \(all four fields\) and joins agreed with unicode_bounds "
            r"\(including regional_step and grapheme_joins for both profiles\) on all (?P<state_combinations>\d+) "
            r"\(state, value\) combinations$",
            r"^sequences: (?P<bridge_texts>\d+) pseudo-random texts .* (?P<bridge_positions>\d+) positions: "
            r"production joins agreed",
            r"^grapheme bridge: (?P<bridge_comparisons>\d+) comparisons agreed$",
            r"^planted: the unchanged grapheme copy passed the grapheme bridge and all "
            r"(?P<planted_grapheme_bridge>\d+) planted grapheme bridge bugs were caught",
            r"^planted: all (?P<planted_grapheme_linked_control>\d+) grapheme linked-control mutations broke "
            r"the linked build and left the standalone fallback passing$",
            r"^grapheme bridge against the linked crate: refused",
            rf"^linked grapheme crate \(feature unicode_bounds\): Unicode {version}, rule profile {profile}: the "
            r"fixed tests and tests/grapheme_ucd\.py passed$"]


def word_transitions(version, profile):
    """The result lines of check-with-rattle.sh's word_proved_transitions for one version."""
    return [rf"^word bridge: Unicode {version}, rule profile {profile}, the crate's own copies$",
            r"^copies: (?P<word_copy_comparisons>\d+) exhaustive comparisons of word helpers, advance and "
            r"cursor helpers with unicode_bounds agreed$",
            r"^sequences: (?P<word_bridge_texts>\d+) pseudo-random texts .* (?P<word_bridge_positions>\d+) "
            r"positions: production advance, breaks, word_boundaries, is_word_boundary, word_lookahead, "
            r"word_ri_joins_after and first_word_break_offset",
            r"^word bridge: (?P<word_bridge_comparisons>\d+) comparisons agreed$",
            r"^planted: the unchanged word copy passed the word bridge and all "
            r"(?P<planted_word_bridge>\d+) planted word bridge bugs were caught",
            r"^planted: all (?P<planted_word_linked_control>\d+) word linked-control mutations broke "
            r"the linked build and left the standalone fallback passing$",
            r"^word bridge against the linked crate: refused",
            rf"^linked word crate \(feature unicode_bounds\): Unicode {version}, word rule profile {profile}: "
            r"the fixed tests and tests/word_ucd\.py passed$"]


def full_requirements():
    grapheme_props = (r"grapheme files \(profile (?P<profile_checked>\S+)\) matched (?P<scalars>\d+) scalar "
                      r"properties .* and all (?P<test_lines>\d+) GraphemeBreakTest\.txt lines "
                      r"\((?P<boundaries>\d+) boundaries")
    grapheme_reference = (r"rules reference \(GB1 to GB999.*\) agreed with all (?P<reference_lines>\d+) test lines; "
                          r"the crate agreed with it on (?P<seeded_strings>\d+) seeded strings")
    word_props = (r"word files \(profile (?P<profile_checked>\S+)\) matched (?P<scalars>\d+) scalar properties .* "
                  r"and all (?P<test_lines>\d+) WordBreakTest\.txt lines \((?P<boundaries>\d+) boundaries.* on "
                  r"(?P<sampled_strings>\d+) sampled strings")
    ucd_files = (r"^Unicode (?P<version>\S+) files matched (?P<folds>\d+) scalar folds, (?P<digit_values>\d+) "
                 r"decimal digit values .*, (?P<part1>\d+) Part 1 scalars and (?P<invariant>\d+) NFC/NFKC-invariant "
                 r"scalars, and (?P<triples>\d+) NFC")
    compare = (r"^Unicode (?P<version>\S+): (?P<scalars>\d+) scalars \(\d+ with a decimal digit value\) and "
               r"(?P<strings>\d+) strings matched")
    return {
        "generate": ok_lines(["tests/data.sha256", "tests/data-extra.sha256"]),
        "build": [r"^tiny regression tests passed$", r"^UNICODE_VERSION: (?P<unicode_version>15\.0\.0)$"],
        "compare": [compare],
        "ucd": [ucd_files],
        "bridge": [r"^bridge: (?P<comparisons>\d+) comparisons agreed",
                   r"^bridge against the linked adapter: refused"],
        "linked": [r"^tiny regression tests passed$", compare, ucd_files,
                   r"^alloc: input (?P<input_bytes>\d+) bytes; every refusal stayed within its documented bound",
                   r"^caseless tiny regression tests passed$",
                   r"^caseless_alloc: input (?P<input_bytes_caseless>\d+) bytes",
                   r"^planted: all (?P<planted_lib_linked_control>\d+) lib linked-control mutations broke "
                   r"the linked build and left the standalone fallback passing$"],
        "caseless": [r"^caseless tiny regression tests passed$",
                     r"^caseless_cpython .* on (?P<scalars>\d+) scalars and (?P<strings>\d+) strings",
                     r"^caseless_cpython: (?P<pairs>\d+) pairs", r"^caseless_alloc: input (?P<input_bytes>\d+) bytes"],
        "grapheme": [r"^grapheme\.txt: OK$", r"^grapheme tiny regression tests passed$",
                     r"^grapheme crate: UNICODE_VERSION (?P<version>15\.0\.0), rule profile (?P<profile>uax29-r41)$",
                     "^Unicode 15.0.0 " + grapheme_props, "^Unicode 15.0.0 " + grapheme_reference,
                     *grapheme_transitions("15\\.0\\.0", "uax29-r41")],
        "word": [r"^word\.txt: OK$", r"^word tiny regression tests passed$",
                 r"^word crate: UNICODE_VERSION (?P<version>15\.0\.0), word rule profile (?P<profile>uax29-r41)$",
                 "^Unicode 15.0.0 " + word_props,
                 r"^word boundaries inside a grapheme cluster: in (?P<texts_with_boundary_in_cluster>\d+) of "
                 r"(?P<texts>\d+) texts",
                 r"^tests/fixtures/word-in-grapheme-15\.0\.0\.txt: all (?P<fixture_examples>\d+) examples matched",
                 *word_transitions("15\\.0\\.0", "uax29-r41")],
        "identifier": [r"^nfkc_casefold_refusals: all (?P<refused_inputs>\d+) wrong inputs were refused",
                       r"^nfkc_cf\.txt: OK$", r"^nfkc_cf_values\.txt: OK$", r"^caseless tiny regression tests passed$",
                       r"^caseless_ucd: the reference passed all (?P<normalization_lines>\d+) NormalizationTest\.txt",
                       r"^caseless_ucd: nfd, nfkd and the keys of D144 to D147 matched the reference on "
                       r"(?P<scalars>\d+) scalars and (?P<strings>\d+) strings",
                       r"^caseless_alloc: identifier \(D147\)"],
        "ucd-tools": [r"^ucd_tables: all (?P<tables>\d+) tables and (?P<source_files>\d+) source files are byte-identical",
                      r"^version_diff: the model of Unicode 15\.0\.0 matched the built library on (?P<scalars>\d+) "
                      r"scalars .* and the grapheme properties",
                      r"^ucd_tools: refusals: all (?P<input_refusals>\d+) altered, missing or wrong-version inputs "
                      r"were refused",
                      r"^ucd_tools: refusals: all (?P<mixed_version_refusals>\d+) runs into a directory",
                      r"^ucd_tools: model: Ucd\.normalize matched all (?P<model_lines_15>\d+) lines of the Unicode "
                      r"15\.0\.0",
                      r"^ucd_tools: model: Ucd\.normalize matched all (?P<model_lines_18>\d+) lines of the Unicode "
                      r"18\.0\.0",
                      r"^ucd_tools: diff: the constructed 15\.0\.0 alteration gave the expected report",
                      r"^ucd_tools: diff: the 15\.0\.0 -> 18\.0\.0 report .* counted (?P<newly_assigned>\d+) newly "
                      r"assigned .* its listing \((?P<listing_bytes>\d+) bytes\) matched its pin"],
        "alloc": [r"^alloc: input (?P<input_bytes>\d+) bytes; every refusal stayed within its documented bound"],
        "planted": [r"^planted: the unchanged UCD copies passed; all (?P<ucd_generator>\d+) UCD generator bugs .* "
                    r"all (?P<version_diff>\d+) version_diff bugs .* all (?P<ucd_tools>\d+) UCD tool bugs .* all "
                    r"(?P<version>\d+) version bug",
                    r"^planted: the unchanged NFKC_CF generator passed and all (?P<nfkc_cf_generator>\d+) planted",
                    r"^planted: the unchanged copy passed and all (?P<tiny>\d+) planted bugs were caught by --tiny",
                    r"^planted: the unchanged copy passed the bridge and all (?P<bridge>\d+) planted bridge bugs",
                    r"^planted: the unchanged copy passed tests/alloc\.py and all (?P<alloc>\d+) planted alloc",
                    r"^planted: the unchanged caseless copy passed and all (?P<caseless>\d+) planted caseless bugs "
                    r"and all (?P<identifier>\d+) identifier \(D147\) bugs",
                    r"^planted: the unchanged caseless copy passed tests/caseless_alloc\.py --identifier and all "
                    r"(?P<caseless_alloc>\d+) planted caseless alloc bug\(s\) and all (?P<identifier_alloc>\d+) "
                    r"identifier \(D147\) alloc bugs",
                    r"^planted: the unchanged grapheme copy passed and all (?P<grapheme>\d+) planted grapheme bugs",
                    r"^planted: the unchanged word copy passed and all (?P<word>\d+) planted word bugs"],
        "demo": [r"^neutral demo: unicode_core \(core, std only\) matched CPython on (?P<sample_lines>\d+) sample lines"],
        "upgrade": ok_lines(["versions/18.0.0/tables.sha256"]) + [
            r"^generate_ucd: Unicode 18\.0\.0: (?P<property_runs>\d+) property runs"],
        "upgrade-grapheme": [r"^grapheme\.txt: OK$", r"^grapheme tiny regression tests passed$",
                             r"^grapheme crate of the upgrade: UNICODE_VERSION (?P<version>18\.0\.0), rule profile "
                             r"(?P<profile>uax29-r49)$",
                             "^Unicode 18.0.0 " + grapheme_props, "^Unicode 18.0.0 " + grapheme_reference,
                             r"matched the (?P<gb9c_lines>\d+) GB9c lines",
                             r"^planted: the unchanged 18\.0\.0 grapheme copy \(profile uax29-r49\) passed and all "
                             r"(?P<planted_gb9c>\d+) planted GB9c bugs",
                             *grapheme_transitions("18\\.0\\.0", "uax29-r49")],
        "upgrade-word": [r"^word\.txt: OK$", r"^word tiny regression tests passed$",
                         r"^word crate of the upgrade: UNICODE_VERSION (?P<version>18\.0\.0), word rule profile "
                         r"(?P<profile>uax29-r49)$",
                         "^Unicode 18.0.0 " + word_props,
                         r"^tests/fixtures/word-in-grapheme-18\.0\.0\.txt: all (?P<fixture_examples>\d+) examples matched",
                         r"^planted: the unchanged 18\.0\.0 word copy \(profile uax29-r49\) passed and all "
                         r"(?P<planted_word_profile>\d+) planted word profile bugs.*all (?P<planted_generator>\d+) "
                         r"planted generate_word\.py bugs",
                         *word_transitions("18\\.0\\.0", "uax29-r49")],
        "upgrade-transforms": [r"^tiny regression tests passed$",
                               r"^UNICODE_VERSION of the upgrade: (?P<unicode_version>18\.0\.0)$", ucd_files,
                               r"^version_diff: the model of Unicode 18\.0\.0 matched the built library on "
                               r"(?P<scalars>\d+) scalars .* and the grapheme properties"],
        "upgrade-report": [r"^version_diff: Unicode 15\.0\.0 -> 18\.0\.0: (?P<newly_assigned>\d+) newly assigned",
                           r"^version-diff-15\.0\.0\.json: OK$"],
        "migration": [
            r"^migration_report: Unicode 15\.0\.0 -> 18\.0\.0: (?P<keys>\d+) synthetic keys \((?P<scalars>\d+) distinct "
            r"scalars; .*\), (?P<keys_with_newly_assigned>\d+) keys hold scalars newly assigned",
            r"^migration_report: normalization: keys whose result changed: nfc (?P<nfc>\d+), nfd (?P<nfd>\d+), "
            r"nfkc (?P<nfkc>\d+), nfkd (?P<nfkd>\d+)$",
            r"^migration_report: case_folding: keys whose result changed: casefold (?P<casefold>\d+), "
            r"default_caseless_key (?P<default_caseless_key>\d+), canonical_caseless_key "
            r"(?P<canonical_caseless_key>\d+), compatibility_caseless_key (?P<compatibility_caseless_key>\d+), "
            r"nfkc_then_casefold (?P<nfkc_then_casefold>\d+)$",
            r"^migration_report: classification: keys whose result changed: is_other (?P<is_other>\d+), "
            r"is_python_whitespace (?P<is_python_whitespace>\d+), decimal_digit_value (?P<decimal_digit_value>\d+)$",
            r"^migration_report: segmentation: keys whose result changed: grapheme_boundaries "
            r"(?P<grapheme_boundaries>\d+), grapheme_count (?P<grapheme_count>\d+), word_boundaries "
            r"(?P<word_boundaries>\d+), segment_count (?P<segment_count>\d+), word_count (?P<word_count>\d+)$",
            r"^migration_report: equality classes in all: (?P<separated_pairs>\d+) separated pairs and "
            r"(?P<newly_colliding_pairs>\d+) newly colliding pairs over (?P<key_functions>\d+) key functions$",
            r"^migration_report: whole strings against single scalars: (?P<whole_changed_scalars_unchanged>\d+) key "
            r"results changed .*, (?P<pairs_changed_scalars_unchanged>\d+) key pairs changed equality .*, and "
            r"(?P<whole_unchanged_scalar_changed>\d+) key results are unchanged although a scalar's own result changed$",
            r"^migration_report: segmentation against the property values of single scalars: "
            r"(?P<segmentation_changed_properties_unchanged>\d+) keys changed segmentation with every scalar's "
            r"properties unchanged, (?P<segmentation_unchanged_properties_changed>\d+) kept their segmentation",
            r"^migration_report: (?P<keys_changed>\d+) of \d+ keys changed in at least one category;",
            r"^migration-15\.0\.0-18\.0\.0\.json: OK$",
            r"^migration_fixed: all (?P<fixed_cases>\d+) cases passed",
            r"^planted: the unchanged migration report passed and all (?P<planted_migration>\d+) planted migration "
            r"report bugs were caught"],
        "selftest-fixed": [r"^qualify_fixed: all (?P<cases>\d+) cases passed"],
        "selftest-planted": [r"^planted: the unchanged qualification copy passed and all (?P<planted_qualify>\d+) "
                             r"planted qualification bugs were caught"],
        "selftest-negative": [r"^qualify_negative: all (?P<cases>\d+) cases failed early as required"],
        "selftest-bench": [r"^bench_refusal: all (?P<cases>\d+) bench writers refused"],
    }


PROOF_TARGET = "//unicode/proved:unicode_bounds"
THEOREM_FAILED = f"Checking the theorem of {PROOF_TARGET} failed"
# Each false variant: (name, edits, file, item, anchor). EDITS are (file under unicode/proved, text,
# false replacement), in one file or several; ITEM is the function or lemma, defined in FILE (under
# unicode/proved), at which the build must refuse the variant, and ANCHOR (or None) a text that occurs
# once in FILE, inside ITEM's definition, on the line the refusal must point at when it is not ITEM's
# defining line: see variant_refusal.


def one_file(name, path, old, new, item):
    """A false variant that edits one file and is refused at ITEM's defining line in that file."""
    return (name, ((path, old, new),), path, item, None)


FALSE_VARIANTS = [
    one_file("ascii_58", "src/lib.rt", "    if b >= 48 && b <= 57 {\n        Some(b - 48)",
     "    if b >= 48 && b <= 58 {\n        Some(b - 48)", "ascii_digit_value"),
    one_file("run_10", "src/lib.rt", "if cp >= zero && cp - zero < 10 {", "if cp >= zero && cp - zero <= 10 {", "digit_in_run"),
    one_file("fits_lt", "src/lib.rt", "    add <= limit && used <= limit - add\n", "    add <= limit && used < limit - add\n",
     "fits"),
    one_file("record_start_len", "src/lib.rt", "if width <= len && start <= len - width {",
     "if width <= len && start <= len {", "record_start"),
    one_file("lemma_ltb_9", "proofs/Lemmas.antt",
     "pub ascii-digit-below-ten : (c v : ℕ) → ascii_digit c ≡ Some v → ltb v 10 ≡ true",
     "pub ascii-digit-below-ten : (c v : ℕ) → ascii_digit c ≡ Some v → ltb v 9 ≡ true", "ascii-digit-below-ten"),
    one_file("pair_gb3", "src/lib.rt", "    if prev == 1 && cur == 2 {\n        return true;",
     "    if prev == 1 && cur == 2 {\n        return false;", "pair_joins"),
    one_file("scalar_start_3", "src/lib.rt", "ensures { (result < end) × (end ≤ result + 4) }",
     "ensures { (result < end) × (end ≤ result + 3) }", "scalar_start"),
    one_file("continuation_192", "src/lib.rt", "    b >= 128 && b < 192\n}", "    b >= 128 && b <= 192\n}",
     "is_utf8_continuation"),
    one_file("prepend_unconditional", "proofs/Lemmas.antt",
     "pub prepend-joins : (c : ℕ) → is_control c ≡ false → pair_joins 7 c ≡ true\nprepend-joins c hc = grind",
     "pub prepend-joins : (c : ℕ) → pair_joins 7 c ≡ true\nprepend-joins c = grind", "prepend-joins"),
    one_file("extend_after_control", "proofs/Lemmas.antt", "pub extend-joins : (p c : ℕ) → is_control p ≡ false →",
     "pub extend-joins : (p c : ℕ) → ltb p 14 ≡ true →", "extend-joins"),
    # GB9c (proofs/Conjunct.antt): the transition, the sequence function whose contract is the
    # declarative rule, a step lemma of the induction and a closed witness.
    one_file("conjunct_linker_not_required", "src/lib.rt", "    incb == 1 || (incb == 3 && linker)\n",
     "    incb == 1 || incb == 3\n", "conjunct_step"),
    one_file("conjunct_extend_not_allowed", "src/lib.rt", "    incb == 1 || (incb == 3 && linker)\n", "    incb == 1\n",
     "conjunct_step"),
    one_file("conjunct_consonant_not_required", "src/lib.rt", "    linker && incb == 2\n", "    linker\n", "conjunct_joins"),
    one_file("conjunct_state_not_carried", "src/lib.rt", "        linker = conjunct_step(linker, v);",
     "        linker = conjunct_step(false, v);", "conjunct_joins_after"),
    one_file("step_extend_without_linker", "proofs/Conjunct.antt",
     "pub step-extend : (s : Bool) (v : ℕ) → s ≡ true → eqb v 3 ≡ true → conjunct_step s v ≡ true\n"
     "step-extend s v hs h = grind",
     "pub step-extend : (s : Bool) (v : ℕ) → eqb v 3 ≡ true → conjunct_step s v ≡ true\nstep-extend s v h = grind",
     "step-extend"),
    one_file("witness_conjunct_refuted", "proofs/Conjunct.antt",
     "pub no-linker : GB9c [ 2, 3 ] 2 → ⊥\nno-linker g = false≢true ((gb9c-decided [ 2, 3 ] 2).1 g)",
     "pub no-linker : GB9c [ 2, 1 ] 2 → ⊥\nno-linker g = false≢true ((gb9c-decided [ 2, 1 ] 2).1 g)", "no-linker"),
    # GB11 (proofs/Pictographic.antt), the same four kinds.
    one_file("pictographic_any_extend", "src/lib.rt", "    } else if item == 4 && pictographic == 1 {\n",
     "    } else if item == 4 {\n", "pictographic_step"),
    one_file("pictographic_joins_without_zwj", "src/lib.rt", "    item >= 16 && pictographic == 2\n",
     "    item >= 16 && pictographic >= 1\n", "pictographic_joins"),
    one_file("pictographic_state_not_carried", "src/lib.rt", "        pictographic = pictographic_step(pictographic, v);",
     "        pictographic = pictographic_step(0, v);", "pictographic_joins_after"),
    one_file("step_one_extend_any", "proofs/Pictographic.antt",
     "pub step-one-extend : (s v : ℕ) → v ≡ 4 → s ≡ 1 → pictographic_step s v ≡ 1\nstep-one-extend s v h hs = grind",
     "pub step-one-extend : (s v : ℕ) → v ≡ 4 → pictographic_step s v ≡ 1\nstep-one-extend s v h = grind",
     "step-one-extend"),
    one_file("witness_extend_starts_chain", "proofs/Pictographic.antt",
     "pub no-start-by-extend : GB11 [ 4, 5 ] 16 → ⊥\n"
     "no-start-by-extend g = false≢true ((gb11-decided [ 4, 5 ] 16).1 g)",
     "pub no-start-by-extend : GB11 [ 4, 5 ] 16\n"
     "no-start-by-extend = (refl, ([], 4, [ 5 ], refl, refl, ([], refl, refl)))", "no-start-by-extend"),
    # The transition model changed in src/lib.rt and in the spec step together, so every step and
    # loop contract still holds: only the theorem's induction (its step lemma) can refuse them.
    ("conjunct_none_keeps_linker",
     (("src/lib.rt", "    incb == 1 || (incb == 3 && linker)\n", "    incb == 1 || ((incb == 3 || incb == 0) && linker)\n"),
      ("specs/Lib.antt", "conjunct_step s v = eqb v 1 || (eqb v 3 && s)",
       "conjunct_step s v = eqb v 1 || ((eqb v 3 || eqb v 0) && s)")),
     "proofs/Conjunct.antt", "step-true", None),
    ("conjunct_joins_extend",
     (("src/lib.rt", "    linker && incb == 2\n", "    linker && (incb == 2 || incb == 3)\n"),
      ("specs/Lib.antt", "conjunct_joins s c = s && eqb c 2", "conjunct_joins s c = s && (eqb c 2 || eqb c 3)")),
     "proofs/Conjunct.antt", "consonant-of", None),
    ("pictographic_extend_starts_chain",
     (("src/lib.rt", "    } else if item == 4 && pictographic == 1 {\n", "    } else if item == 4 {\n"),
      ("specs/Lib.antt", "(cond (eqb v 4 && eqb s 1) 1", "(cond (eqb v 4) 1")),
     "proofs/Pictographic.antt", "step-one", None),
    # The declarative rule alone changed (specs/Lib.antt): the code and its contracts are untouched,
    # so only the theorem can refuse them. In GB9c the induction step `run-step` refuses it in its
    # where-clause `which`, at the line the anchor names.
    ("spec_extend_includes_none",
     (("specs/Lib.antt", "every_extend (v ∷ vs) = eqb v 3 && every_extend vs",
       "every_extend (v ∷ vs) = (eqb v 3 || eqb v 0) && every_extend vs"),),
     "proofs/Conjunct.antt", "run-step", "            which (inr (h3, hs')) = inr (hs', and-true"),
    ("spec_gcb_extend_includes_zwj",
     (("specs/Lib.antt", "every_gcb_extend (v ∷ vs) = eqb v 4 && every_gcb_extend vs",
       "every_gcb_extend (v ∷ vs) = (eqb v 4 || eqb v 5) && every_gcb_extend vs"),),
     "proofs/Pictographic.antt", "extend-head", None),
    # GB12/GB13 (proofs/Regional.antt): transition, decision, sequence function, closed witness,
    # code+spec-step mutation, and declarative-spec-only mutation.
    one_file("regional_step_ignores_parity", "src/lib.rt",
     "    cur_gcb == 6 && !(prev_gcb == 6 && odd_regional)\n",
     "    cur_gcb == 6\n", "regional_step"),
    one_file("regional_joins_ignores_odd", "src/lib.rt",
     "    prev_gcb == 6 && cur_gcb == 6 && odd_regional\n",
     "    prev_gcb == 6 && cur_gcb == 6\n", "regional_joins"),
    one_file("regional_state_not_carried", "src/lib.rt",
     "        odd = regional_step(prev, odd, v);",
     "        odd = regional_step(prev, false, v);", "regional_joins_after"),
    one_file("witness_regional_even_joins", "proofs/Regional.antt",
     "pub no-even-pair : GB12_13 [ 6, 6 ] 6 → ⊥\n"
     "no-even-pair g = false≢true ((gb12-13-decided [ 6, 6 ] 6).1 g)",
     "pub no-even-pair : GB12_13 [ 6 ] 6 → ⊥\n"
     "no-even-pair g = false≢true ((gb12-13-decided [ 6 ] 6).1 g)", "no-even-pair"),
    ("regional_joins_ignores_odd_both",
     (("src/lib.rt", "    prev_gcb == 6 && cur_gcb == 6 && odd_regional\n",
       "    prev_gcb == 6 && cur_gcb == 6\n"),
      ("specs/Lib.antt", "regional_joins prev odd cur = eqb prev 6 && eqb cur 6 && odd",
       "regional_joins prev odd cur = eqb prev 6 && eqb cur 6")),
     "proofs/Regional.antt", "ri-joins-equiv", None),
    ("spec_every_ri_includes_other",
     (("specs/Lib.antt", "every_ri (v ∷ vs) = eqb v 6 && every_ri vs",
       "every_ri (v ∷ vs) = (eqb v 6 || eqb v 0) && every_ri vs"),),
     "proofs/Regional.antt", "every-ri-head", None),
    # Ordered combinations (proofs/Grapheme.antt): control precedence, GB9c gating, sequence
    # function, code+spec-step mutation, and declarative-spec-only mutation.
    one_file("grapheme_joins_ignores_gb9c", "src/lib.rt",
     "    if gb9c && conjunct_joins(linker, (cur_val >> 5) & 3) && !is_control_code(p) && !is_control_code(c) {",
     "    if conjunct_joins(linker, (cur_val >> 5) & 3) && !is_control_code(p) && !is_control_code(c) {",
     "grapheme_joins"),
    one_file("grapheme_joins_drops_gb11_ctrl_guard", "src/lib.rt",
     "    if p == 5 && !is_control_code(c) && pictographic_joins(pictographic, cur_val & 31) {",
     "    if p == 5 && pictographic_joins(pictographic, cur_val & 31) {",
     "grapheme_joins"),
    one_file("grapheme_after_ignores_gb9c_step", "src/lib.rt",
     "        linker = gb9c && conjunct_step(linker, (v >> 5) & 3);",
     "        linker = conjunct_step(linker, (v >> 5) & 3);",
     "grapheme_joins_after"),
    one_file("witness_grapheme_gb999_joins", "proofs/Grapheme.antt",
     "pub witness-gb999-breaks : GraphemeJoins true [ 0 ] 0 → ⊥\n"
     "witness-gb999-breaks g = false≢true ((grapheme-decided true [ 0 ] 0).1 g)",
     "pub witness-gb999-breaks : GraphemeJoins false [ 1 ] 2 → ⊥\n"
     "witness-gb999-breaks g = false≢true ((grapheme-decided false [ 1 ] 2).1 g)",
     "witness-gb999-breaks"),
    ("grapheme_run_linker_ignores_gb9c_both",
     (("src/lib.rt",
       "        linker = gb9c && conjunct_step(linker, (v >> 5) & 3);",
       "        linker = conjunct_step(linker, (v >> 5) & 3);"),
      ("specs/Lib.antt",
       "grapheme_run_linker gb9c linker (v ∷ vs) = grapheme_run_linker gb9c (gb9c && conjunct_step linker (incb v)) vs",
       "grapheme_run_linker gb9c linker (v ∷ vs) = grapheme_run_linker gb9c (conjunct_step linker (incb v)) vs")),
     "proofs/Grapheme.antt", "run-linker-false-eq", "      | _ ∷ (_ → ih) ↦ ih"),
    ("spec_grapheme_joins_pair_false",
     (("specs/Lib.antt",
       "        (  (pair_joins (gcb prev) (gcb cur) ≡ true)\n",
       "        (  (pair_joins (gcb prev) (gcb cur) ≡ false)\n"),),
     "proofs/Grapheme.antt", "grapheme-decided-cons", "    to h = (prev, hlast, map-to (sd.0 h))"),
    # Cursor boundary primitives.
    one_file("next_scalar_boundary_off_by_one", "src/lib.rt",
     "    while at < bytes.len() && is_utf8_continuation(bytes[at]) {\n        at += 1;\n    }\n    at\n",
     "    while at < bytes.len() && is_utf8_continuation(bytes[at]) {\n        at += 1;\n    }\n"
     "    if at < bytes.len() { at + 1 } else { at }\n",
     "next_scalar_boundary"),
    one_file("first_break_contract_bad_progress", "src/lib.rt",
     "        → (specs.first_joins gb9c init_prev init_pic init_odd init_link vals.now ≡ true)\n        → start_offset < result",
     "        → (specs.first_joins gb9c init_prev init_pic init_odd init_link vals.now ≡ true)\n        → start_offset + 5 < result",
     "first_grapheme_break_offset"),
    # Word boundaries (proofs/Word.antt): WB4 ignorables, hard-break non-attachment,
    # WB15/WB16 parity, lookahead/EOF, local rules, cursor bounds, code+spec-step mutations,
    # and declarative-spec-only mutations.
    one_file("word_ignorable_drops_zwj", "src/lib.rt",
     "    p == 4 || p == 7 || p == 5\n",
     "    p == 4 || p == 7\n",
     "word_is_ignorable"),
    one_file("word_hard_drops_newline", "src/lib.rt",
     "    p == 30 || p == 1 || p == 2 || p == 3\n",
     "    p == 30 || p == 1 || p == 2\n",
     "word_is_hard"),
    one_file("word_advance_odd_ignores_parity", "src/lib.rt",
     "        c == 6 && !(left == 6 && odd_ri)\n",
     "        c == 6\n",
     "word_advance_odd_ri"),
    one_file("word_breaks_locally_wb3", "src/lib.rt",
     "    if prev == 1 && c == 2 {\n        return Some(false);",
     "    if prev == 1 && c == 2 {\n        return Some(true);",
     "word_breaks_locally"),
    one_file("word_needs_lookahead_drops_wb7b", "src/lib.rt",
     "        || (left == 9 && cur_prop == 12)\n",
     "        || false\n",
     "word_needs_lookahead"),
    one_file("word_breaks_context_drops_wb15", "src/lib.rt",
     "    if left == 6 && cur_prop == 6 && odd_ri {\n",
     "    if left == 6 && cur_prop == 6 {\n",
     "word_breaks_context"),
    one_file("word_lookahead_returns_wrong_eof", "src/lib.rt",
     "    while j < props.len() {\n        let p = props[j] & 31;\n        if !word_is_ignorable(p) {\n            return p;\n        }\n        j += 1;\n    }\n    31\n",
     "    while j < props.len() {\n        let p = props[j] & 31;\n        if !word_is_ignorable(p) {\n            return p;\n        }\n        j += 1;\n    }\n    0\n",
     "word_lookahead_from"),
    one_file("word_ri_joins_after_ignores_odd", "src/lib.rt",
     "        let next_odd = word_advance_odd_ri(prev, left, odd_ri, v);",
     "        let next_odd = word_advance_odd_ri(prev, left, false, v);",
     "word_ri_joins_after"),
    one_file("first_word_break_bad_progress", "src/lib.rt",
     "        → (specs.first_word_joins init_prev init_left init_left2 init_odd vals.now ≡ true)\n        → start_offset < result",
     "        → (specs.first_word_joins init_prev init_left init_left2 init_odd vals.now ≡ true)\n        → start_offset + 5 < result",
     "first_word_break_offset"),
    one_file("witness_wb15_16_even_joins", "proofs/Word.antt",
     "pub wb15-16-no-even-two : WB15_16 [ 6, 4, 6, 5 ] 6 → ⊥\n"
     "wb15-16-no-even-two g = false≢true ((wb15-16-decided [ 6, 4, 6, 5 ] 6).1 g)",
     "pub wb15-16-no-even-two : WB15_16 [ 6, 4, 5 ] 6 → ⊥\n"
     "wb15-16-no-even-two g = false≢true ((wb15-16-decided [ 6, 4, 5 ] 6).1 g)",
     "wb15-16-no-even-two"),
    ("word_wb3d_breaks_both",
     (("src/lib.rt",
       "    if prev == 18 && c == 18 {\n        return Some(false);",
       "    if prev == 18 && c == 18 {\n        return Some(true);"),
      ("specs/Lib.antt",
       "(cond (eqb prev 18 && eqb (word_prop cur) 18) (Some false)",
       "(cond (eqb prev 18 && eqb (word_prop cur) 18) (Some true)")),
     "proofs/Word.antt", "word-wb3d-wsegspace", None),
    ("spec_wb15_16_wrong_next",
     (("specs/Lib.antt",
       "WB15_16 xs next = GB12_13 (wb4_items xs) (word_prop next)",
       "WB15_16 xs next = GB12_13 (wb4_items xs) 0"),),
     "proofs/Word.antt", "wb15-16-decided", "(ri-eq-6 (word_prop next)"),
    # Lookup (proofs/Lookup.antt): lex_le_at, floor_record_start, in_inclusive_range,
    # code+spec-step mutation, and declarative-spec-only mutation.
    one_file("lex_le_at_wrong_gt", "src/lib.rt",
     "        if b > q {\n            return false;",
     "        if b > q {\n            return true;",
     "lex_le_at"),
    one_file("floor_record_start_wrong_offset", "src/lib.rt",
     "    Some((low - 1) * width)\n",
     "    Some(low * width)\n",
     "floor_record_start"),
    one_file("in_inclusive_range_strict", "src/lib.rt",
     "    cp >= lo && cp <= hi\n",
     "    cp > lo && cp <= hi\n",
     "in_inclusive_range"),
    ("witness_floor_hit_last_wrong",
     (("proofs/Lookup.antt",
       "pub witness-floor-hit-last : FloorSpec sample_table 6 4 q_000a (Some 12)\n"
       "witness-floor-hit-last =",
       "pub witness-floor-hit-last : FloorSpec sample_table 6 4 q_000a (Some 6)\n"
       "witness-floor-hit-last ="),),
     "proofs/Lookup.antt", "witness-floor-hit-last",
     "    (2, refl, grind,"),
    ("in_range_drops_upper_both",
     (("src/lib.rt", "    cp >= lo && cp <= hi\n", "    cp >= lo\n"),
      ("specs/Lib.antt", "in_inclusive_range cp lo hi = leb lo cp && leb cp hi",
       "in_inclusive_range cp lo hi = leb lo cp")),
     "proofs/Lookup.antt", "in-range-empty", None),
    ("spec_floor_last_off_by_one",
     (("specs/Lib.antt",
       "    × ((j : ℕ) → j ≤ idx → LexLeAt bytes (j * width) query)",
       "    × ((j : ℕ) → j ≤ idx → LexLeAt bytes (j * width) query → ⊥)"),),
     "proofs/Lookup.antt", "floor-is-last-of-sorted",
     "     (λ j hj. floor-spec-sorted-le bytes width digits query idx j hsorted hlen hidx' hle' hj),"),
    # Bounds (proofs/Bounds.antt): decomposed_fits_output_limit, expansion_within_bound,
    # bounded_add, bounded_emit_bytes, utf8_scalar_len, code+spec-step and spec-only mutations.
    one_file("decomposed_fits_loose", "src/lib.rt",
     "    let least = decomposed / 4 + if decomposed % 4 == 0 { 0 } else { 1 };\n",
     "    let least = decomposed / 5 + if decomposed % 5 == 0 { 0 } else { 1 };\n",
     "decomposed_fits_output_limit"),
    one_file("expansion_bound_loose", "src/lib.rt",
     "    let least = decomposed / 6 + if decomposed % 6 == 0 { 0 } else { 1 };\n",
     "    let least = decomposed / 7 + if decomposed % 7 == 0 { 0 } else { 1 };\n",
     "expansion_within_bound"),
    one_file("bounded_add_drops_check", "src/lib.rt",
     "    if fits(used, add, limit) {\n        Some(used + add)\n",
     "    if true {\n        Some(used + add)\n",
     "bounded_add"),
    one_file("bounded_emit_drops_check", "src/lib.rt",
     "    if fits(out.len(), chunk.len(), limit) {\n        out.extend_from_bytes(chunk);\n",
     "    if true {\n        out.extend_from_bytes(chunk);\n",
     "bounded_emit_bytes"),
    one_file("utf8_scalar_len_wrong_2byte", "src/lib.rt",
     "    } else if cp <= 0x7FF {\n        2",
     "    } else if cp <= 0x3FF {\n        2",
     "utf8_scalar_len"),
    ("utf8_len_wrong_both",
     (("src/lib.rt", "    } else if cp <= 0x7FF {\n        2", "    } else if cp <= 0x7FE {\n        2"),
      ("specs/Lib.antt", "cond (leb cp 2047) 2", "cond (leb cp 2046) 2")),
     "proofs/Bounds.antt", "utf8-len-spec-range", None),
    ("spec_utf8_len_2byte_short",
     (("specs/Lib.antt", "((len ≡ 2) × (128 ≤ cp) × (cp ≤ 2047))",
       "((len ≡ 2) × (128 ≤ cp) × (cp ≤ 1023))"),),
     "proofs/Bounds.antt", "utf8-len-spec-range", None),
    # Normalize (proofs/Normalize.antt): D115 blocking, Hangul compose/decompose roundtrip,
    # code+spec-step mutations, and declarative-spec-only mutations.
    one_file("compose_can_try_allows_equal", "src/lib.rt",
     "    has_starter && (last_ccc == 0 || last_ccc < cur_ccc)\n",
     "    has_starter && (last_ccc == 0 || last_ccc <= cur_ccc)\n",
     "compose_can_try"),
    one_file("compose_next_last_swapped", "src/lib.rt",
     "    if composed {\n        last_ccc\n    } else {\n        cur_ccc\n    }",
     "    if composed {\n        cur_ccc\n    } else {\n        last_ccc\n    }",
     "compose_next_last"),
    one_file("hangul_compose_short_t", "src/lib.rt",
     "&& b >= 0x11A8 && b <= 0x11C2 {",
     "&& b >= 0x11A8 && b < 0x11C2 {",
     "hangul_compose"),
    one_file("hangul_decomposed_len_swapped", "src/lib.rt",
     "        if (cp - 0xAC00) % 28 == 0 {\n            2\n        } else {\n            3\n        }",
     "        if (cp - 0xAC00) % 28 == 0 {\n            3\n        } else {\n            2\n        }",
     "hangul_decomposed_len"),
    one_file("hangul_decompose_wrong_l", "src/lib.rt",
     "        let l = 0x1100 + offset / 588;\n",
     "        let l = 0x1101 + offset / 588;\n",
     "hangul_decompose"),
    ("compose_can_try_tightened_both",
     (("src/lib.rt",
       "    has_starter && (last_ccc == 0 || last_ccc < cur_ccc)\n",
       "    has_starter && (last_ccc == 0 || (last_ccc < cur_ccc && last_ccc + 1 < cur_ccc))\n"),
      ("specs/Lib.antt",
       "compose_can_try has_starter last_ccc cur_ccc =\n    has_starter && (eqb last_ccc 0 || ltb last_ccc cur_ccc)",
       "compose_can_try has_starter last_ccc cur_ccc =\n    has_starter && (eqb last_ccc 0 || ltb (last_ccc + 1) cur_ccc)")),
     "proofs/Normalize.antt", "d115-empty-can-try", "      | inr hlt ↦ grind"),
    ("spec_sorted_non_dec_reversed",
     (("specs/Lib.antt",
       "SortedNonDec (a ∷ b ∷ rest) = (a ≤ b) × SortedNonDec (b ∷ rest)",
       "SortedNonDec (a ∷ b ∷ rest) = (b ≤ a) × SortedNonDec (b ∷ rest)"),),
     "proofs/Normalize.antt", "d115-unblocked-of-can-try-cons",
     "    (hbpos, d115-step-lt b b2 c hbb2 hb2lt, hrest)"),
    # Composed GraphemeCursor and whole-text driver (proofs/GraphemeCursor.antt):
    one_file("grapheme_cursor_feed_no_progress", "src/lib.rt",
     "        pos: c.pos + scalar_len,\n        prev: cur_val,",
     "        pos: c.pos,\n        prev: cur_val,",
     "grapheme_cursor_feed"),
    one_file("grapheme_cursor_start_wrong_gb1", "src/lib.rt",
     "                linker: next_linker,\n                started: true,\n                done: false,\n            },\n            0,",
     "                linker: next_linker,\n                started: true,\n                done: false,\n            },\n            1,",
     "grapheme_cursor_start_step"),
    one_file("grapheme_cursor_eof_skips_gb2", "src/lib.rt",
     "                linker: c.linker,\n                started: true,\n                done: true,\n            },\n            Some(c.text_len),\n        )\n    }\n}",
     "                linker: c.linker,\n                started: true,\n                done: true,\n            },\n            None,\n        )\n    }\n}",
     "grapheme_cursor_eof"),
    one_file("grapheme_cursor_from_no_align", "src/lib.rt",
     "    let at = next_scalar_boundary(bytes, offset);\n    if at == 0 {\n        grapheme_cursor_new(gb9c, bytes.len())",
     "    let at = offset;\n    if at == 0 {\n        grapheme_cursor_new(gb9c, bytes.len())",
     "grapheme_cursor_from"),
    ("collect_grapheme_drops_eof",
     (("src/lib.rt",
       "    let (_c_end, end_opt) = grapheme_cursor_eof(c);\n    if let Some(b) = end_opt {\n        out.push(b);\n    }\n    out",
       "    let (_c_end, end_opt) = grapheme_cursor_eof(c);\n    if let Some(b) = end_opt {\n        out.push(0);\n    }\n    out"),),
     "proofs/Answers.antt", "collect_grapheme_boundaries-returns-clause-ref_eq",
     "(b.out-is ∙ b.push-in-Some-3.ensures.value) ∙ ap (λ x. known.loop-i.out ++ [ x ]) hf"),
    one_file("witness_grapheme_cursor_ri_wrong", "proofs/GraphemeCursor.antt",
     "pub witness-collect-gb12-ri : collect_grapheme_ref false 12 [ 6, 6, 6 ] [ 4, 4, 4 ] ≡ [ 0, 8, 12 ]",
     "pub witness-collect-gb12-ri : collect_grapheme_ref false 12 [ 6, 6, 6 ] [ 4, 4, 4 ] ≡ [ 0, 4, 8, 12 ]",
     "witness-collect-gb12-ri"),
    ("collect_tail_emits_next_pos_both",
     (("src/lib.rt",
       "    let emitted = if joined { None } else { Some(c.pos) };",
       "    let emitted = if joined { None } else { Some(c.pos + scalar_len) };"),
      ("specs/Lib.antt",
       "      (pos ∷ collect_tail gb9c text_len (pos + l) v",
       "      ((pos + l) ∷ collect_tail gb9c text_len (pos + l) v")),
     "proofs/GraphemeCursor.antt", "witness-collect-crlf-ascii", None),
    ("spec_strictly_increasing_eq",
     (("specs/Lib.antt",
       "StrictlyIncreasing (a ∷ b ∷ rest) = (a < b) × StrictlyIncreasing (b ∷ rest)",
       "StrictlyIncreasing (a ∷ b ∷ rest) = (a ≡ b) × StrictlyIncreasing (b ∷ rest)"),),
     "proofs/GraphemeCursor.antt", "witness-non-increasing-refuted", None),
    ("spec_valid_utf8_requires_cont",
     (("specs/Lib.antt",
       "       ⊎ ((b : ℕ) × (get_elem? bs off ≡ Some b) × (continuation b ≡ false)))",
       "       ⊎ ((b : ℕ) × (get_elem? bs off ≡ Some b) × (continuation b ≡ true)))"),),
     "proofs/GraphemeCursor.antt", "witness-align-mid-emoji-valid", None),
    # Composed WordCursor and whole-text driver (proofs/WordCursor.antt):
    one_file("word_cursor_feed_no_progress", "src/lib.rt",
     "        pos: c.pos + scalar_len,\n        prev: prop,",
     "        pos: c.pos,\n        prev: prop,",
     "word_cursor_feed"),
    one_file("word_cursor_start_wrong_wb1", "src/lib.rt",
     "                odd_regional: next_odd,\n                started: true,\n                done: false,\n            },\n            0,",
     "                odd_regional: next_odd,\n                started: true,\n                done: false,\n            },\n            1,",
     "word_cursor_start_step"),
    one_file("word_cursor_eof_skips_wb2", "src/lib.rt",
     "                odd_regional: c.odd_regional,\n                started: true,\n                done: true,\n            },\n            Some(c.text_len),\n        )\n    }\n}",
     "                odd_regional: c.odd_regional,\n                started: true,\n                done: true,\n            },\n            None,\n        )\n    }\n}",
     "word_cursor_eof"),
    one_file("word_cursor_from_no_align", "src/lib.rt",
     "    let at = next_scalar_boundary(bytes, offset);\n    if at == 0 {\n        word_cursor_new(bytes.len())",
     "    let at = offset;\n    if at == 0 {\n        word_cursor_new(bytes.len())",
     "word_cursor_from"),
    one_file("word_cursor_needs_lookahead_drops_wb12", "src/lib.rt",
     "    match word_breaks_locally(c.prev, cur_val) {\n        Some(_) => false,\n        None => word_needs_lookahead(c.left, cur_val & 31),\n    }",
     "    match word_breaks_locally(c.prev, cur_val) {\n        Some(_) => false,\n        None => false,\n    }",
     "word_cursor_needs_lookahead"),
    ("collect_word_drops_eof",
     (("src/lib.rt",
       "    let (_c_end, end_opt) = word_cursor_eof(c);\n    if let Some(b) = end_opt {\n        out.push(b);\n    }\n    out",
       "    let (_c_end, end_opt) = word_cursor_eof(c);\n    if let Some(b) = end_opt {\n        out.push(0);\n    }\n    out"),),
     "proofs/Answers.antt", "collect_word_boundaries-returns-clause-ref_eq",
     "(b.out-is ∙ b.push-in-Some-3.ensures.value) ∙ ap (λ x. known.loop-i.out ++ [ x ]) end_eq"),
    one_file("witness_word_cursor_ri_wrong", "proofs/WordCursor.antt",
     "pub witness-word-collect-wb15-ri : collect_word_ref 14 [ 6, 4, 6, 6 ] [ 4, 2, 4, 4 ] ≡ [ 0, 10, 14 ]",
     "pub witness-word-collect-wb15-ri : collect_word_ref 14 [ 6, 4, 6, 6 ] [ 4, 2, 4, 4 ] ≡ [ 0, 6, 10, 14 ]",
     "witness-word-collect-wb15-ri"),
    ("collect_word_tail_emits_next_pos_both",
     (("src/lib.rt",
       "    let emitted = if boundary { Some(c.pos) } else { None };",
       "    let emitted = if boundary { Some(c.pos + scalar_len) } else { None };"),
      ("specs/Lib.antt",
       "      (pos ∷ collect_word_tail text_len (pos + l) (word_prop v)",
       "      ((pos + l) ∷ collect_word_tail text_len (pos + l) (word_prop v)")),
     "proofs/WordCursor.antt", "witness-word-collect-wb6-eof", None),
    ("spec_word_step_decl_wrong_left2",
     (("specs/Lib.antt",
       "    × (left2 ≡ second_last_or 30 (wb4_items pre))",
       "    × (left2 ≡ last_or 30 (wb4_items pre))"),),
     "proofs/WordCursor.antt", "word-step-breaks-decided", "word-state-left2-penult pre,"),
]
# For each rule proved against a declarative statement: its proof file, at least one false variant
# that changes the transition in both src/lib.rt and specs/Lib.antt, and one that edits only the
# declarative rule in specs/Lib.antt (false_variant_problems).
DECLARATIVE_PROOFS = ("proofs/Conjunct.antt", "proofs/Pictographic.antt", "proofs/Regional.antt",
                      "proofs/Grapheme.antt", "proofs/GraphemeCursor.antt", "proofs/Word.antt",
                      "proofs/WordCursor.antt",
                      "proofs/Lookup.antt", "proofs/Bounds.antt", "proofs/Normalize.antt")
# The exact error a closed witness's variant must get, at its defining clause, in place of grind's
# "the goal does not follow." (the checker computes the rule on the sequence and the claim does not
# fit), and the error `run-step` must get at its anchor when Extend also accepts None (the type the
# induction step builds no longer fits): keyed by (file under proved/, item).
REFUSAL_MESSAGES = {
    ("proofs/Conjunct.antt", "no-linker"):
        "expected type `false ≡ true`, but this has type `conjunct_joins (conjunct_run false (2 ∷ 1 ∷ [])) 2 ≡ true`",
    ("proofs/Pictographic.antt", "no-start-by-extend"):
        "expected type `is_pictographic 4 ≡ true`, but this has type `is_pictographic 4 ≡ is_pictographic 4`",
    ("proofs/Conjunct.antt", "run-step"):
        "computed as far as they go, the two types differ only where one has "
        "`(is_eq (compare v 3) || is_eq (compare v 0))` (expected) and the other has `is_eq (compare v 3)` (found)",
    ("proofs/Regional.antt", "no-even-pair"):
        "expected type `false ≡ true`, but this has type `regional_joins_run (6 ∷ []) 6 ≡ true`",
    ("proofs/Grapheme.antt", "witness-gb999-breaks"):
        "expected type `false ≡ true`, but this has type `grapheme_joins_run false (1 ∷ []) 2 ≡ true`",
    ("proofs/Grapheme.antt", "run-linker-false-eq"):
        "computed as far as they go, the two types differ only where one has "
        "`(is_eq (compare (x / 32 % 4) 1) || is_eq (compare (x / 32 % 4) 3) && false)` (expected) "
        "and the other has `false` (found)",
    ("proofs/Grapheme.antt", "grapheme-decided-cons"):
        "computed as far as they go, the two types differ only where one has `false` (expected) "
        "and the other has `true` (found)",
    ("proofs/Word.antt", "wb15-16-no-even-two"):
        "expected type `false ≡ true`, but this has type `word_ri_joins_run (6 ∷ 4 ∷ 5 ∷ []) 6 ≡ true`",
    ("proofs/Word.antt", "wb15-16-decided"):
        "computed as far as they go, the two types are `Path ℕ 0 6` (expected) and `Path ℕ (next % 32) 6` (found): "
        "expected type `◌≡◌ {A = ℕ} 0 6`, but this has type `word_prop next ≡ 6`",
    ("proofs/Lookup.antt", "witness-floor-hit-last"):
        "computed as far as they go, the two types are `Path ℕ 6 12` (expected) and `Path ℕ 6 6` (found): "
        "expected type `6 ≡ 2 * 6`, but this has type `◌≡◌ {A = ℕ} 6 6`",
    ("proofs/Lookup.antt", "floor-is-last-of-sorted"):
        "expected type `LexLeAt bytes (j * width) query → ⊥`, but this has type `LexLeAt bytes (j * width) query`",
    ("proofs/Normalize.antt", "d115-unblocked-of-can-try-cons"):
        "expected type `b ≤ b2`, but this has type `b2 ≤ b` — `omega` may prove what is wanted; `omega h` also reads a term `h`",
    ("proofs/GraphemeCursor.antt", "witness-collect-gb12-ri"):
        "computed as far as they go, the two types differ only where one has `4 ∷ 8 ∷ 12 ∷ []` (expected) and the other has `8 ∷ 12 ∷ []` (found)",
    ("proofs/GraphemeCursor.antt", "witness-collect-crlf-ascii"):
        "computed as far as they go, the two types differ only where one has `2` (expected) and the other has `3` (found)",
    ("proofs/GraphemeCursor.antt", "witness-non-increasing-refuted"):
        "`grind` found no proof of `⊥`; list a lemma or a constructor that proves it, or write the proof by hand; to give `grind` a list here, put the call in parentheses, `(grind …)`",
    ("proofs/GraphemeCursor.antt", "witness-align-mid-emoji-valid"):
        "expected type `continuation 97 ≡ true`, but this has type `continuation 97 ≡ continuation 97`",
    ("proofs/Answers.antt", "collect_grapheme_boundaries-returns-clause-ref_eq"):
        "as printed, the two types differ only where one has `0 ∷ [] ≡ ?1 this_target known b` (expected), right after `known.loop-i.out ++`",
    ("proofs/Answers.antt", "collect_word_boundaries-returns-clause-ref_eq"):
        "as printed, the two types differ only where one has `0 ∷ [] ≡ ?1 this_target known b` (expected), right after `known.loop-i.out ++`",
    ("proofs/WordCursor.antt", "witness-word-collect-wb15-ri"):
        "computed as far as they go, the two types differ only where one has `6 ∷ 10 ∷ 14 ∷ []` (expected) and the other has `10 ∷ 14 ∷ []` (found)",
    ("proofs/WordCursor.antt", "witness-word-collect-wb6-eof"):
        "computed as far as they go, the two types differ only where one has `1` (expected) and the other has `2` (found)",
    ("proofs/WordCursor.antt", "word-step-breaks-decided"):
        "as printed, the two types differ only where one has `last_or` (expected), right after `word_run_left2 30 30 30 pre ≡`, and the other has `second_last_or` (found)",
}
# Cross-module spec mutations whose edits also legitimately break independent closed witnesses or
# downstream theorems that depend on the mutated spec. For these, variant_refusal still demands
# the exact total error count AND the exact intended (message, file:line) refusal.
CASCADING_ERROR_COUNTS = {
    "regional_joins_ignores_odd_both": 2,
    "grapheme_run_linker_ignores_gb9c_both": 5,
    "collect_tail_emits_next_pos_both": 11,
    "collect_word_tail_emits_next_pos_both": 11,
    "spec_strictly_increasing_eq": 3,
    "spec_valid_utf8_requires_cont": 6,
}
ERROR_LINE = re.compile(r"^error: (.*)$")
LOCATION_LINE = re.compile(r"^\s*--> (\S+):(\d+):\d+$")


def item_line(path, text, item):
    """The line (1-based) where ITEM is defined in TEXT, the content of unicode/proved/PATH: for a
    .rt file the line of `fn ITEM(`, for a lemma file the line of its defining clause `ITEM ...`;
    None unless there is exactly one."""
    if path.endswith(".antt"):
        found = [n for n, line in enumerate(text.splitlines(), 1) if line.startswith(item + " ")]
    else:
        found = [n for n, line in enumerate(text.splitlines(), 1) if re.search(rf"\bfn {re.escape(item)}\(", line)]
    return found[0] if len(found) == 1 else None


def refusal_line(path, text, item, anchor=None):
    """The line (1-based) of TEXT, the content of unicode/proved/PATH, at which a refusal at ITEM
    must point: ITEM's defining line (item_line), or with ANCHOR the line of ANCHOR's only
    occurrence, which must lie inside ITEM's definition (after its defining line and before the
    next line that is not blank and not indented). None when that line is not found exactly so."""
    start = item_line(path, text, item)
    if start is None or anchor is None:
        return start
    lines = text.splitlines()
    found = [n for n, line in enumerate(lines, 1) if anchor in line]
    if len(found) != 1 or text.count(anchor) != 1:
        return None
    end = next((n for n, line in enumerate(lines, 1) if n > start and line.strip() and not line[0].isspace()),
               len(lines) + 1)
    return found[0] if start < found[0] < end else None


def expected_refusal(path, variant_text, item, anchor=None):
    """(the error the build must report, the location it must point at) for a false variant."""
    if (path, item) in REFUSAL_MESSAGES:
        message = REFUSAL_MESSAGES[(path, item)]
    elif path.endswith(".antt"):
        message = "the goal does not follow."
    else:
        message = f"`{item}` has goals that its tactic doesn't prove"
    return message, f"unicode/proved/{path}:{refusal_line(path, variant_text, item, anchor)}"


def variant_refusal(status, text, path, variant_text, item, anchor=None, expected_errors=1):
    """None when the bazel log TEXT (exit STATUS) refuses the false variant at the intended
    obligation: a non-zero exit, the theorem of PROOF_TARGET failing, exactly `expected_errors`
    error lines (default 1, with "found N error(s)"), and an error whose message is the expected
    one and whose location is the line where ITEM is defined in VARIANT_TEXT, the variant's content
    of unicode/proved/PATH (with ANCHOR, the anchor's line inside ITEM: refusal_line). Otherwise
    why it is not refused as required."""
    if status == 0:
        return "the build exited 0"
    if THEOREM_FAILED not in text:
        return f"no line {THEOREM_FAILED!r}"
    lines = text.splitlines()
    errors = [n for n, line in enumerate(lines) if ERROR_LINE.match(line)]
    found_marker = f"found {expected_errors} error" + ("s" if expected_errors != 1 else "")
    if len(errors) != expected_errors or found_marker not in lines:
        return f"{len(errors)} error lines, not exactly {expected_errors} (and \"{found_marker}\")"
    message, location = expected_refusal(path, variant_text, item, anchor)
    if item_line(path, variant_text, item) is None:
        return f"{item} is not defined exactly once in proved/{path}"
    if refusal_line(path, variant_text, item, anchor) is None:
        return f"the anchor {anchor!r} does not occur exactly once inside {item} in proved/{path}"
    if expected_errors == 1:
        error = ERROR_LINE.match(lines[errors[0]]).group(1)
        if not (error == message or (path.endswith(".antt") and error.endswith(message))):
            return f"the error is {error!r}, not {message!r}"
        where = LOCATION_LINE.match(lines[errors[0] + 1]) if errors[0] + 1 < len(lines) else None
        if where is None or f"{where.group(1)}:{where.group(2)}" != location:
            return f"the error is at {where.group(1) + ':' + where.group(2) if where else 'no location'}, not {location} ({item})"
        return None
    for idx in errors:
        error = ERROR_LINE.match(lines[idx]).group(1)
        where = LOCATION_LINE.match(lines[idx + 1]) if idx + 1 < len(lines) else None
        if where is not None and f"{where.group(1)}:{where.group(2)}" == location and (
                error == message or (path.endswith(".antt") and error.endswith(message))):
            return None
    return f"no error among {len(errors)} matched {message!r} at {location} ({item})"


def proof_requirements():
    return {
        "proof-build": [rf"^proof: the verified build of {re.escape(PROOF_TARGET)} exited 0"],
        "proof-verify": [rf"^\| `{re.escape(PROOF_TARGET)}` \| (?P<verdict>proved) \| (?P<axioms>none) \| "
                         r"(?P<unproved_modules>none) \|",
                         r"^(?P<crates_proved>\d+) of (?P<crates>\d+) crates proved",
                         r"^proof: VERIFY_STRICT=1 verify\.sh exited 0"],
        "proof-false-variants": [r"^proof: false variants: all (?P<refused>\d+) of (?P<variants>\d+) were refused at "
                                 r"the theorem",
                                 r"^proof: the restored tree built again \(exit 0\) and git status is unchanged"],
    }


REQUIREMENTS = {"smoke": smoke_requirements, "full": full_requirements, "proof": proof_requirements}


# ---------------------------------------------------------------------------------------------
# What each section's counts must reach. Each entry: (key, op, expected). KEY is a count of the
# section, "plants" (the planted-control table lines it printed) or a tuple of counts that are
# summed; OP is "==" or ">="; EXPECTED is a number or the name of another count of the section.
# Exact values are for the pinned fixtures and other inputs pinned by SHA-256 (they change only
# with a pin); floors are for what grows (planted controls, self-test cases, sampled strings).

ALL_SCALARS = 0x110000 - 0x800  # every code point but the surrogates
SECTION_PLANTS = ("ucd_generator", "version_diff", "ucd_tools", "version", "nfkc_cf_generator", "tiny", "bridge",
                  "alloc", "caseless", "identifier", "caseless_alloc", "identifier_alloc", "grapheme", "word")


def smoke_expectations():
    t15 = ["tests/data.sha256", "tests/data-extra.sha256", "tests/data-grapheme.sha256", "tests/data-word.sha256",
           "tests/data-nfkc-cf.sha256"]
    t18 = ["versions/18.0.0/tables.sha256", "versions/18.0.0/tables-grapheme.sha256", "versions/18.0.0/tables-word.sha256"]
    return {
        "smoke-generate-15.0.0": [("tables", "==", sum(len(read_pins(HERE / f)) for f in t15)),
                                  ("tables", "==", "pin_lines_ok")],
        "smoke-generate-18.0.0": [("tables", "==", sum(len(read_pins(HERE / f)) for f in t18)),
                                  ("tables", "==", "pin_lines_ok")],
        "smoke-demo": [("sample_lines", ">=", 9)],
    }


# What tests/grapheme_bridge.rs must reach on a grapheme crate of either version: every input of the
# ten grapheme copies (2 x 2 x 256 + 2 x 256 x 256), every (state, value) combination
# (128 x 4 x 2 x 2 x 128), at least its default number of texts, the ten grapheme bridge plants,
# and the ten grapheme linked-control plants.
GRAPHEME_TRANSITION_EXPECTATIONS = [("copy_comparisons", "==", 132096), ("extra_copy_comparisons", ">=", 67600),
                                    ("state_combinations", "==", 262144),
                                    ("bridge_texts", ">=", 200000), ("planted_grapheme_bridge", ">=", 10),
                                    ("planted_grapheme_linked_control", ">=", 10)]

WORD_TRANSITION_EXPECTATIONS = [("word_copy_comparisons", "==", 372676),
                                ("word_bridge_texts", ">=", 50000),
                                ("planted_word_bridge", ">=", 6),
                                ("planted_word_linked_control", ">=", 8)]


def full_expectations():
    return {
        "compare": [("scalars", "==", ALL_SCALARS), ("strings", ">=", 17375)],
        "ucd": [("folds", "==", ALL_SCALARS), ("digit_values", "==", ALL_SCALARS), ("part1", "==", 17029),
                ("invariant", "==", 1095035), ("triples", "==", 95370)],
        "bridge": [("comparisons", ">=", 120334727)],
        "linked": [("planted_lib_linked_control", ">=", 6)],
        "caseless": [("scalars", "==", ALL_SCALARS), ("strings", ">=", 20023), ("pairs", ">=", 87866)],
        "grapheme": [("scalars", "==", ALL_SCALARS), ("test_lines", "==", 602), ("boundaries", "==", 1716),
                     ("reference_lines", "==", "test_lines"), ("seeded_strings", ">=", 30000),
                     *GRAPHEME_TRANSITION_EXPECTATIONS,
                     (("planted_grapheme_bridge", "planted_grapheme_linked_control"), "==", "plants")],
        "word": [("scalars", "==", ALL_SCALARS), ("test_lines", "==", 1823), ("boundaries", "==", 6244),
                 ("sampled_strings", ">=", 30000), ("texts", ">=", 31864), ("fixture_examples", ">=", 6),
                 *WORD_TRANSITION_EXPECTATIONS,
                 (("planted_word_bridge", "planted_word_linked_control"), "==", "plants")],
        "identifier": [("refused_inputs", ">=", 5), ("normalization_lines", "==", 19074), ("scalars", "==", ALL_SCALARS),
                       ("strings", ">=", 113592)],
        "ucd-tools": [("tables", ">=", 10), ("source_files", ">=", 4), ("scalars", "==", ALL_SCALARS),
                      ("input_refusals", ">=", 35), ("mixed_version_refusals", ">=", 14),
                      ("model_lines_15", "==", 19074), ("model_lines_18", "==", 20171),
                      ("newly_assigned", "==", 23622), ("listing_bytes", "==", 1480445)],
        "planted": [("ucd_generator", ">=", 5), ("version_diff", ">=", 2), ("ucd_tools", ">=", 24), ("version", ">=", 1),
                    ("nfkc_cf_generator", ">=", 3), ("tiny", ">=", 15), ("bridge", ">=", 3), ("alloc", ">=", 1),
                    ("caseless", ">=", 12), ("identifier", ">=", 4), ("caseless_alloc", ">=", 1),
                    ("identifier_alloc", ">=", 3), ("grapheme", ">=", 15), ("word", ">=", 21),
                    ("plants", ">=", 110), (SECTION_PLANTS, "==", "plants")],
        "demo": [("sample_lines", ">=", 9)],
        "upgrade": [("property_runs", "==", 2026)],
        "upgrade-grapheme": [("scalars", "==", ALL_SCALARS), ("test_lines", "==", 853), ("boundaries", "==", 2400),
                             ("reference_lines", "==", "test_lines"), ("seeded_strings", ">=", 40000),
                             ("gb9c_lines", "==", 26), ("planted_gb9c", ">=", 12), *GRAPHEME_TRANSITION_EXPECTATIONS,
                             (("planted_gb9c", "planted_grapheme_bridge", "planted_grapheme_linked_control"), "==", "plants")],
        "upgrade-word": [("scalars", "==", ALL_SCALARS), ("test_lines", "==", 1944), ("boundaries", "==", 6588),
                         ("sampled_strings", ">=", 30000), ("fixture_examples", ">=", 6),
                         ("planted_word_profile", ">=", 8), ("planted_generator", ">=", 3),
                         *WORD_TRANSITION_EXPECTATIONS,
                         (("planted_word_profile", "planted_generator", "planted_word_bridge",
                           "planted_word_linked_control"), "==", "plants")],
        "upgrade-transforms": [("scalars", "==", ALL_SCALARS), ("folds", "==", ALL_SCALARS)],
        "upgrade-report": [("newly_assigned", "==", 23622)],
        # The listing is pinned, so these are the counts of the pinned fixture and both builds; every
        # count the section records is exact (tests/migration_fixed.py checks each printed line).
        "migration": [("keys", "==", 82), ("scalars", "==", 242), ("keys_with_newly_assigned", "==", 17),
                      ("nfc", "==", 4), ("nfd", "==", 4), ("nfkc", "==", 7), ("nfkd", "==", 7), ("casefold", "==", 2),
                      ("default_caseless_key", "==", 2), ("canonical_caseless_key", "==", 6),
                      ("compatibility_caseless_key", "==", 9), ("nfkc_then_casefold", "==", 9),
                      ("is_other", "==", 17), ("is_python_whitespace", "==", 0), ("decimal_digit_value", "==", 3),
                      ("grapheme_boundaries", "==", 12), ("grapheme_count", "==", 12), ("word_boundaries", "==", 20),
                      ("segment_count", "==", 20), ("word_count", "==", 11), ("separated_pairs", "==", 0),
                      ("newly_colliding_pairs", "==", 64), ("key_functions", "==", 9),
                      ("whole_changed_scalars_unchanged", "==", 87), ("pairs_changed_scalars_unchanged", "==", 20),
                      ("whole_unchanged_scalar_changed", "==", 7), ("segmentation_changed_properties_unchanged", "==", 0),
                      ("segmentation_unchanged_properties_changed", "==", 9), ("keys_changed", "==", 28),
                      ("fixed_cases", ">=", 6213), ("planted_migration", ">=", 16),
                      ("planted_migration", "==", "plants")],
        "selftest-fixed": [("cases", ">=", SELFTEST_FIXED_CASES)],
        "selftest-planted": [("planted_qualify", ">=", SELFTEST_QUALIFY_PLANTS), ("planted_qualify", "==", "plants")],
        "selftest-negative": [("cases", ">=", 9)],
        "selftest-bench": [("cases", ">=", 14)],
    }


def proof_expectations():
    return {
        "proof-verify": [("crates", ">=", 1), ("crates_proved", "==", "crates")],
        "proof-false-variants": [("variants", ">=", 10), ("variants", "==", len(FALSE_VARIANTS)),
                                 ("refused", "==", "variants")],
    }


# The self-test counts the full pass must reach (tests/qualify_fixed.py cases, tests/planted.py
# --qualify plants); raise them with the tests, never lower them.
SELFTEST_FIXED_CASES = 280
SELFTEST_QUALIFY_PLANTS = 43
EXPECTATIONS = {"smoke": smoke_expectations, "full": full_expectations, "proof": proof_expectations}


def shortfalls(counts, plants, entries):
    """The expectations ENTRIES the section's COUNTS (and its number of planted-control lines PLANTS)
    do not reach, as messages; a count that is absent never reaches its expectation."""
    values = dict(counts, plants=plants)

    def value(key):
        if isinstance(key, tuple):
            parts = [values.get(k) for k in key]
            return sum(parts) if all(isinstance(v, int) for v in parts) else None
        return values.get(key)

    problems = []
    for key, op, expected in entries:
        actual = value(key)
        target = value(expected) if isinstance(expected, str) else expected
        label = "+".join(key) if isinstance(key, tuple) else key
        wanted = f"{expected} ({target})" if isinstance(expected, str) else str(expected)
        if not isinstance(actual, int) or not isinstance(target, int):
            problems.append(f"count {label} is {actual}, expected {op} {wanted}")
        elif not (actual == target if op == "==" else actual >= target):
            problems.append(f"count {label} is {actual}, expected {op} {wanted}")
    return problems


# ---------------------------------------------------------------------------------------------
# Deriving what ran from a log


def split_sections(text):
    """([(section, [lines])], lines before the first section, whether the completion line came after
    the last section started)."""
    sections, before, complete = [], [], False
    for line in text.splitlines():
        if line.startswith(MARK):
            sections.append((line[len(MARK):].strip(), []))
            complete = False
        elif line.strip() == COMPLETE:
            complete = True
        elif sections:
            sections[-1][1].append(line)
        else:
            before.append(line)
    return sections, before, complete


def number(value):
    return int(value) if value.isdigit() else value


def derive(text, exit_code, requirements, expectations=None):
    """What a pass's log shows: (sections, plants, problems). A required section is "passed" only
    when it started, the run completed (exit 0 and the completion line), it reported nothing
    skipped, every result line it must print was printed and its counts reach every expectation
    of EXPECTATIONS (when given); else "missing", "failed", "skipped", "no-result" or "short"."""
    expectations = expectations or {}
    sections, before, complete = split_sections(text)
    problems, plants = [], []
    finished = exit_code == 0 and complete
    if exit_code != 0:
        problems.append(f"the pass exited {exit_code}")
    elif not complete:
        problems.append("the log does not end with the completion line")
    seen = {}
    for name, lines in sections:
        if name in seen:
            problems.append(f"section {name} started twice")
        seen[name] = lines
    for name in seen:
        if name not in requirements:
            problems.append(f"section {name} is not one this pass knows")
    for line in before:
        if SKIP_LINE.search(line) and not PLANT_LINE.match(line):
            problems.append(f"reported skipped: {line.strip()}")
    last = sections[-1][0] if sections else None
    records = []
    for name, patterns in requirements.items():
        record = {"name": name, "status": None, "counts": {}}
        records.append(record)
        if name not in seen:
            record["status"] = "missing"
            problems.append(f"section {name} never started")
            continue
        lines = seen[name]
        skips = [l.strip() for l in lines if SKIP_LINE.search(l) and not PLANT_LINE.match(l)]
        group = {"section": name, "caught": 0, "total": 0, "unchanged_passed": 0}
        for line in lines:
            plant = PLANT_LINE.match(line)
            if not plant:
                continue
            verdict = plant.group(3)
            if verdict in ("caught", "NOT CAUGHT"):
                group["total"] += 1
                group["caught"] += verdict == "caught"
            elif verdict == "passes":
                group["unchanged_passed"] += 1
            if verdict in ("NOT CAUGHT", "FAILS"):
                problems.append(f"section {name}: planted control {plant.group(1)} {verdict}")
        if group["total"]:
            plants.append(group)
        pins_ok = sum(1 for line in lines if re.match(r"^\S+: OK$", line))
        if pins_ok:
            record["counts"]["pin_lines_ok"] = pins_ok
        unmatched = []
        for pattern in patterns:
            found = next((m for m in (re.search(pattern, l) for l in lines) if m), None)
            if found is None:
                unmatched.append(pattern)
                continue
            for key, value in found.groupdict().items():
                if key in record["counts"] and record["counts"][key] != number(value):
                    key = f"{key}_{len([k for k in record['counts'] if k.startswith(key)])}"
                record["counts"][key] = number(value)
        short = shortfalls(record["counts"], group["total"], expectations.get(name, []))
        if not finished and name == last:
            record["status"] = "failed"
            problems.append(f"section {name} did not finish")
        elif skips:
            record["status"] = "skipped"
            problems.extend(f"section {name} reported skipped: {s}" for s in skips)
        elif unmatched:
            record["status"] = "no-result"
            problems.extend(f"section {name} printed no line matching {p!r}" for p in unmatched)
        elif short:
            record["status"] = "short"
            problems.extend(f"section {name}: {s}" for s in short)
        elif not finished:
            record["status"] = "unconfirmed"
        else:
            record["status"] = "passed"
    return records, plants, problems


# ---------------------------------------------------------------------------------------------
# Running


class Log:
    """One pass's log: every line is written to the file and echoed."""

    def __init__(self, path):
        self.path = path
        self.file = open(path, "x", encoding="utf-8")

    def say(self, text):
        for line in text.splitlines() or [""]:
            self.file.write(line + "\n")
            print(line, flush=True)
        self.file.flush()

    def section(self, name):
        self.say(MARK + name)

    def run(self, command, env=None, cwd=None, check=True):
        """Run COMMAND, logging its output; its exit status (raises Refusal when CHECK and non-zero)."""
        process = subprocess.Popen([str(c) for c in command], stdout=subprocess.PIPE, stderr=subprocess.STDOUT,
                                   env=env, cwd=cwd, text=True, errors="replace")
        last = ""
        try:
            for line in process.stdout:
                self.say(line.rstrip("\n"))
                last = line.strip() or last
            status = process.wait()
        except BaseException:
            # Interrupted: the child must not outlive this run.
            process.terminate()
            try:
                process.wait(timeout=30)
            except subprocess.TimeoutExpired:
                process.kill()
                process.wait()
            raise
        if check and status != 0:
            named = next((str(c) for c in command if str(c).endswith((".py", ".sh"))), str(command[0]))
            raise Refusal(f"{Path(named).name} exited {status}: {last}")
        return status

    def output(self, command, env=None):
        """The stripped standard output of COMMAND (its error output is logged)."""
        done = subprocess.run([str(c) for c in command], stdout=subprocess.PIPE, stderr=subprocess.PIPE,
                              env=env, text=True, timeout=600)
        if done.stderr.strip():
            self.say(done.stderr.rstrip("\n"))
        if done.returncode != 0:
            raise Refusal(f"{' '.join(str(c) for c in command[:2])} exited {done.returncode}")
        return done.stdout.strip()

    def close(self):
        self.file.close()


def compiler_paths():
    checkout = os.environ.get("RATTLE_CHECKOUT")
    compiler = os.environ.get("RATTLE") or (f"{checkout}/build/rattle" if checkout else None)
    library = os.environ.get("RATTLE_LIBRARY") or (f"{checkout}/library" if checkout else None)
    if not compiler or not library:
        raise Refusal("set RATTLE (or RATTLE_CHECKOUT) and RATTLE_CHECKOUT (or RATTLE_LIBRARY)")
    if not Path(compiler).is_file():
        raise Refusal(f"no Rattle compiler at {compiler}")
    return compiler, library


def std_crates(library):
    lib = library
    return ["--library-crates", "core,os,access,heap,global,alloc,std", f"core={lib}/core/src/lib.rt",
            f"os={lib}/os/src/lib.rt,core", f"access={lib}/access/src/lib.rt,core,os",
            f"heap={lib}/heap/src/lib.rt,core,access,os", f"global={lib}/global/src/lib.rt,core",
            f"alloc={lib}/alloc/src/lib.rt,core,global",
            f"std={lib}/std/src/lib.rt,core,access,alloc,global,heap,os"]


def build(log, compiler, library, name, output, crates, features=()):
    command = [compiler, "build", "--unproved", "--crate-name", name, "--output", output]
    for feature in features:
        command += ["--feature", feature]
    log.run(command + std_crates(library) + crates)


def check_pins(log, directory, pin_files):
    """sha256sum -c of each pin file in DIRECTORY; the number of tables matched."""
    for pin_file in pin_files:
        log.run(["sha256sum", "-c", HERE / pin_file], cwd=directory)
    return sum(len(read_pins(HERE / f)) for f in pin_files)


def independent(log, directory, files):
    for name in files:
        if re.search(r"(use|extern crate)\s+cascabel", (Path(directory) / name).read_text()):
            raise Refusal(f"{name} names a Cascabel crate")


def smoke(log, work, dirs):
    compiler, library = compiler_paths()
    py = [sys.executable, "-I"]
    g15, g18 = work / "smoke-15.0.0", work / "smoke-18.0.0"
    bounds = f"unicode_bounds={HERE}/proved/src/lib.rt,core,std"
    log.section("smoke-generate-15.0.0")
    log.run([sys.executable, HERE / "generate.py", g15])
    log.run(py + [HERE / "generate_grapheme.py", g15, dirs["15.0.0"]])
    log.run(py + [HERE / "generate_word.py", g15, dirs["15.0.0"]])
    log.run(py + [HERE / "generate_nfkc_casefold.py", g15, dirs["15.0.0"]])
    check_generated(g15, "15.0.0", ("lib.rs", "grapheme.rs", "word.rs"))
    log.say("generated 15.0.0: lib.rs, grapheme.rs, word.rs state UNICODE_VERSION 15.0.0 and rule profile uax29-r41")
    tables = check_pins(log, g15, ["tests/data.sha256", "tests/data-extra.sha256", "tests/data-grapheme.sha256",
                                   "tests/data-word.sha256", "tests/data-nfkc-cf.sha256"])
    independent(log, g15, ("lib.rs", "grapheme.rs", "word.rs"))
    log.say(f"pins 15.0.0: {tables} tables matched")
    log.section("smoke-generate-18.0.0")
    log.run(py + [HERE / "generate_ucd.py", "18.0.0", g18, dirs["18.0.0"], "--grapheme", "--word"])
    check_generated(g18, "18.0.0", ("lib.rs", "grapheme.rs", "word.rs"))
    log.say("generated 18.0.0: lib.rs, grapheme.rs, word.rs state UNICODE_VERSION 18.0.0 and rule profile uax29-r49")
    tables = check_pins(log, g18, ["versions/18.0.0/tables.sha256", "versions/18.0.0/tables-grapheme.sha256",
                                   "versions/18.0.0/tables-word.sha256"])
    independent(log, g18, ("lib.rs", "grapheme.rs", "word.rs"))
    log.say(f"pins 18.0.0: {tables} tables matched")
    for version, gen in (("15.0.0", g15), ("18.0.0", g18)):
        log.section(f"smoke-tiny-{version}")
        build(log, compiler, library, "unicode_check", gen / "unicode_check",
              [bounds, f"cascabel_unicode={gen}/lib.rs,core,std",
               f"unicode_check={HERE}/tests/main.rs,core,std,cascabel_unicode,unicode_bounds"])
        build(log, compiler, library, "grapheme_check", gen / "grapheme_check",
              [bounds, f"cascabel_unicode_grapheme={gen}/grapheme.rs,core,std",
               f"grapheme_check={HERE}/tests/grapheme.rs,core,std,cascabel_unicode_grapheme,unicode_bounds"])
        build(log, compiler, library, "word_check", gen / "word_check",
              [f"cascabel_unicode_word={gen}/word.rs,core,std", f"cascabel_unicode_grapheme={gen}/grapheme.rs,core,std",
               f"word_check={HERE}/tests/word.rs,core,std,cascabel_unicode_word,cascabel_unicode_grapheme"])
        reported = {}
        for binary in ("unicode_check", "grapheme_check", "word_check"):
            log.run([gen / binary, "--tiny"])
            reported[binary] = log.output([gen / binary, "--unicode-version"])
            if reported[binary] != version:
                raise Refusal(f"{binary} of the {version} build reports UNICODE_VERSION {reported[binary]}")
        profiles = {b: log.output([gen / b, "--profile"]) for b in ("grapheme_check", "word_check")}
        for binary, profile in profiles.items():
            if profile != PROFILES[version]:
                raise Refusal(f"{binary} of the {version} build reports rule profile {profile}, not {PROFILES[version]}")
        log.say(f"unicode_check {version}: --tiny passed, UNICODE_VERSION {reported['unicode_check']}")
        log.say(f"grapheme_check {version}: --tiny passed, UNICODE_VERSION {reported['grapheme_check']}, "
                f"profile {profiles['grapheme_check']}")
        log.say(f"word_check {version}: --tiny passed, UNICODE_VERSION {reported['word_check']}, "
                f"profile {profiles['word_check']}")
        if version == DEFAULT_VERSION:
            build(log, compiler, library, "caseless_check", gen / "caseless_check",
                  [f"cascabel_unicode={gen}/lib.rs,core,std",
                   f"caseless_check={HERE}/tests/caseless.rs,core,std,cascabel_unicode"])
            log.run([gen / "caseless_check", "--tiny"])
            log.say(f"caseless_check {version}: --tiny passed")
            build(log, compiler, library, "caseless_check", gen / "caseless_check_identifier",
                  [f"cascabel_unicode={gen}/lib.rs,core,std",
                   f"caseless_check={HERE}/tests/caseless.rs,core,std,cascabel_unicode"],
                  features=("cascabel_unicode/nfkc_casefold", "caseless_check/nfkc_casefold"))
            log.run([gen / "caseless_check_identifier", "--tiny"])
            log.say(f"caseless_check {version} (nfkc_casefold): --tiny passed")
    log.section("smoke-demo")
    log.run(["bash", HERE / "demo" / "build.sh", g15])
    log.say(COMPLETE)


def selftests(log, work, env):
    py = [sys.executable, "-I"]
    log.section("selftest-fixed")
    log.run(py + [HERE / "tests" / "qualify_fixed.py", HERE], env=env)
    log.section("selftest-planted")
    log.run(py + [HERE / "tests" / "planted.py", "--qualify", work / "planted-qualify"], env=env)
    log.section("selftest-negative")
    log.run(py + [HERE / "tests" / "qualify_negative.py", HERE, work / "negative"], env=env)
    log.section("selftest-bench")
    log.run(py + [HERE / "tests" / "bench_refusal.py", HERE, work / "bench-refusal"], env=env)


def full(log, work, dirs):
    env = dict(os.environ, UNICODE_CHECK_STRICT="1", CASCABEL_SCRATCH=str(work / "full-scratch"),
               UNICODE_UCD_DIR=str(dirs["15.0.0"]), UNICODE_UPGRADE_UCD_DIR=str(dirs["18.0.0"]),
               PYTHONDONTWRITEBYTECODE="1")
    (work / "full-scratch").mkdir()
    status = log.run(["bash", HERE / "check-with-rattle.sh"], env=env, check=False)
    if status != 0:
        return status
    # The completion line check-with-rattle.sh printed counts only for its own sections: a section
    # started after it (the self-tests) needs the completion line written after them.
    selftests(log, work, env)
    log.say(COMPLETE)
    return 0


def proof_preconditions():
    missing = [v for v in ("BAZEL", "BAZEL_OUTPUT_BASE", "BAZEL_REPOSITORY_CACHE", "RATTLE_CHECKOUT")
               if not os.environ.get(v)]
    if missing:
        raise Refusal(f"the proof pass needs {', '.join(missing)} (an existing Bazel output base and repository "
                      f"cache; it never creates another)")
    if not (REPO / "MODULE.bazel").is_file():
        raise Refusal(f"no MODULE.bazel in {REPO}: the proof pass runs from the repository root")
    if not Path(os.environ["BAZEL_OUTPUT_BASE"]).is_dir():
        raise Refusal(f"BAZEL_OUTPUT_BASE {os.environ['BAZEL_OUTPUT_BASE']} does not exist (it is never created here)")
    pinned = rattle_pin()
    actual = rattle_commit()
    if pinned != actual:
        raise Refusal(f"RATTLE_CHECKOUT is at {actual}, but MODULE.bazel pins {pinned} (docs/building.md)")
    problems = bazel_rc_problems(REPO) + false_variant_problems(HERE / "proved")
    if problems:
        raise Refusal("the proof pass cannot run:\n  " + "\n  ".join(problems))


def bazel_rc_problems(repo):
    """The committed .bazelrc must be the only configuration: .bazelrc try-imports the git-ignored
    .bazelrc.user, which git status does not show and which could, for example, ask for
    --output_groups=code and so skip the theorem. (The system and home rc files are not read:
    BAZEL_STARTUP.)"""
    user = Path(repo) / ".bazelrc.user"
    if user.exists() or user.is_symlink():
        return [f"{user} exists: the proof pass runs only with the committed .bazelrc (move it away first; "
                f"it is git-ignored, so git status does not show it)"]
    return []


def variant_texts(proved, edits):
    """{file under proved/: (its text, its text with the false variant)} for every file EDITS
    changes; each text an edit replaces must occur exactly once when it is applied (else a problem)."""
    texts, problems = {}, []
    for path, old, new in edits:
        text, variant = texts.get(path) or ((Path(proved) / path).read_text(),) * 2
        if variant.count(old) != 1:
            problems.append(f"its text does not occur exactly once in proved/{path}: {old!r}")
        texts[path] = (text, variant.replace(old, new, 1))
    return texts, problems


def false_variant_problems(proved, variants=None):
    """Each false variant's texts must each occur exactly once, and the item at which it must be
    refused must be found exactly once (with its anchor, if any, inside it) both before and after it
    is applied. For each rule of DECLARATIVE_PROOFS there must be a variant refused in its proof file
    that edits src/lib.rt and specs/Lib.antt together, and one that edits only specs/Lib.antt."""
    variants = FALSE_VARIANTS if variants is None else variants
    problems = []
    for name, edits, path, item, anchor in variants:
        texts, found = variant_texts(proved, edits)
        problems += [f"false variant {name}: {problem}" for problem in found]
        if found:
            continue
        text = texts[path][0] if path in texts else (Path(proved) / path).read_text()
        variant = texts[path][1] if path in texts else text
        for label, content in (("the tree", text), ("the variant", variant)):
            if refusal_line(path, content, item, anchor) is None:
                problems.append(f"false variant {name}: {item} is not defined exactly once in {label} (proved/{path})"
                                + (f", or its anchor {anchor!r} is not once inside it" if anchor else ""))
    for proof_file in DECLARATIVE_PROOFS:
        files = [{p for p, _, _ in edits} for _, edits, path, _, _ in variants if path == proof_file]
        if {"src/lib.rt", "specs/Lib.antt"} not in files:
            problems.append(f"no false variant refused in proved/{proof_file} changes the transition in both "
                            f"src/lib.rt and specs/Lib.antt")
        if {"specs/Lib.antt"} not in files:
            problems.append(f"no false variant refused in proved/{proof_file} edits only specs/Lib.antt "
                            f"(the declarative rule)")
    return problems


def bazel_startup():
    return [os.environ["BAZEL"], *BAZEL_STARTUP, f"--output_base={os.environ['BAZEL_OUTPUT_BASE']}"]


def bazel_command(*args):
    return [*bazel_startup(), args[0], "--lockfile_mode=off",
            f"--repository_cache={os.environ['BAZEL_REPOSITORY_CACHE']}", *args[1:]]


def bazel_rc_record(repo):
    """What configured Bazel: the startup options and the SHA-256 of the committed .bazelrc."""
    rc = Path(repo) / ".bazelrc"
    return {"startup_options": list(BAZEL_STARTUP), "bazelrc_sha256": sha256_file(rc) if rc.is_file() else None,
            "bazelrc_user_present": (Path(repo) / ".bazelrc.user").exists()}


def proof(log, out, record=None):
    override = f"--override_module=rattle={os.environ['RATTLE_CHECKOUT']}"
    record = record or restore_record_path()
    status_before = git_status()
    try:
        log.section("proof-build")
        start = time.monotonic()
        log.run(bazel_command("build", override, "--jobs=4", PROOF_TARGET), cwd=REPO)
        log.say(f"proof: the verified build of {PROOF_TARGET} exited 0 in {time.monotonic() - start:.0f} s")
        log.section("proof-verify")
        wrapper = out / "bazel-wrap"
        wrapper.write_text("#!/usr/bin/env bash\nexec " + " ".join(f"'{a}'" for a in bazel_startup()) +
            f" \"$1\" --lockfile_mode=off '--repository_cache={os.environ['BAZEL_REPOSITORY_CACHE']}' \"${{@:2}}\"\n")
        wrapper.chmod(0o755)
        env = dict(os.environ, BAZEL=str(wrapper), LOGS=str(out / "verify-logs"), VERIFY_STRICT="1")
        log.run(["./verify.sh", PROOF_TARGET], env=env, cwd=REPO)
        log.say("proof: VERIFY_STRICT=1 verify.sh exited 0")
        log.section("proof-false-variants")
        refused = 0
        for name, edits, path, item, anchor in FALSE_VARIANTS:
            texts, _ = variant_texts(HERE / "proved", edits)
            variant_text = texts[path][1] if path in texts else (HERE / "proved" / path).read_text()
            variant_log = out / f"proof-false-{name}.log"
            with variant_applied([(HERE / "proved" / f, old, new) for f, old, new in edits], record, REPO):
                with open(variant_log, "x") as f:
                    status = subprocess.run(bazel_command("build", override, "--jobs=4", PROOF_TARGET), cwd=REPO,
                                            stdout=f, stderr=subprocess.STDOUT).returncode
            text = variant_log.read_text(errors="replace")
            reason = variant_refusal(status, text, path, variant_text, item, anchor,
                                     expected_errors=CASCADING_ERROR_COUNTS.get(name, 1))
            refused += reason is None
            message, location = expected_refusal(path, variant_text, item, anchor)
            edited = ", ".join(dict.fromkeys(f"proved/{f}" for f, _, _ in edits))
            log.say(f"proof: false variant {name} ({edited}): exit {status}, "
                    + (f"refused at the theorem: {message} at {location} ({item})" if reason is None else
                       f"NOT REFUSED as required: {reason}"))
        log.say(f"proof: false variants: {'all ' if refused == len(FALSE_VARIANTS) else ''}{refused} of "
                f"{len(FALSE_VARIANTS)} were refused at the theorem")
        log.run(bazel_command("build", override, "--jobs=4", PROOF_TARGET), cwd=REPO)
        if git_status() != status_before:
            raise Refusal("git status changed during the proof pass")
        log.say("proof: the restored tree built again (exit 0) and git status is unchanged")
        if refused != len(FALSE_VARIANTS):
            raise Refusal(f"{len(FALSE_VARIANTS) - refused} false variant(s) were not refused")
        log.say(COMPLETE)
    finally:
        subprocess.run([*bazel_startup(), "shutdown"], cwd=REPO, stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL)


# ---------------------------------------------------------------------------------------------
# The tree, the tools and the manifest


def git(*args):
    done = subprocess.run(["git", "-C", str(REPO), *args], stdout=subprocess.PIPE, stderr=subprocess.DEVNULL, text=True)
    return done.stdout.rstrip("\n") if done.returncode == 0 else None


def git_status():
    return git("status", "--porcelain")


def tree_state():
    return {"commit": git("rev-parse", "HEAD"), "status": git_status()}


def tree_changes(start, now):
    """How the tree NOW differs from what the run recorded at its START (HEAD, git status)."""
    changes = []
    if now["commit"] != start["commit"]:
        changes.append(f"HEAD moved from {start['commit']} to {now['commit']} during the run: the manifest would "
                       f"name a commit that was not the one tested")
    if now["status"] != start["status"]:
        changes.append(f"git status --porcelain changed during the run (from {start['status']!r} to {now['status']!r})")
    return changes


def rattle_pin():
    module = REPO / "MODULE.bazel"
    found = re.search(r'commit = "([0-9a-f]{40})"', module.read_text()) if module.is_file() else None
    return found.group(1) if found else None


def rattle_commit():
    checkout = os.environ.get("RATTLE_CHECKOUT")
    if not checkout:
        return None
    done = subprocess.run(["git", "-C", checkout, "rev-parse", "HEAD"], stdout=subprocess.PIPE,
                          stderr=subprocess.DEVNULL, text=True)
    return done.stdout.strip() or None


def first_line(command):
    try:
        done = subprocess.run(command, stdout=subprocess.PIPE, stderr=subprocess.STDOUT, text=True, timeout=120)
    except (OSError, subprocess.TimeoutExpired):
        return None
    return done.stdout.strip().splitlines()[0] if done.stdout.strip() else None


def sha256_file(path):
    digest = hashlib.sha256()
    with open(path, "rb") as f:
        for block in iter(lambda: f.read(1 << 20), b""):
            digest.update(block)
    return digest.hexdigest()


def tools(passes):
    import unicodedata
    record = {"python": platform.python_version(), "python_unicodedata": unicodedata.unidata_version,
              "platform": platform.platform(), "git": first_line(["git", "--version"]),
              "bash": first_line(["bash", "--version"]), "sha256sum": first_line(["sha256sum", "--version"]),
              "rattle_commit": rattle_commit(), "rattle_pinned_in_module_bazel": rattle_pin()}
    try:
        compiler, _ = compiler_paths()
        record["rattle_compiler_sha256"] = sha256_file(compiler)
    except Refusal:
        record["rattle_compiler_sha256"] = None
    if "proof" in passes and os.environ.get("BAZEL"):
        record["bazel"] = first_line([os.environ["BAZEL"], "--version"])
        record["bazel_rc"] = bazel_rc_record(REPO)
    return record


def versions_built(results):
    """{version: what the run itself reported for it}, from the counts of the sections that ran."""
    built = {}

    def put(version, key, value):
        entry = built.setdefault(version, {"default": version == DEFAULT_VERSION})
        if key in entry and entry[key] != value:
            entry.setdefault("disagreements", []).append(f"{key}: {entry[key]} vs {value}")
        else:
            entry[key] = value

    for pass_result in results.values():
        for section in pass_result.get("sections", []):
            counts, name = section["counts"], section["name"]
            if section["status"] != "passed":
                continue
            if name.startswith("smoke-tiny-"):
                version = name[len("smoke-tiny-"):]
                put(version, "library_reports", counts.get("unicode_check"))
                put(version, "grapheme_rule_profile", counts.get("grapheme_profile"))
                put(version, "word_rule_profile", counts.get("word_profile"))
            elif name == "build":
                put("15.0.0", "library_reports", counts.get("unicode_version"))
            elif name == "upgrade-transforms":
                put("18.0.0", "library_reports", counts.get("unicode_version"))
            elif name in ("grapheme", "upgrade-grapheme"):
                put(counts.get("version"), "grapheme_rule_profile", counts.get("profile"))
            elif name in ("word", "upgrade-word"):
                put(counts.get("version"), "word_rule_profile", counts.get("profile"))
    return built


def conclude(record, pass_name, passed):
    """Whether the run passed, after the checks across passes: the versions and profiles the run
    reported must agree, and every pass but proof (which builds no Unicode data) must have built
    both versions. Adds each problem to RECORD."""
    if any("disagreements" in v for v in record["unicode_versions"].values()):
        record["problems"].append("the run reported disagreeing versions or profiles")
        passed = False
    if passed and pass_name != "proof" and set(record["unicode_versions"]) != set(VERSIONS):
        record["problems"].append(f"versions built: {sorted(record['unicode_versions'])}, required {sorted(VERSIONS)}")
        passed = False
    return passed


def write_result(out, record, passed):
    """manifest.json (and its SHA-256) for a passed run; failed.json otherwise, never manifest.json."""
    record["result"] = "passed" if passed else "failed"
    text = json.dumps(record, indent=1, sort_keys=True) + "\n"
    if not passed:
        (out / "failed.json").write_text(text)
        return out / "failed.json", None
    manifest = out / "manifest.json"
    with open(manifest, "x") as f:
        f.write(text)
    digest = hashlib.sha256(text.encode()).hexdigest()
    (out / "manifest.json.sha256").write_text(f"{digest}  manifest.json\n")
    return manifest, digest


def restore_main():
    record = restore_record_path()
    if not record.exists():
        print(f"qualify: no restore record ({record}); nothing to restore")
        return 0
    try:
        print(f"qualify: {repair_variant(record, REPO)}")
    except Refusal as refusal:
        print(f"qualify: {refusal}", file=sys.stderr)
        return 1
    return 0


def main(argv):
    import argparse
    parser = argparse.ArgumentParser(prog="qualify.py", description="Qualification of unicode/ (see the module doc).")
    parser.add_argument("pass_name", choices=PASSES + ("restore",), metavar="PASS", help=" | ".join(PASSES + ("restore",)))
    parser.add_argument("--out", help="the run directory; must not exist")
    parser.add_argument("--keep", action="store_true", help="keep the bulky build output")
    options = parser.parse_args(argv)
    pass_name, out_arg, keep = options.pass_name, options.out, options.keep
    if pass_name == "restore":
        return restore_main()
    install_signal_handlers()
    passes = ["smoke", "full", "proof"] if pass_name == "strict" else [pass_name]
    scratch = os.environ.get("CASCABEL_SCRATCH")
    if not scratch:
        print("qualify: set CASCABEL_SCRATCH to a disk-backed directory", file=sys.stderr)
        return 2
    stamp = datetime.datetime.now(datetime.timezone.utc).strftime("%Y%m%dT%H%M%SZ")
    out = Path(out_arg) if out_arg else Path(scratch) / "qualify" / f"{pass_name}-{stamp}-{os.getpid()}"
    if out.exists():
        print(f"qualify: {out} exists; every run writes a new directory and never replaces one", file=sys.stderr)
        return 2
    out.mkdir(parents=True)
    out = out.resolve()
    work = Path(scratch).resolve() / f"qualify-work-{stamp}-{os.getpid()}"
    started = time.time()
    record = {"format": FORMAT, "pass": pass_name, "passes_required": passes,
              "started_utc": stamp, "tree": tree_state(), "inputs": [], "passes": {}, "problems": []}
    record["tree"]["clean"] = record["tree"]["status"] == ""
    print(f"qualify: {pass_name} into {out}", flush=True)
    passed = False
    interrupted = None
    try:
        # Preconditions and inputs, all before anything runs.
        refuse_if_restore_record(restore_record_path())
        dirs = {}
        if any(p in passes for p in ("smoke", "full")):
            selections = [(v, var, os.environ.get(var)) for v, var in VERSIONS.items()]
            record["inputs"] = check_inputs(selections)
            dirs = {v: Path(os.environ[var]).resolve() for v, var in VERSIONS.items()}
            print(f"qualify: {len(record['inputs'])} pinned inputs verified before anything ran", flush=True)
        if any(p in passes for p in ("smoke", "full")):
            compiler_paths()
        if "proof" in passes:
            proof_preconditions()
        if pass_name == "strict" and record["tree"]["status"] != "":
            raise Refusal("the strict check runs on a clean tree only (commit or stash first): git status --porcelain "
                          f"lists:\n{record['tree']['status']}")
        if pass_name == "strict" and record["tree"]["commit"] is None:
            raise Refusal(f"{REPO} is not a git checkout: the strict check records the commit it qualified")
        work.mkdir(parents=True)
        for name in passes:
            log = Log(out / f"{name}.log")
            begun = time.monotonic()
            status = 0
            try:
                if name == "smoke":
                    smoke(log, work, dirs)
                elif name == "full":
                    status = full(log, work, dirs)
                else:
                    proof(log, out)
            except Refusal as refusal:
                log.say(f"qualify: {refusal}")
                record["problems"].append(f"{name}: {refusal}")
                status = 1
            finally:
                log.close()
            text = (out / f"{name}.log").read_text(errors="replace")
            sections, plants, problems = derive(text, status, REQUIREMENTS[name](), EXPECTATIONS[name]())
            # The tree must still be the one recorded at the start.
            at_end = tree_state()
            problems += tree_changes(record["tree"], at_end)
            record["passes"][name] = {
                "status": "passed" if not problems else "failed", "seconds": round(time.monotonic() - begun),
                "log": f"{name}.log", "log_sha256": hashlib.sha256(text.encode()).hexdigest(),
                "tree_at_end": at_end, "sections": sections, "planted": plants}
            record["problems"] += [f"{name}: {p}" for p in problems]
            if problems:
                break
        passed = not record["problems"] and all(record["passes"].get(p, {}).get("status") == "passed" for p in passes)
    except Refusal as refusal:
        record["problems"].append(str(refusal))
        print(f"qualify: {refusal}", file=sys.stderr, flush=True)
    except Interrupted as stop:
        interrupted = stop.signum
        record["problems"].append(f"{stop}: the run stopped; any false variant was restored")
        print(f"qualify: {stop}", file=sys.stderr, flush=True)
    finally:
        if work.exists() and not keep:
            shutil.rmtree(work, ignore_errors=True)
    planted = [g for p in record["passes"].values() for g in p["planted"]]
    record["planted"] = {"groups": planted, "caught": sum(g["caught"] for g in planted),
                         "total": sum(g["total"] for g in planted)}
    record["unicode_versions"] = versions_built(record["passes"])
    passed = conclude(record, pass_name, passed and interrupted is None)
    record["tools"] = tools(passes)
    record["seconds"] = round(time.time() - started)
    path, digest = write_result(out, record, passed)
    if passed:
        print(f"qualify: {pass_name} passed; {path} sha256 {digest}")
        return 0
    print(f"qualify: {pass_name} FAILED; no manifest.json written; reasons in {path}:", file=sys.stderr)
    for problem in record["problems"]:
        print(f"  {problem}", file=sys.stderr)
    return 128 + interrupted if interrupted else 1


if __name__ == "__main__":
    sys.exit(main(sys.argv[1:]))
