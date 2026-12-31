"""new, build, test, check, verify, status: thin layers over agentkit (tools/agent), which
does the work; this module resolves the folder and its crate graph, guards what agentkit
does not, and puts the result in the CLI's envelope."""

from __future__ import annotations

import contextlib
import fcntl
import io
import os
import re
import time

from agentkit import check as ak_check
from agentkit import diag
from agentkit import new as ak_new
from agentkit import rattlebuild as rb
from agentkit import status as ak_status
from agentkit import verify as vf

from . import context as cx
from . import manifest as mf

MIN_FREE_GIB = float(os.environ.get("CASCABEL_MIN_FREE_GIB", "12"))


# ----------------------------------------------------------------------------- shared

def setup(a, need_compiler=True):
    """(root, dir, out, resolved) for a command acting on one folder."""
    root = cx.find_root(getattr(a, "dir", None), getattr(a, "root", None))
    d = cx.find_dir(getattr(a, "dir", None), root)
    out = cx.out_dir(root, getattr(a, "out", None))
    if need_compiler:
        cx.require_compiler()
    res = cx.resolve(d, root)
    return root, d, out, res


def check_only(only, res, targets=None, targets_only=False):
    """Every --only NAME must be exactly a crate, binary (or Bazel target) of the folder: a
    name that matches nothing would otherwise filter everything out and pass."""
    known = {t.split(":")[-1] for t in (targets or [])}
    if not targets_only:
        known |= set(res.own_crates) | set(res.own_binaries)
    bad = [o for o in only or [] if o not in known]
    if bad:
        raise cx.CliError("unknown-target", f"--only {' '.join(bad)}: not a crate, binary or target of this folder "
                          f"(known: {', '.join(sorted(known)) or 'none'})",
                          "pass an exact name from the known list (no prefixes), or drop --only", 2, known=sorted(known))


def build_result(res, r, root, out) -> dict:
    return {"status": r["status"], "out": out,
            "binaries": [{"name": b, "path": os.path.join(out, b)} for b in r["binaries"]],
            "own_crates": res.own_crates, "own_binaries": res.own_binaries,
            "order": res.order, "stepped": r["crates"], "failed": r.get("failed", []),
            "diagnostics": r["diagnostics"], "notes": res.notes,
            "commands": [{"what": c["what"], "exit": c["exit"], "seconds": c["seconds"]} for c in r["commands"]]}


def write_log(out: str, name: str, commands: list) -> str:
    log = os.path.join(out, "cli-logs", name)
    os.makedirs(os.path.dirname(log), exist_ok=True)
    with open(log, "w", encoding="utf-8") as fh:
        for c in commands:
            fh.write(f"$ {' '.join(map(str, c['argv']))}\n# exit {c['exit']} in {c['seconds']} s\n{c['output']}\n")
    return log


def run_build(root, d, out, res, only=None, log_name="build.log"):
    """The unproved build (agentkit's) against the resolved table. Returns (data, error|None)."""
    r = rb.build(root, d, out, cx.checkout(), only, table=res.table)
    data = build_result(res, r, root, out)
    data["log"] = write_log(out, log_name, r["commands"])
    if r["status"] == "passed":
        return data, None, r
    if r["status"] == "skipped":
        return data, cx.CliError("nothing-to-build", r.get("reason", "nothing to build"),
                                 "add `bin NAME PATH DEP...` or `crate NAME PATH DEP...` lines to crates.txt", 1), r
    if r["status"] == "error":
        return data, cx.CliError("toolchain-failed", r.get("reason", "the build could not start"),
                                 f"read {data['log']}; `cascabel doctor` checks the compiler", 2), r
    ds = r["diagnostics"]
    if r.get("reason"):   # a `#! link` script failed for another reason than a compiler error
        msg, nxt = f"the unproved build failed: {r['reason']}", f"read {data['log']}"
    elif ds:
        dg = ds[0]
        where = f"{cx.rel(dg.get('file'), root)}:{dg.get('line')}" if dg.get("file") else (dg.get("crate") or dg.get("binary") or "?")
        msg = f"{len(ds)} compiler error(s); first: {where}: {dg['message']}"
        nxt = f"fix {where}: {dg['message']}" + (f" (hint: {dg['hint']})" if dg.get("hint") and dg["hint"] not in dg["message"] else "")
    else:
        msg = f"the unproved build failed in {', '.join(r.get('failed', []))}"
        nxt = f"read {data['log']}"
    return data, cx.CliError("build-failed", msg, nxt.splitlines()[0], 1), r


def human_build(data, err) -> str:
    lines = []
    for c in data["commands"]:
        if c["exit"] != 0:
            lines.append(f"FAIL {c['what']}")
    for dg in data["diagnostics"][:10]:
        loc = diag.place(dict(dg, column=None))
        lines.append(f"  {loc}: {dg['message']}")
    for b in data["binaries"]:
        lines.append(f"built {b['path']}")
    lines.append(f"{len(data['stepped'])} crates stepped ({' '.join(n for n in data['order'] if n not in ('core', 'os', 'access', 'heap', 'global', 'alloc', 'std'))}); log {data['log']}")
    return "\n".join(lines)


def mem_available_gib() -> float | None:
    try:
        for ln in open("/proc/meminfo", encoding="ascii"):
            if ln.startswith("MemAvailable:"):
                return int(ln.split()[1]) / (1024 * 1024)
    except OSError:
        return None
    return None


def wait_for_memory(wait: int) -> float | None:
    """Refuse a verified build under MIN_FREE_GIB available (shared host), waiting up to WAIT s."""
    deadline = time.time() + max(0, wait)
    while True:
        free = mem_available_gib()
        if free is None or free >= MIN_FREE_GIB:
            return free
        if time.time() >= deadline:
            raise cx.CliError("low-memory", f"{free:.1f} GiB available, a verified build needs {MIN_FREE_GIB:g} GiB on this shared host",
                              "wait and retry, or pass --wait SECONDS to wait for memory", 2, available_gib=round(free, 1))
        time.sleep(10)


@contextlib.contextmanager
def verify_lock(out: str, wait: int):
    """One verified build at a time (per lock file: CASCABEL_VERIFY_LOCK, else OUT/verify.lock)."""
    path = os.environ.get("CASCABEL_VERIFY_LOCK") or os.path.join(out, "verify.lock")
    os.makedirs(os.path.dirname(path), exist_ok=True)
    fh = open(path, "a+")
    deadline = time.time() + max(0, wait)
    while True:
        try:
            fcntl.flock(fh, fcntl.LOCK_EX | fcntl.LOCK_NB)
            break
        except BlockingIOError:
            if time.time() >= deadline:
                fh.close()
                raise cx.CliError("verify-busy", f"another verified build holds {path}",
                                  "wait for it to finish, or pass --wait SECONDS", 2, lock=path)
            time.sleep(5)
    try:
        yield path
    finally:
        fcntl.flock(fh, fcntl.LOCK_UN)
        fh.close()


# ----------------------------------------------------------------------------- new

def cmd_new(a):
    root = cx.find_root(None, a.root)
    argv = [a.kind, a.name, "--root", root, "--port", str(a.port)]
    if a.dir_opt:
        argv += ["--dir", a.dir_opt]
    so, se = io.StringIO(), io.StringIO()
    with contextlib.redirect_stdout(so), contextlib.redirect_stderr(se):
        try:
            code = ak_new.main(argv)
        except SystemExit as e:   # argparse
            code = e.code if isinstance(e.code, int) else 2
    if code != 0:
        text = (se.getvalue() or so.getvalue()).strip().splitlines()
        msg = text[-1] if text else "tools/agent/new failed"
        ecode = ("bad-name" if "not a usable name" in msg else "exists" if "not empty" in msg else
                 "outside-checkout" if "not inside the checkout" in msg else "new-failed")
        nxt = {"bad-name": "use lower case letters, digits and _, 2 to 31 characters, not a framework folder name",
               "exists": "choose another NAME or --dir", "outside-checkout": "pass a --dir inside the checkout"}.get(ecode, "read the message")
        raise cx.CliError(ecode, msg.replace("new: ", "", 1), nxt, 2)
    target = os.path.abspath(os.path.join(root, a.dir_opt) if a.dir_opt and not os.path.isabs(a.dir_opt) else
                             (a.dir_opt or os.path.join(root, a.name if a.kind == "crate" else os.path.join("examples", a.name))))
    files = sorted(os.path.relpath(os.path.join(c, f), target) for c, _, fs in os.walk(target) for f in fs)
    if a.kind == "app":
        with open(os.path.join(target, mf.MANIFEST), "a", encoding="utf-8") as fh:
            fh.write(APP_DIRECTIVES.format(name=a.name, port=a.port))
    rel = os.path.relpath(target, root)
    data = {"kind": a.kind, "name": a.name, "dir": rel, "files": files, "manifest": os.path.join(rel, mf.MANIFEST),
            "crate": f"cascabel_{a.name}" if a.kind == "crate" else None}
    nxt = (f"cascabel test {rel}   (then `cascabel dev {rel}` to run it)" if a.kind == "app"
           else f"cascabel test {rel}   (then `cascabel verify {rel}`)")
    human = "\n".join([f"new {a.kind} `{a.name}` in {rel}/:"] + [f"  {rel}/{f}" for f in files])
    return cx.envelope("new", True, 0, data, None, f"{a.kind} {a.name} in {rel}", nxt, root, target), human


APP_DIRECTIVES = """# For `cascabel dev` and `cascabel migrate` (tools/cli/README.md); tools/agent and build.sh ignore these lines.
#! run {name}
#! port {port}
#! dev-env DANGEROUSLY_INSECURE_COOKIES=1
#! dev-env SESSION_KEY=random-hex:32
#! dev-env DEMO_PASSWORD=hex:demo-pass
"""


# ----------------------------------------------------------------------------- build

def cmd_build(a):
    root, d, out, res = setup(a)
    check_only(a.only, res)
    data, err, _ = run_build(root, d, out, res, a.only)
    human = human_build(data, err)
    if err:
        return cx.envelope("build", False, err.exit, dict(data, **err.data), err.code, err.message, err.next, root, d), human
    names = ", ".join(b["name"] for b in data["binaries"]) or "no binary"
    return cx.envelope("build", True, 0, data, None, f"built {names} (unproved: types and linearity only)",
                       None, root, d), human


# ----------------------------------------------------------------------------- test / check

def run_check(a, fast: bool):
    root, d, out, res = setup(a)
    mroot = vf.module_root(d)
    targets = vf.targets_of(d, mroot or root)   # without a module they cannot be verified, which the gate must say
    check_only(a.only, res, targets)
    if not fast:
        wait_for_memory(a.wait)
    lock = contextlib.nullcontext() if fast or not targets else verify_lock(out, a.wait)
    with lock:
        try:
            rep = ak_check.check(d, fast=fast, only=a.only, planted=getattr(a, "planted", False),
                                 strict_lint=getattr(a, "strict_lint", False), write_status=getattr(a, "write_status", False),
                                 root=root, table=res.table)
        except SystemExit as e:
            raise cx.CliError("check-error", str(e), "read the message; `cascabel doctor` checks the environment")
    if getattr(a, "bazel_shutdown", False) and not fast and mroot:
        vf.shutdown(mroot)
    command = "test" if fast else "check"
    ok = bool(rep["gate"]["passed"])
    ver = next((s for s in rep["steps"] if s["name"] == "verify"), {})
    if ok and not fast and targets and ver.get("status") == "skipped":
        # `check` is the full gate: a run whose --only kept no Bazel target proved nothing.
        ok = False
        code, msg = "verify-not-covered", f"the verified build did not run ({ver.get('summary')}); this folder has targets {', '.join(targets)}"
        nxt = "drop --only (or name a target), or use `cascabel test --only` for the fast loop"
    elif ok:
        msg = rep["gate"]["meaning"]
        code = nxt = None
    else:
        first = rep["next_actions"][0] if rep["next_actions"] else {"action": "gate-failed", "text": rep["gate"]["meaning"]}
        code, msg, nxt = first["action"], f"failed steps: {', '.join(rep['gate']['failed_steps'])}", first["text"].splitlines()[0]
    data = {"report": rep, "order": res.order, "notes": res.notes}
    human = ak_check.render_md(rep)
    return cx.envelope(command, ok, 0 if ok else 1, data, code, msg, nxt, root, d), human


def cmd_test(a):
    return run_check(a, fast=True)


def cmd_check(a):
    return run_check(a, fast=False)


# ----------------------------------------------------------------------------- verify

VERDICT = {"proved": "proved", "built_unproved": "built_unproved", "fails": "failed", "blocked": "blocked",
           "not_analysed": "not_analysed"}
CODE = {"failed": "verify-failed", "blocked": "verify-blocked", "not_analysed": "verify-not-analysed",
        "missing": "target-not-covered", "built_unproved": "verify-unproved"}


def cmd_verify(a):
    root, d, out, res = setup(a, need_compiler=False)
    mroot = vf.module_root(d)
    if mroot is None:
        raise cx.CliError("no-module", f"no Bazel module (MODULE.bazel and verify.sh) at or above {d}",
                          "run inside a Cascabel checkout, or a scratch module of symlinks to one")
    targets = vf.targets_of(d, mroot)
    if not targets:
        raise cx.CliError("nothing-to-verify", f"{cx.rel(d, root)} has no BUILD.bazel with a rattle rule: nothing here is proved",
                          "an app (Rust dialect) has no verified build; what it relies on is proved in framework crates (`cascabel status`)", 1)
    check_only(a.only, res, targets, targets_only=True)
    if a.only:
        targets = [t for t in targets if t.split(":")[-1] in a.only]
    if not targets:
        raise cx.CliError("nothing-to-verify", "no target selected", "drop --only", 1)
    wait_for_memory(a.wait)
    logs = os.path.join(out, "cli-logs", "verify")
    with verify_lock(out, a.wait):
        r = vf.run_verify(mroot, targets, logs, cx.checkout())
    if a.bazel_shutdown:
        vf.shutdown(mroot)
    rows = {c["target"]: c for c in r["crates"]}
    results = []
    for t in targets:
        row = rows.get(t)
        if row is None:
            results.append({"target": t, "verdict": "missing", "failed_step": None, "blocked_by": [], "axioms": [],
                            "unproved_modules": [], "open_goals": {}, "log": None,
                            "why": "verify.sh printed no row for this exact target: nothing about it is known"})
            continue
        results.append({"target": t, "verdict": VERDICT.get(row["verdict"], row["verdict"]), "failed_step": row["failed_step"],
                        "blocked_by": row["blocked_by"], "axioms": row["axioms"], "unproved_modules": row["unproved_modules"],
                        "open_goals": row["open_goals"], "log": row["log"], "seconds": row["seconds"]})
    extra = sorted(set(rows) - set(targets))
    step = {"name": "verify", "status": r["status"], "seconds": r["seconds"], "summary": "", "crates": r["crates"],
            "diagnostics": r["diagnostics"]}
    report = {"steps": [step]}
    actions = ak_check.next_actions(report)
    try:
        proof = ak_check.proof_status(report, [d], root)
    except Exception:  # proof detail is a convenience; the verdicts above stand alone
        proof = []
    counts = {k: sum(1 for x in results if x["verdict"] == k) for k in ("proved", "built_unproved", "failed", "blocked", "not_analysed", "missing")}
    data = {"targets": results, "counts": counts, "proof": proof, "next_actions": actions, "diagnostics": r["diagnostics"],
            "command": r["command"], "logs": logs, "unrequested_rows": extra,
            "meaning": "proved = `bazel build` of exactly that target exited 0 in this run (verify.sh's table); nothing else counts"}
    human = "\n".join([f"{x['target']}: {x['verdict']}" + (f" ({x['failed_step']})" if x.get("failed_step") else "")
                       + (f" by {' '.join(x['blocked_by'])}" if x.get("blocked_by") else "") for x in results])
    if r["status"] == "error" and not r["crates"]:
        tail = (r["output"].strip().splitlines() or ["(no output)"])[-1][:200]
        return cx.envelope("verify", False, 2, data, "verify-error", f"verify.sh did not produce a table: {tail}",
                           "`cascabel doctor` checks Bazel and .bazelrc.user", root, d), human
    accept = {"proved"} | ({"built_unproved"} if a.accept_unproved else set())
    bad = [x for x in results if x["verdict"] not in accept]
    if not bad:
        return cx.envelope("verify", True, 0, data, None, f"{counts['proved']} of {len(results)} targets proved", None, root, d), human
    first = bad[0]
    code = CODE.get(first["verdict"], "verify-failed")
    nxt = next((x["text"] for x in actions if x["action"] not in ("review-trust",)), None) or (
        f"read {first['log']}" if first.get("log") else "run `cascabel verify` without --only")
    return cx.envelope("verify", False, 1, data, code,
                       f"{counts['proved']} of {len(results)} targets proved; {first['target']} is {first['verdict']}",
                       nxt.splitlines()[0], root, d), human


# ----------------------------------------------------------------------------- status

def manifest_summary(d, root):
    res = cx.resolve(d, root)
    m = res.manifest
    return {"dir": cx.rel(d, root), "manifest": cx.rel(m.path, root) if m.exists else None,
            "own_crates": res.own_crates, "own_binaries": res.own_binaries, "order": res.order,
            "origins": res.origins, "run": m.run, "port": m.port, "dev_env_keys": [k for k, _ in m.dev_env],
            "watch": [cx.rel(w, root) for w in m.watch], "migrate": m.migrate, "notes": res.notes}


def cmd_status(a):
    root = cx.find_root(a.dirs[0] if a.dirs else None, a.root)
    here = None
    if a.dirs:
        dirs = [os.path.abspath(x) for x in a.dirs]
    else:
        dirs = ak_status.candidate_dirs(root)
        try:
            here = cx.find_dir(None, root)
        except cx.CliError:
            here = None
    names = {}
    try:
        for c in ak_status.bt.read_build_sh(root, cx.library()).crates.values():
            dd = os.path.dirname(c.root)
            names[os.path.dirname(dd) if os.path.basename(dd) == "src" else dd] = c.name
    except OSError:
        pass
    rows = [ak_status.read_one(x, root, names) for x in dirs]
    apps = []
    for x in ([os.path.abspath(y) for y in a.dirs] if a.dirs else ([here] if here else [])):
        if os.path.exists(os.path.join(x, mf.MANIFEST)) or not a.dirs:
            try:
                apps.append(manifest_summary(x, root))
            except cx.CliError as e:   # status reports a broken manifest, it does not stop on it
                apps.append({"dir": cx.rel(x, root), "own_crates": [], "own_binaries": [], "order": [], "origins": {},
                             "error": {"code": e.code, "message": e.message, "next": e.next}})
    data = {"crates": rows, "manifests": apps, "free_gib": round(mem_available_gib() or 0, 1)}
    human = ak_status.render_md(rows)
    for s in apps:
        if s.get("error"):
            human += f"\n{s['dir']}: crates.txt problem [{s['error']['code']}]: {s['error']['message']}\n"
            continue
        human += f"\n{s['dir']}: binaries {', '.join(s['own_binaries']) or '-'}; builds {len(s['order'])} crates in order: {' '.join(s['order'])}\n"
    return cx.envelope("status", True, 0, data, None, f"{len(rows)} folders", None, root, None), human
