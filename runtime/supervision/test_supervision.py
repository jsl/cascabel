import os
from pathlib import Path
import select
import socket
import subprocess
import sys
import tempfile
import time

from supervise import Budget

out = Path(os.environ["OUT"])
budget = Budget(1, 5)
assert budget.allow(1) and budget.wait(.2, 2) == .2
assert not budget.allow(2) and budget.wait(.2, 2) == .4
assert not budget.allow(9) and budget.wait(.2, 2) == .8  # an empty window alone does not reset it
assert budget.allow(20, True) and budget.wait(.2, 2) == .2
for _ in range(2000):
    budget.allow(21)
assert budget.wait(.2, 2) == 2 and budget.wait(3, 2) == 3
# The doubling reaches the limit from the smallest wait that the arguments accept, without overflow.
budget.excess = 3000
assert budget.wait(5e-324, 1e308) == 1e308
budget.excess = 40
assert budget.wait(1e-9, 1e9) == 1e-9 * 2 ** 40

# A worker that keeps crashing at once: the wait grows to the limit and stays there.
budget, now, waits = Budget(3, 5), 0, []
for _ in range(60):
    budget.allow(now)
    waits.append(budget.wait(.2, 30))
    now += waits[-1]
assert waits == sorted(waits) and waits[2] == .2 and waits[-1] == 30, waits


def check(mode, *options):
    with tempfile.TemporaryDirectory(dir=out) as directory:
        record = Path(directory) / "record"
        record.write_bytes(b"x")
        proc = subprocess.Popen([sys.executable, Path(__file__).with_name("supervise.py"),
                                 "--port", "0", "--restarts", "1", "--startup", ".6",
                                 "--window", "10", "--backoff", ".04", "--grace", ".4",
                                 "--max-backoff", ".5", *options, "--", out / "worker", record, mode], stdout=subprocess.PIPE, bufsize=0)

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
            # Past its budget of one restart, a service that was ready goes on; others give up.
            goes_on = mode == "crash" and not options
            down = None
            for attempt in range(6 if goes_on else 2):
                pid = expect("starting")
                if goes_on and attempt:
                    # The shortest wait allowed: --backoff, then doubled per failure over the budget.
                    least = min(.5, .04 * 2 ** (attempt - 1))
                    assert time.monotonic() - down >= least - .02, (attempt, time.monotonic() - down)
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
                down = time.monotonic()
                if goes_on and attempt:
                    assert expect("throttled") == pid
            if goes_on:
                expect("starting")
                expect("ready")
                assert request(0) == b"y\x01"
                proc.terminate()
                expect("draining")
                assert proc.wait(timeout=2) == 0
                return
            expect("escalated")
            assert proc.wait(timeout=2) == 1
        finally:
            if proc.poll() is None:
                proc.terminate()
                proc.wait(timeout=3)


for case in ("normal", "crash", "stuck", "fail", "hang"):
    check(case)
    print(case, "passed")
check("crash", "--escalate")
print("crash --escalate passed")



def recovers():
    """Once a worker was ready for a whole window, a failure is within the budget again."""
    with tempfile.TemporaryDirectory(dir=out) as directory:
        record = Path(directory) / "record"
        record.write_bytes(b"x")
        proc = subprocess.Popen([sys.executable, Path(__file__).with_name("supervise.py"), "--port", "0",
                                 "--restarts", "1", "--window", "1.5", "--backoff", ".04", "--max-backoff", ".1",
                                 "--", out / "worker", record, "crash"], stdout=subprocess.PIPE, bufsize=0)

        def expect(*names):
            for name in names:
                assert select.select([proc.stdout], [], [], 4)[0], name
                line = proc.stdout.readline().decode().split()
                assert line[0] == name, (name, line)
            return int(line[1])

        try:
            port = expect("listening")
            for lives, after in ((0, []), (0, ["throttled"]), (1.6, []), (0, ["throttled"])):
                expect("starting", "ready")
                time.sleep(lives)
                with socket.create_connection(("127.0.0.1", port), timeout=2) as stream:
                    stream.sendall(bytes([1]))
                    assert stream.makefile("rb").read(2) == b""
                expect("down", *after)
            expect("starting", "ready")
        finally:
            proc.terminate()
            proc.wait(timeout=3)


recovers()
print("recovers passed")
