"""Where things are: the checkout, the folder a command acts on, the output folder, the
compiler; and the one JSON envelope every command prints."""

from __future__ import annotations

import json
import os
import sys

from agentkit import check as ak_check
from agentkit import hostpaths as hp
from agentkit import rattlebuild as rb

from . import manifest as mf

SCHEMA = "cascabel-cli/1"
CLI_DIR = os.path.dirname(os.path.dirname(os.path.abspath(__file__)))
CLI_CHECKOUT = os.path.dirname(os.path.dirname(CLI_DIR))


class CliError(Exception):
    """A failure with a stable CODE, a one-line MESSAGE and a one-line NEXT action. EXIT is 2
    for usage and environment problems, 1 when a gate (build, test, proof) did not pass."""

    def __init__(self, code: str, message: str, next_action: str, exit_code: int = 2, **data):
        super().__init__(message)
        self.code, self.message, self.next, self.exit, self.data = code, message, next_action, exit_code, data


def from_manifest_error(e: mf.ManifestError) -> CliError:
    return CliError(e.code, e.message, e.next, 2, **{k: v for k, v in e.details.items() if v is not None})


def find_root(start: str | None, explicit: str | None = None) -> str:
    """--root, else CASCABEL_ROOT, else the checkout holding START or the cwd, else the one
    holding this CLI (an app folder outside the checkout uses that)."""
    for cand in (explicit, os.environ.get("CASCABEL_ROOT")):
        if cand:
            r = os.path.abspath(cand)
            if not os.path.exists(os.path.join(r, "build.sh")):
                raise CliError("not-a-checkout", f"{r} has no build.sh: not a Cascabel checkout",
                               "pass --root (or CASCABEL_ROOT) naming the folder that holds build.sh")
            return r
    for s in (start, os.getcwd()):
        if s:
            r = ak_check.repo_root(s)
            if r:
                return r
    return CLI_CHECKOUT


def find_dir(given: str | None, root: str) -> str:
    """The folder a command acts on: DIR if given, else the nearest folder at or above the cwd
    holding a crates.txt (stopping at the checkout's root)."""
    if given:
        d = os.path.abspath(given)
        if not os.path.isdir(d):
            raise CliError("no-such-dir", f"{given} is not a folder", "pass an app or crate folder (one with crates.txt)")
        return d
    d = os.getcwd()
    while True:
        if os.path.exists(os.path.join(d, mf.MANIFEST)):
            return d
        if os.path.realpath(d) == os.path.realpath(root) or os.path.dirname(d) == d:
            break
        d = os.path.dirname(d)
    raise CliError("no-manifest", f"no crates.txt in {os.getcwd()} or above it (up to {root})",
                   "run inside an app or crate folder, pass DIR, or create one with `cascabel new app NAME`")


def checkout() -> str:
    """RATTLE_CHECKOUT, else ~/src/rattle/rattle (agentkit.hostpaths)."""
    return hp.checkout()


def library() -> str:
    return hp.library(checkout())


def compiler() -> str:
    return rb.compiler(checkout())


def out_dir(root: str, given: str | None) -> str:
    """--out, else CASCABEL_AGENT_OUT, else OUT, else ROOT/build/agent. Never /tmp, never inside
    the Rattle checkout. Exported as CASCABEL_AGENT_OUT so agentkit writes there too."""
    out = given or os.environ.get("CASCABEL_AGENT_OUT") or os.environ.get("OUT") or os.path.join(root, "build", "agent")
    out = os.path.abspath(out)
    real = os.path.realpath(out)
    if hp.under_tmp(out):
        raise CliError("out-in-tmp", f"the output folder {out} is under /tmp (RAM-backed on many hosts)",
                       "pass --out or set CASCABEL_AGENT_OUT to a disk-backed folder outside /tmp")
    rattle_top = os.path.dirname(os.path.realpath(checkout()))
    if real == rattle_top or real.startswith(rattle_top + "/"):
        raise CliError("out-in-rattle-checkout", f"the output folder {out} is inside the Rattle checkout {rattle_top}",
                       "pass --out outside the Rattle checkout (never write or build inside it)")
    os.environ["CASCABEL_AGENT_OUT"] = out
    return out


def require_compiler() -> str:
    c = compiler()
    if not (os.path.isfile(c) and os.access(c, os.X_OK)):
        raise CliError("no-compiler", f"no Rattle compiler at {c}",
                       "set RATTLE to the compiler, or RATTLE_CHECKOUT to a checkout with build/rattle (`cascabel doctor`)")
    return c


def resolve(directory: str, root: str) -> mf.Resolved:
    try:
        return mf.resolve(directory, root, library())
    except mf.ManifestError as e:
        raise from_manifest_error(e)


def rel(path: str | None, root: str) -> str | None:
    if not path:
        return path
    return os.path.relpath(path, root) if path.startswith(root + "/") else path


def envelope(command: str, ok: bool, exit_code: int, data: dict | None = None, code: str | None = None,
             message: str = "", next_action: str | None = None, root: str | None = None, directory: str | None = None) -> dict:
    return {"schema": SCHEMA, "command": command, "ok": ok, "exit": exit_code, "code": code,
            "message": message, "next": next_action, "root": root,
            "dir": rel(directory, root) if root and directory else directory, "data": data or {}}


def emit(env: dict, as_json: bool, human: str | None = None) -> int:
    if as_json:
        # dev streams JSON Lines, so its closing envelope is one line too.
        sys.stdout.write(json.dumps(env, indent=None if env["command"] == "dev" else 2, ensure_ascii=False) + "\n")
    else:
        if human:
            sys.stdout.write(human.rstrip("\n") + "\n")
        sys.stdout.flush()
        status = "ok" if env["ok"] else f"FAILED [{env['code']}]"
        line = f"cascabel {env['command']}: {status}" + (f": {env['message']}" if env["message"] else "")
        (sys.stdout if env["ok"] else sys.stderr).write(line + "\n")
        if env["next"]:
            (sys.stdout if env["ok"] else sys.stderr).write(f"next: {env['next']}\n")
    sys.stdout.flush()
    return env["exit"]
