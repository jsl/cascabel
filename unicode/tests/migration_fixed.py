"""Fixed tests of migration_report.py.

Usage: python3 -I tests/migration_fixed.py TOOL_ROOT OLD_PROBE OLD_UCD_DIR NEW_PROBE NEW_UCD_DIR WORK_DIR

TOOL_ROOT is the unicode/ directory whose migration_report.py is tested (the repository's, or a
copy with a planted bug); the probes are migration_probe builds of Unicode 15.0.0 (OLD) and
18.0.0 (NEW). WORK_DIR must not exist. Four groups:

- logic: the comparison functions on small constructed outputs (no Unicode data): which category
  each function belongs to (the table below, written from the report's specification), the
  separated and newly colliding pairs of a constructed partition, and that a whole-string result
  that changed while every scalar's own result is unchanged is reported changed (and the reverse
  reported unchanged), in a key, a category and an equality class; and describe() on stub probes
  (small shell scripts in WORK_DIR) that state the right facts but one: each of the three
  versions, the grapheme rule profile, the word rule profile and the identifier key state, alone,
  must be refused;
- report: the tool run on the committed fixture. Every result it lists is compared with a fresh
  run of both probes parsed here. Recomputed here from those outputs, pair by pair on whole
  strings, and compared with the listing: every changed flag, per-scalar flag and category list,
  the summary (both counts of every function), the equality classes of each version, the
  separated and newly colliding pairs, the four whole_string_against_per_scalar lists, the fixture
  facts, and the newly assigned and unassigned scalars (from both UnicodeData.txt files); the
  listing's top-level fields, its licence (LICENSE-UNICODE's text and SHA-256) and the build facts
  of each version. Every line the tool printed is compared with lines written here from the
  recomputed values (the counts that qualify.py records come from these lines). The tool is also
  run on a small fixture of three keys written here with its own pin file (--fixture-pin): the
  listing must name that file, its SHA-256 and its keys;
- reference: the normalization and case folding results of both versions are compared with
  generate_ucd.py's string model (Ucd), a clearly labelled reference: it is the generators' own
  model (tests/ucd_tools.py checks its NFC and NFKC against every NormalizationTest.txt line), not an
  independent implementation;
- refusals: a fixture that does not match its pin, a fixture of your own given without its own
  pin file, a pin file given without a fixture, the probes swapped, one version given twice, a
  version without a manifest, the two UCD directories swapped, and an output file that exists are
  each refused, writing no listing.

It also requires the fixture to demonstrate what the report is for: under these two versions,
at least one key whose normalization result and one whose segmentation changed although every
scalar's own result is unchanged, and at least one pair of keys whose equality changed although
every scalar's own result is unchanged.
"""

import hashlib
import importlib.util
import json
import os
from pathlib import Path
import shutil
import subprocess
import sys

TOOL_ROOT, OLD_PROBE, OLD_UCD, NEW_PROBE, NEW_UCD, WORK = sys.argv[1:7]
TOOL_ROOT, WORK = Path(TOOL_ROOT).resolve(), Path(WORK)
OLD, NEW = "15.0.0", "18.0.0"

# Which category each function belongs to, from the specification of the report (normalization,
# case folding and caseless keys, character classification, segmentation).
EXPECTED_CATEGORIES = {
    "nfc": "normalization", "nfd": "normalization", "nfkc": "normalization", "nfkd": "normalization",
    "casefold": "case_folding", "default_caseless_key": "case_folding", "canonical_caseless_key": "case_folding",
    "compatibility_caseless_key": "case_folding", "identifier_caseless_key": "case_folding",
    "nfkc_then_casefold": "case_folding",
    "is_other": "classification", "is_python_whitespace": "classification", "decimal_digit_value": "classification",
    "grapheme_boundaries": "segmentation", "grapheme_count": "segmentation", "word_boundaries": "segmentation",
    "segment_count": "segmentation", "word_count": "segmentation",
}
KEY_FUNCTIONS = [f for f, c in EXPECTED_CATEGORIES.items() if c in ("normalization", "case_folding")]
TEXT = ["nfc", "nfd", "nfkc", "nfkd", "casefold", "nfkc_then_casefold", "default_caseless_key",
        "canonical_caseless_key", "compatibility_caseless_key"]
ORDER = ["normalization", "case_folding", "classification", "segmentation"]
SEGMENTATION = [f for f, c in EXPECTED_CATEGORIES.items() if c == "segmentation"]
# The rule profiles the report must state for each version (UAX #29 revisions 41 and 49).
PROFILES = {OLD: "uax29-r41", NEW: "uax29-r49"}
TOP_LEVEL = {"tool", "format", "licence", "fixture", "versions", "categories", "unicode_version", "summary",
             "equality_classes", "whole_string_against_per_scalar", "keys"}

FIXTURE = TOOL_ROOT / "tests" / "fixtures" / "migration-keys.txt"

failures, cases = [], {"logic": 0, "report": 0, "reference": 0, "refusals": 0}


def check(group, ok, message):
    cases[group] += 1
    if not ok:
        failures.append(f"{group}: {message}")
        print(f"migration_fixed: FAILED {group}: {message}")


def load_tool():
    spec = importlib.util.spec_from_file_location("migration_report_under_test", TOOL_ROOT / "migration_report.py")
    module = importlib.util.module_from_spec(spec)
    spec.loader.exec_module(module)
    return module


# ---------------------------------------------------------------------------------------------
# logic


def constructed_outputs(texts, changes):
    """Outputs of two made-up builds for TEXTS: every function gives the same value under both,
    except CHANGES {(text, function): (old, new)}."""
    old, new = {}, {}
    for t in texts:
        base = {f: t.encode() for f in TEXT}
        base.update(identifier_caseless_key=t.encode(), is_other=[False] * len(t),
                    is_python_whitespace=[False] * len(t), decimal_digit_value=[None] * len(t),
                    grapheme_boundaries=[0, len(t.encode())], grapheme_count=1,
                    word_boundaries=[0, len(t.encode())], segment_count=1, word_count=1,
                    properties=["Other:None:0:ALetter"] * len(t))
        old[t], new[t] = dict(base), dict(base)
    for (t, f), (a, b) in changes.items():
        old[t][f], new[t][f] = a, b
    return old, new


def logic(tool):
    for f, category in EXPECTED_CATEGORIES.items():
        check("logic", tool.category_of(f) == category, f"{f} is reported under {tool.category_of(f)}, not {category}")
    listed = {f for fs in tool.CATEGORIES.values() for f in fs}
    check("logic", listed == set(EXPECTED_CATEGORIES), f"the report's functions are {sorted(listed)}")
    found = tool.equality_changes(["a", "b", "c", "d"], ["x", "y", "z", "z"], ["x", "x", "z", "w"])
    check("logic", found["separated"] == [["c", "d"]], f"separated pairs {found['separated']}")
    check("logic", found["newly_colliding"] == [["a", "b"]], f"newly colliding pairs {found['newly_colliding']}")
    check("logic", found["old_classes"] == [["c", "d"]] and found["new_classes"] == [["a", "b"]],
          f"classes {found['old_classes']} {found['new_classes']}")
    # "ab" changes as a whole while "a" and "b" alone do not; "cd" keeps its result while "c" alone
    # changes.
    old, new = constructed_outputs(["ab", "a", "b", "cd", "c", "d"],
                                   {("ab", "nfc"): (b"ab", b"X"), ("c", "nfc"): (b"c", b"C")})
    got = tool.key_changes("ab", old, new, ["nfc", "nfd"])
    check("logic", got == {"nfc": (True, True), "nfd": (False, True)}, f"key_changes of ab: {got}")
    got = tool.key_changes("cd", old, new, ["nfc"])
    check("logic", got == {"nfc": (False, False)}, f"key_changes of cd: {got}")
    # A whole report on constructed outputs: keys k1 "ab" and k2 "ba" become equal under nfd only
    # as whole strings; k3 "ef" changes only its word boundaries, k4 "gh" only its casefold.
    texts = ["ab", "ba", "ef", "gh", "a", "b", "e", "f", "g", "h"]
    old, new = constructed_outputs(texts, {("ab", "nfd"): (b"ab", b"ab"), ("ba", "nfd"): (b"ba", b"ab"),
                                           ("ef", "word_boundaries"): ([0, 2], [0, 1, 2]),
                                           ("gh", "casefold"): (b"gh", b"GH")})
    keys = [("k1", "name", "ab", ""), ("k2", "name", "ba", ""), ("k3", "name", "ef", ""), ("k4", "name", "gh", "")]
    facts = {side: {"unicode_version": v, "grapheme_unicode_version": v, "word_unicode_version": v,
                    "grapheme_rule_profile": "p", "word_rule_profile": "p", "identifier_key": "built"}
             for side, v in (("old", OLD), ("new", NEW))}
    every = set(range(0x110000))
    report = tool.build_report(OLD, NEW, keys, ("constructed.txt", "0" * 64), facts, {"old": old, "new": new},
                               {"old": every, "new": every}, {"old": "", "new": ""})
    by_id = {k["id"]: k for k in report["keys"]}
    check("logic", by_id["k2"]["categories_changed"] == ["normalization"],
          f"k2 changed in {by_id['k2']['categories_changed']}")
    check("logic", by_id["k3"]["categories_changed"] == ["segmentation"],
          f"k3 changed in {by_id['k3']['categories_changed']}")
    check("logic", by_id["k4"]["categories_changed"] == ["case_folding"],
          f"k4 changed in {by_id['k4']['categories_changed']}")
    check("logic", by_id["k1"]["categories_changed"] == [], f"k1 changed in {by_id['k1']['categories_changed']}")
    nfd = report["equality_classes"]["nfd"]
    check("logic", nfd["newly_colliding"] == [["k1", "k2"]] and nfd["separated"] == [],
          f"nfd equality: {nfd['newly_colliding']} {nfd['separated']}")
    check("logic", nfd["changed_pairs_with_every_scalar_unchanged"] == [["k1", "k2"]],
          f"nfd pairs with every scalar unchanged: {nfd['changed_pairs_with_every_scalar_unchanged']}")
    k2 = by_id["k2"]["results"]["normalization"]["nfd"]
    check("logic", k2["changed"] and k2["scalars_individually_unchanged"], f"k2 nfd: {k2}")
    casefold = report["equality_classes"]["casefold"]
    check("logic", casefold["newly_colliding"] == [] and casefold["separated"] == [], f"casefold equality: {casefold}")
    check("logic", report["summary"]["segmentation"]["word_boundaries"]["keys_changed"] == 1,
          f"summary {report['summary']['segmentation']}")
    check("logic", report["fixture"]["name"] == "constructed.txt", f"fixture name {report['fixture']['name']}")
    describe_checks(tool)


def stub_probe(name, facts):
    """A shell script in WORK that answers --describe with FACTS, one 'NAME VALUE' line each."""
    path = WORK / "stubs" / name
    path.parent.mkdir(exist_ok=True)
    lines = "".join(f"{k} {v}\\n" for k, v in facts.items())
    path.write_text(f"#!/bin/sh\n[ \"$1\" = --describe ] || exit 9\nprintf '{lines}'\n")
    os.chmod(path, 0o755)
    return path


def describe_checks(tool):
    """describe() accepts a stub stating exactly the facts of VERSION's complete build and
    refuses one that differs in any single fact."""
    for version in (OLD, NEW):
        grapheme, word = tool.expected_profiles(version)
        right = {"unicode_version": version, "grapheme_unicode_version": version, "word_unicode_version": version,
                 "grapheme_rule_profile": grapheme, "word_rule_profile": word, "identifier_key": "absent"}
        other = NEW if version == OLD else OLD
        wrong_profile = "uax29-r49" if grapheme != "uax29-r49" else "uax29-r41"
        cases = [("right", {}, None), ("unicode_version", {"unicode_version": other}, "unicode_version"),
                 ("grapheme_unicode_version", {"grapheme_unicode_version": other}, "grapheme_unicode_version"),
                 ("word_unicode_version", {"word_unicode_version": other}, "word_unicode_version"),
                 ("grapheme_rule_profile", {"grapheme_rule_profile": wrong_profile}, "grapheme_rule_profile"),
                 ("word_rule_profile", {"word_rule_profile": wrong_profile}, "word_rule_profile"),
                 ("identifier_key", {"identifier_key": "maybe"}, "identifier_key")]
        for name, change, refused_for in cases:
            stub = stub_probe(f"{version}-{name}", dict(right, **change))
            try:
                tool.describe(stub, version)
                outcome = None
            except SystemExit as refusal:
                outcome = str(refusal)
            if refused_for is None:
                check("logic", outcome is None, f"describe {version}: the right facts were refused: {outcome}")
            else:
                check("logic", outcome is not None and refused_for in outcome,
                      f"describe {version}: a probe stating another {refused_for} was "
                      f"{'accepted' if outcome is None else 'refused for: ' + outcome}")


# ---------------------------------------------------------------------------------------------
# report


def probe_outputs(probe, texts, identifier):
    """{text: {function: value}} parsed here, independently of the tool's parser."""
    stream = b"".join(len(t.encode()).to_bytes(4, "big") + t.encode() for t in texts)
    data = subprocess.run([probe, "--stream"], input=stream, stdout=subprocess.PIPE, check=True).stdout
    at, out = 0, {}
    for t in texts:
        values = []
        for _ in range(len(TEXT) + identifier + 7):
            n = int.from_bytes(data[at:at + 4], "big")
            values.append(data[at + 4:at + 4 + n])
            at += 4 + n
        record = dict(zip(TEXT, values))
        rest = values[len(TEXT):]
        if identifier:
            record["identifier_caseless_key"] = rest.pop(0)
        classes, gb, gc, wb, sc, wc, props = rest
        record["is_other"] = [b == 1 for b in classes[0::3]]
        record["is_python_whitespace"] = [b == 1 for b in classes[1::3]]
        record["decimal_digit_value"] = [None if b == 255 else b for b in classes[2::3]]
        record["grapheme_boundaries"] = list(map(int, gb.split(b",")))
        record["grapheme_count"] = int(gc)
        record["word_boundaries"] = list(map(int, wb.split(b",")))
        record["segment_count"] = int(sc)
        record["word_count"] = int(wc)
        record["properties"] = props.decode().split(",")
        out[t] = record
    assert at == len(data), "probe output longer than expected"
    return out


def listed(value):
    """A value as the listing shows it."""
    if isinstance(value, bytes):
        return {"utf8": value.hex(), "scalars": " ".join(f"{ord(c):04X}" for c in value.decode())}
    return value


def fixture_keys():
    keys = []
    for line in FIXTURE.read_text().splitlines():
        if line.strip() and not line.startswith("#"):
            id_, kind, scalars, note = [f.strip() for f in line.split(";", 3)]
            keys.append((id_, "".join(chr(int(h, 16)) for h in scalars.split())))
    return keys


def report_checks(listing, ucd, console, listing_bytes):
    """Every listed value against fresh probe runs and recomputation; CONSOLE is what the tool
    printed and LISTING_BYTES the listing it wrote."""
    keys = fixture_keys()
    texts = [t for _, t in keys]
    singles = sorted({c for t in texts for c in t})
    identifier = {"old": listing["versions"]["old"]["identifier_key"] == "built",
                  "new": listing["versions"]["new"]["identifier_key"] == "built"}
    out = {side: probe_outputs(probe, texts + singles, identifier[side])
           for side, probe in (("old", OLD_PROBE), ("new", NEW_PROBE))}
    functions = [f for f in EXPECTED_CATEGORIES if f != "identifier_caseless_key" or all(identifier.values())]
    check("report", listing["unicode_version"] == {"old": OLD, "new": NEW}, f"versions {listing['unicode_version']}")
    check("report", [k["id"] for k in listing["keys"]] == [i for i, _ in keys], "the keys are not the fixture's")
    check("report", listing["fixture"]["keys"] == len(keys), f"fixture key count {listing['fixture']['keys']}")
    for category in ("normalization", "case_folding", "classification", "segmentation"):
        want = [f for f in functions if EXPECTED_CATEGORIES[f] == category]
        check("report", listing["categories"][category] == want,
              f"category {category} lists {listing['categories'][category]}, not {want}")
    whole_alone, pairs_alone, unchanged_despite_scalar = [], {}, []
    segmentation_without_properties, properties_without_segmentation = [], []
    summary = {c: {f: {"keys_changed": 0, "keys_changed_with_every_scalar_unchanged": 0}
                   for f in functions if EXPECTED_CATEGORIES[f] == c} for c in ORDER}
    newly_assigned_keys = 0
    for record, (id_, text) in zip(listing["keys"], keys):
        changed_categories = []
        for category in ORDER:
            want = {f for f in functions if EXPECTED_CATEGORIES[f] == category}
            want |= {"properties"} if category == "segmentation" else set()
            if category == "case_folding" and identifier["old"] != identifier["new"]:
                want.add("identifier_caseless_key")
            got_functions = set(record["results"].get(category, {}))
            check("report", got_functions == want, f"{id_}: {category} lists {sorted(got_functions)}")
        for f in functions:
            category = EXPECTED_CATEGORIES[f]
            got = record["results"].get(category, {}).get(f)
            if got is None:
                check("report", False, f"{id_}: {f} is not listed under {category}")
                continue
            old, new = out["old"][text][f], out["new"][text][f]
            changed = old != new
            alone = all(out["old"][c][f] == out["new"][c][f] for c in text)
            check("report", got["old"] == listed(old) and got["new"] == listed(new),
                  f"{id_}: {f} listed as {got['old']} / {got['new']}, the builds gave {listed(old)} / {listed(new)}")
            check("report", got["changed"] == changed, f"{id_}: {f} changed is {got['changed']}, not {changed}")
            check("report", got["scalars_individually_unchanged"] == alone,
                  f"{id_}: {f} scalars_individually_unchanged is {got['scalars_individually_unchanged']}")
            if changed and category not in changed_categories:
                changed_categories.append(category)
            if changed:
                summary[category][f]["keys_changed"] += 1
            if changed and alone:
                summary[category][f]["keys_changed_with_every_scalar_unchanged"] += 1
                whole_alone.append((id_, f))
            if not changed and not alone:
                unchanged_despite_scalar.append((id_, f))
        changed_categories.sort(key=ORDER.index)
        check("report", record["categories_changed"] == changed_categories,
              f"{id_}: categories_changed {record['categories_changed']}, not {changed_categories}")
        props = record["results"]["segmentation"]["properties"]
        check("report", props["old"] == out["old"][text]["properties"] and
              props["new"] == out["new"][text]["properties"], f"{id_}: properties")
        properties_changed = out["old"][text]["properties"] != out["new"][text]["properties"]
        check("report", props["changed"] == properties_changed, f"{id_}: properties changed is {props['changed']}")
        segmentation_changed = any(out["old"][text][f] != out["new"][text][f] for f in SEGMENTATION)
        if segmentation_changed and not properties_changed:
            segmentation_without_properties.append(id_)
        if properties_changed and not segmentation_changed:
            properties_without_segmentation.append(id_)
        new_scalars = [f"{ord(c):04X}" for c in text if not ucd["old"].assigned(ord(c)) and ucd["new"].assigned(ord(c))]
        check("report", record["newly_assigned"] == new_scalars, f"{id_}: newly_assigned {record['newly_assigned']}")
        newly_assigned_keys += bool(new_scalars)
        unassigned = [f"{ord(c):04X}" for c in text if not ucd["new"].assigned(ord(c))]
        check("report", record["unassigned_in_new"] == unassigned,
              f"{id_}: unassigned_in_new {record['unassigned_in_new']}, not {unassigned}")
        check("report", record["utf8"] == text.encode().hex(), f"{id_}: utf8")
        check("report", record["scalars"] == " ".join(f"{ord(c):04X}" for c in text), f"{id_}: scalars")
    equality_counts = {}
    for f in KEY_FUNCTIONS:
        if f not in functions:
            entry = listing["equality_classes"].get(f, {})
            built = [v for side, v in (("old", OLD), ("new", NEW)) if identifier[side]]
            check("report", entry == {"compared": False, "built_for": built[0]} if len(built) == 1 else entry == {},
                  f"{f}: listed as {entry} with the identifier key built for {built}")
            continue
        separated, colliding, alone = [], [], []
        for a in range(len(keys)):
            for b in range(a + 1, len(keys)):
                ta, tb = keys[a][1], keys[b][1]
                before = out["old"][ta][f] == out["old"][tb][f]
                after = out["new"][ta][f] == out["new"][tb][f]
                if before != after:
                    pair = [keys[a][0], keys[b][0]]
                    (separated if before else colliding).append(pair)
                    if all(out["old"][c][f] == out["new"][c][f] for c in ta + tb):
                        alone.append(pair)
        got = listing["equality_classes"][f]
        check("report", got["separated"] == separated, f"{f}: separated {got['separated']}, not {separated}")
        check("report", got["newly_colliding"] == colliding, f"{f}: newly colliding {got['newly_colliding']}, "
              f"not {colliding}")
        check("report", sorted(got["changed_pairs_with_every_scalar_unchanged"]) == sorted(alone),
              f"{f}: pairs with every scalar unchanged {got['changed_pairs_with_every_scalar_unchanged']}")
        for side in ("old", "new"):
            groups = {}
            for id_, text in keys:
                groups.setdefault(out[side][text][f], []).append(id_)
            want = [g for g in groups.values() if len(g) > 1]
            check("report", got[f"{side}_classes"] == want, f"{f}: {side}_classes {got[f'{side}_classes']}, not {want}")
        pairs_alone[f] = alone
        equality_counts[f] = (len(separated), len(colliding))
    compared = [f for f in KEY_FUNCTIONS if f in functions]
    want_entries = set(compared) | ({"identifier_caseless_key"} if identifier["old"] != identifier["new"] else set())
    check("report", set(listing["equality_classes"]) == want_entries,
          f"equality_classes lists {sorted(listing['equality_classes'])}")
    check("report", listing["summary"] == summary, f"summary {listing['summary']}, not the recomputed {summary}")
    demo = listing["whole_string_against_per_scalar"]
    listed_alone = [tuple(x) for x in demo["whole_changed_scalars_unchanged"]]
    check("report", listed_alone == whole_alone, "whole_changed_scalars_unchanged differs from the recomputation")
    check("report", [tuple(x) for x in demo["whole_unchanged_scalar_changed"]] == unchanged_despite_scalar,
          f"whole_unchanged_scalar_changed {demo['whole_unchanged_scalar_changed']}, not {unchanged_despite_scalar}")
    check("report", demo["segmentation_changed_properties_unchanged"] == segmentation_without_properties,
          f"segmentation_changed_properties_unchanged {demo['segmentation_changed_properties_unchanged']}")
    check("report", demo["segmentation_unchanged_properties_changed"] == properties_without_segmentation,
          f"segmentation_unchanged_properties_changed {demo['segmentation_unchanged_properties_changed']}")
    check("report", set(demo) == {"whole_changed_scalars_unchanged", "whole_unchanged_scalar_changed",
                                  "segmentation_changed_properties_unchanged",
                                  "segmentation_unchanged_properties_changed"}, f"demonstrations {sorted(demo)}")
    # The listing's frame: its fields, licence, fixture and build facts.
    check("report", set(listing) == TOP_LEVEL, f"top-level fields {sorted(listing)}")
    check("report", listing.get("tool") == "migration_report" and listing.get("format") == 1,
          f"tool {listing.get('tool')} format {listing.get('format')}")
    licence = (TOOL_ROOT / "LICENSE-UNICODE").read_bytes()
    got = listing.get("licence", {})
    check("report", got.get("file") == "LICENSE-UNICODE" and got.get("text") == licence.decode("utf-8") and
          got.get("sha256") == hashlib.sha256(licence).hexdigest() and "Unicode" in got.get("notice", ""),
          "the listing does not carry LICENSE-UNICODE's text and SHA-256")
    scalars = len({c for _, t in keys for c in t})
    fixture_sha = hashlib.sha256(FIXTURE.read_bytes()).hexdigest()
    want = {"name": FIXTURE.name, "sha256": fixture_sha, "keys": len(keys), "scalars": scalars}
    check("report", listing["fixture"] == want, f"fixture {listing['fixture']}, not {want}")
    for side, version, directory in (("old", OLD, OLD_UCD), ("new", NEW, NEW_UCD)):
        data_sha = hashlib.sha256((Path(directory) / "UnicodeData.txt").read_bytes()).hexdigest()
        want = {"unicode_version": version, "grapheme_unicode_version": version, "word_unicode_version": version,
                "grapheme_rule_profile": PROFILES[version], "word_rule_profile": PROFILES[version],
                "identifier_key": "built" if identifier[side] else "absent", "unicode_data_sha256": data_sha}
        check("report", listing["versions"][side] == want, f"versions {side} {listing['versions'][side]}, not {want}")
    # Every printed line, written here from the recomputed values.
    lines = [f"migration_report: Unicode {OLD} -> {NEW}: {len(keys)} synthetic keys ({scalars} distinct scalars; "
             f"fixture SHA-256 {fixture_sha[:16]}), {newly_assigned_keys} keys hold scalars newly assigned in {NEW}"]
    for category in ORDER:
        lines.append(f"migration_report: {category}: keys whose result changed: " +
                     ", ".join(f"{f} {v['keys_changed']}" for f, v in summary[category].items()))
    lines.append(f"migration_report: classification: UNICODE_VERSION {OLD} -> {NEW}")
    lines.append("migration_report: equality classes: " + ", ".join(
        f"{f} {equality_counts[f][0]} separated / {equality_counts[f][1]} newly colliding" for f in compared))
    lines.append(f"migration_report: equality classes in all: {sum(s for s, _ in equality_counts.values())} "
                 f"separated pairs and {sum(c for _, c in equality_counts.values())} newly colliding pairs over "
                 f"{len(compared)} key functions")
    if identifier["old"] != identifier["new"]:
        lines.append(f"migration_report: identifier_caseless_key: built for {OLD if identifier['old'] else NEW} "
                     "only, so not compared")
    by_category = ", ".join(f"{c} {sum(1 for _, f in whole_alone if EXPECTED_CATEGORIES[f] == c)}" for c in ORDER)
    lines.append(f"migration_report: whole strings against single scalars: {len(whole_alone)} key results changed "
                 f"although every scalar's own result is unchanged ({by_category}), "
                 f"{sum(len(p) for p in pairs_alone.values())} key pairs changed equality although every scalar's "
                 f"own result is unchanged, and {len(unchanged_despite_scalar)} key results are unchanged although a "
                 "scalar's own result changed")
    lines.append(f"migration_report: segmentation against the property values of single scalars: "
                 f"{len(segmentation_without_properties)} keys changed segmentation with every scalar's properties "
                 f"unchanged, {len(properties_without_segmentation)} kept their segmentation although a scalar's "
                 "properties changed")
    changed_keys = sum(1 for record in listing["keys"] if record["categories_changed"])
    lines.append(f"migration_report: {changed_keys} of {len(keys)} keys changed in at least one category; "
                 "the report decides nothing (no identity rule, no action, no rewritten key)")
    lines.append(f"migration_report: wrote report.json ({len(listing_bytes)} bytes, SHA-256 "
                 f"{hashlib.sha256(listing_bytes).hexdigest()})")
    printed = console.splitlines()
    check("report", len(printed) == len(lines), f"the tool printed {len(printed)} lines, not {len(lines)}")
    for number, (got_line, want_line) in enumerate(zip(printed, lines), 1):
        check("report", got_line == want_line, f"printed line {number} is {got_line!r}, not {want_line!r}")
    # What the fixture must demonstrate under these two versions.
    check("report", any(EXPECTED_CATEGORIES[f] == "normalization" for _, f in whole_alone),
          "no key whose normalization changed with every scalar's own result unchanged")
    check("report", any(EXPECTED_CATEGORIES[f] == "segmentation" for _, f in whole_alone),
          "no key whose segmentation changed with every scalar's own result unchanged")
    check("report", any(pairs_alone.values()), "no pair whose equality changed with every scalar unchanged")
    return out


def reference_checks(listing, out, ucd):
    keys = fixture_keys()
    for side in ("old", "new"):
        model = ucd[side]

        def decompose(text, compatibility):
            return "".join(map(chr, model.canonical_order(
                [c for ch in text for c in model.full_decomposition(ord(ch), compatibility)])))

        for id_, text in keys:
            want = {"nfc": model.normalize(text, False), "nfkc": model.normalize(text, True),
                    "nfd": decompose(text, False), "nfkd": decompose(text, True), "casefold": model.casefold(text),
                    "nfkc_then_casefold": model.casefold(model.normalize(text, True))}
            for f, value in want.items():
                check("reference", out[side][text][f] == value.encode(),
                      f"{side} {id_}: {f} of the build differs from generate_ucd.py's model")


# ---------------------------------------------------------------------------------------------
# refusals


def tool_run(name, *args):
    target = WORK / f"{name}.json"
    command = [sys.executable, "-I", str(TOOL_ROOT / "migration_report.py"), *args[:6], "--json", str(target),
               *args[6:]]
    result = subprocess.run(command, stdout=subprocess.PIPE, stderr=subprocess.STDOUT)
    return result.returncode, result.stdout.decode(errors="replace"), target


OWN_FIXTURE = """# Three keys written by tests/migration_fixed.py to test --fixture with --fixture-pin.
own-decomposed ; name ; 0041 030A ; A and a combining ring above
own-precomposed ; identifier ; 00C5 ; A with ring above
own-vertical-comma ; form-field ; 0031 FE10 0032 ; digits around a vertical comma
"""


def own_fixture():
    """The tool on a fixture of keys written here, with its own pin file: the listing names that
    file and its digest and lists its keys."""
    own = WORK / "own"
    own.mkdir()
    (own / "my-keys.txt").write_text(OWN_FIXTURE)
    digest = hashlib.sha256(OWN_FIXTURE.encode()).hexdigest()
    (own / "my-keys.sha256").write_text(f"{digest}  my-keys.txt\n")
    status, text, target = tool_run("own", OLD, OLD_PROBE, OLD_UCD, NEW, NEW_PROBE, NEW_UCD,
                                    "--fixture", str(own / "my-keys.txt"), "--fixture-pin", str(own / "my-keys.sha256"))
    check("report", status == 0 and target.exists(), f"own fixture: exit {status}: {text.strip()[-300:]}")
    if status != 0 or not target.exists():
        return
    listing = json.loads(target.read_text())
    want = {"name": "my-keys.txt", "sha256": digest, "keys": 3, "scalars": 6}
    check("report", listing["fixture"] == want, f"own fixture: fixture {listing['fixture']}, not {want}")
    ids = [k["id"] for k in listing["keys"]]
    check("report", ids == ["own-decomposed", "own-precomposed", "own-vertical-comma"], f"own fixture: keys {ids}")
    check("report", listing["equality_classes"]["nfc"]["old_classes"] == [["own-decomposed", "own-precomposed"]],
          f"own fixture: nfc classes {listing['equality_classes']['nfc']['old_classes']}")


def refusals():
    bad = WORK / "altered"
    bad.mkdir()
    fixture = TOOL_ROOT / "tests" / "fixtures" / "migration-keys.txt"
    altered = fixture.read_bytes().replace(b"; 005A 006F 00EB", b"; 005A 006F 00EA", 1)
    check("refusals", altered != fixture.read_bytes(), "the altered fixture is the fixture")
    (bad / fixture.name).write_bytes(altered)
    normal = (OLD, OLD_PROBE, OLD_UCD, NEW, NEW_PROBE, NEW_UCD)
    for name, args, message in (
            ("altered-fixture", normal + ("--fixture", str(bad / fixture.name)), "does not match its SHA-256"),
            ("probes-swapped", (OLD, NEW_PROBE, OLD_UCD, NEW, OLD_PROBE, NEW_UCD), "refusing (one data version"),
            ("same-version", (NEW, NEW_PROBE, NEW_UCD, NEW, NEW_PROBE, NEW_UCD), "both versions are"),
            ("no-manifest", (OLD, OLD_PROBE, OLD_UCD, "17.0.0", NEW_PROBE, NEW_UCD), "no manifest for Unicode 17.0.0"),
            ("ucd-swapped", (OLD, OLD_PROBE, NEW_UCD, NEW, NEW_PROBE, OLD_UCD), "does not match its SHA-256"),
            ("own-fixture-unpinned", normal + ("--fixture", str(WORK / "own" / "my-keys.txt")),
             "my-keys.txt is not pinned in migration-keys.sha256"),
            ("pin-without-fixture", normal + ("--fixture-pin", str(WORK / "own" / "my-keys.sha256")), "Usage:")):
        status, text, target = tool_run(name, *args)
        check("refusals", status != 0 and message in text and not target.exists(),
              f"{name}: exit {status}, listing written {target.exists()}: {text.strip()[-200:]}")
    status, text, target = tool_run("exists", *normal)
    first = status == 0 and target.exists()
    status, text, _ = tool_run("exists", *normal)
    check("refusals", first and status != 0 and "already exists" in text, f"an existing listing: exit {status}")


def main():
    WORK.mkdir(parents=False)
    sys.dont_write_bytecode = True
    tool = load_tool()
    logic(tool)
    spec = importlib.util.spec_from_file_location("generate_ucd_model", TOOL_ROOT / "generate_ucd.py")
    ucdlib = importlib.util.module_from_spec(spec)
    spec.loader.exec_module(ucdlib)
    ucd = {"old": ucdlib.Ucd(OLD, OLD_UCD), "new": ucdlib.Ucd(NEW, NEW_UCD)}
    status, text, target = tool_run("report", OLD, OLD_PROBE, OLD_UCD, NEW, NEW_PROBE, NEW_UCD)
    check("report", status == 0, f"the tool exited {status}: {text.strip()[-300:]}")
    if status == 0:
        data = target.read_bytes()
        listing = json.loads(data)
        out = report_checks(listing, ucd, text, data)
        reference_checks(listing, out, ucd)
    own_fixture()
    refusals()
    if failures:
        raise SystemExit(f"migration_fixed: {len(failures)} of {sum(cases.values())} cases failed")
    print(f"migration_fixed: all {sum(cases.values())} cases passed ({cases['logic']} logic, {cases['report']} "
          f"report, {cases['reference']} reference against generate_ucd.py's model, {cases['refusals']} refusals)")


if __name__ == "__main__":
    main()
