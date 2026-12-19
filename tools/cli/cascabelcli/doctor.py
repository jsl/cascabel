"""cascabel doctor: what this host has and lacks for each command, and how to fix each gap.
Nothing is installed or changed."""

from __future__ import annotations

import glob
import os
import re
import shutil
import subprocess
import sys

from agentkit import hostpaths as hp

from . import commands as cm
from . import context as cx


def check(name, status, detail, fix=None, needed_for=None):
    return {"name": name, "status": status, "detail": detail, "fix": fix, "needed_for": needed_for or []}


def cmd_doctor(a):
    root = cx.find_root(None, a.root)
    checks = []
    checks.append(check("python", "ok" if sys.version_info >= (3, 10) else "missing", sys.version.split()[0],
                        "use Python 3.10 or later", ["all"]))
    checks.append(check("checkout", "ok" if os.path.exists(os.path.join(root, "build.sh")) else "missing", root,
                        "run inside a Cascabel checkout or pass --root", ["all"]))
    rc = cx.checkout()
    lib = cx.library()
    checks.append(check("rattle-checkout", "ok" if os.path.isdir(lib) else "missing", f"RATTLE_CHECKOUT={rc} (library {lib})",
                        f"set RATTLE_CHECKOUT to a Rattle checkout's `rattle` folder, the one holding library/ and build/rattle (default {hp.DEFAULT_CHECKOUT_TEXT})",
                        ["build", "dev", "test", "check", "verify"]))
    comp = cx.compiler()
    ok = os.path.isfile(comp) and os.access(comp, os.X_OK)
    checks.append(check("compiler", "ok" if ok else "missing", comp + ("" if ok else " (not an executable file)"),
                        "set RATTLE to the compiler, or RATTLE_CHECKOUT to a checkout whose build/rattle exists (a bootstrap takes ~95 min; never build inside a shared checkout)",
                        ["build", "dev", "test", "check", "migrate"]))
    bazel = hp.tool("BAZEL", "bazel")
    bver = None
    if bazel:
        try:
            bver = subprocess.run([bazel, "--version"], capture_output=True, text=True, timeout=20).stdout.strip()
        except (OSError, subprocess.TimeoutExpired):
            bver = None
    checks.append(check("bazel", "ok" if bver else "missing", f"{bazel}: {bver}" if bver else "no Bazel found",
                        "put Bazel 9.3.1 on PATH, or set BAZEL to its executable", ["verify", "check"]))
    rcu = os.path.join(root, ".bazelrc.user")
    if os.path.exists(rcu):
        text = open(rcu, encoding="utf-8").read()
        mo = re.search(r"--override_module=rattle=(\S+)", text)
        if mo and os.access(os.path.join(mo.group(1), "build", "rattle"), os.X_OK):
            checks.append(check("bazelrc-user", "ok", f"{rcu}: rattle = {mo.group(1)}", None, ["verify", "check"]))
        elif mo:
            checks.append(check("bazelrc-user", "missing", f"{rcu} points at {mo.group(1)}, which has no build/rattle",
                                f"fix {rcu}: `common --override_module=rattle={rc}` (a checkout with build/rattle)", ["verify", "check"]))
        else:
            checks.append(check("bazelrc-user", "missing", f"{rcu} has no --override_module=rattle=...",
                                f"add `common --override_module=rattle={rc}` to {rcu}", ["verify", "check"]))
    elif os.environ.get("RATTLE_CHECKOUT"):
        checks.append(check("bazelrc-user", "ok", "no .bazelrc.user; RATTLE_CHECKOUT is passed to verify.sh instead", None, ["verify"]))
    else:
        checks.append(check("bazelrc-user", "warn", f"no {rcu}; cascabel passes RATTLE_CHECKOUT={rc} to verify.sh",
                            f"write `common --override_module=rattle={rc}` to {rcu} (untracked; docs/building.md)", ["verify", "check"]))
    node = hp.tool("NODE", "node")
    nver = None
    if node:
        try:
            nver = subprocess.run([node, "--version"], capture_output=True, text=True, timeout=20).stdout.strip()
        except (OSError, subprocess.TimeoutExpired):
            nver = None
    checks.append(check("node", "ok" if nver else "warn", f"{node}: {nver}" if nver else "no Node found",
                        "put Node 24 on PATH, or set NODE to its executable", ["live tests (live-with-rattle.sh)"]))
    chrome = sorted(p for p in glob.glob(os.path.expanduser("~/.cache/ms-playwright/chromium*/chrome-*/*"))
                    if os.path.basename(p) in ("chrome", "chrome-headless-shell", "headless_shell") and os.access(p, os.X_OK))
    checks.append(check("chromium", "ok" if chrome else "warn", chrome[-1] if chrome else "no Playwright Chromium under ~/.cache/ms-playwright",
                        "install Playwright's Chromium (npx playwright install chromium) for the two-tab browser tests", ["live tests"]))
    libs_ok = subprocess.run("ldconfig -p 2>/dev/null | grep -q libnss3", shell=True).returncode == 0
    try:
        extracted = sorted(glob.glob(os.path.join(hp.scratch("features"), "*", "chrome-libs", "root", "usr", "lib", "x86_64-linux-gnu")))
    except SystemExit:   # CASCABEL_SCRATCH under /tmp: refused, so nothing extracted there counts
        extracted = []
    checks.append(check("chrome-libs", "ok" if libs_ok or extracted or os.environ.get("CHROME_LIBS") else "warn",
                        "libnss3 installed" if libs_ok else (f"CHROME_LIBS candidate {extracted[0]}" if extracted else os.environ.get("CHROME_LIBS") or "libnss3/libnspr4 not found"),
                        "set CHROME_LIBS to a folder with libnss3 and libnspr4 (live-with-rattle.sh explains)", ["live tests"]))
    free = cm.mem_available_gib()
    checks.append(check("memory", "ok" if free is None or free >= cm.MIN_FREE_GIB else "warn",
                        f"{free:.1f} GiB available (verified builds want {cm.MIN_FREE_GIB:g})" if free is not None else "unknown",
                        "wait for other jobs, or pass --wait SECONDS to verify/check", ["verify", "check"]))
    try:
        out = cx.out_dir(root, a.out)
        os.makedirs(out, exist_ok=True)
        du = shutil.disk_usage(out)
        writable = os.access(out, os.W_OK)
        checks.append(check("out-dir", "ok" if writable and du.free > 5 * 2**30 else "warn",
                            f"{out}: {du.free / 2**30:.0f} GiB free" + ("" if writable else ", NOT writable"),
                            "pass --out or set CASCABEL_AGENT_OUT to a writable disk folder with space", ["build", "dev", "test", "check", "verify"]))
    except cx.CliError as e:
        checks.append(check("out-dir", "missing", e.message, e.next, ["build", "dev", "test", "check", "verify"]))
    missing = [c for c in checks if c["status"] == "missing"]
    warns = [c for c in checks if c["status"] == "warn"]
    can = {cmd: all(c["status"] != "missing" for c in checks if cmd in c["needed_for"] or "all" in c["needed_for"])
           for cmd in ("build", "dev", "test", "check", "verify", "migrate")}
    data = {"checks": checks, "can_run": can}
    human = "\n".join(f"{c['status']:7} {c['name']:15} {c['detail']}" + (f"\n        fix: {c['fix']}" if c["status"] != "ok" and c["fix"] else "")
                      for c in checks)
    if missing:
        return cx.envelope("doctor", False, 1, data, "doctor-missing",
                           f"missing: {', '.join(c['name'] for c in missing)}", missing[0]["fix"], root, None), human
    return cx.envelope("doctor", True, 0, data, None, "everything needed is present" + (f"; warnings: {', '.join(c['name'] for c in warns)}" if warns else ""),
                       warns[0]["fix"] if warns else None, root, None), human
