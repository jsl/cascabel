"""After a reply that ends the connection the server must read on before it closes (RFC 9112 section 9.6).

  close_after_reply.py SERVER_CHECK      every entry point, on ports that the system chooses
  close_after_reply.py --tls PORT CA     a running hello_tls (tls/scripts/test-hello-tls.sh)

"First copy lost": for 100 ms the client's own socket asks for a TTL of 255 (IP_MINTTL), so its kernel
drops what arrives, as a network that loses packets does. TCP then sends the reply again, if the
server's kernel still holds it. Linux only; no privileges needed.
"""
import concurrent.futures
import contextlib
import http.client
import os
import select
import socket
import ssl
import subprocess
import sys
import time

IP_MINTTL = 21
LARGE = 1_200_000
UPLOAD = b"a" * 3_000_000
QUIET, IN_ALL = 2.0, 10.0  # server/src/closing.rs
SLACK = 4.0  # for a busy machine
POST = b"POST /notes HTTP/1.1\r\nHost: localhost\r\n"
CHUNKED = POST + b"Transfer-Encoding: chunked\r\n\r\n"
SIZED = POST + b"Content-Length: 3000000\r\n\r\n"
REFUSALS = [  # name, status, first bytes, bytes 20 ms later
    ("501, last chunk after the head", b"501", CHUNKED, b"0\r\n\r\n"),
    ("501, 3 MB after the head", b"501", CHUNKED, b"2dc6c0\r\n" + UPLOAD + b"\r\n0\r\n\r\n"),
    ("413, 3 MB after the head", b"413", SIZED, UPLOAD),
    ("413, 40 kB with the head", b"413", SIZED + UPLOAD[:40000], b""),
    ("400 request line, more follows", b"400", b"GARBAGE\r\n\r\n", b"more"),
    ("400 two Content-Type, body follows", b"400",
     POST + b"Content-Type: a/b\r\nContent-Type: a/c\r\nContent-Length: 5\r\n\r\n", b"hello"),
    ("505, body follows", b"505", POST.replace(b"/1.1", b"/2.0") + b"Content-Length: 5\r\n\r\n", b"hello"),
    ("431, 80 kB of head", b"431", b"GET / HTTP/1.1\r\nHost: localhost\r\nX: " + b"a" * 80000, b"a" * 1000),
]
failed = []


def check(name, good, detail=""):
    print(("ok   " if good else "FAIL ") + name + ("" if good else f": {detail}"), flush=True)
    if not good:
        failed.append(name)


def plain(port):
    conn = socket.create_connection(("127.0.0.1", port), timeout=15)
    conn.setsockopt(socket.IPPROTO_TCP, socket.TCP_NODELAY, 1)
    return conn


def read_all(conn):
    parts = []
    try:
        while part := conn.recv(65536):
            parts.append(part)
        return b"".join(parts), "end of stream"
    except OSError as error:
        return b"".join(parts), type(error).__name__


def lossy(connect, first, later):
    """Sends all the time and reads all the time, but loses what arrives in the first 100 ms."""
    with connect() as conn:
        conn.setsockopt(socket.IPPROTO_IP, IP_MINTTL, 255)
        start = time.monotonic()
        conn.sendall(first)
        time.sleep(0.02)
        left = memoryview(later)
        conn.setblocking(False)
        while time.monotonic() < start + 0.1 and left:
            try:
                left = left[conn.send(left):]
            except (BlockingIOError, ssl.SSLWantWriteError):
                time.sleep(0.005)
            except OSError:
                break
        time.sleep(max(0, start + 0.1 - time.monotonic()))
        conn.setsockopt(socket.IPPROTO_IP, IP_MINTTL, 0)
        conn.settimeout(15)
        with contextlib.suppress(OSError):
            conn.sendall(left)
        return read_all(conn)


def library(make, status, chunked):
    """Python's http.client sends the whole body before it looks for a reply."""
    client = make()
    try:
        if chunked:
            client.request("POST", "/notes", iter([UPLOAD]), {"Transfer-Encoding": "chunked"}, encode_chunked=True)
        else:
            client.request("POST", "/notes", UPLOAD)
        reply = client.getresponse()
        reply.read()
        return reply.status == status, f"status {reply.status}"
    except (OSError, http.client.HTTPException) as error:
        return False, type(error).__name__
    finally:
        client.close()


def replies(kind, connect, make, large, path, runs=3):
    """The reply arrives whole, whatever the client still sends."""
    request = b"GET " + path + b" HTTP/1.1\r\nHost: localhost\r\n\r\n"
    results = []
    for _ in range(runs):
        with connect() as conn:
            conn.sendall(request + (CHUNKED * 200)[:4000])
            time.sleep(0.05)
            conn.sendall((CHUNKED * 200)[4000:8000])
            time.sleep(0.05)
            got, end = read_all(conn)
            results.append((len(got.partition(b"\r\n\r\n")[2]), end))
    check(f"{kind}: large reply whole with 8 kB more behind the request", results == [(large, "end of stream")] * runs, results)
    for status, chunked in ((413, False), (501, True)):
        results = [library(make, status, chunked) for _ in range(runs)]
        check(f"{kind}: http.client gets the {status} for a 3 MB upload", all(r[0] for r in results), results)
    for name, status, first, later in REFUSALS:
        results = [lossy(connect, first, later) for _ in range(runs)]
        good = all(got.startswith(b"HTTP/1.1 " + status) and end == "end of stream" for got, end in results)
        check(f"{kind}: {name}, first copy lost", good, [(got[:12], end) for got, end in results])


def endless(kind, connect, pause):
    """A client that sends for ever, also with long pauses, is closed at the limit in all."""
    with connect() as conn:
        conn.sendall(CHUNKED)
        reply = conn.recv(12)
        start = time.monotonic()
        with contextlib.suppress(OSError):
            while time.monotonic() < start + 30:
                conn.sendall(b"a" * 1000)
                time.sleep(pause)
        took = time.monotonic() - start
    good = reply == b"HTTP/1.1 501" and IN_ALL - 0.5 <= took <= IN_ALL + SLACK
    check(f"{kind}: a client that sends every {pause} s for ever is closed after {IN_ALL:.0f} s", good, f"{reply} {took:.2f} s")


@contextlib.contextmanager
def server(kind):
    with subprocess.Popen([sys.argv[1], "--closing", kind], stdin=subprocess.PIPE, stdout=subprocess.PIPE,
                          stderr=subprocess.DEVNULL, bufsize=0) as proc:
        try:
            port, key = proc.stdout.readline().split()
            yield proc, int(port), key
        finally:
            proc.kill()


def sockets(proc):
    count = 0
    for fd in os.listdir(f"/proc/{proc.pid}/fd"):
        with contextlib.suppress(OSError):
            count += os.readlink(f"/proc/{proc.pid}/fd/{fd}").startswith("socket:")
    return count


def quiet(kind):
    """A client that reads its reply and then neither sends nor closes."""
    with server(kind) as (proc, port, _), plain(port) as conn:
        conn.sendall(b"GET /notes HTTP/1.1\r\nHost: localhost\r\n\r\n")
        got, end = read_all(conn)
        start = time.monotonic()
        while sockets(proc) > 1 and time.monotonic() < start + 30:
            time.sleep(0.02)
        took = time.monotonic() - start
        good = got.startswith(b"HTTP/1.1 200") and end == "end of stream" and QUIET - 0.3 <= took <= QUIET + SLACK
        check(f"{kind}: a client that stays silent is closed after {QUIET:.0f} s", good, f"{end} {took:.2f} s")


def discarded(kind):
    """A request behind one whose reply ends the connection is not executed."""
    with server(kind) as (_, port, _key):
        one = POST + b"Content-Length: 0\r\n\r\n"
        with plain(port) as conn:
            conn.sendall(one)
            first, _ = read_all(conn)
            sent = "sent"
            try:
                conn.sendall(one)
                time.sleep(0.1)
                conn.sendall(one)
            except OSError as error:
                sent = type(error).__name__
        with plain(port) as conn:
            conn.sendall(one + one)
            both, end = read_all(conn)
        with plain(port) as conn:
            conn.sendall(b"GET /notes HTTP/1.1\r\nHost: localhost\r\n\r\n")
            count = read_all(conn)[0].rpartition(b"\r\n")[2]
        good = first.startswith(b"HTTP/1.1 204") and both.count(b"HTTP/1.1") == 1 and count == b"2"
        check(f"{kind}: later requests are read, discarded and not executed", good and (sent, end) == ("sent", "end of stream"),
              f"{sent}, {end}, {both.count(b'HTTP/1.1')} replies, {count} executed")


# Milliseconds from the stop until the entry point returned, by the server's own clock. Each window
# excludes the limits that do not apply: grace 300 (server/check/closing.rs), a client that still
# sends 1000, a silent one 100 (server/src/closing.rs).
STOPS = [  # entry point, whether the client sends, at least, at most
    ("reactor", True, 900, 1250),
    ("reactor", False, 50, 500),
    ("pool", True, 900, 1250),
    ("pool", False, 50, 500),
    ("report", True, 250, 600),
    ("report", False, 50, 250),
]


def stop_once(kind, sends):
    with server(kind) as (proc, port, _), plain(port) as conn:
        conn.sendall(CHUNKED)
        reply = conn.recv(12)
        try:
            for _ in range(5):
                conn.sendall(b"a")
                time.sleep(0.05)
        except OSError as problem:
            return False, 0, type(problem).__name__
        proc.stdin.write(b"stop\n")
        until = time.monotonic() + 15
        with contextlib.suppress(OSError):
            while sends and time.monotonic() < until:
                conn.sendall(b"a")
                time.sleep(0.02)
        if not select.select([proc.stdout], [], [], 15)[0]:
            return False, 0, "did not stop"
        line = proc.stdout.readline().decode().strip()
    good = reply == b"HTTP/1.1 501" and " drained=true" in line and (kind != "report" or line.endswith(" held=1 unfinished=0"))
    return good, int(line.partition("ms=")[2].partition(" ")[0] or 0), line


def stop(kind, sends, least, most):
    """Told to stop while it reads on. A busy machine can delay a stop, and a wrong limit is wrong every
    time: so one of up to five runs must be inside the window. Every run must count the request as finished."""
    results = []
    while len(results) < 5:
        results.append(stop_once(kind, sends))
        if not results[-1][0] or least <= results[-1][1] <= most:
            break
    good, took, _ = results[-1]
    client = "sending" if sends else "silent"
    check(f"{kind}: stop with a {client} client that has its reply takes {least} to {most} ms",
          good and least <= took <= most, results)


STREAMS = [  # entry point, name, WebSocket, line that ends the stream (None: refused at once), last bytes
    ("reactor", "WebSocket close 1001 at the stop", True, b"stop\n", b"\x88\x02\x03\xe9"),
    ("reactor", "event stream that the hub ends", False, b"end\n", b"event: hb\ndata: 1\n\n"),
    ("reactor", "refused event stream", False, None, b"event: stale\ndata: 1\n\n"),
    ("serve_with", "event stream that the hub ends", False, b"end\n", b"event: hb\ndata: 1\n\n"),
    ("serve_with", "refused event stream", False, None, b"event: stale\ndata: 1\n\n"),
    ("serve_with", "WebSocket that the hub ends", True, b"end\n", b"\x88\x02\x03\xe8"),
    ("serve_with", "refused WebSocket", True, None, b"\x88\x02\x03\xf0"),
]


def stream(kind, name, websocket, command, last, runs=3):
    """The last bytes of an event stream reach a client that goes on sending, first copy lost."""
    upgrade = (b"Upgrade: websocket\r\nConnection: Upgrade\r\nSec-WebSocket-Version: 13\r\n"
               b"Sec-WebSocket-Key: MTIzNDU2Nzg5MDEyMzQ1Ng==\r\n") if websocket else b""
    results = []
    for _ in range(runs):
        with server(kind) as (proc, port, key), plain(port) as conn:
            request = (b"GET /_cascabel/events?ch=" + (key if command else b"closing.0") + b" HTTP/1.1\r\nHost: 127.0.0.1:"
                       + str(port).encode() + b"\r\n" + upgrade + b"\r\n")
            if command:
                conn.sendall(request)
                time.sleep(0.1)
                begun = conn.recv(65536).startswith(b"HTTP/1.1 " + (b"101" if websocket else b"200"))
            conn.setsockopt(socket.IPPROTO_IP, IP_MINTTL, 255)
            if command:
                proc.stdin.write(command)
            else:
                conn.sendall(request)
                begun = True
            with contextlib.suppress(OSError):
                for _ in range(10):
                    time.sleep(0.01)
                    conn.sendall(b"\x89\x81\0\0\0\0x")  # a ping; an event stream has no use for any input
            conn.setsockopt(socket.IPPROTO_IP, IP_MINTTL, 0)
            got, end = read_all(conn)
            results.append((begun, got.endswith(last), end))
    check(f"{kind}: {name}, first copy lost", results == [(True, True, "end of stream")] * runs, results)


def entry_point(kind):
    with server(kind) as (_, port, _key):
        replies(kind, lambda: plain(port), lambda: http.client.HTTPConnection("127.0.0.1", port, timeout=15), LARGE, b"/large")
        endless(kind, lambda: plain(port), 0.02)
        endless(kind, lambda: plain(port), 1.2)
    quiet(kind)
    discarded(kind)


def tls(port, ca):
    context = ssl.create_default_context(cafile=ca)

    def connect():
        # Without close_notify the end of the stream is an error for this client.
        conn = context.wrap_socket(plain(port), server_hostname="localhost", suppress_ragged_eofs=False)
        time.sleep(0.05)  # the session tickets arrive before anything is lost
        return conn

    def make():
        return http.client.HTTPSConnection("localhost", port, timeout=15, context=context)

    with connect() as conn:
        conn.sendall(b"GET / HTTP/1.1\r\nHost: localhost\r\n\r\n")
        got, end = read_all(conn)
    check("tls: close_notify ends the reply", got.startswith(b"HTTP/1.1 200") and end == "end of stream", f"{got[:12]} {end}")
    replies("tls", connect, make, 4 * 1024 * 1024 + 7, b"/big")
    endless("tls", connect, 0.02)
    endless("tls", connect, 1.2)


if sys.argv[1] == "--tls":
    tls(int(sys.argv[2]), sys.argv[3])
else:
    with concurrent.futures.ThreadPoolExecutor() as pool:
        jobs = [pool.submit(entry_point, kind) for kind in ("reactor", "serve_with", "pool", "report")]
        jobs += [pool.submit(stream, *case) for case in STREAMS]
        for job in jobs:
            job.result()
        # Alone, for their times. serve_with has no stop.
        for job in [pool.submit(stop, *case) for case in STOPS]:
            job.result()
if failed:
    print(f"close after reply: {len(failed)} FAILED")
    sys.exit(1)
print("close after reply: all passed")
