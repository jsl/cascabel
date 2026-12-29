"""Run the same admission and lifecycle cases over real TCP and TLS, with and without a gate.

DISPATCH_TEST_PORTS picks the loopback port, or the first free one of A-B (default 0, ephemeral).
DISPATCH_TEST_WAKE_US relaxes the wakeup bound (default 600) on a host too loaded for it."""
import http.client
import os
from pathlib import Path
import socket
import ssl
import statistics
import subprocess
import tempfile
import threading
import time

out = Path(os.environ["OUT"])
certs = Path(os.environ["CERTS"])  # from check-listeners.sh
context = ssl.create_default_context(cafile=str(certs / "ca.pem"))
first, _, last = os.environ.get("DISPATCH_TEST_PORTS", "0").partition("-")
ports = range(int(first), int(last or first) + 1)
# A wakeup that falls back to a 1 ms sleep or poll interval shows up as a median above this.
WAKE = int(os.environ.get("DISPATCH_TEST_WAKE_US", "600")) / 1e6


def start(tls, journal, gated):
    args = [out / "bounded_listener", journal]
    if tls:
        args.extend([certs / "chain.pem", certs / "key.pem"])
    for port in ports:
        # A port in the kernel's ephemeral range can be held by a client's TIME-WAIT; try the next.
        env = dict(os.environ, DISPATCH_LISTENER_PORT=str(port), DISPATCH_LISTENER_GATE="1" if gated else "0")
        with open(out / "listener.stderr", "w+") as errors:
            child = subprocess.Popen(args, stdout=subprocess.PIPE, stderr=errors, text=True, env=env)
            line = child.stdout.readline()
            if line:
                return child, int(line)
            child.wait()
            errors.seek(0)
            text = errors.read()
        assert "AddrInUse" in text, text
    raise AssertionError(f"no free port in {ports}")


def connect(port, tls):
    sock = socket.create_connection(("127.0.0.1", port), timeout=3)
    if tls:
        sock = context.wrap_socket(sock, server_hostname="localhost")
    return sock


def head(method, path, length, extra=""):
    return (f"{method} /{path} HTTP/1.1\r\nHost: localhost\r\nIdempotency-Key: once\r\n{extra}"
            f"Content-Length: {length}\r\n\r\n").encode()


def read_response(sock):
    """Reads one complete Content-Length response and returns its status."""
    data = b""
    while b"\r\n\r\n" not in data:
        chunk = sock.recv(4096)
        assert chunk, "EOF before the head ended"
        data += chunk
    top, body = data.split(b"\r\n\r\n", 1)
    length = 0
    for line in top.split(b"\r\n")[1:]:
        key, _, value = line.partition(b":")
        if key.strip().lower() == b"content-length":
            length = int(value)
    while len(body) < length:
        chunk = sock.recv(4096)
        assert chunk, "EOF before the body ended"
        body += chunk
    return int(top.split(b" ")[1])


def run(tls, gated, journal):
    child, port = start(tls, journal, gated)
    try:
        def send(path, data=None):
            sock = connect(port, tls)
            sock.sendall(head("POST" if data else "GET", path, len(data or b"")) + (data or b""))
            return sock

        def reply(sock, status):
            with sock, http.client.HTTPResponse(sock) as response:
                response.begin()
                assert response.status == status, (response.status, status)
                return response.read()

        # Occupy every pre-handshake slot or every plaintext connection.
        held = []
        for _ in range(3 if tls else 8):
            held.append(socket.create_connection(("127.0.0.1", port), timeout=2))
            time.sleep(.015)
        # main + accept + 2 dispatch workers + held connection threads
        assert len(list(Path(f"/proc/{child.pid}/task").iterdir())) <= 4 + len(held)
        with socket.create_connection(("127.0.0.1", port), timeout=1) as extra:
            try:
                assert extra.recv(1) == b""
            except ConnectionResetError:
                pass
        for sock in held:
            sock.close()
        time.sleep(.06)
        first = send("slow")
        time.sleep(.035)
        reply(send("live"), 200)
        second = send("slow")
        time.sleep(.03)
        queued = send("hit")
        time.sleep(.04)
        reply(send("live"), 503)
        queued.close()
        reply(first, 504)
        reply(second, 504)
        time.sleep(.4)
        assert reply(send("count"), 200) == b"0"
        reply(send("large"), 503)
        for _ in range(12):
            reply(send("live"), 200)
        if not journal.exists():
            reply(send("commit", b"one"), 504)
            time.sleep(.4)
        reply(send("commit", b"one"), 200)
        reply(send("commit", b"two"), 409)
        assert journal.read_bytes() == b"one"
        time.sleep(.65)
        checks(child, port, tls, gated, send, reply)
        assert journal.read_bytes() == b"one"
        blocked = send("slow")
        time.sleep(.03)
        reply(send("stop"), 200)
        reply(blocked, 504)
        assert child.wait(timeout=3) == 0
    finally:
        if child.poll() is None:
            child.kill()
            child.wait()


def checks(child, port, tls, gated, send, reply):
    # The Content-Type validation still runs before dispatch on this listener's read path.
    sock = connect(port, tls)
    sock.sendall(head("POST", "commit", 3, "Content-Type: text/plain\r\nContent-Type: text/plain\r\n") + b"two")
    reply(sock, 400)
    # The gate answers its probe without the pool; without a gate the route does not exist.
    reply(send("probe"), 204 if gated else 404)

    # The server runs on one CPU here, so a worker is often preempted right after it publishes
    # and often publishes before its connection starts to wait. Neither may cost a slot or a wakeup.
    mask = os.sched_getaffinity(child.pid)
    cpu = min(os.sched_getaffinity(0))
    for t in Path(f"/proc/{child.pid}/task").iterdir():
        try:
            os.sched_setaffinity(int(t.name), {cpu})
        except ProcessLookupError:
            pass

    # Reply: the connection waits in read, then the worker's publication wakes it.
    replies, totals, eofs = [], [], []
    for _ in range(30):
        sock = connect(port, tls)
        time.sleep(.005)
        begin = time.perf_counter()
        sock.sendall(head("GET", "live", 0))
        assert read_response(sock) == 200
        replies.append(time.perf_counter() - begin)
        sock.close()
    if not tls:
        # Closed loop, connect to complete reply (includes accept). EOF: reply to the peer's FIN.
        for _ in range(30):
            begin = time.perf_counter()
            sock = connect(port, tls)
            sock.sendall(head("GET", "live", 0))
            assert read_response(sock) == 200
            done = time.perf_counter()
            totals.append(done - begin)
            assert sock.recv(1) == b""
            eofs.append(time.perf_counter() - done)
            sock.close()
    medians = {name: statistics.median(v) for name, v in
               (("reply", replies), ("accept+reply", totals), ("eof", eofs)) if v}
    print("  wakeup medians (us):", {k: round(v * 1e6) for k, v in medians.items()})
    for name in ("reply", "eof"):
        assert medians.get(name, 0) < WAKE, (name, medians[name])

    # Admission at capacity: as many closed-loop clients as request slots.
    statuses, errors, lock = {}, [], threading.Lock()
    end = time.monotonic() + 1.5

    def client():
        while time.monotonic() < end:
            try:
                sock = connect(port, tls)
                sock.sendall(head("GET", "live", 0))
                status = read_response(sock)
                sock.close()
                with lock:
                    statuses[status] = statuses.get(status, 0) + 1
            except (OSError, AssertionError) as error:
                with lock:
                    errors.append(repr(error))

    clients = [threading.Thread(target=client) for _ in range(3)]
    for t in clients:
        t.start()
    for t in clients:
        t.join()
    for t in Path(f"/proc/{child.pid}/task").iterdir():
        try:
            os.sched_setaffinity(int(t.name), mask)
        except ProcessLookupError:
            pass
    print("  at capacity:", statuses, "errors", len(errors))
    assert not errors and list(statuses) == [200], (statuses, errors[:3])

    # Peer write shutdown cancels queued work and gets the FIN at once, not after the handlers.
    before = reply(send("count"), 200)
    a = send("slow")
    time.sleep(.03)
    b = send("slow")
    time.sleep(.03)
    queued = send("hit")
    time.sleep(.02)
    # SSLSocket.shutdown drops TLS, so TLS reads raw records (such as an unread session ticket).
    queued.shutdown(socket.SHUT_WR)
    begin = time.perf_counter()
    try:
        while data := queued.recv(4096):
            assert tls, data
    except ConnectionResetError:
        pass
    assert time.perf_counter() - begin < .1
    queued.close()
    reply(a, 504)
    reply(b, 504)
    time.sleep(.35)
    assert reply(send("count"), 200) == before

    # Deadline: a running handler past the request timeout gets 504 at the deadline, not after it.
    begin = time.perf_counter()
    reply(send("slow"), 504)
    elapsed = time.perf_counter() - begin
    assert .28 <= elapsed < .45, elapsed
    time.sleep(.35)


def idle_drain(tls, gated, journal):
    """Stop on an idle listener exits promptly with a clean drain."""
    child, port = start(tls, journal, gated)
    try:
        sock = connect(port, tls)
        sock.sendall(head("GET", "stop", 0))
        assert read_response(sock) == 200
        sock.close()
        begin = time.perf_counter()
        assert child.wait(timeout=3) == 0
        elapsed = time.perf_counter() - begin
        assert elapsed < .5, elapsed
    finally:
        if child.poll() is None:
            child.kill()
            child.wait()


with tempfile.TemporaryDirectory(dir=out) as directory:
    for tls in (False, True):
        for gated in (False, True):
            journal = Path(directory) / f"{tls}-{gated}"
            for _ in range(2):
                run(tls, gated, journal)
            idle_drain(tls, gated, journal)
            print("TLS" if tls else "TCP", "gate" if gated else "plain",
                  "admission, deadlines, wakeups, replay across restart and drain passed")
