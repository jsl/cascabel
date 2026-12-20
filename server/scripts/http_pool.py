"""Block both HTTP workers, queue another connection and stop mid-drain."""
import contextlib
import pathlib
import select
import socket
import subprocess
import sys


def line(proc):
    if not select.select([proc.stdout], [], [], 5)[0]:
        raise AssertionError("HTTP worker test stalled")
    return proc.stdout.readline().strip()


@contextlib.contextmanager
def trial():
    with subprocess.Popen([sys.argv[1], "--http-pool"], stdin=subprocess.PIPE,
                          stdout=subprocess.PIPE, bufsize=0) as proc:
        try:
            yield proc, int(line(proc))
            assert line(proc) == b"drained"
            assert proc.wait(timeout=5) == 0
        finally:
            if proc.poll() is None:
                proc.kill()


def request(port, path):
    conn = socket.create_connection(("127.0.0.1", port), timeout=5)
    conn.sendall(f"GET /{path} HTTP/1.1\r\nHost: localhost\r\n\r\n".encode())
    return conn


def check(conn):
    with conn.makefile("rb") as stream:
        assert stream.readline().startswith(b"HTTP/1.1 204 ")


with trial() as (p, port):
    with request(port, "ok") as conn:
        check(conn)
    with socket.create_connection(("127.0.0.1", port), timeout=5) as conn:
        conn.sendall(b"POST /ok HTTP/1.1\r\nHost: localhost\r\nContent-Length: 9\r\n\r\n")
        assert conn.makefile("rb").readline().startswith(b"HTTP/1.1 413 ")
    with socket.create_connection(("127.0.0.1", port), timeout=5) as conn:
        conn.sendall(b"GET /ok HTTP/1.1\r\nHost: localhost\r\nContent-Length: 1\r\n"
                     b"Expect: 100-continue\r\n\r\n")
        with conn.makefile("rb") as reply:
            assert reply.readline() == b"HTTP/1.1 100 Continue\r\n"
            assert reply.readline() == b"\r\n"
            conn.sendall(b"a")
            assert reply.readline().startswith(b"HTTP/1.1 204 ")
    p.stdin.write(b"stop\n")

with trial() as (p, port), contextlib.ExitStack() as stack:
    held = []
    for _ in range(2):
        held.append(stack.enter_context(request(port, "hold")))
        assert line(p) == b"entered"
    tasks = pathlib.Path(f"/proc/{p.pid}/task")
    baseline = len(list(tasks.iterdir()))
    assert baseline == 4  # dispatcher, control, two workers
    pending = [stack.enter_context(request(port, "ok")) for _ in range(8)]
    assert not select.select(pending, [], [], 0)[0]
    p.stdin.write(b"go\n")
    for conn in pending:
        check(conn)
    assert len(list(tasks.iterdir())) == baseline
    held.append(stack.enter_context(request(port, "hold")))
    assert line(p) == b"entered"
    queued = stack.enter_context(request(port, "ok"))
    p.stdin.write(b"stop\n")
    try:
        assert queued.recv(1) == b""
    except ConnectionResetError:
        pass
    assert p.poll() is None
    p.stdin.write(b"go\ngo\n")
    for conn in held:
        check(conn)
print("HTTP pool passed bounds, idle stop, backlog, reuse, stream 501 and saturated drain")
