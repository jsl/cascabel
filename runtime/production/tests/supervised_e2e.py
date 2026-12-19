"""End-to-end supervision test for serve_supervised_production under supervise.py."""
import http.client
import os
from pathlib import Path
import select
import socket
import subprocess
import sys
import tempfile

out = Path(os.environ["OUT"])
root = Path(__file__).resolve().parents[3]
supervise_py = root / "runtime" / "supervision" / "supervise.py"
worker_bin = out / "production_conformance"


def pick_port():
    for port in range(39180, 39200):
        with socket.socket() as s:
            try:
                s.bind(("127.0.0.1", port))
                return port
            except OSError:
                continue
    raise RuntimeError("no free port in 39180..39200")


def request(port, method, path, body=b""):
    conn = http.client.HTTPConnection("127.0.0.1", port, timeout=3)
    try:
        conn.request(method, path, body=body, headers={"Host": "localhost"})
        resp = conn.getresponse()
        return resp.status, resp.read()
    finally:
        conn.close()


def main():
    port = pick_port()
    with tempfile.TemporaryDirectory(dir=out) as d:
        journal = Path(d) / "durable_journal"
        proc = subprocess.Popen(
            [
                sys.executable,
                str(supervise_py),
                "--host",
                "127.0.0.1",
                "--port",
                str(port),
                "--restarts",
                "2",
                "--window",
                "10",
                "--startup",
                "5",
                "--backoff",
                "0.05",
                "--grace",
                "2.0",
                "--",
                str(worker_bin),
                "--supervised-worker",
                str(journal),
            ],
            stdout=subprocess.PIPE,
            bufsize=0,
        )

        def expect(event_name):
            assert select.select([proc.stdout], [], [], 5)[0], f"timeout waiting for {event_name}"
            line = proc.stdout.readline().decode().split()
            assert line and line[0] == event_name, (event_name, line)
            return int(line[1])

        try:
            listened_port = expect("listening")
            assert listened_port == port, (listened_port, port)
            pid1 = expect("starting")
            assert expect("ready") == pid1

            st, _ = request(port, "GET", "/livez")
            assert st == 200, st
            st, _ = request(port, "GET", "/readyz")
            assert st == 200, st

            st, body = request(port, "POST", "/commit", b"durable-v1")
            assert st == 201 and body == b"durable-v1", (st, body)

            # Crash worker 1; supervisor must restart on the same socket without dropping bind.
            try:
                request(port, "POST", "/crash")
            except (http.client.HTTPException, ConnectionError, OSError):
                pass
            assert expect("down") == pid1
            pid2 = expect("starting")
            assert pid2 != pid1
            assert expect("ready") == pid2

            st, body = request(port, "GET", "/state")
            assert st == 200 and body == b"durable-v1", (st, body)
            st, body = request(port, "POST", "/commit", b"durable-v1")
            assert st == 200 and body == b"durable-v1", (st, body)
            st, _ = request(port, "POST", "/commit", b"other")
            assert st == 409, st

            proc.terminate()
            assert expect("draining") == pid2
            rc = proc.wait(timeout=4)
            assert rc == 0, rc
            print("supervised production restart & durable state recovery passed")
        finally:
            if proc.poll() is None:
                proc.kill()
                proc.wait()

    # Verify stdin drain trigger on standalone serve_production_tcp.
    stdin_port = pick_port()
    stdin_proc = subprocess.Popen(
        [str(worker_bin), "--stdin-drain-worker", str(stdin_port)],
        stdin=subprocess.PIPE,
        stdout=subprocess.PIPE,
        text=True,
    )
    try:
        assert select.select([stdin_proc.stdout], [], [], 4)[0], "timeout waiting for READY"
        ready_line = stdin_proc.stdout.readline().strip()
        assert ready_line == f"READY {stdin_port}", ready_line
        st, _ = request(stdin_port, "GET", "/readyz")
        assert st == 200, st
        stdin_proc.stdin.write("drain\n")
        stdin_proc.stdin.flush()
        stdin_proc.stdin.close()
        assert stdin_proc.wait(timeout=3) == 0
        print("stdin drain trigger passed")
    finally:
        if stdin_proc.poll() is None:
            stdin_proc.kill()
            stdin_proc.wait()


if __name__ == "__main__":
    main()
