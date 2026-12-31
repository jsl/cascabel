#!/usr/bin/env python3
"""Build a Rattle library and compare its Bazel evidence with a reviewed inventory."""

import argparse
import difflib
import hashlib
import json
import os
from pathlib import Path
import re
import subprocess
import sys

HERE = Path(__file__).resolve().parent
ROOT = HERE.parents[1]
STEPS = {"RattleContracts", "RattleTheorem", "RattleTyping"}
_COMPILER = r"bazel-out/[A-Za-z0-9_-]+/bin/external/rattle\+/rattle"
_STEP_CACHE = re.compile(
    r'exec bash external/rattle\+/bazel/step_cache\.sh '
    rf'({_COMPILER}) "\$@"'
)


def theorem_flags(arguments, command="theorem"):
    # Rattle's bazel/proofs.bzl runs the compiler directly when keeping caches.
    # Otherwise Bazel supplies an empty $0 and the wrapper forwards "$@" unchanged.
    if arguments[:1] == ["/bin/bash"]:
        wrapper = _STEP_CACHE.fullmatch(arguments[2]) if len(arguments) >= 4 else None
        if not wrapper or arguments[1] != "-c" or arguments[3] != "":
            raise ValueError("unexpected proof command wrapper")
        arguments = [wrapper[1], *arguments[4:]]
    if len(arguments) < 4 or arguments[1:3] != [command, "--crate-name"] or not arguments[3]:
        raise ValueError("missing proof command or unexpected compiler arguments")
    # The public //bazel:rattle label flag can select another executable.
    if arguments[0] != "rattle" and not re.fullmatch(_COMPILER, arguments[0]):
        raise ValueError("unexpected proof compiler")
    flags = {"--axiom": set(), "--unproved-module": set()}
    for index, token in enumerate(arguments):
        name, sep, value = token.partition("=")
        # A partial theorem, trial or MIR-only verdict cannot establish the
        # ordinary Bazel target's proof even when its exception list is empty.
        if name in {"--only", "--trial", "--no-callees", "--unproved", "--mir"}:
            raise ValueError(f"unexpected {name} in {command} action")
        if name not in flags:
            continue
        if not sep:
            value = arguments[index + 1] if index + 1 < len(arguments) else ""
        if not value or value.startswith("--"):
            raise ValueError(f"missing value for {name}")
        flags[name].add(value)
    return flags


def inventory(graph, target):
    """Include test libraries and external Rattle libraries, even with no exceptions."""
    classes = {item["id"]: item["name"] for item in graph["ruleClasses"]}
    labels = {}
    for item in graph["targets"]:
        rule = classes[item["ruleClassId"]]
        if rule == "checked_logic":
            continue
        if rule != "_library":
            raise ValueError(f"unsupported rule {rule} at {item['label']}")
        labels[item["id"]] = item["label"]
    if target not in labels.values():
        raise ValueError(f"missing requested library {target}")

    steps = {key: set() for key in labels}
    exceptions = {}
    for action in graph["actions"]:
        key = action["targetId"]
        step = action["mnemonic"]
        if step == "RattleLogic":
            continue
        label = labels[key]
        steps[key].add(step)
        if step == "RattleTheorem":
            for flag, values in theorem_flags(action["arguments"]).items():
                if values:
                    exceptions.setdefault(label, {}).setdefault(flag, set()).update(values)
    for key, seen in steps.items():
        required = STEPS - {"RattleTyping"} if labels[key].endswith(".tests") else STEPS
        if required - seen:
            raise ValueError(f"{labels[key]} missing {sorted(required - seen)}")
    return {
        "libraries": sorted(set(labels.values())),
        "exceptions": {label: {name: sorted(values) for name, values in flags.items()}
                       for label, flags in exceptions.items()},
    }


def output(*args, cwd=ROOT):
    return subprocess.check_output(args, cwd=cwd, text=True).strip()


def build(target):
    if not re.fullmatch(r"//[a-zA-Z0-9_./-]+:[a-zA-Z0-9_-]+", target):
        raise ValueError("expected a single label //package:name")
    checkout = Path(os.environ.get("RATTLE_CHECKOUT", os.path.expanduser("~/src/rattle/rattle"))).resolve()
    pin = re.search(r'^\s*commit = "([0-9a-f]{40})"', (ROOT / "MODULE.bazel").read_text(), re.M)
    revision = output("git", "rev-parse", "HEAD", cwd=checkout)
    if not pin or revision != pin[1] or output("git", "status", "--porcelain", cwd=checkout):
        raise ValueError("expected a clean Rattle checkout at the MODULE.bazel pin")
    if not (checkout / "build/rattle").is_file():
        raise ValueError("missing Rattle compiler")
    bazel = os.environ.get("BAZEL", "bazel")
    override = f"--override_module=rattle={checkout}"
    # A bazelrc can ask for less than the proof, or for no build at all, and Bazel still exits 0.
    done = subprocess.run([bazel, "build", override, "--color=no", "--curses=no",
                           "--build", "--build_tag_filters=", "--nobuild_tests_only",
                           "--run_validations", "--output_groups=default", "--show_result=1", target],
                          cwd=ROOT, stdout=sys.stderr, stderr=subprocess.PIPE, text=True)
    sys.stderr.write(done.stderr)
    done.check_returncode()
    lines = done.stderr.splitlines()
    heading = f"Target {target} up-to-date:"
    if lines.count(heading) != 1:
        raise ValueError(f"Bazel exits 0 without building {target}; see your bazelrc files")
    outputs = []
    for line in lines[lines.index(heading) + 1:]:
        if not line.startswith("  "):
            break
        # Save the destination now, before another Bazel command can update bazel-bin.
        outputs.append((ROOT / line[2:]).resolve())
    return bazel, override, revision, outputs


def collect(target):
    bazel, override, revision, _ = build(target)
    query = f'mnemonic("Rattle.*", deps({target}))'
    graph = json.loads(output(bazel, "aquery", override, "--output=jsonproto", query))
    result = inventory(graph, target)
    return dict(result, target=target, rattle=revision, contract_locks=locks_for(result["libraries"]))


def locks_for(labels):
    locks = {}
    for label in labels:
        if not label.startswith("//"):
            continue
        package = label[2:].split(":")[0]
        lock = ROOT / package / "CONTRACTS.lock"
        if lock.exists() and package not in locks:
            subprocess.run([sys.executable, "tools/contracts/lock.py", package, "--check"],
                           cwd=ROOT, stdout=sys.stderr, check=True)
            locks[package] = hashlib.sha256(lock.read_bytes()).hexdigest()
    return locks


def render(data):
    return json.dumps(data, indent=2, sort_keys=True) + "\n"


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--baseline", type=Path, default=HERE / "db-runtime.json")
    parser.add_argument("--candidate", metavar="LABEL", help="print an inventory for review")
    args = parser.parse_args()
    try:
        if args.candidate:
            print(render(collect(args.candidate)), end="")
            return 0
        baseline = json.loads(args.baseline.read_text())
        actual = collect(baseline["target"])
        if actual != baseline:
            diff = difflib.unified_diff(render(baseline).splitlines(True),
                                        render(actual).splitlines(True), "reviewed", "observed")
            sys.stderr.writelines(diff)
            return 1
        print(f"{actual['target']} built. Inventory matches the reviewed baseline, "
              f"including {len(actual['exceptions'])} library labels with exceptions.")
        return 0
    except (OSError, ValueError, KeyError, TypeError, subprocess.CalledProcessError) as error:
        print(f"Evidence unavailable: {error}", file=sys.stderr)
        return 2


if __name__ == "__main__":
    sys.exit(main())
