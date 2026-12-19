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

    def allow(self, now):
        while self.failures and now - self.failures[0] >= self.window:
            self.failures.popleft()
        self.failures.append(now)
        return len(self.failures) <= self.limit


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
                        ready = True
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
        if not budget.allow(time.monotonic()):
            event("escalated", process.pid)
            return 1
        until = time.monotonic() + options.backoff
        while not stopping and time.monotonic() < until:
            time.sleep(.01)
    return 0


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--host", default="127.0.0.1")
    parser.add_argument("--port", type=int, default=3000)
    parser.add_argument("--restarts", type=int, default=3)
    for name, default in [("window", 5), ("grace", 10), ("startup", 15), ("backoff", .2)]:
        parser.add_argument("--" + name, type=float, default=default)
    parser.add_argument("command", nargs="+")
    args = parser.parse_args()
    if args.restarts < 0 or any(not math.isfinite(v) or v <= 0 for v in
                               (args.window, args.grace, args.startup, args.backoff)):
        parser.error("invalid restart or timeout configuration")
    with socket.create_server((args.host, args.port)) as listener:
        return supervise(listener, args.command, args)


if __name__ == "__main__":
    sys.exit(main())
