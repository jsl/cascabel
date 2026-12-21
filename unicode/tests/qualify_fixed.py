"""Small fixed tests of the qualification itself (qualify.py and the strict mode of check-with-rattle.sh).

Usage: python3 -I tests/qualify_fixed.py UNICODE_DIR

UNICODE_DIR is a unicode/ folder (this one, or a planted copy from tests/planted.py --qualify):
its qualify.py is loaded by path and its check-with-rattle.sh is run. Everything is built in a new
directory under $CASCABEL_SCRATCH; no Rattle build runs. The cases:

- inputs: check_inputs on constructed pin files: complete inputs pass and are recorded with their
  digests; an unset variable, a missing file, a file whose header names another version, an
  emoji-data.txt of another emoji version and a file with altered bytes are each refused, naming
  the file;
- generated: check_generated accepts a crate stating the selected version and profile and refuses
  one stating another version or another rule profile;
- derive: on constructed logs, a section passes only when it started, the run completed, it
  reported nothing skipped and printed every required result line; a missing section, a skipped
  one (also "skipping"), one without a result, a run without its completion line (or with the
  completion line before a later section), a non-zero exit, an unknown section and a planted
  control NOT CAUGHT each fail the pass, and planted controls are counted;
- expectations: a count below its floor, unequal to its exact value or to another count, absent,
  a planted-control table with fewer lines than expected and a sum of plant counts unequal to the
  table each make the section "short"; every expectation of qualify.py names a section and counts
  that section can print;
- plant descriptions: no planted bug of tests/planted.py has a description whose continuation
  lines (printed on lines of their own) say "skip", which the full pass would read as a skipped
  step;
- result: a failed run writes failed.json and no manifest.json; a passed run writes manifest.json
  and a manifest.json.sha256 that matches it; a passed proof-only run has no problems, and a
  smoke run that built one version fails;
- refusal: variant_refusal on constructed bazel logs accepts only a non-zero exit with the theorem
  line and exactly one error, with the expected message, at the line defining the item the variant
  breaks (with an anchor, at the anchor's line inside that item); an exit 0, a log without the
  theorem line, a refusal at another function or lemma (also one whose nested text says "the goal
  does not follow"), two errors, and with an anchor another line of the item, the item's defining
  line or an anchor outside it are each NOT REFUSED; the false variants of qualify.py apply to
  proved/ and name items defined there exactly once; without the variants that change the
  transition in src/lib.rt and specs/Lib.antt together, or those that change only specs/Lib.antt,
  false_variant_problems reports each proof of a declarative rule;
- restore: a false variant is restored when its block ends normally, by an exception, and when the
  process gets SIGTERM or SIGHUP (exit 128 plus the signal); after SIGKILL the restore record
  remains and repair_variant puts the original back; a record that already exists is refused, a
  file changed since is refused, and every pass refuses to start while a record exists; a variant
  of two files (and of two edits in one file) holds in both inside the block and is restored in
  both after it, also after an exception; a variant that leaves one of its files unchanged is
  refused before anything is written; repair_variant puts back both files, or only the one still
  holding its variant, and when one file changed since it refuses without writing either;
- tree: a moved HEAD and a changed git status are each reported;
- bazel: a .bazelrc.user (also a dangling link) is refused by the proof pass;
- check-with-rattle.sh: with UNICODE_CHECK_STRICT=1 an unset or incomplete fixture directory
  stops it with exit 3 before any section starts; with UNICODE_UCD_DIR and
  UNICODE_UPGRADE_UCD_DIR set (the real files), also a missing source and fixture file, and a
  source and a fixture file with altered bytes; UNICODE_CHECK_STRICT=0 stops it with exit 2; and
  in both modes a restore record of qualify.py stops it with exit 3 (in a git checkout and not).
"""

import hashlib
import importlib.util
import json
import os
from pathlib import Path
import re
import shutil
import signal
import subprocess
import sys
import tempfile

sys.dont_write_bytecode = True


def load(unicode_dir):
    spec = importlib.util.spec_from_file_location("qualify_under_test", unicode_dir / "qualify.py")
    module = importlib.util.module_from_spec(spec)
    spec.loader.exec_module(module)
    return module


class Cases:
    def __init__(self):
        self.count = 0

    def ok(self, condition, message):
        self.count += 1
        if not condition:
            raise SystemExit(f"qualify_fixed: FAILED: {message}")

    def refused(self, q, call, needle, message):
        try:
            call()
        except q.Refusal as refusal:
            self.ok(needle in str(refusal), f"{message}: the refusal does not say {needle!r}: {refusal}")
            return
        self.ok(False, f"{message}: not refused")


def write_pins(root, version, files):
    """versions/VERSION/{sources,fixtures}.sha256 under ROOT for FILES {name: (kind, bytes)}."""
    (root / version).mkdir(parents=True)
    for kind in ("sources", "fixtures"):
        lines = [f"{hashlib.sha256(data).hexdigest()}  {name}" for name, (k, data) in files.items() if k == kind]
        (root / version / f"{kind}.sha256").write_text("\n".join(lines) + "\n")


def inputs(q, t, work):
    files = {"Alpha.txt": ("sources", b"# Alpha-9.0.0.txt\n0041;A\n"),
             "emoji-data.txt": ("sources", b"# emoji-data.txt\n# Used with Emoji Version 9.0 and later\n"),
             "Plain.txt": ("sources", b"0041;no header\n"),
             "AlphaTest.txt": ("fixtures", b"# AlphaTest-9.0.0.txt\n\xc3\xb7 0041 \xc3\xb7\n")}
    pins = work / "pins"
    write_pins(pins, "9.0.0", files)

    def directory(name, changes=None, drop=()):
        d = work / name
        d.mkdir()
        for file, (_, data) in files.items():
            if file not in drop:
                (d / file).write_bytes((changes or {}).get(file, data))
        return d

    good = directory("good")
    records = q.check_inputs([("9.0.0", "VAR", str(good))], pins)
    t.ok(len(records) == 4, f"complete inputs: {len(records)} records, not 4")
    t.ok(all(r["sha256"] == hashlib.sha256(files[r["file"]][1]).hexdigest() for r in records),
         "complete inputs: a recorded digest is not the file's")
    t.ok({r["stated_version"] for r in records} == {"9.0.0", "9.0", None}, "complete inputs: stated versions")
    t.refused(q, lambda: q.check_inputs([("9.0.0", "VAR", None)], pins), "VAR is not set", "unset variable")
    missing = directory("missing", drop=("AlphaTest.txt",))
    t.refused(q, lambda: q.check_inputs([("9.0.0", "VAR", str(missing))], pins), "lacks AlphaTest.txt", "missing file")
    wrong = directory("wrong", {"Alpha.txt": b"# Alpha-8.0.0.txt\n0041;A\n"})
    t.refused(q, lambda: q.check_inputs([("9.0.0", "VAR", str(wrong))], pins),
              "VAR/Alpha.txt is the file of Unicode 8.0.0, but VAR is selected as Unicode 9.0.0", "wrong version")
    emoji = directory("emoji", {"emoji-data.txt": b"# emoji-data.txt\n# Used with Emoji Version 8.0 and later\n"})
    t.refused(q, lambda: q.check_inputs([("9.0.0", "VAR", str(emoji))], pins),
              "VAR/emoji-data.txt is the file of Unicode 8.0", "wrong emoji version")
    altered = directory("altered", {"Alpha.txt": b"# Alpha-9.0.0.txt\n0041;B\n"})
    t.refused(q, lambda: q.check_inputs([("9.0.0", "VAR", str(altered))], pins),
              "VAR/Alpha.txt does not match its SHA-256", "altered bytes")
    plain = directory("plain", {"Plain.txt": b"0041;altered\n"})
    t.refused(q, lambda: q.check_inputs([("9.0.0", "VAR", str(plain))], pins),
              "VAR/Plain.txt does not match its SHA-256", "altered file without a header")
    t.refused(q, lambda: q.check_inputs([("9.0.0", "A", str(good)), ("9.0.0", "B", str(missing))], pins),
              "B (", "the second selection")


def generated(q, t, work):
    def crate(name, files):
        d = work / name
        d.mkdir()
        for file, text in files.items():
            (d / file).write_text(text)
        return d

    lib = 'pub const UNICODE_VERSION: &str = "{}";\n'
    good = crate("gen-good", {"lib.rs": lib.format("18.0.0"),
                              "grapheme.rs": lib.format("18.0.0") + 'pub const GRAPHEME_RULE_PROFILE: &str = "uax29-r49";\n'})
    t.ok(q.check_generated(good, "18.0.0", ("lib.rs", "grapheme.rs")) == {"lib.rs": "18.0.0", "grapheme.rs": "18.0.0"},
         "generated: the right version and profile")
    old = crate("gen-old", {"lib.rs": lib.format("15.0.0")})
    t.refused(q, lambda: q.check_generated(old, "18.0.0"),
              "lib.rs states UNICODE_VERSION 15.0.0, but Unicode 18.0.0 was selected", "generated: another version")
    profile = crate("gen-profile", {"grapheme.rs": lib.format("18.0.0") +
                                    'pub const GRAPHEME_RULE_PROFILE: &str = "uax29-r41";\n'})
    t.refused(q, lambda: q.check_generated(profile, "18.0.0", ("grapheme.rs",)), "rule profile",
              "generated: another rule profile")
    t.refused(q, lambda: q.check_generated(old, "15.0.0", ("lib.rs", "word.rs")), "word.rs was not generated",
              "generated: a missing crate")


REQUIRED = {"one": [r"^one: (?P<items>\d+) items matched$"], "two": [r"^two done$"]}
PLANTS = ("bug_a                                      exit  -4  caught      tests/main.rs:1         A.\n"
          "bug_b                                      exit   1  caught      tools                   B.\n"
          "unchanged                                  exit   0  passes      -                       as is\n")


def log(*parts):
    return "\n".join(parts) + "\n"


def derive(q, t):
    good = log("tree: commit x", "@@ section one", "one: 12 items matched", "@@ section two", PLANTS + "two done",
               "@@ complete")
    sections, plants, problems = q.derive(good, 0, REQUIRED)
    t.ok(not problems and [s["status"] for s in sections] == ["passed", "passed"], f"derive: good log: {problems}")
    t.ok(sections[0]["counts"] == {"items": 12}, f"derive: counts {sections[0]['counts']}")
    t.ok(plants == [{"section": "two", "caught": 2, "total": 2, "unchanged_passed": 1}], f"derive: plants {plants}")

    def fails(text, status, expected, message, exit_code=0):
        sections, _, problems = q.derive(text, exit_code, REQUIRED)
        got = {s["name"]: s["status"] for s in sections}
        t.ok(problems, f"derive: {message}: no problem reported")
        for name, value in expected.items():
            t.ok(got[name] == value, f"derive: {message}: section {name} is {got[name]}, not {value}")

    fails(log("@@ section one", "one: 12 items matched", "@@ complete"), 0, {"two": "missing"}, "missing section")
    fails(log("@@ section one", "one: 12 items matched", "Grapheme crate skipped: no files", "@@ section two",
              "two done", "@@ complete"), 0, {"one": "skipped"}, "skipped section")
    fails(log("@@ section one", "one: 12 items matched", "@@ section two", "two: nothing", "@@ complete"), 0,
          {"two": "no-result"}, "no result")
    fails(log("@@ section one", "one: 12 items matched", "@@ section two", "two done"), 0, {"two": "failed"},
          "no completion line")
    fails(log("@@ section one", "one: 12 items matched", "@@ complete", "@@ section two", "two done"), 0,
          {"two": "failed"}, "completion line before a later section")
    fails(good, 0, {"two": "failed"}, "non-zero exit", exit_code=1)
    fails(log("@@ section one", "one: 12 items matched", "@@ section two", "two done", "@@ section three",
              "@@ complete"), 0, {}, "unknown section")
    fails(log("Independent Unicode fixtures skipped.", "@@ section one", "one: 12 items matched", "@@ section two",
              "two done", "@@ complete"), 0, {}, "skipped before the first section")
    fails(log("@@ section one", "one: 12 items matched", "word_ucd: the reference check is skipping 3 rules",
              "@@ section two", "two done", "@@ complete"), 0, {"one": "skipped"}, "a section skipping something")
    not_caught = good.replace("bug_b                                      exit   1  caught   ",
                              "bug_b                                      exit   0  NOT CAUGHT")
    t.ok(not_caught != good, "derive: the NOT CAUGHT log differs")
    _, plants, problems = q.derive(not_caught, 0, REQUIRED)
    t.ok(any("NOT CAUGHT" in p for p in problems), "derive: a planted control NOT CAUGHT is not a problem")
    t.ok(plants == [{"section": "two", "caught": 1, "total": 2, "unchanged_passed": 1}], f"derive: {plants}")
    for name, build in q.REQUIREMENTS.items():
        for section, patterns in build().items():
            t.ok(patterns, f"requirements: section {section} of {name} requires no result line")


def expectations(q, t):
    good = log("@@ section one", "one: 12 items matched", "@@ section two", PLANTS + "two done", "@@ complete")

    def status(expect, text=good, required=REQUIRED):
        sections, _, problems = q.derive(text, 0, required, expect)
        return {s["name"]: s["status"] for s in sections}, problems

    got, problems = status({"one": [("items", "==", 12)], "two": [("plants", ">=", 2), ("plants", "==", 2)]})
    t.ok(not problems and set(got.values()) == {"passed"}, f"expectations: met: {problems}")
    for expect, section, message in (
            ({"one": [("items", ">=", 13)]}, "one", "a count below its floor"),
            ({"one": [("items", "==", 11)]}, "one", "a count unequal to its exact value"),
            ({"one": [("items", "==", "other")]}, "one", "a count compared with an absent count"),
            ({"one": [("absent", ">=", 0)]}, "one", "an absent count"),
            ({"two": [("plants", ">=", 3)]}, "two", "fewer planted-control lines than expected")):
        got, problems = status(expect)
        t.ok(got[section] == "short" and any(f"section {section}: count" in p for p in problems),
             f"expectations: {message}: {got} {problems}")
    summed = {"s": [r"^s: (?P<a>\d+) and (?P<b>\d+)$"]}
    expect = {"s": [(("a", "b"), "==", "plants"), ("a", "==", "b")]}
    plants2 = "\n".join(PLANTS.splitlines()[:2])
    got, problems = status(expect, log("@@ section s", plants2, "s: 1 and 1", "@@ complete"), summed)
    t.ok(got["s"] == "passed", f"expectations: a sum equal to the planted table: {problems}")
    got, problems = status(expect, log("@@ section s", plants2, "s: 2 and 2", "@@ complete"), summed)
    t.ok(got["s"] == "short", "expectations: a sum unequal to the planted table")
    for name, build in q.EXPECTATIONS.items():
        required = q.REQUIREMENTS[name]()
        for section, entries in build().items():
            t.ok(section in required, f"expectations: {name} expects counts of {section}, which it does not require")
            groups = {g for p in required.get(section, []) for g in re.compile(p).groupindex} | {"pin_lines_ok"}
            for key, op, expected in entries:
                keys = list(key) if isinstance(key, tuple) else [key]
                keys += [expected] if isinstance(expected, str) else []
                t.ok(op in ("==", ">=") and all(k in groups or k == "plants" for k in keys),
                     f"expectations: {section} of {name}: {key} {op} {expected} names a count it cannot print")
    t.ok(q.SKIP_LINE.search("the reference check is skipping 3 rules") and q.SKIP_LINE.search("2 skips"),
         "expectations: SKIP_LINE misses skipping or skips")


def plant_descriptions(q, t):
    """planted.py prints each planted bug's description at the end of its table line; a description
    longer than one line goes on in lines of its own, which the manifest reads like any other line.
    None of those continuation lines may say "skip" (SKIP_LINE): the full pass would count it as a
    skipped step (a lookup plant's description once failed the full pass this way)."""
    spec = importlib.util.spec_from_file_location("planted_descriptions", Path(__file__).resolve().parent / "planted.py")
    planted = importlib.util.module_from_spec(spec)
    spec.loader.exec_module(planted)
    plants = [e[0] if isinstance(e, tuple) else e for name, value in vars(planted).items()
              if (name == "PLANTS" or name.endswith("_PLANTS")) and isinstance(value, list) for e in value]
    t.ok(len(plants) >= 180, f"plant descriptions: only {len(plants)} plants found in planted.py")
    for plant in plants:
        lines = (plant.__doc__ or "").strip().splitlines()
        t.ok(lines and not any(q.SKIP_LINE.search(line) for line in lines[1:]),
             f"plant descriptions: {plant.__name__} has no description or a continuation line SKIP_LINE matches")


def conclude(q, t):
    record = {"unicode_versions": {}, "problems": []}
    t.ok(q.conclude(record, "proof", True) and record["problems"] == [],
         f"conclude: a passed proof-only run: {record['problems']}")
    record = {"unicode_versions": {"15.0.0": {"default": True}}, "problems": []}
    t.ok(not q.conclude(record, "smoke", True) and record["problems"], "conclude: a smoke run built one version")
    record = {"unicode_versions": {"15.0.0": {}, "18.0.0": {}}, "problems": []}
    t.ok(q.conclude(record, "smoke", True) and record["problems"] == [], "conclude: both versions")
    record = {"unicode_versions": {"15.0.0": {"disagreements": ["x"]}, "18.0.0": {}}, "problems": []}
    t.ok(not q.conclude(record, "proof", True), "conclude: disagreeing versions")


THEOREM = ("ERROR: unicode/proved/BUILD.bazel:7:15: Checking the theorem of //unicode/proved:unicode_bounds failed: "
           "(Exit 1): rattle failed")
LEMMA_ERROR = ("change the statement, or bring in a hypothesis that rules out the values shown — `grind`: "
               "the goal does not follow.")


def bazel_log(*errors, theorem=True):
    """A constructed bazel log: [(error message, location)], then 'found N error(s)'."""
    lines = ["INFO: Analyzed target //unicode/proved:unicode_bounds", THEOREM if theorem else "INFO: Build failed", ""]
    for message, location in errors:
        lines += [f"error: {message}", f"  --> {location}", "   |",
                  "      -- change the statement — `grind_qf`: the goal does not follow."]
    lines.append(f"found {len(errors)} error" + ("s" if len(errors) != 1 else ""))
    return "\n".join(lines) + "\n"


def refusal(q, t, unicode_dir, work):
    rt = "\n".join(["// a", "// b", "// c", "// d", "pub fn fits(a: u8) -> bool {", "    a < 3", "}",
                    "pub fn other(b: u8) -> bool {", "    b < 4", "}"]) + "\n"
    antt = "\n".join(["pub a-lemma : (c : ℕ) → c ≡ c", "a-lemma c = grind", "",
                      "pub b-lemma : (c : ℕ) → c ≡ c", "b-lemma c = grind"]) + "\n"
    fits = ("`fits` has goals that its tactic doesn't prove", "unicode/proved/src/lib.rt:5:1")
    other = ("`other` has goals that its tactic doesn't prove", "unicode/proved/src/lib.rt:8:1")
    t.ok(q.variant_refusal(1, bazel_log(fits), "src/lib.rt", rt, "fits") is None,
         f"refusal: the intended refusal: {q.variant_refusal(1, bazel_log(fits), 'src/lib.rt', rt, 'fits')}")
    t.ok(q.variant_refusal(1, bazel_log((LEMMA_ERROR, "unicode/proved/proofs/Lemmas.antt:2:13")),
                           "proofs/Lemmas.antt", antt, "a-lemma") is None, "refusal: the intended lemma refusal")
    for status, text, path, content, item, message in (
            (0, bazel_log(fits), "src/lib.rt", rt, "fits", "exit 0"),
            (1, bazel_log(fits, theorem=False), "src/lib.rt", rt, "fits", "no theorem line"),
            (1, bazel_log(other), "src/lib.rt", rt, "fits", "refused at another function"),
            (1, bazel_log((fits[0], other[1])), "src/lib.rt", rt, "fits", "the right message at another line"),
            (1, bazel_log(fits, other), "src/lib.rt", rt, "fits", "two errors"),
            (1, bazel_log((LEMMA_ERROR, "unicode/proved/proofs/Lemmas.antt:5:13")), "proofs/Lemmas.antt", antt,
             "a-lemma", "refused at another lemma"),
            (1, bazel_log(fits), "proofs/Lemmas.antt", antt, "a-lemma",
             "a lemma variant refused at a function whose nested text says the goal does not follow"),
            (1, bazel_log(fits), "src/lib.rt", rt, "absent", "an item not defined")):
        reason = q.variant_refusal(status, text, path, content, item)
        t.ok(reason is not None, f"refusal: {message}: counted as refused")
    t.ok(q.item_line("src/lib.rt", rt, "fits") == 5 and q.item_line("proofs/Lemmas.antt", antt, "b-lemma") == 5,
         "refusal: item_line")
    # A closed witness's variant: only its exact message counts, at its defining clause.
    witness = "\n".join(["pub no-linker : GB9c [ 2, 1 ] 2 → ⊥",
                          "no-linker g = false≢true ((gb9c-decided [ 2, 1 ] 2).1 g)"]) + "\n"
    expected = q.REFUSAL_MESSAGES[("proofs/Conjunct.antt", "no-linker")]
    at = "unicode/proved/proofs/Conjunct.antt:2:28"
    t.ok(q.variant_refusal(1, bazel_log((expected, at)), "proofs/Conjunct.antt", witness, "no-linker") is None,
         "refusal: a closed witness refused with its exact message")
    for text, message in ((bazel_log((LEMMA_ERROR, at)), "grind's message in place of the witness's"),
                          (bazel_log(("expected type `false ≡ true`, but this has type `true ≡ true`", at)),
                           "another type mismatch"),
                          (bazel_log((expected, "unicode/proved/proofs/Conjunct.antt:1:1")), "the signature line")):
        t.ok(q.variant_refusal(1, text, "proofs/Conjunct.antt", witness, "no-linker") is not None,
             f"refusal: a closed witness: {message}: counted as refused")
    t.ok(all(path.endswith(".antt") and q.item_line(path, (proved_dir / path).read_text(), item) is not None
             for (path, item) in q.REFUSAL_MESSAGES for proved_dir in [unicode_dir / "proved"]),
         "refusal: every REFUSAL_MESSAGES entry names an item defined once in its lemma file")
    # A refusal inside an item (a where-clause): only the anchor's line inside that item counts.
    nested = "\n".join(["pub c-lemma : (c : ℕ) → c ≡ c", "c-lemma c = to", "  where", "    to = grind",
                         "    from = grind", "", "pub d-lemma : (c : ℕ) → c ≡ c", "d-lemma c = from"]) + "\n"
    inside = (LEMMA_ERROR, "unicode/proved/proofs/Lemmas.antt:5:12")
    t.ok(q.refusal_line("proofs/Lemmas.antt", nested, "c-lemma", "    from = grind") == 5
         and q.refusal_line("proofs/Lemmas.antt", nested, "d-lemma", "    from = grind") is None
         and q.refusal_line("proofs/Lemmas.antt", nested, "c-lemma", "= grind") is None
         and q.refusal_line("proofs/Lemmas.antt", nested, "c-lemma", None) == 2,
         "refusal: refusal_line (an anchor inside the item, outside it, not unique, none)")
    t.ok(q.variant_refusal(1, bazel_log(inside), "proofs/Lemmas.antt", nested, "c-lemma", "    from = grind") is None,
         "refusal: a refusal at the anchor's line inside the item")
    for text, item, anchor, message in (
            (bazel_log((LEMMA_ERROR, "unicode/proved/proofs/Lemmas.antt:4:12")), "c-lemma", "    from = grind",
             "another line of the same item"),
            (bazel_log((LEMMA_ERROR, "unicode/proved/proofs/Lemmas.antt:2:11")), "c-lemma", "    from = grind",
             "the item's defining line when an anchor is given"),
            (bazel_log(inside), "c-lemma", None, "the anchor's line without the anchor"),
            (bazel_log(inside), "d-lemma", "    from = grind", "an anchor outside the item")):
        t.ok(q.variant_refusal(1, text, "proofs/Lemmas.antt", nested, item, anchor) is not None,
             f"refusal: {message}: counted as refused")
    proved = unicode_dir / "proved"
    t.ok(q.false_variant_problems(proved) == [], f"refusal: the false variants: {q.false_variant_problems(proved)}")
    # The declarative rules must be refused by the theorem: per proof, a variant of the transition in
    # src/lib.rt and specs/Lib.antt together and one of specs/Lib.antt alone.
    for kind, keep in (("both", lambda files: files != {"src/lib.rt", "specs/Lib.antt"}),
                       ("spec-only", lambda files: files != {"specs/Lib.antt"})):
        fewer = [v for v in q.FALSE_VARIANTS if keep({f for f, _, _ in v[1]})]
        t.ok(len(fewer) < len(q.FALSE_VARIANTS) and len(q.false_variant_problems(proved, fewer)) == len(q.DECLARATIVE_PROOFS),
             f"refusal: the false variants without the {kind} ones are not refused: "
             f"{q.false_variant_problems(proved, fewer)}")
    t.ok(len(q.FALSE_VARIANTS) >= 10 and len({v[0] for v in q.FALSE_VARIANTS}) == len(q.FALSE_VARIANTS),
         "refusal: fewer than 10 false variants, or a repeated name")
    broken = work / "proved-broken"
    shutil.copytree(proved, broken)
    lemmas = broken / "proofs" / "Lemmas.antt"
    lemmas.write_text(lemmas.read_text().replace("prepend-joins c hc = grind", "prepend-joins c hc = grind\n"
                                                 "prepend-joins c hc = grind"))
    t.ok(any("prepend-joins is not defined exactly once" in p for p in q.false_variant_problems(broken)),
         "refusal: an item defined twice is not refused")


SIGNAL_CHILD = """
import importlib.util, sys, time
from pathlib import Path
sys.dont_write_bytecode = True
spec = importlib.util.spec_from_file_location("qualify_child", sys.argv[1])
q = importlib.util.module_from_spec(spec)
spec.loader.exec_module(q)
q.install_signal_handlers()
try:
    with q.variant_applied([(Path(sys.argv[2]), "TRUE", "FALSE")], Path(sys.argv[3]), Path(sys.argv[4])):
        print("applied", flush=True)
        if sys.argv[5] == "run":
            # A step run through Log.run: its process must not outlive the interrupted run.
            q.Log(sys.argv[6]).run(["bash", "-c", "echo pid $$; exec sleep 60"])
        else:
            time.sleep(60)
except q.Interrupted as stop:
    sys.exit(128 + stop.signum)
"""


def restore(q, t, unicode_dir, work):
    root = work / "restore"
    (root / "proved").mkdir(parents=True)
    (root / "gitdir").mkdir()
    target, record = root / "proved" / "lib.rt", root / "gitdir" / "unicode-qualify-restore.json"
    original, variant = b"fn x() -> bool { TRUE }\n", b"fn x() -> bool { FALSE }\n"
    target.write_bytes(original)
    with q.variant_applied([(target, "TRUE", "FALSE")], record, root):
        t.ok(target.read_bytes() == variant and record.exists(), "restore: inside the block, the variant and a record")
        t.refused(q, lambda: q.variant_applied([(target, "TRUE", "FALSE")], record, root).__enter__(), "exists",
                  "restore: a second variant while a record exists")
    t.ok(target.read_bytes() == original and not record.exists(), "restore: after the block")
    try:
        with q.variant_applied([(target, "TRUE", "FALSE")], record, root):
            raise RuntimeError("build failed")
    except RuntimeError:
        pass
    t.ok(target.read_bytes() == original and not record.exists(), "restore: after an exception")
    child = work / "signal_child.py"
    child.write_text(SIGNAL_CHILD)

    def run_child(signum, mode="sleep"):
        process = subprocess.Popen([sys.executable, "-I", str(child), str(unicode_dir / "qualify.py"), str(target),
                                    str(record), str(root), mode, str(work / f"child-{signum}.log")],
                                   stdout=subprocess.PIPE, text=True)
        line = process.stdout.readline().strip()
        t.ok(line == "applied", f"restore: the child printed {line!r}")
        if mode == "run":
            line = process.stdout.readline().strip()
            t.ok(line.startswith("pid "), f"restore: the step printed {line!r}")
            grandchild.append(int(line.split()[1]))
        process.send_signal(signum)
        try:
            return process.wait(timeout=30)
        except subprocess.TimeoutExpired:
            process.kill()
            process.wait()
            t.ok(False, f"restore: the child still ran 30 s after {signal.Signals(signum).name}")

    grandchild = []

    def outlived():
        """Whether the step the SIGTERM child started still runs (it is killed here either way)."""
        try:
            os.kill(grandchild[0], signal.SIGKILL)
            return True
        except ProcessLookupError:
            return False

    try:
        for signum in (signal.SIGTERM, signal.SIGHUP):
            status = run_child(signum, "run" if signum == signal.SIGTERM else "sleep")
            name = signal.Signals(signum).name
            t.ok(status == 128 + signum, f"restore: {name}: exit {status}, not {128 + signum}")
            t.ok(target.read_bytes() == original, f"restore: {name} left the false variant in the tree")
            t.ok(not record.exists(), f"restore: {name} left the restore record")
            if signum == signal.SIGTERM:
                t.ok(not outlived(), "restore: the step Log.run started outlived the interrupted run")
    finally:
        if grandchild:
            outlived()
    status = run_child(signal.SIGKILL)
    t.ok(status == -signal.SIGKILL and target.read_bytes() == variant and record.exists(),
         f"restore: after SIGKILL (exit {status}) the variant and its record remain")
    t.refused(q, lambda: q.refuse_if_restore_record(record), "qualify.py restore", "restore: a pass with a record")
    t.ok("restored" in q.repair_variant(record, root) and target.read_bytes() == original and not record.exists(),
         "restore: repair_variant after SIGKILL")
    q.refuse_if_restore_record(record)
    with q.variant_applied([(target, "TRUE", "FALSE")], record, root):
        saved = record.read_bytes()
    record.write_bytes(saved)
    t.ok("already" in q.repair_variant(record, root) and not record.exists(),
         "restore: repair_variant of a record whose file is already original")
    record.write_bytes(saved)
    target.write_bytes(b"edited since\n")
    t.refused(q, lambda: q.repair_variant(record, root), "neither", "restore: a file changed since")
    t.ok(record.exists() and target.read_bytes() == b"edited since\n", "restore: a refused repair changed something")
    record.unlink()
    target.write_bytes(original)
    # A false variant in two files (as the declarative variants edit src/lib.rt and specs/Lib.antt).
    second = root / "proved" / "Lib.antt"
    second_original, second_variant = b"spec = YES\n", b"spec = NO\n"
    second.write_bytes(second_original)
    both = [(target, "TRUE", "FALSE"), (second, "YES", "NO")]
    with q.variant_applied(both, record, root):
        t.ok(target.read_bytes() == variant and second.read_bytes() == second_variant,
             "restore: two files: inside the block, both hold the variant")
        saved = record.read_bytes()
    t.ok(target.read_bytes() == original and second.read_bytes() == second_original and not record.exists(),
         "restore: two files: after the block, both hold the original")
    t.ok(len(json.loads(saved)["files"]) == 2, "restore: two files: the record names both")
    two_edits = [(target, "TRUE", "FALSE"), (target, "x()", "y()")]
    with q.variant_applied(two_edits, record, root):
        t.ok(target.read_bytes() == b"fn y() -> bool { FALSE }\n", "restore: two edits of one file are both applied")
    t.ok(target.read_bytes() == original and not record.exists(), "restore: two edits of one file restored")
    t.refused(q, lambda: q.variant_applied([(target, "TRUE", "FALSE"), (second, "ABSENT", "NO")], record,
                                           root).__enter__(), "changes nothing",
              "restore: a variant that leaves one of its files unchanged")
    t.ok(not record.exists() and target.read_bytes() == original, "restore: a refused variant wrote something")
    try:
        with q.variant_applied(both, record, root):
            raise RuntimeError("build failed")
    except RuntimeError:
        pass
    t.ok(target.read_bytes() == original and second.read_bytes() == second_original and not record.exists(),
         "restore: two files: after an exception, both hold the original")
    # After an outright kill: the record and both variants remain; repair puts both back.
    record.write_bytes(saved)
    target.write_bytes(variant)
    second.write_bytes(second_variant)
    message = q.repair_variant(record, root)
    t.ok("restored" in message and target.read_bytes() == original and second.read_bytes() == second_original
         and not record.exists(), f"restore: two files: repair_variant puts both back ({message})")
    record.write_bytes(saved)
    second.write_bytes(second_variant)
    message = q.repair_variant(record, root)
    t.ok("restored" in message and second.read_bytes() == second_original and target.read_bytes() == original
         and not record.exists(), f"restore: two files, one already original: the other is put back ({message})")
    record.write_bytes(saved)
    target.write_bytes(variant)
    second.write_bytes(b"edited since\n")
    t.refused(q, lambda: q.repair_variant(record, root), "neither", "restore: two files, the second changed since")
    t.ok(record.exists() and target.read_bytes() == variant and second.read_bytes() == b"edited since\n",
         "restore: two files: a refused repair changed something (it must check every file first)")
    record.unlink()
    target.write_bytes(original)


def tree(q, t):
    start = {"commit": "a" * 40, "status": ""}
    t.ok(q.tree_changes(start, dict(start)) == [], "tree: unchanged")
    t.ok(any("HEAD moved" in c for c in q.tree_changes(start, {"commit": "b" * 40, "status": ""})),
         "tree: a moved HEAD")
    t.ok(any("git status" in c for c in q.tree_changes(start, {"commit": "a" * 40, "status": " M unicode/x"})),
         "tree: a changed git status")


def bazel(q, t, work):
    repo = work / "bazel-repo"
    repo.mkdir()
    (repo / ".bazelrc").write_text("build --keep_going\n")
    t.ok(q.bazel_rc_problems(repo) == [], "bazel: only the committed .bazelrc")
    (repo / ".bazelrc.user").write_text("build --output_groups=code\n")
    t.ok(any(".bazelrc.user exists" in p for p in q.bazel_rc_problems(repo)), "bazel: a .bazelrc.user")
    (repo / ".bazelrc.user").unlink()
    (repo / ".bazelrc.user").symlink_to(repo / "absent")
    t.ok(q.bazel_rc_problems(repo) != [], "bazel: a dangling .bazelrc.user link")
    t.ok({"--nosystem_rc", "--nohome_rc"} <= set(q.BAZEL_STARTUP), "bazel: system or home rc files are read")


def result(q, t, work):
    failed = work / "result-failed"
    failed.mkdir()
    path, digest = q.write_result(failed, {"pass": "smoke", "problems": ["x"]}, False)
    t.ok(path.name == "failed.json" and digest is None, "result: a failed run's file")
    t.ok(not (failed / "manifest.json").exists() and not (failed / "manifest.json.sha256").exists(),
         "result: a failed run wrote manifest.json")
    t.ok(json.loads((failed / "failed.json").read_text())["result"] == "failed", "result: failed.json says failed")
    passed = work / "result-passed"
    passed.mkdir()
    path, digest = q.write_result(passed, {"pass": "smoke", "problems": []}, True)
    text = (passed / "manifest.json").read_bytes()
    t.ok(json.loads(text)["result"] == "passed", "result: manifest.json says passed")
    t.ok(hashlib.sha256(text).hexdigest() == digest, "result: the printed digest")
    t.ok((passed / "manifest.json.sha256").read_text() == f"{digest}  manifest.json\n", "result: manifest.json.sha256")
    t.ok(not (passed / "failed.json").exists(), "result: a passed run wrote failed.json")


def check_script(t, unicode_dir, work):
    """check-with-rattle.sh in strict mode must stop at once (exit 3, before any section) when a
    fixture directory is unset, incomplete or altered."""
    base = {k: v for k, v in os.environ.items() if not k.startswith("UNICODE_")}
    base.update(UNICODE_CHECK_STRICT="1", CASCABEL_SCRATCH=str(work / "check-scratch"))
    (work / "check-scratch").mkdir()
    empty = work / "empty-ucd"
    empty.mkdir()
    cases = [("unset", {}, "strict: UNICODE_UCD_DIR is not set"),
             ("empty", {"UNICODE_UCD_DIR": str(empty), "UNICODE_UPGRADE_UCD_DIR": str(empty)},
              "strict: UNICODE_UCD_DIR lacks UnicodeData.txt")]
    real15, real18 = os.environ.get("UNICODE_UCD_DIR"), os.environ.get("UNICODE_UPGRADE_UCD_DIR")
    if real15 and real18:
        for name, real in (("check-upgrade-lacks-word", real18), ("check-altered", real15)):
            d = work / name
            d.mkdir()
            for f in Path(real).iterdir():
                (d / f.name).symlink_to(f.resolve())
        (work / "check-upgrade-lacks-word" / "WordBreakProperty.txt").unlink()
        (work / "check-altered" / "UnicodeData.txt").unlink()
        (work / "check-altered" / "UnicodeData.txt").write_bytes(Path(real15, "UnicodeData.txt").read_bytes() + b"\n")
        for name, real in (("check-upgrade-lacks-fixture", real18), ("check-altered-fixture", real15)):
            d = work / name
            d.mkdir()
            for f in Path(real).iterdir():
                (d / f.name).symlink_to(f.resolve())
        (work / "check-upgrade-lacks-fixture" / "GraphemeBreakTest.txt").unlink()
        (work / "check-altered-fixture" / "WordBreakTest.txt").unlink()
        (work / "check-altered-fixture" / "WordBreakTest.txt").write_bytes(
            Path(real15, "WordBreakTest.txt").read_bytes() + b"\n")
        cases += [("upgrade lacks a word file", {"UNICODE_UCD_DIR": real15,
                                                 "UNICODE_UPGRADE_UCD_DIR": str(work / "check-upgrade-lacks-word")},
                   "strict: UNICODE_UPGRADE_UCD_DIR lacks WordBreakProperty.txt"),
                  ("altered", {"UNICODE_UCD_DIR": str(work / "check-altered"), "UNICODE_UPGRADE_UCD_DIR": real18},
                   "strict: a file in UNICODE_UCD_DIR does not match versions/15.0.0/sources.sha256"),
                  ("upgrade lacks a fixture", {"UNICODE_UCD_DIR": real15,
                                               "UNICODE_UPGRADE_UCD_DIR": str(work / "check-upgrade-lacks-fixture")},
                   "strict: UNICODE_UPGRADE_UCD_DIR lacks GraphemeBreakTest.txt (versions/18.0.0/fixtures.sha256)"),
                  ("altered fixture", {"UNICODE_UCD_DIR": str(work / "check-altered-fixture"),
                                       "UNICODE_UPGRADE_UCD_DIR": real18},
                   "strict: a file in UNICODE_UCD_DIR does not match versions/15.0.0/fixtures.sha256")]
    for name, extra, needle in cases:
        try:
            done = subprocess.run(["bash", str(unicode_dir / "check-with-rattle.sh")], env=dict(base, **extra),
                                  stdout=subprocess.PIPE, stderr=subprocess.PIPE, text=True, timeout=30)
        except subprocess.TimeoutExpired:
            t.ok(False, f"check-with-rattle.sh strict, {name}: still running after 30 s instead of stopping at once")
        t.ok(done.returncode == 3, f"check-with-rattle.sh strict, {name}: exit {done.returncode}, not 3")
        t.ok(needle in done.stderr, f"check-with-rattle.sh strict, {name}: no {needle!r} in {done.stderr!r}")
        t.ok("@@ section" not in done.stdout, f"check-with-rattle.sh strict, {name}: a section started")
    # Strict mode is UNICODE_CHECK_STRICT=1 only: any other non-empty value is refused.
    for value in ("0", "yes"):
        done = run_check(unicode_dir, dict(base, UNICODE_CHECK_STRICT=value))
        t.ok(done.returncode == 2 and f"UNICODE_CHECK_STRICT is '{value}'" in done.stderr and "@@" not in done.stdout,
             f"check-with-rattle.sh UNICODE_CHECK_STRICT={value}: exit {done.returncode}, {done.stderr!r}")
    return len(cases) + 2 + restore_record_check(t, unicode_dir, work, base)


def run_check(unicode_dir, env, timeout=30):
    try:
        return subprocess.run(["bash", str(unicode_dir / "check-with-rattle.sh")], env=env, stdout=subprocess.PIPE,
                              stderr=subprocess.PIPE, text=True, timeout=timeout)
    except subprocess.TimeoutExpired:
        raise SystemExit("qualify_fixed: FAILED: check-with-rattle.sh still running after "
                         f"{timeout} s instead of stopping at once")


def restore_record_check(t, unicode_dir, work, base):
    """check-with-rattle.sh refuses (exit 3) while a restore record exists, in both modes, in a git
    checkout (the record is in its git directory) and not (beside the script). Without RATTLE the
    run that gets past the check stops at once with another status."""
    env = {k: v for k, v in base.items() if not k.startswith("RATTLE") and k != "UNICODE_CHECK_STRICT"}
    count = 0
    for name, with_git in (("record-git", True), ("record-plain", False)):
        copy = work / name / "unicode"
        copy.mkdir(parents=True)
        shutil.copy2(unicode_dir / "check-with-rattle.sh", copy / "check-with-rattle.sh")
        shutil.copytree(unicode_dir / "versions", copy / "versions")
        if with_git:
            subprocess.run(["git", "init", "-q", str(copy.parent)], check=True)
            record = Path(subprocess.run(["git", "-C", str(copy), "rev-parse", "--path-format=absolute", "--git-path",
                                          "unicode-qualify-restore.json"], stdout=subprocess.PIPE, text=True,
                                         check=True).stdout.strip())
        else:
            record = copy / ".unicode-qualify-restore.json"
        done = run_check(copy, env)
        t.ok(done.returncode != 3 and "qualify.py restore" not in done.stderr,
             f"check-with-rattle.sh, {name}: refused with no record: {done.stderr!r}")
        record.write_text("{}\n")
        for mode, extra in (("lightweight", {}), ("strict", {"UNICODE_CHECK_STRICT": "1"})):
            done = run_check(copy, dict(env, **extra))
            t.ok(done.returncode == 3 and "python3 -I unicode/qualify.py restore" in done.stderr
                 and "@@" not in done.stdout,
                 f"check-with-rattle.sh {mode}, {name}: exit {done.returncode} with a restore record: {done.stderr!r}")
            count += 1
    return count


def main():
    unicode_dir = Path(sys.argv[1]).resolve()
    q = load(unicode_dir)
    scratch = os.environ.get("CASCABEL_SCRATCH")
    if not scratch:
        raise SystemExit("qualify_fixed: set CASCABEL_SCRATCH")
    Path(scratch).mkdir(parents=True, exist_ok=True)
    work = Path(tempfile.mkdtemp(prefix="qualify-fixed.", dir=scratch))
    t = Cases()
    try:
        inputs(q, t, work)
        generated(q, t, work)
        derive(q, t)
        expectations(q, t)
        result(q, t, work)
        conclude(q, t)
        plant_descriptions(q, t)
        refusal(q, t, unicode_dir, work)
        restore(q, t, unicode_dir, work)
        tree(q, t)
        bazel(q, t, work)
        scripts = check_script(t, unicode_dir, work)
    finally:
        shutil.rmtree(work)
    print(f"qualify_fixed: all {t.count} cases passed (inputs, generated, derive, expectations, result, conclude, "
          f"plant descriptions, refusal, restore, tree, bazel, and {scripts} check-with-rattle.sh refusals)")


if __name__ == "__main__":
    main()
