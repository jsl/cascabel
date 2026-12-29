#!/usr/bin/env python3
"""Which sources a proof is of. A result that is written down after the proof is of those sources only if nobody
changed one in the meantime.

    sources.py save LIST FOLDER...   before the proof: LIST gets the SHA-256 of every source file in the folders
    sources.py check LIST [OWN]      before the result is written: exit 1 if a source file of them is new, gone or changed;
                                     not looked at: files in the folder OWN, which the caller made for its own copies

A folder is a name at the top of this checkout, or `.` for all of it. Source files are *.rt, *.rs, *.antt, *.bazel,
*.bzl, *.c and *.h. Not looked at: build/ and bazel-* at the top, folders that are links, names that
begin with a dot, and a change that was undone before the check.
"""
import hashlib, os, sys

ROOT = os.path.dirname(os.path.dirname(os.path.dirname(os.path.realpath(__file__))))
SOURCES = (".rt", ".rs", ".antt", ".bazel", ".bzl", ".c", ".h")


def digests(folders, root=ROOT):
    found = {}
    for folder in folders:
        top = os.path.normpath(os.path.join(root, folder))
        if not os.path.isdir(top):
            raise SystemExit("sources: no folder " + top)
        for at, inner, files in os.walk(top):
            inner[:] = [d for d in inner if not d.startswith(".") and not (at == root and (d == "build" or d.startswith("bazel-")))]
            for name in files:
                if name.endswith(SOURCES) and not name.startswith("."):
                    path = os.path.join(at, name)
                    try:
                        with open(path, "rb") as f:
                            found[os.path.relpath(path, root)] = hashlib.sha256(f.read()).hexdigest()
                    except OSError:   # a link to nothing
                        found[os.path.relpath(path, root)] = "unreadable"   # one word: the list has "WORD PATH" on a line
    return found


def main(args):
    if len(args) >= 3 and args[0] == "save":
        found = digests(args[2:])
        if not found:
            raise SystemExit("sources: no source file in " + " ".join(args[2:]))
        with open(args[1], "w", encoding="utf-8", errors="surrogateescape") as f:
            f.write("".join("folder %s\n" % x for x in args[2:]) + "".join("%s %s\n" % (d, ascii(p)) for p, d in sorted(found.items())))
    elif len(args) in (2, 3) and args[0] == "check":
        try:
            with open(args[1], encoding="utf-8", errors="surrogateescape") as f:
                lines = f.read().splitlines()
        except OSError:
            raise SystemExit("sources: no list %s, so it is not known which sources the proof is of" % args[1])
        before = dict(reversed(line.split(" ", 1)) for line in lines if not line.startswith("folder "))
        now = {ascii(p): d for p, d in digests([line[7:] for line in lines if line.startswith("folder ")]).items()}
        own = ascii(os.path.relpath(os.path.realpath(args[2]), ROOT) + os.sep)[:-1] if len(args) == 3 else None
        changed = sorted(p for p in before.keys() | now.keys() if before.get(p) != now.get(p) and not (own and p.startswith(own)))
        if changed or not before:
            raise SystemExit("sources: not those that the proof is of: " + (", ".join(changed[:5]) or "none listed"))
    else:
        raise SystemExit(__doc__)


if __name__ == "__main__":
    main(sys.argv[1:])
