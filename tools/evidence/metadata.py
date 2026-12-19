"""Read the pinned Rattle rules and validate the proof actions used by verify.sh."""

import json
import os
import re
import subprocess
import sys
import xml.etree.ElementTree as ET

from check import STEPS, output, theorem_flags

KINDS = "^_(library|binary|hosted_binary|conditional_binary) rule$"


def bazel(command, *args):
    checkout = os.environ.get("RATTLE_CHECKOUT")
    override = [f"--override_module=rattle={checkout}"] if checkout else []
    return output(os.environ["BAZEL"], command, *override, *args)


def catalogue(requested):
    for label in requested:
        if not re.fullmatch(r"//[a-zA-Z0-9_./-]*:[a-zA-Z0-9_.-]+", label):
            raise ValueError(f"expected //package:name, got {label}")
    packages = sorted({t.split(":")[0] + ":*" for t in requested})
    scope = "set(" + " ".join(packages) + ")" if requested else "//..."
    data = bazel("query", "--output=xml", "--xml:default_values", f'kind("{KINDS}", {scope})')
    root = ET.fromstring(data)
    rules = {r.attrib["name"]: r for r in root.findall("rule")}
    if not rules or len(rules) != len(root):
        raise ValueError("empty or malformed rule catalogue")
    targets = requested or sorted(t for t in rules if not t.endswith((".tests", ".crate", "_shims_crate")))
    if not targets:
        raise ValueError("no crates discovered")
    for target in targets:
        rule = rules[target]
        kind = rule.attrib["class"]
        if not re.fullmatch(KINDS, kind + " rule"):
            raise ValueError(f"unexpected target kind {kind}")
        crate = target
        if kind in ("_hosted_binary", "_conditional_binary"):
            crate = rule.find("label[@name='crate']").attrib["value"]
        tests = rules[crate].find("label[@name='with_tests']").attrib["value"]
        enabled = kind != "_hosted_binary"
        for name in dict.fromkeys((crate, tests, target)):
            if kind == "_hosted_binary" and name == target:
                continue
            flags = ["proved"] if name != crate and name == target else ["proved", "proves_on_build"]
            for flag in flags:
                value = rules[name].find(f"boolean[@name='{flag}']").attrib["value"]
                if value not in ("true", "false"):
                    raise ValueError(f"invalid {flag} on {name}")
                enabled &= value == "true"
        if len({crate, tests}) != 2 or not tests.endswith(".tests"):
            raise ValueError(f"invalid test target for {target}")
        declared = {name: declared_flags(rules[name]) for name in {target, crate, tests}}
        yield target, kind, crate, tests, int(enabled), json.dumps(declared, separators=(",", ":"))


def declared_flags(rule):
    flags = {}
    for attr, flag in [("unproved", "--unproved-module"), ("axioms", "--axiom")]:
        values = [v.attrib["value"] for v in rule.findall(f"list[@name='{attr}']/string")]
        if values:
            flags[flag] = sorted(set(values))
    return flags


def sorted_flags(flags):
    return {key: sorted(values) for key, values in flags.items()}


def proof_actions(graph):
    """Retain individual target IDs so a second configuration cannot mask a missing step."""
    names = {t["id"]: t["label"] for t in graph["targets"]}
    steps = {key: set() for key in names}
    exceptions = {}
    for action in graph["actions"]:
        key, step = action["targetId"], action["mnemonic"]
        steps[key].add(step)
        if step in ("RattleTheorem", "RattleVerdict"):
            command = step[6:].lower()
            for flag, values in theorem_flags(action["arguments"], command).items():
                if values:
                    exceptions.setdefault(names[key], {}).setdefault(flag, set()).update(values)
    return names, steps, exceptions


def direct(target, kind, crate, tests, declared):
    scope = "set(" + " ".join(sorted({target, crate, tests})) + ")"
    graph = json.loads(bazel("aquery", "--output=jsonproto", f'mnemonic("Rattle.*", {scope})'))
    names, steps, exceptions = proof_actions(graph)
    required = {crate: set(STEPS), tests: STEPS - {"RattleTyping"}}
    if kind == "_binary":
        required[crate].remove("RattleTyping")
    if kind != "_library":
        required.setdefault(target, set()).add("RattleVerdict")
    if set(names.values()) != set(required):
        raise ValueError(f"incomplete targets for {target}")
    for key, name in names.items():
        if sorted_flags(exceptions.get(name, {})) != declared[name]:
            raise ValueError(f"declared and observed exceptions disagree for {name}")
        missing = required[name] - steps[key]
        if missing:
            raise ValueError(f"{name} missing {sorted(missing)}")
    for flag in ("--axiom", "--unproved-module"):
        values = {v for row in exceptions.values() for v in row.get(flag, ())}
        print(",".join(sorted(values)) or "none")


if __name__ == "__main__":
    try:
        if sys.argv[1] == "list":
            for row in catalogue(sys.argv[2:]):
                print(*row)
        else:
            direct(*sys.argv[2:6], json.loads(sys.argv[6]))
    except (OSError, ValueError, KeyError, TypeError, AttributeError, ET.ParseError,
            subprocess.CalledProcessError) as error:
        sys.exit(f"Evidence unavailable: {error}")
