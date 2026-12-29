#!/usr/bin/env python3
"""The mutants of the real src/encode.rt, inside client_wasm. check-proofs.sh --bazel --mutants runs this.

    python3 encode_mutants.py MODULE

Its full verified build is `./verify.sh //client/wasm:client_wasm`; a `.dev` trial limited to one function is faster.
Each mutant is made in MODULE/client/wasm, a copy of the crate that only this run made; the checkout is only read.
MODULE has a MODULE.bazel, .bazelrc and .bazelversion, and the folders that the crate needs, as links to the checkout.
While the copy exists another run with MODULE stops with 2; a killed run leaves it.

The trials must pass on the unchanged copy, before the mutants and after them. A mutant counts as refused only if the
trial then fails with an error of a proof. Exit status 0 only if every mutant is refused.
BAZEL (default bazel).
"""
import os, re, subprocess, sys

WASM = os.path.dirname(os.path.dirname(os.path.abspath(__file__)))
sys.path.insert(0, os.path.join(WASM, "../../tools/evidence"))
sys.dont_write_bytecode = True   # nothing of ours in the checkout
from planted import OwnCopy, same_module, same_sources

FILE = "src/encode.rt"
OPEN_GOAL = r"`[^` ]+` has goals that its tactic|found no proof|the goal does not follow"   # what Rattle says of a proof that fails
MUTANTS = [   # name, old, new, function
    ("cw-leb_u32-or-64", "out.push(b | 128);", "out.push(b | 64);", "leb_u32"),
    ("cw-encode_instr-i32-tag", "Instr::I32Const(v) => { out.push(0x41);", "Instr::I32Const(v) => { out.push(0x42);", "encode_instr"),
]


def trial(module, copy, function):
    """("passes", ""), ("refused", what Rattle says) or ("broken", the end of the output), which says nothing about a mutant."""
    same_module(module)
    try:
        r = subprocess.run([os.environ.get("BAZEL") or "bazel", "run", "//client/wasm:client_wasm.dev", "--",
                            "--threads", "4", "--only", "encode-" + function],
                           cwd=module, capture_output=True, text=True, errors="replace")
    except OSError as e:
        return "broken", str(e)
    same_sources()
    same_module(module)
    copy.check()
    out = r.stdout + r.stderr
    if r.returncode == 0:
        # a bazelrc can ask for something else, and Bazel still exits 0
        return ("passes", "") if "client_wasm passes its trial" in out else ("broken", "exit 0 without a trial: " + out[-1500:])
    goal = re.search(OPEN_GOAL, out) if r.returncode == 1 else None   # another status is an error of Bazel's own
    return ("refused", goal.group(0)) if goal else ("broken", "exit %d: %s" % (r.returncode, out[-1500:]))


def main(module):
    copy = OwnCopy(os.path.join(module, "client/wasm"))
    fill = lambda: copy.fill(WASM, only=("BUILD.bazel", "src", "specs", "lemmas", "proofs", "tests"))

    def unchanged(when):
        fill()
        for function in sorted({m[3] for m in MUTANTS}):
            how, why = trial(module, copy, function)
            if how != "passes":
                print("FAIL: client_wasm trial of %s, unmutated, %s the mutants: %s" % (function, when, why))
                return False
        return True

    if not unchanged("before"):
        return 1
    status = 0 if MUTANTS else 1
    for name, old, new, function in MUTANTS:
        fill()
        with open(os.path.join(copy.path, FILE), encoding="utf-8") as f:
            text = f.read()
        if old not in text:
            print("FAIL: mutant %s: the edit did not apply" % name)
            status = 1
            continue
        copy.write(FILE, text.replace(old, new))
        how, why = trial(module, copy, function)
        if how == "refused":
            print("refused: %s (%s)" % (name, why))
        else:
            status = 1
            print("FAIL: mutant %s %s" % (name, "was ACCEPTED" if how == "passes" else "was not tested: the trial fails, but not with an error of a proof: " + why))
    return status if unchanged("after") else 1


if __name__ == "__main__":
    if len(sys.argv) != 2:
        raise SystemExit(__doc__)
    sys.exit(main(os.path.abspath(sys.argv[1])))
