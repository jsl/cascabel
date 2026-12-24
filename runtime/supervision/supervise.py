#!/usr/bin/env python3
"""Single-service Linux supervisor for an executable using cascabel_worker."""
import argparse
from collections import deque
import math
import os
import select
import signal
import socket
import subprocess
import sys
import time


class Budget:
    def __init__(self, limit, window):
        self.limit = limit
        self.window = window
        self.failures = deque()
        self.excess = 0

    def allow(self, now, healthy=False):
        """Counts a failure at `now`. False once the budget is spent, and from then on until a
        worker was `healthy`, that is, ready for a whole window."""
        if healthy:
            self.excess = 0
        while self.failures and now - self.failures[0] >= self.window:
            self.failures.popleft()
        self.failures.append(now)
        if len(self.failures) <= self.limit and not self.excess:
            return True
        self.excess += 1
        return False

    def wait(self, base, most):
        """Seconds before the next start: `base` within the budget, doubling per failure beyond it."""
        wait = base
        for _ in range(self.excess):
            if wait >= most:
                break
            wait *= 2
        return max(base, min(most, wait))


def event(name, pid):
    print(name, pid, flush=True)


def launch(listener, command):
    parent, child = socket.socketpair()
    with child:
        env = dict(os.environ, CASCABEL_LISTENER=str(listener.fileno()),
                   CASCABEL_CONTROL=str(child.fileno()))
        try:
            process = subprocess.Popen(command, pass_fds=(child.fileno(), listener.fileno()),
                                       env=env, stdout=sys.stderr, stdin=subprocess.DEVNULL)
        except OSError:
            parent.close()
            raise
    return process, parent


def supervise(listener, command, options):
    budget = Budget(options.restarts, options.window)
    stopping = False
    served = False

    def stop(signum, frame):
        nonlocal stopping
        stopping = True

    signal.signal(signal.SIGINT, stop)
    signal.signal(signal.SIGTERM, stop)
    event("listening", listener.getsockname()[1])
    while not stopping:
        process, control = launch(listener, command)
        event("starting", process.pid)
        ready = False
        since = math.inf
        deadline = time.monotonic() + options.startup
        try:
            with control:
                while not stopping and process.poll() is None:
                    if not ready and time.monotonic() >= deadline:
                        event("startup_expired", process.pid)
                        break
                    if select.select([control], [], [], .02)[0]:
                        try:
                            message = control.recv(1)
                        except ConnectionError:
                            break
                        if message != b"R" or ready:
                            break
                        ready = served = True
                        since = time.monotonic()
                        event("ready", process.pid)
                # EOF tells the worker to retire admission, including if the parent exits.
            if stopping:
                listener.close()
                event("draining", process.pid)
                try:
                    return 0 if process.wait(timeout=options.grace) == 0 else 1
                except subprocess.TimeoutExpired:
                    event("drain_expired", process.pid)
                    return 1
        finally:
            if process.poll() is None:
                process.kill()
            process.wait()
        event("down", process.pid)
        now = time.monotonic()
        if not budget.allow(now, now - since >= options.window):
            # A service that never came up is misconfigured. One that did must not stay down
            # because of what its clients send, so it goes on more slowly.
            if options.escalate or not served:
                event("escalated", process.pid)
                return 1
            event("throttled", process.pid)
        until = time.monotonic() + budget.wait(options.backoff, options.max_backoff)
        while not stopping and time.monotonic() < until:
            time.sleep(.01)
    return 0


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--host", default="127.0.0.1")
    parser.add_argument("--port", type=int, default=3000)
    parser.add_argument("--restarts", type=int, default=3)
    for name, default in [("window", 5), ("grace", 10), ("startup", 15), ("backoff", .2),
                          ("max-backoff", 2)]:
        parser.add_argument("--" + name, type=float, default=default)
    parser.add_argument("--escalate", action="store_true",
                        help="exit when the restart budget is spent, even after the service was ready")
    parser.add_argument("command", nargs="+")
    args = parser.parse_args()
    if args.restarts < 0 or any(not math.isfinite(v) or v <= 0 for v in
                               (args.window, args.grace, args.startup, args.backoff, args.max_backoff)):
        parser.error("invalid restart or timeout configuration")
    with socket.create_server((args.host, args.port)) as listener:
        return supervise(listener, args.command, args)


if __name__ == "__main__":
    sys.exit(main())
