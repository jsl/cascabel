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


def executable(path):
    return os.path.isfile(path) and os.access(path, os.X_OK)


def check_bazel():
    """Absent, found but failing `--version`, or working: only the last is ok."""
    needed, get = ["verify", "check"], "put Bazel 9.3.1 on PATH, or set BAZEL to its executable"
    bazel = hp.tool("BAZEL", "bazel")
    if not bazel or not shutil.which(bazel):
        return check("bazel", "missing", "no Bazel found" + (f": BAZEL={bazel} names no executable file" if bazel else " on PATH"), get, needed)
    try:
        r = subprocess.run([bazel, "--version"], capture_output=True, text=True, errors="replace", timeout=20)
        said = r.stdout.strip()
        if r.returncode == 0 and said:
            return check("bazel", "ok", f"{bazel}: {said}", get, needed)
        why = f"exits {r.returncode}" if r.returncode else "exits 0 and prints no version"
        last = (r.stderr.strip() or said).splitlines()[-1:]
        why += "".join(f": {ln.strip()[:200]}" for ln in last)
    except subprocess.TimeoutExpired as e:
        why = f"gives no answer in {e.timeout:g} s"
    except OSError as e:
        why = f"does not start: {e.strerror}"
    return check("bazel", "missing", f"{bazel} is there, but `--version` {why}",
                 f"make `{bazel} --version` work, or set BAZEL to a Bazel 9.3.1 that does", needed)


def check_verify_compiler(root, rc):
    """Where the verified build gets its compiler; it never reads RATTLE. verify.sh hands Bazel
    RATTLE_CHECKOUT, which wins over .bazelrc.user. With neither, cascabel passes it the default RC.
    Bazel alone, and `check --planted`, read .bazelrc.user when it is there: with RATTLE_CHECKOUT a
    bad one is only a warning."""
    needed, rcu, given = ["verify", "check"], os.path.join(root, ".bazelrc.user"), os.environ.get("RATTLE_CHECKOUT")

    def has_compiler(checkout):   # verify.sh runs in ROOT, so a relative path starts there
        return executable(os.path.join(root, checkout, "build", "rattle"))

    line = f"`common --override_module=rattle={rc}`"
    wrong = named = None
    if os.path.exists(rcu):
        with open(rcu, encoding="utf-8") as fh:
            named = re.findall(r"^[^#\n]*--override_module=rattle=(\S+)", fh.read(), re.M)[-1:]
        if not named:
            wrong, fix = "has no --override_module=rattle=...", f"add {line} to {rcu}"
        elif not has_compiler(named[0]):
            wrong, fix = f"points at {named[0]}, which has no build/rattle", f"fix {rcu}: {line} (a checkout with build/rattle)"
        if not given:
            return check("bazelrc-user", "missing", f"{rcu} {wrong}", fix, needed) if wrong else \
                check("bazelrc-user", "ok", f"{rcu}: rattle = {named[0]}", None, needed)
    if not has_compiler(rc):
        seen = "" if os.path.isabs(rc) else f" (seen from {root}, where verify.sh runs)"
        return check("bazelrc-user", "missing", f"verify.sh gets its compiler from RATTLE_CHECKOUT={rc}, which has no executable build/rattle{seen}",
                     "set RATTLE_CHECKOUT to the absolute path of a checkout with build/rattle (the verified build does not read RATTLE)", needed)
    if wrong:
        return check("bazelrc-user", "warn", f"verify.sh uses RATTLE_CHECKOUT={rc}, but {rcu} {wrong}: a plain `bazel build` and `check --planted` find no compiler",
                     fix, needed)
    if named:
        return check("bazelrc-user", "ok", f"verify.sh uses RATTLE_CHECKOUT={rc}; {rcu}: rattle = {named[0]}", None, needed)
    if given:
        return check("bazelrc-user", "ok", "no .bazelrc.user; RATTLE_CHECKOUT is passed to verify.sh instead", None, ["verify"])
    return check("bazelrc-user", "warn", f"no {rcu}; cascabel passes RATTLE_CHECKOUT={rc} to verify.sh",
                 f"write {line} to {rcu} (untracked; docs/building.md)", needed)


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
    ok = executable(comp)
    checks.append(check("compiler", "ok" if ok else "missing", comp + ("" if ok else " (not an executable file)"),
                        "set RATTLE to the compiler, or RATTLE_CHECKOUT to a checkout whose build/rattle exists (a bootstrap takes ~95 min; never build inside a shared checkout)",
                        ["build", "dev", "test", "check", "migrate"]))
    checks.append(check_bazel())
    checks.append(check_verify_compiler(root, rc))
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
