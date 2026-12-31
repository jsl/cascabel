#!/usr/bin/env python3
"""Prints one SHA-256 for the sources that Bazel builds cascabel_crypto from: BUILD.bazel, and the source files in src/,
specs/, lemmas/ and proofs/. Which files are sources: tools/evidence/sources.py.

prove.sh writes it into a result, and status.py uses a result only while it is still the same. It says nothing about the
compiler or Rattle's own library.
"""
import hashlib, os, sys

CRATE = os.path.dirname(os.path.dirname(os.path.realpath(__file__)))
sys.dont_write_bytecode = True   # nothing of ours in the checkout
sys.path.insert(0, os.path.join(os.path.dirname(CRATE), "tools/evidence"))
from sources import digests


def digest():
    found = {os.path.relpath(path, "crypto"): sha for path, sha in digests(["crypto"]).items()}
    built = sorted((path, sha) for path, sha in found.items()
                   if path == "BUILD.bazel" or path.split(os.sep)[0] in ("src", "specs", "lemmas", "proofs"))
    return hashlib.sha256("".join("%s %s\n" % (sha, ascii(path)) for path, sha in built).encode()).hexdigest()


if __name__ == "__main__":
    print(digest())
