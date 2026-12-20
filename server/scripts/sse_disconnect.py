#!/usr/bin/env python3
"""Standalone loopback regression tests for SSE reactor disconnect, half-close,
immediate slot reuse at cap=1, ordinary streaming, and clean termination against
the unmodified `server_check --serve` binary.

(Backpressure + write_timeout + Hub::stats() + serve_until shutdown are covered
by the companion standalone binary `server/tests/sse_reactor.rs`.)

Usage:
    python3 -B server/scripts/sse_disconnect.py /path/to/server_check [BASE_PORT] [END_PORT]

Binds loopback ports exclusively within [BASE_PORT, END_PORT] (default 39240..39249).
"""
import contextlib
import json
import os
import signal
import socket
import subprocess
import sys
import time

CLK_TCK = os.sysconf("SC_CLK_TCK")
CHANNEL_KEY = "laps.975604f5868c7ef3"
SAVE_LAP_SIG = "7144cc62abb20877"


def proc_cpu_sec(pid: int) -> float:
    with open(f"/proc/{pid}/stat", "r", encoding="utf-8") as f:
        text = f.read()
    rest = text.rsplit(")", 1)[1].split()
    return (int(rest[11]) + int(rest[12])) / CLK_TCK


def thread_count(pid: int) -> int:
    return len(os.listdir(f"/proc/{pid}/task"))


def wait_ready(port: int, proc: subprocess.Popen, timeout: float = 5.0) -> str:
    deadline = time.monotonic() + timeout
    while time.monotonic() < deadline:
        if proc.poll() is not None:
            raise RuntimeError(f"server on 127.0.0.1:{port} exited early ({proc.returncode})")
        try:
            with socket.create_connection(("127.0.0.1", port), timeout=0.3) as s:
                s.sendall(
                    f"GET / HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\n\r\n".encode()
                )
                data = b""
                while True:
                    chunk = s.recv(4096)
                    if not chunk:
                        break
                    data += chunk
                if data.startswith(b"HTTP/1.1 200"):
                    body = data.split(b"\r\n\r\n", 1)[1].decode("utf-8")
                    # "cursor EPOCH.SEQ laps N"
                    cursor = body.split("cursor ", 1)[1].split(" ", 1)[0]
                    return cursor.split(".", 1)[0]
        except OSError:
            time.sleep(0.05)
    raise RuntimeError(f"server on 127.0.0.1:{port} did not become ready")


class PortPool:
    def __init__(self, start: int, end: int):
        self.ports = list(range(start, end + 1))
        self.cursor = 0

    def next_free(self) -> int:
        n = len(self.ports)
        for _ in range(n):
            port = self.ports[self.cursor % n]
            self.cursor += 1
            s = socket.socket(socket.AF_INET, socket.SOCK_STREAM)
            # Probe the way server_check binds (SO_REUSEADDR). The server closes every
            # plain HTTP reply first, so each run leaves TIME-WAIT sockets on its port;
            # a probe without SO_REUSEADDR rejects them for ~60 s and a rerun fails.
            s.setsockopt(socket.SOL_SOCKET, socket.SO_REUSEADDR, 1)
            try:
                s.bind(("127.0.0.1", port))
                return port
            except OSError:
                continue
            finally:
                s.close()
        raise RuntimeError(f"no free loopback port in {self.ports[0]}..{self.ports[-1]}")


@contextlib.contextmanager
def run_server(bin_path: str, pool: PortPool, heartbeat_ms: int, max_subs: int):
    last_err = None
    for _ in range(len(pool.ports)):
        port = pool.next_free()
        proc = subprocess.Popen(
            [bin_path, "--serve", str(port), str(heartbeat_ms), str(max_subs)],
            stdout=subprocess.DEVNULL,
            stderr=subprocess.DEVNULL,
        )
        try:
            epoch = wait_ready(port, proc)
        except RuntimeError as exc:
            if proc.poll() is None:
                proc.terminate()
                proc.wait(timeout=3)
            if proc.returncode == 2:
                last_err = exc
                continue
            raise
        try:
            yield port, proc, epoch
        finally:
            if proc.poll() is None:
                proc.terminate()
                try:
                    proc.wait(timeout=3)
                except subprocess.TimeoutExpired:
                    proc.kill()
                    proc.wait(timeout=3)
        return
    raise RuntimeError(f"could not bind any port in pool: {last_err}")


def http_get(port: int, path: str, timeout: float = 2.0):
    with socket.create_connection(("127.0.0.1", port), timeout=timeout) as s:
        s.sendall(
            f"GET {path} HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\n\r\n".encode()
        )
        data = b""
        while True:
            chunk = s.recv(4096)
            if not chunk:
                break
            data += chunk
    head, body = data.split(b"\r\n\r\n", 1)
    code = int(head.split(b"\r\n", 1)[0].split()[1])
    return code, head, body


def save_lap(port: int, elapsed_ms: int, timeout: float = 2.0) -> int:
    payload = json.dumps({"elapsed_ms": elapsed_ms}).encode()
    req = (
        f"POST /_cascabel/rpc/save_lap HTTP/1.1\r\n"
        f"Host: 127.0.0.1:{port}\r\n"
        f"Content-Type: application/json\r\n"
        f"X-Cascabel-Sig: {SAVE_LAP_SIG}\r\n"
        f"Content-Length: {len(payload)}\r\n"
        f"\r\n"
    ).encode() + payload
    with socket.create_connection(("127.0.0.1", port), timeout=timeout) as s:
        s.sendall(req)
        data = b""
        while True:
            chunk = s.recv(4096)
            if not chunk:
                break
            data += chunk
    head, body = data.split(b"\r\n\r\n", 1)
    code = int(head.split(b"\r\n", 1)[0].split()[1])
    assert code == 200, f"save_lap failed: {code} {body!r}"
    return json.loads(body.decode())["ok"]["count"]


def open_sse(
    port: int,
    *,
    ch: str = CHANNEL_KEY,
    since: str = None,
    last_event_id: str = None,
    half_close_on_send: bool = False,
    rcvbuf: int = None,
    timeout: float = 2.0,
):
    s = socket.socket(socket.AF_INET, socket.SOCK_STREAM)
    if rcvbuf is not None:
        s.setsockopt(socket.SOL_SOCKET, socket.SO_RCVBUF, rcvbuf)
    s.settimeout(timeout)
    s.connect(("127.0.0.1", port))
    path = f"/_cascabel/events?ch={ch}"
    if since is not None:
        path += f"&since={since}"
    lines = [
        f"GET {path} HTTP/1.1",
        f"Host: 127.0.0.1:{port}",
    ]
    if last_event_id is not None:
        lines.append(f"Last-Event-ID: {last_event_id}")
    req = ("\r\n".join(lines) + "\r\n\r\n").encode()
    s.sendall(req)
    if half_close_on_send:
        s.shutdown(socket.SHUT_WR)
    buf = b""
    while b"\r\n\r\n" not in buf:
        chunk = s.recv(4096)
        if not chunk:
            break
        buf += chunk
    assert b"\r\n\r\n" in buf, f"incomplete HTTP head: {buf!r}"
    head, rest = buf.split(b"\r\n\r\n", 1)
    code = int(head.split(b"\r\n", 1)[0].split()[1])
    return s, code, head, rest


def read_until(sock: socket.socket, buf: bytes, needle: bytes, timeout: float = 3.0) -> bytes:
    deadline = time.monotonic() + timeout
    while needle not in buf:
        rem = deadline - time.monotonic()
        if rem <= 0:
            raise AssertionError(f"timed out waiting for {needle!r}; got {buf!r}")
        sock.settimeout(rem)
        chunk = sock.recv(4096)
        if not chunk:
            raise AssertionError(f"unexpected EOF waiting for {needle!r}; got {buf!r}")
        buf += chunk
    return buf


def parse_sse_events(raw: bytes):
    """WHATWG-compliant SSE parser: ignores ':' comment lines and empty-data blocks."""
    events = []
    text = raw.decode("utf-8")
    for block in text.split("\n\n"):
        if not block:
            continue
        ev_id = None
        ev_name = "message"
        data = []
        retry = None
        for line in block.split("\n"):
            if not line or line.startswith(":"):
                continue
            if ":" in line:
                k, v = line.split(":", 1)
                if v.startswith(" "):
                    v = v[1:]
            else:
                k, v = line, ""
            if k == "id":
                ev_id = v
            elif k == "event":
                ev_name = v
            elif k == "data":
                data.append(v)
            elif k == "retry":
                retry = v
        if retry is not None or data:
            events.append({"id": ev_id, "event": ev_name, "data": "\n".join(data), "retry": retry})
    return events


def test_idle_cpu_after_disconnect(bin_path: str, pool: PortPool):
    with run_server(bin_path, pool, heartbeat_ms=15000, max_subs=1) as (port, proc, epoch):
        s1, code, head, buf = open_sse(port)
        assert code == 200, code
        assert b"Content-Type: text/event-stream" in head
        assert b"content-length" not in head.lower()
        buf = read_until(s1, buf, f"id: {epoch}.0\nevent: resync\ndata: 1\n\n".encode())

        # Baseline idle CPU while open
        c0 = proc_cpu_sec(proc.pid)
        time.sleep(0.5)
        open_cpu = proc_cpu_sec(proc.pid) - c0
        assert open_cpu < 0.10, f"open idle CPU too high: {open_cpu:.3f}s"

        # Clean client disconnect
        s1.close()
        time.sleep(0.05)

        # Measure CPU over 2.0s after disconnect (must not spin core!)
        c1 = proc_cpu_sec(proc.pid)
        t1 = time.monotonic()
        time.sleep(2.0)
        disc_cpu = proc_cpu_sec(proc.pid) - c1
        wall = time.monotonic() - t1
        threads = thread_count(proc.pid)
        assert disc_cpu < 0.15, (
            f"disconnected SSE client pinned CPU: {disc_cpu:.3f}s in {wall:.3f}s"
        )
        assert threads == 1, f"expected single-threaded reactor, got {threads} threads"
        print(
            f"PASS idle_cpu_after_disconnect: open={open_cpu:.3f}s/0.5s "
            f"after_close={disc_cpu:.3f}s/{wall:.2f}s threads={threads}"
        )


def test_immediate_slot_reuse_cap1(bin_path: str, pool: PortPool):
    with run_server(bin_path, pool, heartbeat_ms=15000, max_subs=1) as (port, proc, epoch):
        timings = {}
        modes = [
            ("close_resync", None, "close"),
            ("close_since_head", f"{epoch}.0", "close"),
            ("shutdown_rdwr", None, "rdwr"),
            ("unread_then_close", None, "unread_close"),
        ]
        for label, since, action in modes:
            s1, code, _, buf = open_sse(port, since=since)
            assert code == 200, (label, code)
            expected = (
                b"retry: 2000\n\n"
                if since is not None
                else f"id: {epoch}.0\nevent: resync\ndata: 1\n\n".encode()
            )
            read_until(s1, buf, expected)

            # While held, a 2nd subscriber must get 503
            s_cap, code_cap, _, _ = open_sse(port)
            s_cap.close()
            assert code_cap == 503, f"{label}: expected 503 at cap=1, got {code_cap}"

            # Disconnect Client 1
            if action == "unread_close":
                s1.sendall(b"UNEXPECTED\r\n")
                time.sleep(0.02)
            t0 = time.monotonic()
            if action == "rdwr":
                s1.shutdown(socket.SHUT_RDWR)
            else:
                s1.close()

            # Poll for immediate slot reuse (heartbeat is 15000ms)
            reused_ms = None
            while time.monotonic() - t0 < 2.0:
                s2, code2, _, buf2 = open_sse(port)
                if code2 == 200:
                    reused_ms = (time.monotonic() - t0) * 1000.0
                    read_until(s2, buf2, b"retry: 2000\n\n")
                    s2.close()
                    break
                s2.close()
                time.sleep(0.005)
            if action == "rdwr":
                s1.close()
            assert reused_ms is not None and reused_ms < 250.0, (
                f"{label}: slot not reused immediately (reused_ms={reused_ms})"
            )
            timings[label] = round(reused_ms, 2)
            # Let s2's close settle before next round
            time.sleep(0.02)

        # Verify CPU stayed idle across all rounds
        c0 = proc_cpu_sec(proc.pid)
        time.sleep(0.5)
        after_cpu = proc_cpu_sec(proc.pid) - c0
        assert after_cpu < 0.10, f"post-reuse idle CPU too high: {after_cpu:.3f}s"
        print(f"PASS immediate_slot_reuse_cap1: timings_ms={timings} post_cpu={after_cpu:.3f}s")


def test_unexpected_client_bytes_no_spin(bin_path: str, pool: PortPool):
    with run_server(bin_path, pool, heartbeat_ms=15000, max_subs=1) as (port, proc, epoch):
        s1, code, _, buf = open_sse(port)
        assert code == 200
        buf = read_until(s1, buf, f"id: {epoch}.0\nevent: resync\ndata: 1\n\n".encode())

        # Send unsolicited bytes without closing (old EPOLLIN interest would spin forever)
        s1.sendall(b"GET /ignored HTTP/1.1\r\n\r\n")
        time.sleep(0.05)

        c0 = proc_cpu_sec(proc.pid)
        time.sleep(1.0)
        cpu = proc_cpu_sec(proc.pid) - c0
        assert cpu < 0.10, f"unsolicited client bytes pinned CPU: {cpu:.3f}s"

        # Stream must still deliver live events
        count = save_lap(port, 1234)
        assert count == 1
        buf = read_until(s1, buf, f'id: {epoch}.1\nevent: c-laps\ndata: {{"count":1}}\n\n'.encode())
        s1.close()
        time.sleep(0.05)

        # Slot immediately reusable
        s2, code2, _, _ = open_sse(port)
        s2.close()
        assert code2 == 200, f"slot not freed after close: {code2}"
        print(f"PASS unexpected_client_bytes_no_spin: cpu={cpu:.3f}s/1.0s")


def test_graceful_write_half_close(bin_path: str, pool: PortPool):
    with run_server(bin_path, pool, heartbeat_ms=800, max_subs=1) as (port, proc, epoch):
        # 4a: Half-close AFTER reading preamble+resync
        s1, code, _, buf = open_sse(port)
        assert code == 200
        buf = read_until(s1, buf, f"id: {epoch}.0\nevent: resync\ndata: 1\n\n".encode())

        s1.shutdown(socket.SHUT_WR)
        time.sleep(0.05)

        # Must NOT spin CPU
        c0 = proc_cpu_sec(proc.pid)
        time.sleep(0.6)
        cpu = proc_cpu_sec(proc.pid) - c0
        assert cpu < 0.10, f"half-closed reader pinned CPU: {cpu:.3f}s"

        # Slot must still be held by the legitimate half-closed reader
        s_cap, code_cap, _, _ = open_sse(port)
        s_cap.close()
        assert code_cap == 503, f"half-closed reader was prematurely evicted: {code_cap}"

        # Live events and heartbeats must still arrive cleanly
        assert save_lap(port, 100) == 1
        assert save_lap(port, 200) == 2
        buf = read_until(s1, buf, f'id: {epoch}.2\nevent: c-laps\ndata: {{"count":2}}\n\n'.encode())
        buf = read_until(s1, buf, f"id: {epoch}.2\nevent: hb\ndata: 1\n\n".encode(), timeout=2.0)

        events = parse_sse_events(buf)
        names = [e["event"] for e in events if e["data"]]
        assert names[:4] == ["resync", "c-laps", "c-laps", "hb"], f"unexpected events: {events}"
        n_probes = buf.count(b":\n\n")
        assert n_probes == 1, f"expected exactly 1 comment probe after post-resync half-close, got {n_probes}: {buf!r}"

        # Now full close of the previously half-closed client: TCP emits no second FIN,
        # so CPU must remain 0 and slot frees at the next heartbeat write (1st write -> RST).
        t_close = time.monotonic()
        s1.close()
        c1 = proc_cpu_sec(proc.pid)
        reused_ms = None
        while time.monotonic() - t_close < 2.0:
            s_try, code_try, _, _ = open_sse(port)
            if code_try == 200:
                reused_ms = (time.monotonic() - t_close) * 1000.0
                s_try.close()
                break
            s_try.close()
            time.sleep(0.05)
        post_cpu = proc_cpu_sec(proc.pid) - c1
        assert reused_ms is not None and reused_ms < 1500.0, (
            f"half-closed->closed slot not freed on heartbeat: {reused_ms}"
        )
        assert post_cpu < 0.10, f"CPU spiked waiting for heartbeat after half-close->close: {post_cpu:.3f}s"
        time.sleep(0.05)

        # 4b: Half-close IMMEDIATELY after sending GET (before reading response)
        s2, code2, _, buf2 = open_sse(port, half_close_on_send=True)
        assert code2 == 200, code2
        buf2 = read_until(s2, buf2, f"id: {epoch}.2\nevent: resync\ndata: 1\n\n".encode())
        assert save_lap(port, 300) == 3
        buf2 = read_until(s2, buf2, f'id: {epoch}.3\nevent: c-laps\ndata: {{"count":3}}\n\n'.encode())
        n_probes2 = buf2.count(b":\n\n")
        assert n_probes2 <= 1, f"expected at most 1 comment probe on immediate half-close, got {n_probes2}: {buf2!r}"
        c2 = proc_cpu_sec(proc.pid)
        time.sleep(0.4)
        cpu2 = proc_cpu_sec(proc.pid) - c2
        assert cpu2 < 0.10, f"immediate half-close pinned CPU: {cpu2:.3f}s"
        s2.close()

        # 4c: Half-close on in-band refusal (close_after_drain=true): exact bytes, no comment
        s3, code3, _, buf3 = open_sse(port, ch="laps.0000000000000000", half_close_on_send=True)
        assert code3 == 200, code3
        s3.settimeout(2.0)
        while True:
            chunk = s3.recv(4096)
            if not chunk:
                break
            buf3 += chunk
        s3.close()
        assert buf3 == b"retry: 2000\n\nevent: stale\ndata: 1\n\n", f"unexpected refusal bytes: {buf3!r}"

        print(
            f"PASS graceful_write_half_close: after_half_close_cpu={cpu:.3f}s/0.6s "
            f"post_close_hb_reuse={reused_ms:.1f}ms imm_half_close_cpu={cpu2:.3f}s/0.4s"
        )


def test_ordinary_stream_behavior(bin_path: str, pool: PortPool):
    with run_server(bin_path, pool, heartbeat_ms=600, max_subs=2) as (port, _, epoch):
        s1, code1, _, buf1 = open_sse(port)
        assert code1 == 200
        buf1 = read_until(s1, buf1, f"id: {epoch}.0\nevent: resync\ndata: 1\n\n".encode())

        for n in (1, 2, 3):
            assert save_lap(port, n * 1000) == n

        want_prefix = (
            f"retry: 2000\n\n"
            f"id: {epoch}.0\nevent: resync\ndata: 1\n\n"
            f'id: {epoch}.1\nevent: c-laps\ndata: {{"count":1}}\n\n'
            f'id: {epoch}.2\nevent: c-laps\ndata: {{"count":2}}\n\n'
            f'id: {epoch}.3\nevent: c-laps\ndata: {{"count":3}}\n\n'
            f"id: {epoch}.3\nevent: hb\ndata: 1\n\n"
        ).encode()
        buf1 = read_until(s1, buf1, f"id: {epoch}.3\nevent: hb\ndata: 1\n\n".encode(), timeout=2.0)
        assert buf1.startswith(want_prefix), f"ordinary wire mismatch:\ngot:  {buf1!r}\nwant: {want_prefix!r}"
        assert b":\n\n" not in buf1, f"unexpected comment probe on open stream: {buf1!r}"

        # Replay via Last-Event-ID + live event
        s2, code2, _, buf2 = open_sse(port, last_event_id=f"{epoch}.1", since=f"{epoch}.0")
        assert code2 == 200
        assert save_lap(port, 4000) == 4
        want_s2 = (
            f"retry: 2000\n\n"
            f'id: {epoch}.2\nevent: c-laps\ndata: {{"count":2}}\n\n'
            f'id: {epoch}.3\nevent: c-laps\ndata: {{"count":3}}\n\n'
            f'id: {epoch}.4\nevent: c-laps\ndata: {{"count":4}}\n\n'
        ).encode()
        buf2 = read_until(s2, buf2, f'id: {epoch}.4\nevent: c-laps\ndata: {{"count":4}}\n\n'.encode())
        assert buf2.startswith(want_s2), f"replay wire mismatch:\ngot:  {buf2!r}\nwant: {want_s2!r}"
        assert b":\n\n" not in buf2

        s1.close()
        s2.close()
        time.sleep(0.05)

        # Both slots free immediately
        a, ca, _, _ = open_sse(port)
        b, cb, _, _ = open_sse(port)
        a.close()
        b.close()
        assert (ca, cb) == (200, 200), (ca, cb)
        print("PASS ordinary_stream_behavior: exact framing, replay, heartbeat, no spurious comments")


def test_clean_termination(bin_path: str, pool: PortPool):
    with run_server(bin_path, pool, heartbeat_ms=15000, max_subs=2) as (port, proc, epoch):
        s1 = s2 = None
        try:
            s1, c1, _, b1 = open_sse(port)
            s2, c2, _, b2 = open_sse(port, half_close_on_send=True)
            assert (c1, c2) == (200, 200)
            read_until(s1, b1, f"id: {epoch}.0\nevent: resync\ndata: 1\n\n".encode())
            read_until(s2, b2, f"id: {epoch}.0\nevent: resync\ndata: 1\n\n".encode())

            proc.send_signal(signal.SIGTERM)
            rc = proc.wait(timeout=3.0)
            assert rc == -signal.SIGTERM or rc == 0, f"unexpected exit status: {rc}"

            for sock in (s1, s2):
                sock.settimeout(1.0)
                try:
                    while sock.recv(4096):
                        pass
                except ConnectionResetError:
                    pass
            print(f"PASS clean_termination: rc={rc} both clients closed cleanly")
        finally:
            for s in (s1, s2):
                if s is not None:
                    s.close()


def main():
    if not __debug__:
        raise RuntimeError("assertions required (do not pass -O)")
    if len(sys.argv) < 2:
        print(f"usage: {sys.argv[0]} /path/to/server_check [BASE_PORT] [END_PORT]", file=sys.stderr)
        sys.exit(2)
    bin_path = sys.argv[1]
    base_port = int(sys.argv[2]) if len(sys.argv) >= 3 else 39240
    end_port = int(sys.argv[3]) if len(sys.argv) >= 4 else base_port + 9
    pool = PortPool(base_port, end_port)

    test_idle_cpu_after_disconnect(bin_path, pool)
    test_immediate_slot_reuse_cap1(bin_path, pool)
    test_unexpected_client_bytes_no_spin(bin_path, pool)
    test_graceful_write_half_close(bin_path, pool)
    test_ordinary_stream_behavior(bin_path, pool)
    test_clean_termination(bin_path, pool)
    print("sse_disconnect: all passed")


if __name__ == "__main__":
    main()
