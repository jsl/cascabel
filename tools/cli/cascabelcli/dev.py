"""cascabel dev: build, run, watch, rebuild and restart.

One line per cycle (JSON Lines with --json; the last line is the command's envelope). The
app runs from a copy of the built binary, so a rebuild never touches the running file; on a
build error the running copy keeps serving. Only the process this command started (and its
own process group) is ever signalled; on exit, Ctrl-C, SIGTERM or SIGHUP it is stopped, and
on Linux the child also gets SIGTERM if this command dies without cleaning up (PDEATHSIG).
"""

from __future__ import annotations

import ctypes
import json
import os
import secrets
import shutil
import signal
import socket
import subprocess
import sys
import time

from . import commands as cm
from . import context as cx
from . import manifest as mf

DEV_SCHEMA = "cascabel-cli-dev/1"
IGNORE_FILES = ("status.json",)
IGNORE_SUFFIX = (".log", ".pyc", ".swp", ".swo", "~", ".tmp")


class Stop(Exception):
    pass


def _on_signal(signum, frame):
    raise Stop(signal.Signals(signum).name)


def _pdeathsig():
    """In the child, before exec: get SIGTERM when the parent dies (Linux prctl)."""
    try:
        ctypes.CDLL(None, use_errno=True).prctl(1, signal.SIGTERM)   # PR_SET_PDEATHSIG
    except Exception:
        pass


def dev_env(m: mf.Manifest) -> tuple:
    """(environment, [keys set from the manifest]). The caller's environment wins over the
    manifest; `random-hex:N` is drawn once per dev session; values are never printed."""
    env = dict(os.environ)
    used = []
    for k, v in m.dev_env:
        if k in os.environ:
            continue
        if v.startswith("random-hex:") and v[len("random-hex:"):].isdigit():
            v = secrets.token_hex(int(v[len("random-hex:"):]))
        elif v.startswith("hex:"):
            v = v[4:].encode().hex()
        env[k] = v
        used.append(k)
    return env, used


def listening(host: str, port: int) -> bool:
    try:
        with socket.create_connection((host, port), timeout=0.3):
            return True
    except OSError:
        return False


def group_alive(pgid: int) -> bool:
    try:
        os.killpg(pgid, 0)
        return True
    except ProcessLookupError:
        return False
    except PermissionError:
        return True


class Dev:
    def __init__(self, a, root, d, out, res):
        self.a, self.root, self.dir, self.out, self.res = a, root, d, out, res
        self.name, self.args = mf.runnable(res)
        m = res.manifest
        port = a.port or (int(os.environ["PORT"]) if os.environ.get("PORT", "").isdigit() else None) or m.port
        self.env, self.env_keys = dev_env(m)
        if port:
            self.env["PORT"] = str(port)
        self.port = port
        self.host = self.env.get("HOST") or "127.0.0.1"
        self.devdir = os.path.join(out, "dev")
        os.makedirs(self.devdir, exist_ok=True)
        self.logpath = os.path.join(self.devdir, f"{self.name}.log")
        self.statepath = os.path.join(self.devdir, f"{self.name}.state.json")
        self.roots = self.watch_roots()
        self.remove_stale_copies()
        self.proc = None
        self.copy = None
        self.gen = 0
        self.cycle = 0
        self.stats = {"cycles": 0, "builds": 0, "build_failures": 0, "starts": 0, "restarts": 0, "child_exits": 0}
        self.started_pids = []
        self.json = a.json
        self.logfh = None

    # ------------------------------------------------------------------ output
    def event(self, kind: str, text: str, **fields):
        if self.json:
            sys.stdout.write(json.dumps(dict({"schema": DEV_SCHEMA, "event": kind, "cycle": self.cycle,
                                              "time": round(time.time(), 3), "text": text}, **fields), ensure_ascii=False) + "\n")
        else:
            sys.stdout.write(f"dev #{self.cycle} {text}\n")
        sys.stdout.flush()

    def write_state(self, status: str):
        st = {"schema": DEV_SCHEMA, "dev_pid": os.getpid(), "child_pid": self.proc.pid if self.proc else None,
              "binary": self.name, "generation": self.gen, "port": self.port, "status": status, "log": self.logpath,
              "dir": cx.rel(self.dir, self.root), "updated": round(time.time(), 3)}
        tmp = self.statepath + ".tmp"
        with open(tmp, "w", encoding="utf-8") as fh:
            json.dump(st, fh)
        os.replace(tmp, self.statepath)

    def remove_stale_copies(self):
        """Binary copies left by a dev run that was killed (NAME.PID.GEN, PID no longer alive)."""
        for f in os.listdir(self.devdir):
            parts = f.split(".")
            if len(parts) == 3 and parts[0] == self.name and parts[1].isdigit() and parts[2].isdigit():
                try:
                    os.kill(int(parts[1]), 0)
                    continue
                except ProcessLookupError:
                    pass
                except PermissionError:
                    continue
                try:
                    os.remove(os.path.join(self.devdir, f))
                except OSError:
                    pass

    # ------------------------------------------------------------------ watching
    def watch_roots(self) -> list:
        roots = {self.dir}
        t = self.res.table
        for n in self.res.own_crates:
            r = os.path.dirname(t.crates[n].root)
            roots.add(os.path.dirname(r) if os.path.basename(r) == "src" else r)
        for n in self.res.own_binaries:
            roots.add(os.path.dirname(t.binaries[n].root))
        roots |= set(self.res.manifest.watch)
        # Drop roots inside other roots.
        out = []
        for r in sorted(roots, key=len):
            if not any(r == o or r.startswith(o + "/") for o in out):
                out.append(r)
        return out

    def snapshot(self) -> dict:
        snap = {}
        outr = os.path.realpath(self.out)
        for r in self.roots:
            if os.path.isfile(r):
                try:
                    s = os.stat(r)
                    snap[r] = (s.st_mtime_ns, s.st_size)
                except OSError:
                    pass
                continue
            for cur, subdirs, files in os.walk(r):
                subdirs[:] = [x for x in subdirs if x not in mf.SKIP_DIRS - {"broken", "fixtures", "samples", "templates"}
                              and not x.startswith((".", "bazel-")) and os.path.realpath(os.path.join(cur, x)) != outr]
                for f in files:
                    if f in IGNORE_FILES or f.endswith(IGNORE_SUFFIX) or f.startswith((".#", ".")):
                        continue
                    p = os.path.join(cur, f)
                    try:
                        s = os.stat(p)
                    except OSError:
                        continue
                    snap[p] = (s.st_mtime_ns, s.st_size)
        return snap

    @staticmethod
    def changed(a: dict, b: dict) -> list:
        return sorted(set(p for p in set(a) | set(b) if a.get(p) != b.get(p)))

    # ------------------------------------------------------------------ the child
    def start_child(self) -> dict:
        src = os.path.join(self.out, self.name)
        self.gen += 1
        copy = os.path.join(self.devdir, f"{self.name}.{os.getpid()}.{self.gen}")
        shutil.copy2(src, copy)
        os.chmod(copy, 0o755)
        if self.logfh is None:
            self.logfh = open(self.logpath, "a", encoding="utf-8")
        self.logfh.write(f"\n=== cascabel dev: generation {self.gen}, {time.strftime('%H:%M:%S')}\n")
        self.logfh.flush()
        self.proc = subprocess.Popen([copy, *self.args], cwd=self.dir, env=self.env, stdin=subprocess.DEVNULL,
                                     stdout=self.logfh, stderr=subprocess.STDOUT, start_new_session=True,
                                     preexec_fn=_pdeathsig)
        self.copy = copy
        self.started_pids.append(self.proc.pid)
        self.stats["starts"] += 1
        ready = None
        if self.port:
            deadline = time.time() + self.a.ready_timeout
            while time.time() < deadline:
                if self.proc.poll() is not None:
                    break
                if listening(self.host, self.port):
                    ready = True
                    break
                time.sleep(0.05)
            else:
                ready = False
        exited = self.proc.poll()
        self.write_state("running" if exited is None else "exited")
        return {"pid": self.proc.pid, "ready": ready, "exited": exited}

    def stop_child(self) -> None:
        p = self.proc
        if p is None:
            return
        if p.poll() is None:
            try:
                os.killpg(p.pid, signal.SIGTERM)
            except ProcessLookupError:
                pass
            try:
                p.wait(timeout=5)
            except subprocess.TimeoutExpired:
                try:
                    os.killpg(p.pid, signal.SIGKILL)
                except ProcessLookupError:
                    pass
                p.wait(timeout=5)
        # Anything left in the child's own group (it may have spawned helpers) goes too.
        if group_alive(p.pid):
            try:
                os.killpg(p.pid, signal.SIGKILL)
            except ProcessLookupError:
                pass
        if self.copy:
            try:
                os.remove(self.copy)
            except OSError:
                pass
        self.proc, self.copy = None, None

    def log_tail(self, n=5) -> list:
        try:
            with open(self.logpath, encoding="utf-8", errors="replace") as fh:
                return fh.read().strip().splitlines()[-n:]
        except OSError:
            return []

    # ------------------------------------------------------------------ cycles
    def build(self):
        data, err, _ = cm.run_build(self.root, self.dir, self.out, self.res, [self.name] if self.name in self.res.own_binaries else None,
                                    log_name="dev-build.log")
        self.stats["builds"] += 1
        if err is None and not os.path.exists(os.path.join(self.out, self.name)):
            err = cx.CliError("no-runnable-binary", f"the build passed but did not produce {self.name}",
                              "check the `#! run` line names a `bin` of this crates.txt", 2)
        if err:
            self.stats["build_failures"] += 1
        return data, err

    def cycle_once(self, changed: list | None):
        self.cycle += 1
        self.stats["cycles"] += 1
        what = (f"change: {', '.join(cx.rel(p, self.root) for p in changed[:3])}" + (f" (+{len(changed) - 3})" if len(changed) > 3 else "") + "; ") if changed else ""
        t = time.time()
        data, err = self.build()
        secs = round(time.time() - t, 2)
        changed_rel = [cx.rel(p, self.root) for p in (changed or [])]
        if err:
            running = self.proc is not None and self.proc.poll() is None
            keep = f"still running generation {self.gen} (pid {self.proc.pid})" if running else "nothing running"
            first = data["diagnostics"][0] if data.get("diagnostics") else None
            self.write_state("build-failed" if not running else "running-old")
            self.event("build-failed", f"{what}build FAILED in {secs} s: {err.message}; {keep}", changed=changed_rel,
                       code=err.code, message=err.message, next=err.next, seconds=secs, running=running,
                       pid=self.proc.pid if running else None, diagnostics=data.get("diagnostics", [])[:20],
                       first=first, log=data.get("log"))
            return
        had = self.proc is not None
        old = self.proc.pid if had else None
        self.stop_child()
        if self.port and listening(self.host, self.port):
            self.event("port-in-use", f"{what}built in {secs} s, but {self.host}:{self.port} is taken by another process; not started",
                       changed=changed_rel, seconds=secs, port=self.port)
            self.write_state("port-in-use")
            return
        info = self.start_child()
        verb = "restarted" if had else "started"
        if had:
            self.stats["restarts"] += 1
        url = f" on http://{self.host}:{self.port}/" if self.port else ""
        state = ("listening" if info["ready"] else "NOT listening yet" if info["ready"] is False else "running") if info["exited"] is None \
            else f"EXITED with {info['exited']} (log tail: {' | '.join(self.log_tail(3))})"
        if info["exited"] is not None:
            self.stats["child_exits"] += 1
        self.event(verb, f"{what}built in {secs} s; {verb} {self.name} generation {self.gen} pid {info['pid']}{url}: {state}",
                   changed=changed_rel, seconds=secs, pid=info["pid"], previous_pid=old, generation=self.gen,
                   ready=info["ready"], exited=info["exited"], port=self.port, log=self.logpath)

    def run(self) -> dict:
        if self.port and listening(self.host, self.port):
            raise cx.CliError("port-in-use", f"{self.host}:{self.port} already answers: another process holds it",
                              "pass --port with a free port (this command never stops a process it did not start)", 2, port=self.port)
        handlers = {s: signal.signal(s, _on_signal) for s in (signal.SIGINT, signal.SIGTERM, signal.SIGHUP)}
        reason = "exit"
        t0 = time.time()
        try:
            self.event("watching", f"watching {', '.join(cx.rel(r, self.root) for r in self.roots)}; app {self.name}"
                       + (f" on port {self.port}" if self.port else "") + f"; log {self.logpath}"
                       + (f"; env from crates.txt: {', '.join(self.env_keys)}" if self.env_keys else ""),
                       roots=[cx.rel(r, self.root) for r in self.roots], binary=self.name, port=self.port,
                       log=self.logpath, state=self.statepath, env_keys=self.env_keys)
            last = self.snapshot()
            self.cycle_once(None)
            while True:
                if self.a.max_cycles and self.cycle >= self.a.max_cycles:
                    reason = "max-cycles"
                    break
                if self.a.exit_after and time.time() - t0 >= self.a.exit_after:
                    reason = "exit-after"
                    break
                time.sleep(self.a.interval)
                if self.proc is not None and self.proc.poll() is not None:
                    code = self.proc.returncode
                    self.stats["child_exits"] += 1
                    self.event("child-exited", f"{self.name} pid {self.proc.pid} exited with {code}; waiting for a change "
                               f"(log tail: {' | '.join(self.log_tail(3))})", pid=self.proc.pid, exit_code=code, log=self.logpath)
                    self.stop_child()
                    self.write_state("exited")
                now = self.snapshot()
                if now == last:
                    continue
                # Debounce: wait until nothing has changed for `debounce` seconds.
                stable_since = time.time()
                while time.time() - stable_since < self.a.debounce:
                    time.sleep(min(self.a.interval, self.a.debounce))
                    again = self.snapshot()
                    if again != now:
                        now, stable_since = again, time.time()
                changes = self.changed(last, now)
                last = now
                self.cycle_once(changes)
        except Stop as s:
            reason = str(s)
        finally:
            pids = list(self.started_pids)
            self.stop_child()
            if self.logfh:
                self.logfh.close()
            leftover = [p for p in pids if group_alive(p)]
            self.write_state("stopped")
            for s, h in handlers.items():
                signal.signal(s, h)
        self.stats["reason"] = reason
        return {"stats": self.stats, "pids": pids, "leftover": leftover, "log": self.logpath, "state": self.statepath,
                "binary": self.name, "port": self.port, "roots": [cx.rel(r, self.root) for r in self.roots]}


def cmd_dev(a):
    root, d, out, res = cm.setup(a)
    try:
        dv = Dev(a, root, d, out, res)
    except mf.ManifestError as e:
        raise cx.from_manifest_error(e)
    if dv.name not in res.own_binaries:
        raise cx.CliError("no-runnable-binary", f"`{dv.name}` is not a binary of this folder", "fix `#! run NAME` in crates.txt")
    result = dv.run()
    st = result["stats"]
    ok = not result["leftover"]
    msg = (f"stopped ({st['reason']}): {st['cycles']} cycles, {st['builds']} builds ({st['build_failures']} failed), "
           f"{st['starts']} starts, {st['restarts']} restarts; no process left" if ok else
           f"stopped, but processes are still alive: {result['leftover']}")
    env = cx.envelope("dev", ok, 0 if ok else 1, result, None if ok else "leftover-process", msg,
                      None if ok else f"kill {' '.join(map(str, result['leftover']))} (started by this command)", root, d)
    return env, None
