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
# Release evidence uses the same x86_64-linux compiler as the money proof workflow.
RATTLE_VERSION = "0.1.0-preview.4"
RATTLE_SHA256 = "92172bca5632c6940f13a93da7af946df35c637191c1d41e501b0d5a80ff3570"
STEPS = {"RattleContracts", "RattleTheorem", "RattleTyping"}
_COMPILER = r"bazel-out/[A-Za-z0-9_-]+/bin/external/rattle\+/rattle"
_STEP_CACHE = re.compile(
    r'exec bash external/rattle\+/bazel/step_cache\.sh '
    rf'({_COMPILER}) "\$@"'
)


def theorem_flags(arguments, command="theorem", label=None):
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
    # proofs.bzl takes the part of the target name before .tests, .crate, etc.
    if label is not None and arguments[3] != label.rsplit(":", 1)[-1].partition(".")[0]:
        raise ValueError(f"wrong crate for {label} in {command} action")
    flags = {"--axiom": set(), "--unproved-module": set()}
    for index, token in enumerate(arguments):
        name, sep, value = token.partition("=")
        if name == "--crate-name" and index != 2:
            raise ValueError(f"repeated --crate-name in {command} action")
        if name == "--then-typing" and (sep or command != "theorem"):
            raise ValueError(f"unexpected {token} in {command} action")
        # A conditional IO harness can write an empty file without proving anything.
        if name in {"--only", "--trial", "--no-callees", "--unproved", "--mir", "--if-io-tests"}:
            raise ValueError(f"unexpected {name} in {command} action")
        if name not in flags:
            continue
        if not sep:
            value = arguments[index + 1] if index + 1 < len(arguments) else ""
        if not value or value.startswith("--"):
            raise ValueError(f"missing value for {name}")
        flags[name].add(value)
    return flags


def proof_steps(actions, labels):
    """Keep eligible steps separate by target ID and merge exceptions by label."""
    steps = {key: set() for key in labels}
    exceptions = {}
    deferred = set()
    configurations = {}
    other_axioms, theorem_axioms = set(), set()
    for action in actions:
        key, step = action["targetId"], action["mnemonic"]
        label = labels[key]
        if step not in STEPS and step != "RattleVerdict":
            steps[key].add(step)
            continue
        config = action.get("configurationId")
        if configurations.setdefault(key, config) != config:
            raise ValueError(f"mixed proof configurations for {label}")
        args = action["arguments"]
        flags = theorem_flags(args, step[6:].lower(), label)
        # The pinned rules set --tests only for NAME.tests. With no test
        # code that switch lets a theorem step write an empty file.
        if args.count("--tests") != label.endswith(".tests") or any(a.startswith("--tests=") for a in args):
            raise ValueError(f"unexpected --tests setting for {label} in {step}")
        if step != "RattleTheorem" and flags["--unproved-module"]:
            raise ValueError(f"unexpected --unproved-module for {label} in {step}")
        if step != "RattleVerdict":
            seen = theorem_axioms if step == "RattleTheorem" else other_axioms
            seen.update((key, name) for name in flags["--axiom"])
        if step in ("RattleTheorem", "RattleVerdict"):
            for flag, values in flags.items():
                if values:
                    exceptions.setdefault(label, {}).setdefault(flag, set()).update(values)
        if step == "RattleTheorem" and "--then-typing" in args:
            deferred.add(key)
            continue
        steps[key].add(step)

    # Contracts and typing must not add axioms absent from this target's
    # theorem. A second configuration or a foreign verdict cannot supply them.
    for key, name in other_axioms - theorem_axioms:
        raise ValueError(f"unexpected --axiom {name} outside the theorem of {labels[key]}")

    # A library's theorem awaits typing. Programs and test libraries need a
    # plain theorem even if a second, linked theorem has --then-typing.
    for key in deferred:
        if ("RattleTyping" in steps[key] and "RattleVerdict" not in steps[key]
                and not labels[key].endswith(".tests")):
            steps[key].add("RattleTheorem")
    return steps, exceptions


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

    actions = (a for a in graph["actions"] if a["mnemonic"] != "RattleLogic")
    steps, exceptions = proof_steps(actions, labels)
    for key, seen in steps.items():
        required = STEPS - {"RattleTyping"} if labels[key].endswith(".tests") else STEPS
        if required - seen:
            raise ValueError(f"{labels[key]} missing {sorted(required - seen)}")
    return {
        "libraries": sorted(set(labels.values())),
        "exceptions": {label: {name: sorted(values) for name, values in flags.items()}
                       for label, flags in exceptions.items()},
    }


def check_release_compiler(compiler, revision):
    if not compiler.is_file() or not os.access(compiler, os.X_OK):
        raise ValueError(f"missing or non-executable Rattle compiler at {compiler}")
    # build/rattle is ignored by Git. Check its bytes before running it.
    with compiler.open("rb") as binary:
        digest = hashlib.file_digest(binary, "sha256").hexdigest()
    if digest != RATTLE_SHA256:
        raise ValueError(f"release evidence requires Rattle {RATTLE_VERSION} x86_64-linux "
                         f"with SHA-256 {RATTLE_SHA256}, got {digest}")
    expected = f"rattle {RATTLE_VERSION} (commit {revision}, target x86_64-linux)\n"
    if subprocess.check_output([compiler, "--version"]) != expected.encode():
        raise ValueError(f"expected {expected.rstrip()} from {compiler} --version")


def output(*args, cwd=ROOT):
    return subprocess.check_output(args, cwd=cwd, text=True).strip()


def checked_checkout(checkout):
    """Require the module directory of a clean checkout at the one pinned revision."""
    compiler = checkout / "build/rattle"
    if not compiler.is_file() or not os.access(compiler, os.X_OK):
        raise ValueError(f"missing or non-executable Rattle compiler at {compiler}")
    pins = re.findall(r'^\s*commit = "([0-9a-f]{40})"', (ROOT / "MODULE.bazel").read_text(), re.M)
    revision = output("git", "rev-parse", "HEAD", cwd=checkout)
    if (pins != [revision] or output("git", "rev-parse", "--show-prefix", cwd=checkout) != "rattle/"
            or output("git", "status", "--porcelain", "--untracked-files=normal", cwd=checkout)):
        raise ValueError(f"expected the rattle/ directory of a clean checkout at the MODULE.bazel pin, got {checkout}")
    return revision


def build(target):
    """Build once and bind all subsequent Bazel queries to the same Rattle checkout."""
    if not re.fullmatch(r"//[a-zA-Z0-9_./-]+:[a-zA-Z0-9_-]+", target):
        raise ValueError("expected a single label //package:name")
    checkout = Path(os.environ.get("RATTLE_CHECKOUT", os.path.expanduser("~/src/rattle/rattle"))).resolve()
    revision = checked_checkout(checkout)
    check_release_compiler(checkout / "build/rattle", revision)
    bazel = os.environ.get("BAZEL", "bazel")
    override = f"--override_module=rattle={checkout}"
    base = Path(output(bazel, "info", override, "output_base"))
    if not base.is_absolute():
        raise ValueError("expected an absolute Bazel output base")
    module = base / "external/rattle+"

    def same_checkout():
        if not module.samefile(checkout):
            raise ValueError(f"Bazel selected a different Rattle module than {checkout} (see {module})")
        if checked_checkout(checkout) != revision:
            raise ValueError(f"Rattle checkout changed during the build of {target}")

    def query(command, *args):
        result = output(bazel, command, override, *args)
        same_checkout()
        return result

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
    same_checkout()
    return query, revision, outputs


def collect(target):
    query, revision, _ = build(target)
    actions = f'mnemonic("Rattle.*", deps({target}))'
    graph = json.loads(query("aquery", "--output=jsonproto", actions))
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
