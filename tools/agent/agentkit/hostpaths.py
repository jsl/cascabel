"""Where this host keeps things, with no machine-specific path in the code.

    RATTLE_CHECKOUT     the Rattle checkout's `rattle` folder, holding `library/` and
                        `build/rattle` (default ~/src/rattle/rattle)
    RATTLE_LIBRARY      its standard library (default RATTLE_CHECKOUT/library)
    CASCABEL_SCRATCH    a disk-backed folder for scratch modules and test builds
                        (default ~/.cache/cascabel); never under /tmp
    BAZEL, NODE         those tools (default: found on PATH)

Every variable, when set, wins over the default.
"""

from __future__ import annotations

import os
import shutil

DEFAULT_CHECKOUT_TEXT = "~/src/rattle/rattle"
DEFAULT_SCRATCH_TEXT = "~/.cache/cascabel"
DEFAULT_CHECKOUT = os.path.expanduser(DEFAULT_CHECKOUT_TEXT)


def checkout() -> str:
    """RATTLE_CHECKOUT, else ~/src/rattle/rattle."""
    return os.environ.get("RATTLE_CHECKOUT") or DEFAULT_CHECKOUT


def library(checkout_dir: str | None = None) -> str:
    """RATTLE_LIBRARY, else CHECKOUT/library."""
    return os.environ.get("RATTLE_LIBRARY") or os.path.join(checkout_dir or checkout(), "library")


def under_tmp(path: str) -> bool:
    """Whether PATH is /tmp or below it, as written or once symlinks are resolved (/tmp is
    RAM-backed on many hosts; builds and scratch must go to disk)."""
    for p in (os.path.abspath(path), os.path.realpath(path)):
        if p == "/tmp" or p.startswith("/tmp/"):
            return True
    return False


def scratch(*parts: str) -> str:
    """CASCABEL_SCRATCH (default ~/.cache/cascabel) joined with PARTS, absolute. Refuses a
    folder under /tmp (SystemExit), so a scratch build never lands on a RAM-backed disk."""
    base = os.environ.get("CASCABEL_SCRATCH") or os.path.expanduser(DEFAULT_SCRATCH_TEXT)
    p = os.path.abspath(os.path.join(base, *parts))
    if under_tmp(p):
        raise SystemExit(f"scratch folder {p} is under /tmp (RAM-backed); set CASCABEL_SCRATCH to a disk-backed folder")
    return p


def tool(env: str, name: str) -> str | None:
    """The tool ENV names (BAZEL, NODE), else NAME found on PATH, else None."""
    return os.environ.get(env) or shutil.which(name)


def bazel() -> str:
    """BAZEL, else `bazel` from PATH (the bare name when absent, so running it reports the
    missing tool as a command error instead of crashing)."""
    return tool("BAZEL", "bazel") or "bazel"
