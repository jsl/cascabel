import os
from pathlib import Path
import select
import socket
import subprocess
import sys
import tempfile

from supervise import Budget

out = Path(os.environ["OUT"])
budget = Budget(1, 5)
assert budget.allow(1) and not budget.allow(2) and budget.allow(7)


def check(mode):
    with tempfile.TemporaryDirectory(dir=out) as directory:
        record = Path(directory) / "record"
        record.write_bytes(b"x")
        proc = subprocess.Popen([sys.executable, Path(__file__).with_name("supervise.py"),
                                 "--port", "0", "--restarts", "1", "--startup", ".6",
                                 "--window", "10", "--backoff", ".04", "--grace", ".4",
                                 "--", out / "worker", record, mode], stdout=subprocess.PIPE, bufsize=0)

        def expect(expected):
            assert select.select([proc.stdout], [], [], 4)[0], expected
            line = proc.stdout.readline().decode().split()
            assert line and line[0] == expected, (expected, line)
            return int(line[1])

        def request(code):
            with socket.create_connection(("127.0.0.1", port), timeout=2) as stream:
                stream.sendall(bytes([code]))
                return stream.makefile("rb").read(2)

        try:
            port = expect("listening")
            for attempt in range(2):
                pid = expect("starting")
                if mode == "hang":
                    expect("startup_expired")
                elif mode != "fail":
                    assert expect("ready") == pid
                    got = request(0)
                    assert got == (b"y" if attempt else b"x") + b"\x01", got
                    if mode in ("normal", "stuck"):
                        proc.terminate()
                        expect("draining")
                        if mode == "stuck":
                            expect("drain_expired")
                        assert proc.wait(timeout=2) == int(mode == "stuck")
                        return
                    record.write_bytes(b"y")
                    assert request(1) == b""
                assert expect("down") == pid
            expect("escalated")
            assert proc.wait(timeout=2) == 1
        finally:
            if proc.poll() is None:
                proc.terminate()
                proc.wait(timeout=3)


for case in ("normal", "crash", "stuck", "fail", "hang"):
    check(case)
    print(case, "passed")
