"""cascabel: one entry point for apps and crates on Cascabel. See tools/cli/README.md."""

from __future__ import annotations

import argparse
import os
import sys
import traceback

from . import commands as cm
from . import context as cx

COMMANDS = [
    ("new", "new app NAME | new crate NAME", "scaffold an app or crate (tools/agent/new) with its crates.txt manifest"),
    ("build", "build [DIR]", "unproved build of the folder's crates and binaries (types and linearity only)"),
    ("dev", "dev [DIR]", "build, run, watch; rebuild and restart on change; keep the old binary on a build error"),
    ("test", "test [DIR]", "unproved build + self-checks + must-not-compile demos (tools/agent/check --fast)"),
    ("verify", "verify [DIR]", "verified build of the folder's Bazel targets; proved / failed / blocked per target"),
    ("check", "check [DIR]", "the full gate (tools/agent/check): build, self-checks, demos, verified build, contract tools"),
    ("migrate", "migrate [DIR] status|plan|apply", "schema migration through the app's --migrate-* convention (not yet db/)"),
    ("status", "status [DIR...]", "every crate's proof and test status, and the folder's resolved crate graph"),
    ("doctor", "doctor", "what this host has and lacks (compiler, Bazel, Node, Chromium, memory, .bazelrc.user)"),
    ("help", "help [COMMAND]", "this table, or one command's options"),
]

EXIT_TEXT = "Exit status: 0 ok; 1 the gate did not pass (build, test, proof, refusal); 2 usage or environment."


class Parser(argparse.ArgumentParser):
    def error(self, message):
        raise cx.CliError("usage", message.splitlines()[0], f"cascabel help {self.prog.split()[-1] if ' ' in self.prog else ''}".strip())


def parser() -> Parser:
    common = argparse.ArgumentParser(add_help=False)
    common.add_argument("--json", action="store_true", help="print one JSON object (schema cascabel-cli/1) instead of text")
    common.add_argument("--root", help="the Cascabel checkout (default: the one holding DIR or the cwd, else this CLI's)")
    common.add_argument("--out", help="build and log folder (default CASCABEL_AGENT_OUT, OUT, ROOT/build/agent; never /tmp)")
    p = Parser(prog="cascabel", description=__doc__, epilog=EXIT_TEXT, add_help=True)
    sub = p.add_subparsers(dest="command", parser_class=Parser)

    s = sub.add_parser("new", parents=[common], help="scaffold an app or crate")
    s.add_argument("kind", choices=["app", "crate"])
    s.add_argument("name")
    s.add_argument("--dir", dest="dir_opt", help="where (default examples/NAME for an app, NAME for a crate), inside the checkout")
    s.add_argument("--port", type=int, default=4900, help="the app's default PORT (default 4900)")

    s = sub.add_parser("build", parents=[common], help="unproved build")
    s.add_argument("dir", nargs="?")
    s.add_argument("--only", action="append", default=[], help="exactly one crate or binary of DIR (repeatable)")

    s = sub.add_parser("dev", parents=[common], help="build, run, watch, restart")
    s.add_argument("dir", nargs="?")
    s.add_argument("--port", type=int, help="PORT for the app (default: env PORT, then `#! port` in crates.txt)")
    s.add_argument("--interval", type=float, default=0.3, help="polling interval in seconds (default 0.3)")
    s.add_argument("--debounce", type=float, default=0.4, help="quiet time after a change before rebuilding (default 0.4)")
    s.add_argument("--ready-timeout", type=float, default=10.0, help="seconds to wait for the app to listen (default 10)")
    s.add_argument("--max-cycles", type=int, default=0, help="stop after N build cycles (0: run until stopped)")
    s.add_argument("--exit-after", type=float, default=0, help="stop after N seconds (0: run until stopped)")

    for name, fast in (("test", True), ("check", False)):
        s = sub.add_parser(name, parents=[common], help="self-checks and demos" if fast else "the full gate")
        s.add_argument("dir", nargs="?")
        s.add_argument("--only", action="append", default=[], help="exactly one crate, binary or target of DIR (repeatable)")
        s.add_argument("--strict-lint", action="store_true", help="a lint warning fails the gate")
        if not fast:
            s.add_argument("--planted", action="store_true", help="also run planted.json's bugs through the verified build")
            s.add_argument("--write-status", action="store_true", help="write DIR/status.json from this run")
            s.add_argument("--bazel-shutdown", action="store_true", help="stop the Bazel server afterwards")
            s.add_argument("--wait", type=int, default=0, help="wait up to N s for memory or the verify lock (default: refuse at once)")
        else:
            s.set_defaults(wait=0)

    s = sub.add_parser("verify", parents=[common], help="verified build")
    s.add_argument("dir", nargs="?")
    s.add_argument("--only", action="append", default=[], help="exactly one Bazel target name of DIR (repeatable; no prefixes)")
    s.add_argument("--accept-unproved", action="store_true", help="let `built unproved` targets (proved = False) pass; they are never reported as proved")
    s.add_argument("--bazel-shutdown", action="store_true", help="stop the Bazel server afterwards")
    s.add_argument("--wait", type=int, default=0, help="wait up to N s for memory or the verify lock (default: refuse at once)")

    s = sub.add_parser("migrate", parents=[common], help="schema migration (convention)")
    s.add_argument("args", nargs="+", metavar="[DIR] ACTION")
    s.add_argument("--db", help="database path, passed to the app as CASCABEL_DB")
    s.add_argument("--allow-destructive", action="store_true", help="apply: allow steps that lose data")
    s.add_argument("--bin", help="run this already-built binary instead of building the manifest's `#! migrate` binary")
    s.add_argument("--timeout", type=int, default=300, help="seconds before the binary is stopped (default 300)")

    s = sub.add_parser("status", parents=[common], help="proof and test status")
    s.add_argument("dirs", nargs="*")

    sub.add_parser("doctor", parents=[common], help="check the host")

    s = sub.add_parser("help", parents=[common], help="help")
    s.add_argument("topic", nargs="?")
    p._subparsers_action = sub
    return p


def cmd_help(a, p):
    sub = p._subparsers_action
    if a.topic:
        if a.topic not in sub.choices:
            raise cx.CliError("usage", f"no command `{a.topic}`", "cascabel help")
        text = sub.choices[a.topic].format_help()
        return cx.envelope("help", True, 0, {"command": a.topic, "usage": text}, None, "", None, None, None), text
    rows = [{"command": c, "usage": "cascabel " + u, "summary": s} for c, u, s in COMMANDS]
    width = max(len(r["usage"]) for r in rows)
    text = "\n".join(["cascabel: one entry point for Cascabel apps and crates (tools/cli/README.md)", ""]
                     + [f"  {r['usage']:<{width}}  {r['summary']}" for r in rows]
                     + ["", "Every command takes --json (one object, schema cascabel-cli/1; `dev` prints JSON Lines), --root, --out.",
                        "Errors carry a stable `code` and a one-line `next`. " + EXIT_TEXT,
                        "RATTLE, RATTLE_CHECKOUT, RATTLE_FLAGS, CASCABEL_AGENT_OUT mean what they mean to build.sh and tools/agent."])
    return cx.envelope("help", True, 0, {"commands": rows, "exit": {"0": "ok", "1": "gate failed", "2": "usage or environment"}},
                       None, "", None, None, None), text


def main(argv=None) -> int:
    argv = list(sys.argv[1:] if argv is None else argv)
    as_json = "--json" in argv
    p = parser()
    command = next((x for x in argv if not x.startswith("-")), "help")
    try:
        a = p.parse_args(argv)
        if not a.command:
            a = p.parse_args(["help"] + (["--json"] if as_json else []))
        command = a.command
        if a.command == "help":
            env, human = cmd_help(a, p)
        else:
            from . import dev, doctor, migrate
            fn = {"new": cm.cmd_new, "build": cm.cmd_build, "test": cm.cmd_test, "check": cm.cmd_check,
                  "verify": cm.cmd_verify, "status": cm.cmd_status, "dev": dev.cmd_dev, "migrate": migrate.cmd_migrate,
                  "doctor": doctor.cmd_doctor}[a.command]
            env, human = fn(a)
        return cx.emit(env, as_json, human)
    except cx.CliError as e:
        env = cx.envelope(command if command in {c for c, _, _ in COMMANDS} else "cascabel", False, e.exit, e.data, e.code, e.message, e.next)
        return cx.emit(env, as_json)
    except KeyboardInterrupt:
        return cx.emit(cx.envelope(command, False, 2, {}, "interrupted", "interrupted", None), as_json)
    except Exception as e:  # never a bare traceback for an agent: a stable code, and the trace in data
        env = cx.envelope(command, False, 2, {"traceback": traceback.format_exc().splitlines()[-12:]}, "internal-error",
                          f"{type(e).__name__}: {e}", "report this with the traceback in data (tools/cli is at fault)")
        return cx.emit(env, as_json)


if __name__ == "__main__":
    sys.exit(main())
