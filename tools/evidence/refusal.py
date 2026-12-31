"""For the planted-bug scripts of the libraries: does the output of `bazel build` say that a proof was refused?

A build also fails when the disk is full, a program is killed, the output is cut short, or the code does not
compile, sometimes in the proof step itself. That says nothing about the planted bug. The answer is that of
agentkit.check.failed_proofs, which `tools/agent/check --planted` uses; there is no second rule here.

It does not say that the refused proof is about the bug: any failed proof of the target counts, unless the script
compares the names (jobs/scripts/mutate.py does).
"""
import os, re, stat, sys

sys.dont_write_bytecode = True
sys.path.insert(0, os.path.join(os.path.dirname(os.path.dirname(os.path.realpath(__file__))), "agent"))
from agentkit import claims
from agentkit.check import failed_proofs

_COLOUR = re.compile(r"\x1b\[[0-9;]*m")


def refused_proofs(code, out, target, *, edited=None, module=None):
    """The names of the failed proofs of TARGET in OUT, the output of a build that ended with CODE.
    EDITED is the file that the planted bug changed, or a list of them, from the module's root: a refusal in a specs/
    file counts only if the bug left that file alone. MODULE is the module's root; the crate's own claims are read there,
    to tell a refused proof in proofs/ from other type errors."""
    report = {"exit": code, "output": _COLOUR.sub("", out)}
    crates = claims.Crates(module, target) if module else None
    paths = [edited] if edited is None or isinstance(edited, str) else list(edited) or [None]
    found = [failed_proofs(report, target, "", edited=path and os.path.normpath(path), crates=crates) for path in paths]
    return [proof for proof in found[0] if all(proof in others for others in found)]


def proof_refused(code, out, *targets, edited=None, module=None):
    """[] if the build passed, else the names of the failed proofs of TARGETS. A build that failed without one ends the
    script with 2."""
    if code == 0:
        return []
    found = [proof for target in targets for proof in refused_proofs(code, out, target, edited=edited, module=module)]
    if not found:
        print(out[-2000:])
        print("ERROR: Bazel ended with status %d, but names no failed proof of %s" % (code, " or ".join(targets)))
        sys.exit(2)
    return found


def no_old_result(path):
    """Removes the results of an earlier run at PATH, before anything can stop this one: whoever reads the file then would
    take them for this run's. What is no regular file is not removed: a link stays, and the file that it leads to is emptied."""
    try:
        if os.path.isfile(path):
            if stat.S_ISREG(os.lstat(path).st_mode):
                os.unlink(path)
            else:
                open(path, "w").close()
    except OSError as e:
        print("ERROR: cannot remove the results of an earlier run, %s: %s" % (path, e.strerror))
        sys.exit(2)
