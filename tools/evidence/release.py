#!/usr/bin/env python3
"""Print or compare a reviewed inventory of a Cascabel application or library."""

import argparse
import difflib
import hashlib
import json
import re
from pathlib import Path
import subprocess
import sys
import xml.etree.ElementTree as ET

import check
from metadata import declared_flags, proof_actions, sorted_flags

NATIVE = {"rust_library", "cc_library", "cc_import"}
RULES = "^(_library|_binary|_conditional_binary|_hosted_binary|rust_library|cc_library|cc_import) rule$"


def inventory(target, xml, graph):
    """Cross-check declared packages against the independent configured action graph."""
    rules = ET.fromstring(xml)
    names, steps, exceptions = proof_actions(graph)
    classes = {r["id"]: r["name"] for r in graph["ruleClasses"]}
    proof_ids = set()
    for item in graph["targets"]:
        kind = classes[item["ruleClassId"]]
        if kind in {"checked_logic", "_shims", "_imports"}:
            continue
        if kind not in {"_library", "_binary", "_conditional_binary"}:
            raise ValueError(f"unsupported action owner {kind} at {item['label']}")
        proof_ids.add(item["id"])
    expected = {}
    foreign = {}
    for rule in rules:
        label = rule.attrib["name"]
        kind = rule.attrib["class"]
        if kind in NATIVE:
            foreign[label] = kind
            continue
        if kind not in {"_library", "_binary", "_conditional_binary"}:
            raise ValueError(f"unsupported release target {label} ({kind})")
        for flag in ["proved"] if kind == "_conditional_binary" else ["proved", "proves_on_build"]:
            if rule.find(f"boolean[@name='{flag}']").attrib["value"] != "true":
                raise ValueError(f"{label} disables {flag}")
        deps = [node.attrib["value"] for node in rule.findall("list[@name='deps']/label")]
        for key in ("crate", "with_tests", "shims"):
            node = rule.find(f"label[@name='{key}']")
            if node is not None and node.get("value"):
                deps.append(node.get("value"))
        expected[label.replace("@rattle//", "@@rattle+//")] = {
            "kind": kind, "requires": sorted(deps),
        }
        action_label = label.replace("@rattle//", "@@rattle+//")
        if declared_flags(rule) != sorted_flags(exceptions.get(action_label, {})):
            raise ValueError(f"{label} declaration and action disagree on exceptions")
    actual = {names[key] for key in proof_ids}
    if target not in expected or actual != set(expected):
        raise ValueError(f"incomplete inventory for {target}: {sorted(actual ^ set(expected))}")
    for key in proof_ids:
        label = names[key]
        kind = expected[label]["kind"]
        if kind == "_conditional_binary":
            required = {"RattleVerdict"}
        elif kind == "_binary":
            required = {"RattleContracts", "RattleTheorem", "RattleVerdict"}
        else:
            required = check.STEPS - {"RattleTyping"} if label.endswith(".tests") else check.STEPS
        missing = required - steps[key]
        if missing:
            raise ValueError(f"{label} missing {sorted(missing)}")
    return {
        "target": target,
        "proof_targets": expected,
        "native_rules": foreign,
        "exceptions": {name: {flag: sorted(values) for flag, values in flags.items()}
                       for name, flags in exceptions.items()},
    }


def foreign_verdict(bazel, override, target):
    files = check.output(bazel, "cquery", override, "--output=files", target).splitlines()
    paths = [Path(p) for p in files if p.endswith(".verdict.axioms")]
    if len(paths) != 1:
        raise ValueError(f"{target} missing unique verdict assumptions")
    root = Path(check.output(bazel, "info", override, "execution_root"))
    data = (root / paths[0]).read_bytes()
    symbols = re.findall(r"^axiom ([^,\n]+),", data.decode(), re.M)
    if not symbols:
        raise ValueError(f"{target} has no readable foreign assumptions")
    return {"sha256": hashlib.sha256(data).hexdigest(), "symbols": sorted(symbols)}


def collect(target):
    bazel, override, revision = check.build(target)
    scope = f'filter("^(//|@@?rattle.*//library/)", kind("{RULES}", deps({target})))'
    xml = check.output(bazel, "query", override, "--output=xml", "--xml:default_values", scope)
    actions = f'mnemonic("Rattle.*", deps({target}))'
    graph = json.loads(check.output(bazel, "aquery", override, "--output=jsonproto", actions))
    result = inventory(target, xml, graph)
    result["contract_locks"] = check.locks_for(result["proof_targets"])
    if result["proof_targets"][target]["kind"] == "_conditional_binary":
        result["foreign_verdict"] = foreign_verdict(bazel, override, target)
    result["rattle"] = revision
    return result


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("target", help="explicit //package:name, independent of the reviewed file")
    group = parser.add_mutually_exclusive_group(required=True)
    group.add_argument("--candidate", action="store_true")
    group.add_argument("--baseline", type=Path)
    args = parser.parse_args()
    try:
        baseline = None if args.candidate else json.loads(args.baseline.read_text())
        if not args.candidate and baseline["target"] != args.target:
            raise ValueError("baseline target mismatch")
        observed = collect(args.target)
        if args.candidate:
            print(check.render(observed), end="")
        elif observed != baseline:
            sys.stderr.writelines(difflib.unified_diff(
                check.render(baseline).splitlines(True), check.render(observed).splitlines(True),
                "reviewed", "observed"))
            return 1
        else:
            print(f"{args.target} matches reviewed evidence including "
                  f"{len(observed['exceptions'])} exception-bearing labels and "
                  f"{len(observed['native_rules'])} local native rules.")
        return 0
    except (OSError, KeyError, TypeError, AttributeError, ValueError, ET.ParseError,
            subprocess.CalledProcessError) as error:
        print(f"Evidence unavailable: {error}", file=sys.stderr)
        return 2


if __name__ == "__main__":
    sys.exit(main())
