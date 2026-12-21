"""Which scalars change, under each public transform and property, between two Unicode versions.

Usage:
  python3 -I unicode/version_diff.py OLD_VERSION OLD_UCD_DIR NEW_VERSION NEW_UCD_DIR [--json FILE]
  python3 -I unicode/version_diff.py --cross-check VERSION UCD_DIR UNICODE_CHECK [GRAPHEME_CHECK]

Offline, official files only: each UCD_DIR holds the files of versions/VERSION/sources.sha256
(and, for the grapheme rules report, GraphemeBreakTest.txt of fixtures.sha256), checked against
those digests. It never imports unicodedata. The per-scalar model is generate_ucd.py's (the code
that builds the tables), loaded by path.

For every Unicode scalar value (surrogates are not scalars) it compares, between the versions:
nfc, nfkc, casefold and nfkc_then_casefold of the one-scalar string, is_other,
is_python_whitespace, decimal_digit_value, the grapheme properties (Grapheme_Cluster_Break and
Extended_Pictographic, the values grapheme_cluster_break and is_extended_pictographic report), and
Indic_Conjunct_Break (indic_conjunct_break; None for every scalar of a version whose grapheme rule
profile has no GB9c, such as 15.0.0, which has no such property).
Each difference is put in one class:

- newly_assigned: the scalar is unassigned (gc=Cn) in OLD and assigned in NEW;
- changed: assigned in both versions, and the result differs;
- unassigned_in_new: assigned in OLD, unassigned in NEW;
- unassigned_both: unassigned in both, and the result still differs (property files may list
  unassigned code points).

It also counts what would change results on strings of scalars assigned in OLD beyond their own
one-scalar results: changed canonical combining classes, changed decomposition mappings, and new
composition pairs whose two parts were both assigned in OLD. It reports the invariants the bounded
API relies on (generate.py's assertions) as measured for each version, and, when both test files
are present, the grapheme rules: how many lines of NEW's GraphemeBreakTest.txt OLD's rules get
wrong with NEW's properties (what keeping the old rules with the new data would do; the keys
grapheme_rules.rules, .OLD and .NEW, with the meaning they had before rule profiles existed), and,
under grapheme_rules.profiles, for each version with a grapheme rule profile, how many lines of its
own file that profile's rules get wrong (it must be none, or the report stops). A version without
a profile is reported there as unsupported.

This is information for a consumer's own migration. It recommends nothing and rewrites nothing.

--cross-check compares this model, for VERSION, with a built library on every scalar: the
UNICODE_CHECK binary of tests/main.rs (its default and --ucd streams) and, when given, the
GRAPHEME_CHECK binary of tests/grapheme.rs (--ucd).
"""

import hashlib
import importlib.util
import io
import json
from pathlib import Path
import subprocess
import sys

HERE = Path(__file__).resolve().parent
sys.dont_write_bytecode = True
_spec = importlib.util.spec_from_file_location("generate_ucd", HERE / "generate_ucd.py")
ucdlib = importlib.util.module_from_spec(_spec)
_spec.loader.exec_module(ucdlib)

PROPERTIES = ["nfc", "nfkc", "casefold", "nfkc_then_casefold", "is_other", "is_python_whitespace",
              "decimal_digit_value", "grapheme", "indic_conjunct_break"]
CLASSES = ["newly_assigned", "changed", "unassigned_in_new", "unassigned_both"]
GCB_NAMES = ["Other", "CR", "LF", "Control", "Extend", "ZWJ", "Regional_Indicator", "Prepend", "SpacingMark",
             "L", "V", "T", "LV", "LVT"]
INCB_NAMES = ["None", "Linker", "Consonant", "Extend"]


def profile(version):
    """The grapheme rule profile of `version` (generate_grapheme.PROFILES), or None."""
    return ucdlib.load("generate_grapheme").PROFILES.get(version) if version in ucdlib.GRAPHEME_RULES else None


def scalars():
    return (cp for cp in range(0x110000) if not 0xD800 <= cp <= 0xDFFF)


class Model:
    def __init__(self, version, directory, incb=True):
        """`incb=False` leaves Indic_Conjunct_Break out (None for every scalar) and does not read
        DerivedCoreProperties.txt: only for --cross-check without a grapheme binary, which never
        compares it."""
        self.version = version
        self.directory = Path(directory)
        self.ucd = ucdlib.Ucd(version, directory)
        # The files this model reads (the manifest also lists generate_word.py's input).
        self.profile = profile(version)
        grapheme = ucdlib.grapheme_sources(version) if self.profile and incb else ucdlib.GRAPHEME_SOURCES
        self.inputs = {name: digest for name, digest in ucdlib.manifest(version, "sources").items()
                       if name in ucdlib.TRANSFORM_SOURCES + grapheme}
        self.gcb = {}
        for fields in ucdlib.data_rows(ucdlib.read_input(version, directory, "GraphemeBreakProperty.txt")):
            for cp in ucdlib.code_range(fields[0]):
                self.gcb[cp] = fields[1]
        self.pictographic = set()
        for fields in ucdlib.data_rows(ucdlib.read_input(version, directory, "emoji-data.txt")):
            if fields[1] == "Extended_Pictographic":
                self.pictographic.update(ucdlib.code_range(fields[0]))
        self.incb = {}
        if incb and self.profile and self.profile["gb9c"]:
            for fields in ucdlib.data_rows(ucdlib.read_input(version, directory, "DerivedCoreProperties.txt")):
                if fields[1] == "InCB":
                    for cp in ucdlib.code_range(fields[0]):
                        self.incb[cp] = fields[2]

    def normalized(self, cp, compatibility):
        u = self.ucd
        if cp not in u.decomposition and not ucdlib.S_BASE <= cp < ucdlib.S_BASE + ucdlib.S_COUNT:
            return chr(cp)
        return u.normalize(chr(cp), compatibility)

    def results(self, cp):
        u = self.ucd
        nfkc = self.normalized(cp, True)
        return {
            "nfc": self.normalized(cp, False),
            "nfkc": nfkc,
            "casefold": u.casefold(chr(cp)),
            "nfkc_then_casefold": u.casefold(nfkc),
            "is_other": u.is_other(cp),
            "is_python_whitespace": u.is_python_whitespace(cp),
            "decimal_digit_value": u.decimal[cp] if u.category[cp] == "Nd" else None,
            "grapheme": self.gcb.get(cp, "Other") + ("+Extended_Pictographic" if cp in self.pictographic else ""),
            "indic_conjunct_break": self.incb.get(cp, "None"),
        }

    def invariants(self):
        u = self.ucd
        expansion, composite, empty_folds = (0, 1, 0), (0, 0), 0
        for cp in scalars():
            size = len(chr(cp).encode())
            if cp in u.decomposition or ucdlib.S_BASE <= cp < ucdlib.S_BASE + ucdlib.S_COUNT:
                for compatibility in (False, True):
                    n = len(u.full_decomposition(cp, compatibility))
                    if n * expansion[1] > expansion[0] * size:
                        expansion = (n, size, cp)
            empty_folds += u.casefold(chr(cp)) == ""
        for parts, cp in u.compose_pairs.items():
            n = len(u.full_decomposition(cp, False))
            if n > composite[0]:
                composite = (n, cp)
        hangul = max(len(u.full_decomposition(cp, False)) for cp in range(ucdlib.S_BASE, ucdlib.S_BASE + ucdlib.S_COUNT))
        nd = [cp for cp in scalars() if u.category[cp] == "Nd"]
        return {
            "max_decomposed_scalars_per_utf8_byte": {"scalars": expansion[0], "bytes": expansion[1],
                                                     "at": f"U+{expansion[2]:04X}", "bound": ucdlib.MAX_SCALARS_PER_INPUT_BYTE},
            "max_full_canonical_decomposition_of_a_composite": {"scalars": max(composite[0], hangul),
                                                                "pair_composite_at": f"U+{composite[1]:04X}",
                                                                "bound": ucdlib.MAX_DECOMPOSED_PER_OUTPUT_SCALAR},
            "scalars_folded_to_nothing": empty_folds,
            "nd_scalars": len(nd),
            "digit_runs_of_ten": sum(1 for cp in nd if u.decimal[cp] == 0),
        }


def label(cp):
    return f"U+{cp:04X}"


def grapheme_rules_failures(model, test_text, gb9c):
    """Lines of a GraphemeBreakTest.txt that the default rules of src/grapheme.rs get wrong with
    this model's properties: GB3 to GB13 (UAX #29 revision 41, profile uax29-r41) and, when
    `gb9c`, also GB9c of revision 49 (profile uax29-r49)."""
    def prop(cp):
        return model.gcb.get(cp, "Other")

    failures, lines = [], 0
    for number, line in enumerate(test_text.splitlines(), 1):
        line = line.partition("#")[0].strip()
        if not line:
            continue
        lines += 1
        tokens = line.split()
        cps = [int(t, 16) for t in tokens[1::2]]
        want = [i for i, t in enumerate(tokens[0::2]) if t == "\u00f7"]
        got, pict, ri, previous, linker = [0], 0, 0, None, False
        for i, cp in enumerate(cps):
            p = prop(cp)
            conjunct = model.incb.get(cp, "None")
            if i:
                if previous == "CR" and p == "LF":
                    joined = True
                elif previous in ("Control", "CR", "LF") or p in ("Control", "CR", "LF"):
                    joined = False
                elif previous == "L" and p in ("L", "V", "LV", "LVT"):
                    joined = True
                elif previous in ("LV", "V") and p in ("V", "T"):
                    joined = True
                elif previous in ("LVT", "T") and p == "T":
                    joined = True
                elif p in ("Extend", "ZWJ", "SpacingMark") or previous == "Prepend":
                    joined = True
                elif gb9c and linker and conjunct == "Consonant":
                    joined = True
                elif pict == 2 and cp in model.pictographic:
                    joined = True
                elif previous == "Regional_Indicator" and p == "Regional_Indicator" and ri % 2 == 1:
                    joined = True
                else:
                    joined = False
                if not joined:
                    got.append(i)
            if cp in model.pictographic:
                pict = 1
            elif p == "Extend" and pict == 1:
                pict = 1
            elif p == "ZWJ" and pict == 1:
                pict = 2
            else:
                pict = 0
            ri = ri + 1 if p == "Regional_Indicator" else 0
            linker = conjunct == "Linker" or (conjunct == "Extend" and linker)
            previous = p
        got.append(len(cps))
        if got != want:
            failures.append(number)
    return lines, failures


def diff(old, new):
    report = {
        "old": {"version": old.version, "inputs": old.inputs},
        "new": {"version": new.version, "inputs": new.inputs},
        "newly_assigned_scalars": 0,
        "properties": {p: {c: [] for c in CLASSES} for p in PROPERTIES},
    }
    for cp in scalars():
        was, now = old.ucd.assigned(cp), new.ucd.assigned(cp)
        cls = ("changed" if now else "unassigned_in_new") if was else ("newly_assigned" if now else "unassigned_both")
        report["newly_assigned_scalars"] += cls == "newly_assigned"
        a = old.results(cp)
        b = new.results(cp)
        for p in PROPERTIES:
            if a[p] != b[p]:
                report["properties"][p][cls].append([label(cp), a[p], b[p]])
    o, n = old.ucd, new.ucd
    assigned_old = [cp for cp in scalars() if o.assigned(cp)]
    report["strings_of_old_scalars"] = {
        "ccc_changed": [label(cp) for cp in assigned_old if o.ccc[cp] != n.ccc[cp]],
        "decomposition_changed": [label(cp) for cp in assigned_old
                                  if o.decomposition.get(cp) != n.decomposition.get(cp)],
        "new_pairs_of_old_scalars": [[label(a), label(b), label(c)] for (a, b), c in sorted(n.compose_pairs.items())
                                     if (a, b) not in o.compose_pairs and o.assigned(a) and o.assigned(b)],
        "pairs_removed": [[label(a), label(b), label(c)] for (a, b), c in sorted(o.compose_pairs.items())
                          if n.compose_pairs.get((a, b)) != c],
    }
    report["invariants"] = {old.version: old.invariants(), new.version: new.invariants()}
    tests = {}
    for m in (old, new):
        try:
            tests[m.version] = ucdlib.read_input(m.version, m.directory, "GraphemeBreakTest.txt", "fixtures")
        except SystemExit as missing:
            report["grapheme_rules"] = f"not run: {missing}"
    if len(tests) == 2:
        # The keys the listing had before rule profiles existed keep their meaning: "rules" names
        # OLD's rules, OLD.{lines, wrong} is how many lines of OLD's file they get wrong, and
        # NEW.{lines, wrong, wrong_lines} how many lines of NEW's file they get wrong with NEW's
        # properties. Each version's own profile checked against its own file is added under
        # "profiles".
        if old.profile is None:
            raise SystemExit(f"version_diff: no grapheme rule profile for {old.version}; nothing to compare against")
        profiles = {}
        for m in (old, new):
            if m.profile is None:
                profiles[m.version] = {"profile": None, "supported": False}
                continue
            lines, failures = grapheme_rules_failures(m, tests[m.version], m.profile["gb9c"])
            if failures:
                raise SystemExit(f"version_diff: the rules model of profile {m.profile['profile']} fails "
                                 f"{len(failures)} lines of the {m.version} test file it implements; the report "
                                 "would be wrong")
            profiles[m.version] = {"profile": m.profile["profile"], "annex": m.profile["annex"],
                                   "gb9c": m.profile["gb9c"], "supported": True, "lines": lines, "wrong": 0}
        old_lines = profiles[old.version]["lines"]
        new_lines, new_failures = grapheme_rules_failures(new, tests[new.version], old.profile["gb9c"])
        report["grapheme_rules"] = {
            "rules": rules_name(old.profile),
            old.version: {"lines": old_lines, "wrong": 0},
            new.version: {"lines": new_lines, "wrong": len(new_failures), "wrong_lines": new_failures},
            "profiles": profiles,
        }
    return report


def rules_name(profile):
    """How the listing names a profile's rules ("UAX #29 revision 41, no GB9c" for uax29-r41)."""
    return f"{profile['annex']}, {'GB9c' if profile['gb9c'] else 'no GB9c'}"


def summary(report):
    old, new = report["old"]["version"], report["new"]["version"]
    lines = [f"version_diff: Unicode {old} -> {new}: {report['newly_assigned_scalars']} newly assigned scalars",
             f"  {'property':22} {'changed':>8} {'newly_assigned':>15} {'unassigned_in_new':>18} {'unassigned_both':>16}"]
    for p in PROPERTIES:
        counts = [len(report["properties"][p][c]) for c in CLASSES]
        lines.append(f"  {p:22} {counts[1]:8} {counts[0]:15} {counts[2]:18} {counts[3]:16}")
    s = report["strings_of_old_scalars"]
    lines.append(f"  strings of {old} scalars: {len(s['ccc_changed'])} ccc changed, {len(s['decomposition_changed'])} "
                 f"decompositions changed, {len(s['new_pairs_of_old_scalars'])} new composition pairs of {old} "
                 f"scalars, {len(s['pairs_removed'])} pairs removed or changed")
    for version, values in report["invariants"].items():
        e = values["max_decomposed_scalars_per_utf8_byte"]
        c = values["max_full_canonical_decomposition_of_a_composite"]
        lines.append(f"  invariants {version}: at most {e['scalars']} scalars from {e['bytes']} bytes ({e['at']}; bound "
                     f"{e['bound']} per byte), composite decompositions at most {c['scalars']} (bound {c['bound']}), "
                     f"{values['scalars_folded_to_nothing']} scalars folded to nothing, {values['nd_scalars']} Nd in "
                     f"{values['digit_runs_of_ten']} runs of ten")
    g = report.get("grapheme_rules")
    if isinstance(g, dict):
        lines.append(f"  grapheme rules of src/grapheme.rs ({g['rules']}): {g[old]['wrong']} of {g[old]['lines']} "
                     f"{old} test lines wrong; with {new} properties, {g[new]['wrong']} of {g[new]['lines']} {new} "
                     f"test lines wrong")
        for version in (old, new):
            r = g["profiles"][version]
            lines.append(f"  grapheme rule profile of {version}: {r['profile']} ({r['annex']}, "
                         f"{'GB9c' if r['gb9c'] else 'no GB9c'}): {r['wrong']} of {r['lines']} {version} test lines "
                         "wrong" if r["supported"] else f"  grapheme rule profile of {version}: none (generate_ucd.py "
                         "--grapheme refuses it)")
    elif g:
        lines.append(f"  grapheme rules: {g}")
    return "\n".join(lines)


def listing(report):
    """The machine-readable listing of a report, as --json writes it (pinned for 15.0.0 -> 18.0.0 in
    versions/18.0.0/reports.sha256)."""
    return json.dumps(report, ensure_ascii=True, indent=1, sort_keys=True).encode()


def read_string(stream, where):
    n = int.from_bytes(stream.read(4), "big")
    data = stream.read(n)
    if len(data) != n:
        raise SystemExit(f"version_diff: stream ended at {where}")
    return data.decode()


def cross_check(version, directory, binary, grapheme_binary=None):
    model = Model(version, directory, incb=grapheme_binary is not None)
    default = io.BytesIO(subprocess.run([binary], input=b"", stdout=subprocess.PIPE, check=True,
                                        timeout=1200).stdout)
    independent = io.BytesIO(subprocess.run([binary, "--ucd"], input=b"", stdout=subprocess.PIPE, check=True,
                                            timeout=1200).stdout)
    pict = None
    if grapheme_binary:
        pict = io.BytesIO(subprocess.run([grapheme_binary, "--ucd"], input=b"", stdout=subprocess.PIPE,
                                         check=True, timeout=1200).stdout)
    count = 0
    for cp in scalars():
        want = model.results(cp)
        digit = want["decimal_digit_value"]
        flags = want["is_other"] + 2 * want["is_python_whitespace"]
        got = {}
        got["digit"] = default.read(1)[0]
        got["flags"] = default.read(1)[0]
        default.read(1)  # ASCII digit value (not a version-dependent property)
        got["nfkc"] = read_string(default, label(cp))
        got["nfkc_then_casefold"] = read_string(default, label(cp))
        got["nfc"] = read_string(default, label(cp))
        got["digit_ucd"] = independent.read(1)[0]
        got["casefold"] = read_string(independent, label(cp))
        got["nfc_ucd"] = read_string(independent, label(cp))
        got["nfkc_ucd"] = read_string(independent, label(cp))
        expected = {"digit": 255 if digit is None else digit, "flags": flags, "nfkc": want["nfkc"],
                    "nfkc_then_casefold": want["nfkc_then_casefold"], "nfc": want["nfc"],
                    "digit_ucd": 255 if digit is None else digit, "casefold": want["casefold"],
                    "nfc_ucd": want["nfc"], "nfkc_ucd": want["nfkc"]}
        if pict is not None:
            name, _, flag = want["grapheme"].partition("+")
            got["grapheme"] = pict.read(1)[0]
            expected["grapheme"] = (GCB_NAMES.index(name) + (16 if flag else 0)
                                    + 32 * INCB_NAMES.index(want["indic_conjunct_break"]))
        for key, value in expected.items():
            if got[key] != value:
                raise SystemExit(f"version_diff: the model of Unicode {version} and the built library disagree at "
                                 f"{label(cp)} on {key}: model {value!r}, library {got[key]!r}")
        count += 1
    print(f"version_diff: the model of Unicode {version} matched the built library on {count} scalars for nfc, nfkc, "
          f"casefold, nfkc_then_casefold, is_other, is_python_whitespace and decimal_digit_value"
          + (" and the grapheme properties (Indic_Conjunct_Break included)" if pict is not None else ""))


def main(argv):
    if argv[:1] == ["--cross-check"] and len(argv) in (4, 5):
        cross_check(argv[1], argv[2], argv[3], argv[4] if len(argv) == 5 else None)
        return
    json_path = None
    if "--json" in argv:
        i = argv.index("--json")
        json_path = argv[i + 1]
        argv = argv[:i] + argv[i + 2:]
    if len(argv) != 4:
        raise SystemExit(__doc__.split("\n\n")[1])
    report = diff(Model(argv[0], argv[1]), Model(argv[2], argv[3]))
    print(summary(report))
    if json_path:
        data = listing(report)
        Path(json_path).write_bytes(data)
        print(f"version_diff: listing written ({len(data)} bytes, SHA-256 {hashlib.sha256(data).hexdigest()})")


if __name__ == "__main__":
    main(sys.argv[1:])
