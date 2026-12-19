#!/usr/bin/env python3
"""Build, inspect, launch and exercise the same supervised application revision."""

import hashlib
import http.client
import json
import os
from pathlib import Path
import select
import signal
import subprocess
import sys

import check
import release

TARGET = "//examples/evidence:evidence"
ROOT = check.ROOT
REVIEW = ROOT / "examples/evidence/reviewed.json"
CHECKS = ["health", "typed path", "invalid parameter", "write", "repeat write",
          "restart", "volatile reset", "drain"]


def revision():
    if check.output("git", "status", "--porcelain", "--untracked-files=all"):
        raise ValueError("application evidence requires a clean checkout")
    return check.output("git", "rev-parse", "HEAD")


def digest(path):
    return hashlib.sha256(path.read_bytes()).hexdigest()


def executable():
    checkout = Path(os.environ.get("RATTLE_CHECKOUT", os.path.expanduser("~/src/rattle/rattle"))).resolve()
    override = f"--override_module=rattle={checkout}"
    bazel = os.environ.get("BAZEL", "bazel")
    root = Path(check.output(bazel, "info", override, "execution_root"))
    files = check.output(bazel, "cquery", override, "--output=files", TARGET).splitlines()
    if len(files) != 1 or not files[0].endswith("/examples/evidence/evidence"):
        raise ValueError("expected a single application executable")
    return root / files[0]


def exercise(binary):
    supervisor = ROOT / "runtime/supervision/supervise.py"
    results = []
    process = subprocess.Popen([sys.executable, supervisor, "--port", "0", "--grace", "4",
                                "--", binary], stdout=subprocess.PIPE, bufsize=0)

    def event(name):
        if not select.select([process.stdout], [], [], 8)[0]:
            raise ValueError(f"timeout waiting for {name}")
        line = process.stdout.readline().decode().split()
        if len(line) != 2 or line[0] != name:
            raise ValueError(f"expected supervisor event {name}, got {line}")
        return int(line[1])

    def request(name, method, path, status, body):
        client = http.client.HTTPConnection("127.0.0.1", port, timeout=4)
        try:
            client.request(method, path, headers={"Host": "localhost"})
            response = client.getresponse()
            data = response.read()
            if response.status != status or (body is not None and data != body):
                raise ValueError(f"{name} failed, status {response.status}")
            results.append(name)
        finally:
            client.close()

    try:
        port = event("listening")
        worker = event("starting")
        if event("ready") != worker:
            raise ValueError("wrong ready worker")
        request("health", "GET", "/health", 200, b"")
        request("typed path", "GET", "/items/42", 200, b"42")
        request("invalid parameter", "GET", "/items/none", 404, None)
        request("write", "POST", "/increment", 200, b"1")
        request("repeat write", "POST", "/increment", 200, b"2")
        # A pidfd pins this worker even if it exits between discovery and the signal.
        with os.fdopen(os.pidfd_open(worker), "rb", buffering=0) as fd:
            signal.pidfd_send_signal(fd.fileno(), signal.SIGKILL)
        if event("down") != worker:
            raise ValueError("wrong failed worker")
        replacement = event("starting")
        if replacement == worker or event("ready") != replacement:
            raise ValueError("worker restart failed")
        results.append("restart")
        request("volatile reset", "POST", "/increment", 200, b"1")
        process.terminate()
        if event("draining") != replacement or process.wait(timeout=6) != 0:
            raise ValueError("graceful shutdown failed")
        results.append("drain")
        return results
    finally:
        if process.poll() is None:
            process.terminate()
            try:
                process.wait(timeout=6)
            except subprocess.TimeoutExpired:
                process.kill()
                process.wait()


def compare(reviewed, observed):
    if observed.get("checks") != CHECKS or observed.get("build", {}).get("target") != TARGET:
        raise ValueError("incomplete runtime checks or incorrect target")
    for field in ("build", "manifest", "checks"):
        if reviewed[field] != observed[field]:
            raise ValueError(f"unreviewed application {field} change")


def main():
    try:
        commit = revision()
        reviewed = json.loads(REVIEW.read_text())
        build = release.collect(TARGET)
        binary = executable()
        before = digest(binary)
        manifest = subprocess.check_output([binary, "--manifest"], text=True, timeout=5).splitlines()
        observed = {"build": build, "manifest": manifest, "checks": exercise(binary)}
        compare(reviewed, observed)
        if digest(binary) != before or revision() != commit:
            raise ValueError("application or checkout changed during verification")
        print(check.render(dict(observed, revision=commit, executable_sha256=before,
                                reviewed_sha256=digest(REVIEW), result="passed")), end="")
        return 0
    except (ValueError, OSError, TypeError, KeyError, AttributeError, subprocess.SubprocessError,
            http.client.HTTPException, release.ET.ParseError) as error:
        print(f"Application evidence unavailable: {error}", file=sys.stderr)
        return 2


if __name__ == "__main__":
    sys.exit(main())
