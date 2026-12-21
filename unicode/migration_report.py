"""What changes for a set of synthetic keys between two Unicode data versions, by category.

Usage:
  python3 -I unicode/migration_report.py OLD_VERSION OLD_PROBE OLD_UCD_DIR NEW_VERSION NEW_PROBE NEW_UCD_DIR
      --json FILE [--fixture FILE [--fixture-pin PIN_FILE]]

Each PROBE is a migration_probe binary (tests/migration_probe.rs) built against the lib.rs,
grapheme.rs and word.rs generated for that one data version (the identifier key only when built
with the feature nfkc_casefold and the NFKC_CF tables). The two builds are separate programs, one
data version each; this tool runs both on the same strings and compares what they print. Each
UCD_DIR holds that version's UnicodeData.txt, checked against versions/VERSION/sources.sha256; it
is read only to say which scalars of a key are newly assigned. The fixture (default
tests/fixtures/migration-keys.txt) must match the SHA-256 pinned for its file name in PIN_FILE
(default tests/fixtures/migration-keys.sha256, which pins only the committed fixture; a fixture of
your own keys needs a PIN_FILE of your own, in sha256sum format). The listing records the given
fixture's file name and SHA-256. Offline; nothing is fetched.

The listing holds results derived from the Unicode Character Database, so it carries the Unicode
licence: its "licence" field holds the text of LICENSE-UNICODE and that file's SHA-256.

For every key it shows the exact output bytes of each function under both versions and the
boundary offsets of both versions' segmentation, in separate categories:

- normalization: nfc, nfd, nfkc, nfkd;
- case_folding: casefold, default_caseless_key (D144), canonical_caseless_key (D145),
  compatibility_caseless_key (D146), identifier_caseless_key (D147, compared only when both builds
  have it) and nfkc_then_casefold (Python's normalize("NFKC", s).casefold());
- classification: is_other, is_python_whitespace and decimal_digit_value of each scalar, and the
  UNICODE_VERSION each build states;
- segmentation: grapheme_boundaries, grapheme_count, word_boundaries, segment_count and
  word_count, under each version's rule profile, with the per-scalar property values the rules
  read (Grapheme_Cluster_Break, Indic_Conjunct_Break, Extended_Pictographic, Word_Break) shown
  beside them;
- equality_classes: for each key function (the normalization and case_folding functions), the
  keys whose whole-string results are equal under one version, and which pairs of keys stop
  comparing equal (separated) or start comparing equal (newly_colliding).

Every whole-string result comes from running each build on the whole string. Nothing is inferred
from single scalars: for each function the report also runs both builds on every scalar of the
fixture alone, and shows, per key, whether every scalar's own result is unchanged
(scalars_individually_unchanged) next to whether the whole-string result changed, so a consumer
can see where the two disagree.

It reports; it decides nothing. It names no identity rule, recommends no action, rewrites no key
and substitutes no version. Exit status 0 means the report was written.
"""

import hashlib
import importlib.util
import json
from pathlib import Path
import subprocess
import sys

HERE = Path(__file__).resolve().parent
sys.dont_write_bytecode = True


def load(name):
    spec = importlib.util.spec_from_file_location(name, HERE / f"{name}.py")
    module = importlib.util.module_from_spec(spec)
    spec.loader.exec_module(module)
    return module


ucdlib = load("generate_ucd")

FORMAT = 1
FIXTURE = HERE / "tests" / "fixtures" / "migration-keys.txt"
FIXTURE_PIN = HERE / "tests" / "fixtures" / "migration-keys.sha256"
LICENCE = HERE / "LICENSE-UNICODE"
OPTIONS = ("--json", "--fixture", "--fixture-pin")
KINDS = ("name", "identifier", "form-field")
CATEGORIES = {
    "normalization": ["nfc", "nfd", "nfkc", "nfkd"],
    "case_folding": ["casefold", "default_caseless_key", "canonical_caseless_key", "compatibility_caseless_key",
                     "identifier_caseless_key", "nfkc_then_casefold"],
    "classification": ["is_other", "is_python_whitespace", "decimal_digit_value"],
    "segmentation": ["grapheme_boundaries", "grapheme_count", "word_boundaries", "segment_count", "word_count"],
}
KEY_FUNCTIONS = CATEGORIES["normalization"] + CATEGORIES["case_folding"]
TEXT_FIELDS = ["nfc", "nfd", "nfkc", "nfkd", "casefold", "nfkc_then_casefold", "default_caseless_key",
               "canonical_caseless_key", "compatibility_caseless_key"]
DESCRIBE = ["unicode_version", "grapheme_unicode_version", "grapheme_rule_profile", "word_unicode_version",
            "word_rule_profile", "identifier_key"]


class ReportError(SystemExit):
    pass


def sha256(data):
    return hashlib.sha256(data).hexdigest()


# ---------------------------------------------------------------------------------------------
# Inputs


def read_fixture(path, pin_path):
    """[(id, kind, text, note)] of the fixture, after checking its pinned SHA-256."""
    data = Path(path).read_bytes()
    pins = {}
    for line in Path(pin_path).read_text().splitlines():
        digest, _, name = line.partition("  ")
        if len(digest) != 64 or not name or name in pins:
            raise ReportError(f"migration_report: {Path(pin_path).name} is not one 'SHA256  NAME' line per file")
        pins[name] = digest
    name = Path(path).name
    if name not in pins:
        raise ReportError(f"migration_report: {name} is not pinned in {Path(pin_path).name}")
    if sha256(data) != pins[name]:
        raise ReportError(f"migration_report: {name} does not match its SHA-256 in {Path(pin_path).name}")
    keys, ids, texts = [], set(), set()
    for number, line in enumerate(data.decode("ascii").splitlines(), 1):
        if not line.strip() or line.startswith("#"):
            continue
        fields = [f.strip() for f in line.split(";", 3)]
        if len(fields) != 4 or fields[1] not in KINDS or not fields[2]:
            raise ReportError(f"migration_report: {name} line {number} is not ID ; KIND ; SCALARS ; NOTE")
        text = "".join(chr(int(h, 16)) for h in fields[2].split())
        if any(0xD800 <= ord(c) <= 0xDFFF for c in text):
            raise ReportError(f"migration_report: {name} line {number} holds a surrogate")
        if fields[0] in ids or text in texts:
            raise ReportError(f"migration_report: {name} line {number} repeats a key or an ID")
        ids.add(fields[0])
        texts.add(text)
        keys.append((fields[0], fields[1], text, fields[3]))
    return keys, name, sha256(data)


def licence():
    """The Unicode licence the listing carries: LICENSE-UNICODE's text and SHA-256."""
    data = LICENCE.read_bytes()
    return {"file": LICENCE.name, "sha256": sha256(data), "text": data.decode("utf-8"),
            "notice": "The results in this listing are derived from the Unicode Character Database and are "
                      "distributed under the Unicode License v3 that follows in text."}


def assigned_scalars(version, directory):
    """The set of code points assigned (gc not Cn) in VERSION's UnicodeData.txt, read after its
    digest check, and that file's SHA-256."""
    text = ucdlib.read_input(version, directory, "UnicodeData.txt")
    assigned, first = set(), None
    for fields in ucdlib.data_rows(text):
        cp, name = int(fields[0], 16), fields[1]
        if name.endswith(", First>"):
            first = cp
            continue
        assigned.update(range(first, cp + 1) if name.endswith(", Last>") else (cp,))
        first = None
    return assigned, sha256(text.encode())


def expected_profiles(version):
    """(grapheme rule profile, word rule profile) the generators name for VERSION; a version
    without both is refused (no report for an incomplete combination)."""
    grapheme = load("generate_grapheme").PROFILES.get(version)
    word = load("generate_word").PROFILES.get(version)
    if not grapheme or not word:
        missing = " and ".join(n for n, p in (("grapheme", grapheme), ("word", word)) if not p)
        raise ReportError(f"migration_report: refusing Unicode {version}: no {missing} rule profile, so no "
                          "complete build of that version exists to report on")
    return grapheme["profile"], word["profile"]


def describe(probe, version):
    """What the probe states about its build; refused unless every crate is VERSION with its
    rule profiles."""
    result = subprocess.run([str(probe), "--describe"], stdout=subprocess.PIPE, stderr=subprocess.PIPE)
    if result.returncode != 0:
        raise ReportError(f"migration_report: {probe} --describe exited {result.returncode}")
    facts = dict(line.split(" ", 1) for line in result.stdout.decode().splitlines())
    if sorted(facts) != sorted(DESCRIBE):
        raise ReportError(f"migration_report: {probe} --describe printed {sorted(facts)}")
    grapheme, word = expected_profiles(version)
    wanted = {"unicode_version": version, "grapheme_unicode_version": version, "word_unicode_version": version,
              "grapheme_rule_profile": grapheme, "word_rule_profile": word}
    for name, value in wanted.items():
        if facts[name] != value:
            raise ReportError(f"migration_report: the probe given for Unicode {version} states {name} "
                              f"{facts[name]}, not {value}; refusing (one data version per build)")
    if facts["identifier_key"] not in ("built", "absent"):
        raise ReportError(f"migration_report: {probe} states identifier_key {facts['identifier_key']}")
    return facts


def run_probe(probe, texts, identifier):
    """{text: {function: result}} from one build. Text results are bytes; per-scalar results are
    lists; boundaries are lists of offsets; counts are integers."""
    stream = b"".join(len(t.encode()).to_bytes(4, "big") + t.encode() for t in texts)
    result = subprocess.run([str(probe), "--stream"], input=stream, stdout=subprocess.PIPE, stderr=subprocess.PIPE)
    if result.returncode != 0:
        raise ReportError(f"migration_report: {probe} --stream exited {result.returncode}: "
                          f"{result.stderr.decode(errors='replace')[-300:]}")
    data, at = result.stdout, 0

    def take():
        nonlocal at
        n = int.from_bytes(data[at:at + 4], "big")
        value = data[at + 4:at + 4 + n]
        if len(value) != n:
            raise ReportError(f"migration_report: {probe} --stream output ended early")
        at += 4 + n
        return value

    out = {}
    for text in texts:
        record = {name: take() for name in TEXT_FIELDS}
        if identifier:
            record["identifier_caseless_key"] = take()
        classes = take()
        if len(classes) != 3 * len(text):
            raise ReportError(f"migration_report: {probe} gave {len(classes)} classification bytes for "
                              f"{len(text)} scalars")
        record["is_other"] = [bool(b) for b in classes[0::3]]
        record["is_python_whitespace"] = [bool(b) for b in classes[1::3]]
        record["decimal_digit_value"] = [None if b == 255 else b for b in classes[2::3]]
        record["grapheme_boundaries"] = [int(x) for x in take().decode().split(",")]
        record["grapheme_count"] = int(take())
        record["word_boundaries"] = [int(x) for x in take().decode().split(",")]
        record["segment_count"] = int(take())
        record["word_count"] = int(take())
        record["properties"] = take().decode().split(",") if text else []
        out[text] = record
    if at != len(data):
        raise ReportError(f"migration_report: {probe} --stream printed {len(data) - at} bytes too many")
    return out


# ---------------------------------------------------------------------------------------------
# Comparison (pure functions of the two builds' outputs)


def category_of(function):
    for category, functions in CATEGORIES.items():
        if function in functions:
            return category
    raise KeyError(function)


def compared_functions(identifier_old, identifier_new):
    """Every function both builds have, in category order."""
    return [f for fs in CATEGORIES.values() for f in fs
            if f != "identifier_caseless_key" or (identifier_old and identifier_new)]


def key_changes(text, old, new, functions):
    """For one key: {function: (whole-string result changed, every scalar's own result unchanged)},
    where OLD and NEW map each string (the key and each of its scalars alone) to its results."""
    out = {}
    for f in functions:
        whole = old[text][f] != new[text][f]
        alone = all(old[c][f] == new[c][f] for c in text)
        out[f] = (whole, alone)
    return out


def classes(ids, values):
    """The equality classes of the keys IDS under VALUES (a list parallel to IDS): only classes
    of two or more keys, each sorted, in order of their first key."""
    groups = {}
    for i, v in zip(ids, values):
        groups.setdefault(v, []).append(i)
    return [g for g in groups.values() if len(g) > 1]


def equality_changes(ids, old_values, new_values):
    """Which pairs of keys compare equal under one version and not the other, from the
    whole-string results OLD_VALUES and NEW_VALUES (lists parallel to IDS):
    {"old_classes", "new_classes", "separated": pairs equal before and unequal after,
    "newly_colliding": pairs unequal before and equal after}."""
    separated, colliding = [], []
    for a in range(len(ids)):
        for b in range(a + 1, len(ids)):
            before = old_values[a] == old_values[b]
            after = new_values[a] == new_values[b]
            if before and not after:
                separated.append([ids[a], ids[b]])
            elif after and not before:
                colliding.append([ids[a], ids[b]])
    return {"old_classes": classes(ids, old_values), "new_classes": classes(ids, new_values),
            "separated": separated, "newly_colliding": colliding}


# ---------------------------------------------------------------------------------------------
# The report


def scalars_hex(text):
    return " ".join(f"{ord(c):04X}" for c in text)


def shown(function, value):
    """A result as the JSON listing shows it: text results as their UTF-8 bytes in hex and as
    code points; per-scalar results, offsets and counts as they are."""
    if isinstance(value, bytes):
        return {"utf8": value.hex(), "scalars": scalars_hex(value.decode())}
    return value


def build_report(old_version, new_version, keys, fixture, facts, outputs, assigned, ucd_digests):
    """The listing. FIXTURE is (file name, SHA-256) of the fixture the keys were read from."""
    identifier_old = facts["old"]["identifier_key"] == "built"
    identifier_new = facts["new"]["identifier_key"] == "built"
    functions = compared_functions(identifier_old, identifier_new)
    old, new = outputs["old"], outputs["new"]
    ids = [k[0] for k in keys]
    records, summary = [], {}
    demonstrations = {"whole_changed_scalars_unchanged": [], "whole_unchanged_scalar_changed": [],
                      "segmentation_changed_properties_unchanged": [],
                      "segmentation_unchanged_properties_changed": []}
    for category, fs in CATEGORIES.items():
        summary[category] = {f: {"keys_changed": 0, "keys_changed_with_every_scalar_unchanged": 0}
                             for f in fs if f in functions}
    for id_, kind, text, note in keys:
        changes = key_changes(text, old, new, functions)
        results = {}
        for category, fs in CATEGORIES.items():
            results[category] = {}
            for f in fs:
                if f not in functions:
                    continue
                whole, alone = changes[f]
                results[category][f] = {"old": shown(f, old[text][f]), "new": shown(f, new[text][f]),
                                        "changed": whole, "scalars_individually_unchanged": alone}
                if whole:
                    summary[category][f]["keys_changed"] += 1
                if whole and alone:
                    summary[category][f]["keys_changed_with_every_scalar_unchanged"] += 1
                    demonstrations["whole_changed_scalars_unchanged"].append([id_, f])
                if not whole and not alone:
                    demonstrations["whole_unchanged_scalar_changed"].append([id_, f])
        properties_changed = old[text]["properties"] != new[text]["properties"]
        results["segmentation"]["properties"] = {"old": old[text]["properties"], "new": new[text]["properties"],
                                                 "changed": properties_changed}
        segmentation_changed = any(results["segmentation"][f]["changed"] for f in CATEGORIES["segmentation"])
        if segmentation_changed and not properties_changed:
            demonstrations["segmentation_changed_properties_unchanged"].append(id_)
        if properties_changed and not segmentation_changed:
            demonstrations["segmentation_unchanged_properties_changed"].append(id_)
        if identifier_old != identifier_new:
            side = "old" if identifier_old else "new"
            results["case_folding"]["identifier_caseless_key"] = {
                side: shown("identifier_caseless_key", outputs[side][text]["identifier_caseless_key"]),
                "compared": False}
        records.append({
            "id": id_, "kind": kind, "note": note, "scalars": scalars_hex(text), "utf8": text.encode().hex(),
            "newly_assigned": [f"{ord(c):04X}" for c in text if ord(c) not in assigned["old"]
                               and ord(c) in assigned["new"]],
            "unassigned_in_new": [f"{ord(c):04X}" for c in text if ord(c) not in assigned["new"]],
            "categories_changed": [c for c in CATEGORIES if any(results[c][f]["changed"] for f in CATEGORIES[c]
                                                               if f in functions)],
            "results": results,
        })
    equality = {}
    for f in KEY_FUNCTIONS:
        if f not in functions:
            continue
        found = equality_changes(ids, [old[k[2]][f] for k in keys], [new[k[2]][f] for k in keys])
        # Pairs whose equality changed although every scalar of both keys has the same result
        # alone under both versions: a per-scalar comparison would have missed them.
        texts = {k[0]: k[2] for k in keys}
        found["changed_pairs_with_every_scalar_unchanged"] = [
            pair for pair in found["separated"] + found["newly_colliding"]
            if all(old[c][f] == new[c][f] for i in pair for c in texts[i])]
        equality[f] = found
    if identifier_old != identifier_new:
        built = old_version if identifier_old else new_version
        equality["identifier_caseless_key"] = {"compared": False, "built_for": built}
    return {
        "tool": "migration_report", "format": FORMAT, "licence": licence(),
        "fixture": {"name": fixture[0], "sha256": fixture[1], "keys": len(keys),
                    "scalars": len({c for k in keys for c in k[2]})},
        "versions": {"old": dict(facts["old"], unicode_data_sha256=ucd_digests["old"]),
                     "new": dict(facts["new"], unicode_data_sha256=ucd_digests["new"])},
        "categories": {c: [f for f in fs if f in functions] for c, fs in CATEGORIES.items()},
        "unicode_version": {"old": facts["old"]["unicode_version"], "new": facts["new"]["unicode_version"]},
        "summary": summary,
        "equality_classes": equality,
        "whole_string_against_per_scalar": demonstrations,
        "keys": records,
    }


def summary_lines(report):
    old, new = report["unicode_version"]["old"], report["unicode_version"]["new"]
    keys = report["keys"]
    lines = [f"migration_report: Unicode {old} -> {new}: {len(keys)} synthetic keys "
             f"({report['fixture']['scalars']} distinct scalars; fixture SHA-256 {report['fixture']['sha256'][:16]}), "
             f"{sum(1 for k in keys if k['newly_assigned'])} keys hold scalars newly assigned in {new}"]
    for category in ("normalization", "case_folding", "classification", "segmentation"):
        parts = ", ".join(f"{f} {v['keys_changed']}" for f, v in report["summary"][category].items())
        lines.append(f"migration_report: {category}: keys whose result changed: {parts}")
    lines.append(f"migration_report: classification: UNICODE_VERSION {old} -> {new}")
    eq = report["equality_classes"]
    compared = [f for f in eq if eq[f].get("compared", True)]
    lines.append("migration_report: equality classes: " + ", ".join(
        f"{f} {len(eq[f]['separated'])} separated / {len(eq[f]['newly_colliding'])} newly colliding"
        for f in compared))
    lines.append(f"migration_report: equality classes in all: "
                 f"{sum(len(eq[f]['separated']) for f in compared)} separated pairs and "
                 f"{sum(len(eq[f]['newly_colliding']) for f in compared)} newly colliding pairs over {len(compared)} "
                 "key functions")
    if "identifier_caseless_key" not in compared:
        lines.append(f"migration_report: identifier_caseless_key: built for "
                     f"{eq['identifier_caseless_key']['built_for']} only, so not compared")
    demo = report["whole_string_against_per_scalar"]
    pairs = sum(len(eq[f]["changed_pairs_with_every_scalar_unchanged"]) for f in compared)
    by_category = ", ".join(f"{c} {sum(1 for _, f in demo['whole_changed_scalars_unchanged'] if category_of(f) == c)}"
                            for c in report["summary"])
    lines.append(f"migration_report: whole strings against single scalars: "
                 f"{len(demo['whole_changed_scalars_unchanged'])} key results changed although every scalar's own "
                 f"result is unchanged ({by_category}), {pairs} key pairs changed equality although every scalar's own result is "
                 f"unchanged, and {len(demo['whole_unchanged_scalar_changed'])} key results are unchanged although a "
                 f"scalar's own result changed")
    lines.append(f"migration_report: segmentation against the property values of single scalars: "
                 f"{len(demo['segmentation_changed_properties_unchanged'])} keys changed segmentation with every "
                 f"scalar's properties unchanged, {len(demo['segmentation_unchanged_properties_changed'])} kept "
                 f"their segmentation although a scalar's properties changed")
    changed = sum(1 for k in keys if k["categories_changed"])
    lines.append(f"migration_report: {changed} of {len(keys)} keys changed in at least one category; "
                 "the report decides nothing (no identity rule, no action, no rewritten key)")
    return lines


def parse(argv):
    """(the six positional arguments, {option: value}); each option at most once, --json
    required, --fixture-pin only with --fixture."""
    usage = ReportError(__doc__.split("\n\n")[1])
    if len(argv) < 8 or len(argv) % 2:
        raise usage
    given = {}
    for flag, value in zip(argv[6::2], argv[7::2]):
        if flag not in OPTIONS or flag in given:
            raise usage
        given[flag] = value
    if "--json" not in given or ("--fixture-pin" in given and "--fixture" not in given):
        raise usage
    return argv[:6], given


def main(argv):
    (old_version, old_probe, old_dir, new_version, new_probe, new_dir), given = parse(argv)
    out = Path(given["--json"])
    fixture = Path(given.get("--fixture", FIXTURE))
    fixture_pin = Path(given.get("--fixture-pin", FIXTURE_PIN))
    if out.exists():
        raise ReportError(f"migration_report: {out} already exists; a listing is never replaced")
    if old_version == new_version:
        raise ReportError(f"migration_report: both versions are {old_version}; give two different versions")
    for version in (old_version, new_version):
        ucdlib.manifest(version, "sources")
    keys, fixture_name, digest = read_fixture(fixture, fixture_pin)
    facts = {"old": describe(old_probe, old_version), "new": describe(new_probe, new_version)}
    assigned_old, digest_old = assigned_scalars(old_version, old_dir)
    assigned_new, digest_new = assigned_scalars(new_version, new_dir)
    texts = [k[2] for k in keys]
    texts += sorted({c for t in texts for c in t} - set(texts))
    outputs = {side: run_probe(probe, texts, facts[side]["identifier_key"] == "built")
               for side, probe in (("old", old_probe), ("new", new_probe))}
    report = build_report(old_version, new_version, keys, (fixture_name, digest), facts, outputs,
                          {"old": assigned_old, "new": assigned_new}, {"old": digest_old, "new": digest_new})
    data = (json.dumps(report, indent=1, sort_keys=True, ensure_ascii=True) + "\n").encode()
    with open(out, "xb") as handle:
        handle.write(data)
    for line in summary_lines(report):
        print(line)
    print(f"migration_report: wrote {out.name} ({len(data)} bytes, SHA-256 {sha256(data)})")


if __name__ == "__main__":
    main(sys.argv[1:])
