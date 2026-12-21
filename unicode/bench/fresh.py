"""Benchmark output is never replaced: every run writes a new directory or file.

A measurement is evidence; an earlier round lost an original measurement file when a later run
wrote over it. Every writer in this folder therefore creates its output with `new_dir` or
`new_file`, which refuse (exit status 2, nothing written or changed) when the path already exists.
Choose a new name for each run (run.sh and run_short.sh choose a unique one themselves).
tests/bench_refusal.py checks every writer.
"""

from pathlib import Path
import sys


def refuse(path):
    print(f"bench: {path} exists; a benchmark run writes a new directory or file and never replaces an "
          f"earlier one (choose a new name)", file=sys.stderr)
    raise SystemExit(2)


def new_dir(path):
    """Create the directory PATH (and its parents); refuse when PATH exists."""
    path = Path(path)
    try:
        path.mkdir(parents=True, exist_ok=False)
    except FileExistsError:
        refuse(path)
    return path


def check_new(path):
    """Refuse now, before any work, when the output PATH exists."""
    if Path(path).exists():
        refuse(path)


def new_file(path, text):
    """Write TEXT to the new file PATH; refuse when PATH exists."""
    try:
        with open(path, "x") as f:
            f.write(text)
    except FileExistsError:
        refuse(path)


def load():
    return sys.modules[__name__]
