"""cascabel migrate [DIR] (status|plan|apply): the command surface, wired to a CONVENTION the
app binary implements (tools/cli/README.md, "The migrate contract"), not yet to `db/`.

The app declares that it implements the contract with `#! migrate NAME` in its crates.txt
(an app that does not would ignore the flags and start serving). The binary is run with
`--migrate-status`, `--migrate-plan` or `--migrate-apply` (plus `--migrate-allow-destructive`
when asked), the manifest's dev-env, and CASCABEL_DB when --db is given; it prints exactly
one JSON object (schema `cascabel-migrate/1`, tools/cli/migrate.schema.json) on stdout.
"""

from __future__ import annotations

import json
import os
import signal
import subprocess

from agentkit import schema as js

from . import commands as cm
from . import context as cx
from . import dev as dv

SCHEMA_FILE = os.path.join(cx.CLI_DIR, "migrate.schema.json")
ACTIONS = ("status", "plan", "apply")
EXIT_REFUSED = 3


def run_binary(argv, env, cwd, timeout):
    p = subprocess.Popen(argv, cwd=cwd, env=env, stdin=subprocess.DEVNULL, stdout=subprocess.PIPE,
                         stderr=subprocess.PIPE, text=True, start_new_session=True, preexec_fn=dv._pdeathsig)
    try:
        out, err = p.communicate(timeout=timeout)
        return p.returncode, out, err, False
    except subprocess.TimeoutExpired:
        try:
            os.killpg(p.pid, signal.SIGKILL)
        except ProcessLookupError:
            pass
        out, err = p.communicate()
        return None, out, err, True
    except BaseException:
        try:
            os.killpg(p.pid, signal.SIGKILL)
        except ProcessLookupError:
            pass
        p.wait()
        raise


def cmd_migrate(a):
    pos = list(a.args)
    if len(pos) == 1:
        directory, action = None, pos[0]
    elif len(pos) == 2:
        directory, action = pos
    else:
        raise cx.CliError("usage", "migrate takes [DIR] ACTION", "cascabel migrate [DIR] status|plan|apply")
    if action not in ACTIONS:
        raise cx.CliError("usage", f"unknown migrate action `{action}`", "use one of: status, plan, apply")
    a.dir = directory
    root, d, out, res = cm.setup(a, need_compiler=not a.bin)
    m = res.manifest
    contract = {"wired_to": "convention", "contract": "tools/cli/README.md#the-migrate-contract",
                "schema": "cascabel-migrate/1",
                "note": "the flags are a convention the app binary implements; db/ migration plan/apply is not wired in yet"}
    if a.bin:
        binary = os.path.abspath(a.bin)
        if not os.access(binary, os.X_OK):
            raise cx.CliError("no-such-binary", f"{a.bin} is not an executable file", "pass --bin PATH to a built app binary")
        name = os.path.basename(binary)
        build = None
    else:
        name = m.migrate
        if not name:
            raise cx.CliError("migrate-not-declared", f"{cx.rel(d, root)}/crates.txt has no `#! migrate NAME` line",
                              "implement --migrate-status/--migrate-plan/--migrate-apply in the app (tools/cli/README.md), "
                              "then add `#! migrate NAME` to crates.txt", 2, **contract)
        build, err, _ = cm.run_build(root, d, out, res, [name], log_name="migrate-build.log")
        if err:
            raise cx.CliError(err.code, err.message, err.next, err.exit, build=build)
        binary = os.path.join(out, name)
    env, keys = dv.dev_env(m)
    if a.db:
        env["CASCABEL_DB"] = os.path.abspath(a.db)
    argv = [binary, f"--migrate-{action}"] + (["--migrate-allow-destructive"] if a.allow_destructive and action == "apply" else [])
    code, stdout, stderr, timed_out = run_binary(argv, env, d, a.timeout)
    data = dict(contract, binary=binary, argv=[os.path.basename(argv[0])] + argv[1:], exit_code=code,
                stderr_tail=stderr.strip().splitlines()[-5:], database=env.get("CASCABEL_DB"), env_keys=keys,
                result=None, build=build)
    if timed_out:
        return cx.envelope("migrate", False, 2, data, "migrate-timeout",
                           f"{name} --migrate-{action} did not finish in {a.timeout} s (stopped)",
                           "check that the binary implements the contract and does not start serving", root, d), None
    try:
        result = json.loads(stdout)
    except ValueError:
        result = None
    if not isinstance(result, dict):
        if code != 0:
            return cx.envelope("migrate", False, 2, data, "migrate-unsupported",
                               f"{name} --migrate-{action} exited {code} without a JSON object on stdout",
                               "implement the migrate contract in the app (tools/cli/README.md)", root, d), None
        return cx.envelope("migrate", False, 2, data, "migrate-bad-output",
                           f"{name} --migrate-{action} printed no single JSON object on stdout",
                           "print exactly one cascabel-migrate/1 object on stdout; logs go to stderr", root, d), None
    data["result"] = result
    problems = js.errors(result, json.load(open(SCHEMA_FILE, encoding="utf-8")))
    if not problems and result.get("action") != action:
        problems = [f"$.action: {result.get('action')!r} is not {action!r}"]
    if problems:
        data["schema_errors"] = problems
        return cx.envelope("migrate", False, 2, data, "migrate-bad-output", f"the app's JSON breaks the contract: {problems[0]}",
                           "fix the app's --migrate-* output to match tools/cli/migrate.schema.json", root, d), None
    steps = result["steps"]
    destructive = [s for s in steps if s.get("destructive")]
    if result.get("refused") or code == EXIT_REFUSED:
        r = result.get("refused") or {"code": "refused", "reason": "exit status 3"}
        return cx.envelope("migrate", False, 1, data, "migrate-refused", f"{action} refused ({r['code']}): {r['reason']}",
                           "read the plan (`cascabel migrate plan`); pass --allow-destructive only if losing that data is intended",
                           root, d), None
    if result.get("error") or code != 0:
        e = result.get("error") or {"code": "exit", "message": f"exit status {code}"}
        return cx.envelope("migrate", False, 1, data, "migrate-failed", f"{action} failed ({e['code']}): {e['message']}",
                           "read stderr_tail and the app's log; the database is as the app left it (see result.backup)", root, d), None
    if action == "status":
        msg = f"{len(steps)} pending step(s)" if result["pending"] else "up to date"
        nxt = "cascabel migrate plan" if result["pending"] else None
    elif action == "plan":
        msg = f"{len(steps)} step(s), {len(destructive)} destructive" if steps else "nothing to do"
        nxt = ("cascabel migrate apply" + (" --allow-destructive (data loss: review first)" if destructive else "")) if steps else None
    else:
        msg = f"applied {len(result.get('applied') or [])} step(s)" + (f"; backup {result['backup']}" if result.get("backup") else "")
        nxt = None
    human = "\n".join(f"  {'DESTRUCTIVE ' if s.get('destructive') else ''}{s['kind']} {s.get('entity') or ''}: {s['detail']}" for s in steps)
    return cx.envelope("migrate", True, 0, data, None, msg, nxt, root, d), human
