"""Loopback checks on the ordinary epoll reactor with synthetic principals."""
import contextlib
import http.client
import json
import socket
import subprocess
import sys
import time

NORMAL = b"\x88\x02\x03\xe8"
POLICY = b"\x88\x02\x03\xf0"
AWAY = b"\x88\x02\x03\xe9"
READY = b"\x81\x04true"


def message(payload, opcode=129):
    mask = bytes([1, 2, 3, 4])
    return bytes([opcode, 128 + len(payload)]) + mask + bytes(
        b ^ mask[i % 4] for i, b in enumerate(payload)
    )


@contextlib.contextmanager
def server(mode="--duplex"):
    with subprocess.Popen([sys.argv[1], mode], stdin=subprocess.PIPE,
                          stderr=subprocess.PIPE) as process:
        try:
            port = int(process.stderr.readline().removeprefix(b"port="))
            yield port, process
            if process.poll() is None:
                process.stdin.close()
            assert process.wait(timeout=3) == 0
        finally:
            if process.poll() is None:
                process.kill()


@contextlib.contextmanager
def peer(port, case="normal", buffered=b"", expected=101, slow=False):
    host = f"127.0.0.1:{port}"
    path = "/other" if case == "route" else "/example"
    if case in ("blocked", "limited", "recover"):
        path = f"/example/{case}/"
    if case == "slash":
        path = "/example/room/"
    origin = "https://example.invalid" if case == "origin" else f"http://{host}"
    head = [
        f"GET {path} HTTP/1.1",
        f"Host: {host}",
        "Upgrade: websocket",
        "Connection: keep-alive, Upgrade",
        "Sec-WebSocket-Key: dGhlIHNhbXBsZSBub25jZQ==",
        "Sec-WebSocket-Version: " + ("12" if case == "version" else "13"),
    ]
    if case == "legacy":
        head[0] = f"GET {path} HTTP/1.0"
    if case != "missing":
        head.append(f"Origin: {origin}")
    if case == "duplicate":
        head.append(f"Origin: {origin}")
    request = ("\r\n".join(head) + "\r\n\r\n").encode()
    with socket.socket() as sock:
        if slow:
            sock.setsockopt(socket.SOL_SOCKET, socket.SO_RCVBUF, 2048)
        sock.settimeout(4)
        sock.connect(("127.0.0.1", port))
        sock.sendall(request + buffered)
        with sock.makefile("rb") as stream:
            status = stream.readline().split()[1]
            assert int(status) == expected, (case, status)
            headers = []
            while True:
                line = stream.readline()
                assert line, case
                if line == b"\r\n":
                    break
                headers.append(line)
            if expected == 101:
                assert b"Sec-WebSocket-Accept: s3pPLMBiTxaQ9kYGzzhZRbK+xOo=\r\n" in headers
            yield sock, stream


def stats(port):
    client = http.client.HTTPConnection("127.0.0.1", port, timeout=2)
    try:
        client.request("GET", "/stats")
        return json.load(client.getresponse())
    finally:
        client.close()


def check(case):
    with server() as (port, _):
        denied = {"deny": b"false", "explain": b"null", "bad_code": b"[]",
                  "bad_json": b"{}", "large": b'"large"'}
        status = {"route": 404, "origin": 403, "missing": 403, "duplicate": 403,
                  "version": 426, "legacy": 400}.get(case, 101)
        data = message(denied.get(case, b"true")) + message(b'{"n":2}')
        if case == "fragment":
            data = message(b"tr", 1) + message(b"ue", 128) + message(b'{"n":2}')
        buffered = data if case == "buffered" else b""
        with peer(port, case, buffered, status) as (sock, stream):
            if status == 101:
                if not buffered:
                    sock.sendall(data)
                if case == "explain":
                    assert stream.read() == b"\x81\x05false\x88\x02\x10\x04"
                elif case in denied:
                    assert stream.read() == POLICY
                else:
                    assert stream.read() == READY + b'\x81\x07{"n":2}' + NORMAL
        assert stats(port) == ([1, 1, 0, 0] if status == 101 and case not in denied else [0]*4)


def pipelined_refusal():
    # More than a reactor read buffer. The extra commands must be discarded
    # without a reset truncating the public refusal or its close code.
    with server() as (port, _), peer(port) as (sock, stream):
        sock.sendall(message(b"null") + message(b'"change"') * 1024)
        assert stream.read() == b"\x81\x05false\x88\x02\x10\x04"
        assert stats(port) == [0, 0, 0, 0]
        # Even before the rejected peer returns EOF, both permits are free.
        with peer(port) as (a, one), peer(port) as (b, two):
            for connection, reader in [(a, one), (b, two)]:
                connection.sendall(message(b"true"))
                assert reader.read(6) == READY
            assert stats(port) == [2, 0, 0, 2]


def principals():
    with server() as (port, process), peer(port) as (a, one), peer(port) as (b, two):
        a.sendall(message(b"true") + message(b'"who"') + message(b'"change"'))
        b.sendall(message(b'"second"') + message(b'"who"'))
        assert one.read(15) == READY + b"\x81\x011" + READY
        assert two.read(9) == READY + b"\x81\x012"
        with peer(port, expected=503):
            pass
        assert stats(port) == [2, 3, 1, 2]
        b.sendall(message(b'"change"'))
        assert two.read() == POLICY
        assert stats(port) == [2, 4, 1, 1]
        with peer(port, buffered=message(b"true")) as (c, three):
            assert three.read(6) == READY
            c.sendall(message(b'"oversize"'))
            assert three.read() == POLICY
        a.sendall(message(b"true"))
        assert one.read() == POLICY
        assert stats(port) == [3, 5, 1, 0]
        with peer(port, buffered=message(b"true")) as (_, last):
            assert last.read(6) == READY
            process.stdin.close()
            assert last.read() == AWAY


def slow_reader(stop):
    with server() as (port, process), peer(port, slow=True) as (sock, stream):
        sock.sendall(message(b"true"))
        assert stream.read(6) == READY
        sock.sendall(message(b'"big"') * 1024)
        start = time.monotonic()
        while True:
            _, count, _, live = stats(port)
            assert count < 1024, "unbounded dispatch"
            if count and stop:
                process.stdin.close()
                assert process.wait(timeout=2) == 0
                break
            if not live:
                assert count > 0
                break
            assert time.monotonic() - start < 3
            # A little progress must never restart a partially written batch.
            assert stream.read(64)
            time.sleep(0.04)


BUSY = b"\x88\x02\x03\xf3"
WAIT = message(b'"wait"')


def control(port, path="/worker"):
    client = http.client.HTTPConnection("127.0.0.1", port, timeout=1)
    try:
        client.request("GET", path)
        response = client.getresponse()
        if path == "/release":
            assert response.status == 204
            return
        return json.load(response)
    finally:
        client.close()


def until(port, expected):
    deadline = time.monotonic() + 1
    while True:
        observed = control(port)
        if observed == expected:
            return
        assert time.monotonic() < deadline, (observed, expected)


def workers():
    with server("--duplex-workers") as (port, _):
        for text, close in [(b'"silent"', b"\x88\x02\x11\x33"), (b'"invalid"', POLICY)]:
            with peer(port, buffered=message(text)) as (_, stream):
                assert stream.read() == close
    with server("--duplex-workers") as (port, _), peer(port) as (a, one):
        a.sendall(WAIT + message(b'"who"'))
        until(port, [1, 1, 1])
        with peer(port) as (b, two):
            # While the first worker is stalled in admission, another peer
            # authenticates and receives two ordered replies.
            b.sendall(message(b'"second"') + message(b'"who"') + WAIT)
            assert two.read(9) == READY + b"\x81\x012"
            until(port, [2, 2, 2])
            with peer(port, buffered=message(b"true")):
                until(port, [3, 2, 3])
                with peer(port, buffered=message(b"true")) as (_, rejected):
                    assert rejected.read() == BUSY
            # Disconnect the queued peer before either worker is released.
            until(port, [3, 2, 2])
            assert stats(port) == [1, 2, 0, 1]
            control(port, "/release")
            control(port, "/release")
            assert one.read(9) == READY + b"\x81\x013"
            assert two.read(6) == READY
            until(port, [0, 0, 2])
            assert stats(port) == [2, 3, 0, 2]


def late_result():
    with server("--duplex-workers") as (port, _):
        with peer(port, buffered=WAIT):
            until(port, [1, 1, 1])
        until(port, [1, 1, 0])
        with peer(port, buffered=message(b"true")) as (sock, stream):
            assert stream.read(6) == READY
            control(port, "/release")
            until(port, [0, 0, 1])
            sock.sendall(message(b'"who"'))
            assert stream.read(3) == b"\x81\x011"
            assert stats(port) == [2, 1, 0, 1]


def stalled_worker(shutdown):
    with server("--duplex-workers") as (port, process), peer(port, buffered=WAIT) as (_, stream):
        until(port, [1, 1, 1])
        if shutdown:
            process.stdin.close()
            assert stream.read() == AWAY
        else:
            assert stream.read() == BUSY
            until(port, [1, 1, 0])
            control(port, "/release")
            until(port, [0, 0, 0])
            assert stats(port) == [1, 0, 0, 0]


def notices():
    with server("--duplex-workers") as (port, _):
        def signal(target, value):
            return control(port, f"/signal/{target}/{value}")

        with peer(port, buffered=message(b"true")) as (a, one):
            assert one.read(6) == READY
            with peer(port, buffered=message(b'"second"')) as (b, two):
                assert two.read(6) == READY
                a.sendall(WAIT + message(b'"who"'))
                until(port, [1, 1, 2])
                assert signal(0, "oversize") == 3
                assert signal(0, 1) == signal(0, "max") == 1
                assert signal(1, 3) == 1
                assert two.read(7) == b"\x81\x05[2,3]"
                control(port, "/release")
                assert one.read(23) == READY + b"\x81\x05[1,1]\x81\x011\x81\x05[1,2]"
                assert signal(1, "stop") == 1
                assert two.read() == b"\x88\x02\x11\x33"
                assert signal(1, 1) == 2
            with peer(port, buffered=message(b'"second"')) as (c, three):
                assert three.read(6) == READY
                assert signal(1, 1) == 2
                assert signal(2, 4) == 1
                assert three.read(7) == b"\x81\x05[2,4]"
                c.sendall(WAIT)
                until(port, [1, 1, 2])
                for _ in range(16):
                    assert signal(2, 1) == 1
                assert signal(2, 1) == 4
                control(port, "/release")
                assert three.read() == READY + BUSY
                assert signal(2, 1) == 2
            assert signal(0, 5) == 1
            assert one.read(7) == b"\x81\x05[1,5]"


def rejected_messages():
    with server("--duplex-workers") as (port, _):
        for bad in (message(b"{"), message(b"true", 130)):
            with peer(port, case="recover", buffered=bad) as (_, first):
                assert first.read() == POLICY
            with peer(port, buffered=message(b"true") + bad) as (_, strict):
                assert strict.read() == READY + POLICY
        frames = (message(b"true") + message(b"{", 1) + message(b"", 128)
                  + message(b"true", 130) + message(b'"who"') + message(b"\xff"))
        with peer(port, case="recover", buffered=frames) as (_, stream):
            assert stream.read() == READY + b"\x81\x05[1,1]\x81\x05[1,2]\x81\x011\x88\x02\x03\xef"
        assert stats(port)[:3] == [3, 1, 0]


def before_first():
    with server("--duplex-workers") as (port, _):
        for data in (b"", message(b"true") + message(b'"change"')):
            with peer(port, case="limited", buffered=data) as (_, denied):
                assert denied.read() == b"\x81\x05false\x88\x02\x11\x4d"
                assert stats(port) == [0, 0, 0, 0]
        with peer(port, case="blocked", buffered=message(b"true")) as (_, slow):
            until(port, [1, 1, 1])
            assert stats(port) == [0, 0, 0, 0]
            with peer(port, buffered=message(b'"second"')) as (_, fast):
                assert fast.read(6) == READY
                assert stats(port) == [1, 0, 0, 1]
                control(port, "/release")
                assert slow.read(6) == READY
                assert stats(port) == [2, 0, 0, 2]


if __name__ == "__main__":
    if not __debug__:
        raise RuntimeError("assertions required")
    for scenario in ["normal", "buffered", "deny", "origin", "missing", "duplicate", "route",
                     "explain", "bad_code", "bad_json", "large", "version", "legacy", "fragment", "slash"]:
        check(scenario)
        print(scenario, "passed")
    pipelined_refusal()
    print("pipelined refusal and permit release passed")
    principals()
    print("two principals, admission, capacity, close and dispatch counts passed")
    slow_reader(False)
    slow_reader(True)
    print("slow-reader timeout and shutdown passed")
    workers()
    print("worker isolation, ordering, saturation and queued cancellation passed")
    late_result()
    print("late completion isolation passed")
    stalled_worker(False)
    stalled_worker(True)
    print("worker deadline and shutdown passed")
    notices()
    print("targeted notifications, ordering, overflow and stale handles passed")
    rejected_messages()
    print("bounded binary and invalid JSON handling after admission passed")
    before_first()
    print("pre-admission checks, immediate refusal and worker isolation passed")
