#!/usr/bin/env python3
"""Whether AnTT refused a mutant because a proof fails. check-proofs.sh --mutants runs this for each mutant of an .antt file.

    python3 antt_refusal.py OLD NEW LOG

NEW is the text of OLD with the mutant, and LOG what `antt check` said. Prints the first error in LOG that counts, if any.

AnTT names the kind of each error. Only those of KINDS count: ResourceLimit, for one, says nothing about the text. But AnTT
uses the same kinds for a definition that does not type-check, and it does not check what depends on such a definition. So an
error in a declaration that the mutant changed does not count, except in THEOREMS. Whether another declaration with an error
is a proof, this script does not know.
"""
import itertools, re, sys

KINDS = ("NoProofFound", "TypeMismatch", "RewriteNoOccurrence")
# The declarations that a mutant changes and that are proofs: mono-start changes the proof of run_mono, add-emits-sub and
# lt-rel-to-le change what the two others state. An error in a changed statement does not count; it does not type-check.
THEOREMS = ("run_mono", "add_run", "lt_run")

MARKS = ("instance", "pattern", "unfoldable", "abbrev", "axiom", "pub", "data", "record")   # what may stand before a name


def changes(old, new):
    """[(first line, line after the last, name, whether it is a signature)] for each part of NEW with a changed line. A part
    begins at a line that is not indented: a signature, a clause, a record or a whole `mutual`. Lines count from 1."""
    starts = [n for n, line in enumerate(new, 1) if line and not line.startswith((" ", "--"))]
    parts = set()
    for n, (a, b) in enumerate(itertools.zip_longest(old, new), 1):
        if a != b:
            first = max((s for s in starts if s <= n), default=1)
            words = [w for w in new[first - 1].split() if w not in MARKS] + [""]
            parts.add((first, min((s for s in starts if s > n), default=len(new) + 1), words[0], words[1:2] == [":"]))
    return parts


def refusal(name, parts, log):
    """The first error in LOG that counts, for the mutant of the file NAME that changed PARTS."""
    for error in re.finditer(r"(?m)^src/([A-Za-z]+\.antt):(\d+)[0-9:]* ([A-Za-z]+): in `([^`]*)`", log):
        file, line, kind, declaration = error[1], int(error[2]), error[3], error[4]
        if kind not in KINDS:
            continue
        inside = [signature for first, end, _, signature in parts if file == name and first <= line < end]
        own = inside or file == name and declaration in [p[2] for p in parts]
        if not own or declaration in THEOREMS and not any(inside):
            return error[0]
    return ""


if __name__ == "__main__":
    texts = []
    for path in sys.argv[1:]:
        with open(path, encoding="utf-8", errors="replace") as f:
            texts.append(f.read())
    print(refusal(sys.argv[2].split("/")[-1], changes(texts[0].split("\n"), texts[1].split("\n")), texts[2]))
