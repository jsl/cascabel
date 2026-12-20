"""Live loopback SSE + WS test for membership-aware event channels (USAGE.md).

Exercises `server_check --membership`:
  1. Member p=1 opens SSE + WS streams; unrelated member p=2 opens SSE + WS.
  2. Admin removes p=1 via Outbox::end_streams(EndStreams::of(StreamSubject::member(..)))
     WITHOUT logging out p=1's session cookie.
  3. Open SSE & WS for p=1 close cleanly (resync + EOF / WS 1000, 0 post-removal events).
  4. Removed-but-still-signed-in p=1 reconnecting on SSE gets denied + EOF (0 events)
     and on WS gets denied + close 1008 (0 events).
  5. Re-admitted p=1 reconnects cleanly (resync first, then live event).
  6. Unrelated member p=2 stays open throughout and receives events.
"""
import base64
import hashlib
import select
import socket
import struct
import subprocess
import sys
import time
import urllib.request

WS_GUID = "258EAFA5-E914-47DA-95CA-C5AB0DC85B11"


def http_req(port, method, path, cookie=None):
    hdrs = {"Host": f"127.0.0.1:{port}"}
    if method == "POST":
        hdrs["Origin"] = f"http://127.0.0.1:{port}"
    if cookie:
        hdrs["Cookie"] = cookie
    req = urllib.request.Request(
        f"http://127.0.0.1:{port}{path}",
        method=method,
        headers=hdrs,
        data=b"" if method == "POST" else None,
    )
    with urllib.request.urlopen(req, timeout=5) as resp:
        return resp.status, dict(resp.headers.items()), resp.read().decode("utf-8")


def login(port, principal, account=1):
    st, hdrs, _ = http_req(port, "POST", f"/login?p={principal}&a={account}")
    assert st == 200, f"login p={principal} status={st}"
    for k, v in hdrs.items():
        if k.lower() == "set-cookie":
            return v.split(";", 1)[0].strip()
    raise AssertionError(f"missing Set-Cookie for p={principal}")


class SseConn:
    def __init__(self, port, path, cookie):
        self.sock = socket.create_connection(("127.0.0.1", port), timeout=5)
        self.sock.settimeout(5)
        self.buf = bytearray()
        self.eof = False
        self.sock.sendall(
            (
                f"GET {path} HTTP/1.1\r\n"
                f"Host: 127.0.0.1:{port}\r\n"
                f"Cookie: {cookie}\r\n\r\n"
            ).encode("ascii")
        )
        while b"\r\n\r\n" not in self.buf:
            chunk = self.sock.recv(4096)
            if not chunk:
                raise AssertionError("SSE EOF before headers")
            self.buf.extend(chunk)
        idx = self.buf.index(b"\r\n\r\n")
        self.head = bytes(self.buf[:idx]).decode("ascii", errors="replace")
        assert self.head.startswith("HTTP/1.1 200 "), f"SSE status: {self.head}"
        del self.buf[: idx + 4]

    def next_block(self, timeout=2.5):
        deadline = time.monotonic() + timeout
        while True:
            sep = self.buf.find(b"\n\n")
            if sep != -1:
                block = bytes(self.buf[:sep]).decode("utf-8", errors="replace")
                del self.buf[: sep + 2]
                return block
            if self.eof:
                return None
            rem = deadline - time.monotonic()
            if rem <= 0:
                raise TimeoutError("SSE block timeout")
            self.sock.settimeout(rem)
            chunk = self.sock.recv(4096)
            if not chunk:
                self.eof = True
                continue
            self.buf.extend(chunk)

    def drain_to_eof(self, timeout=2.5):
        blocks = []
        deadline = time.monotonic() + timeout
        while not self.eof:
            rem = deadline - time.monotonic()
            if rem <= 0:
                raise AssertionError(f"SSE did not reach EOF; got {blocks}")
            b = self.next_block(timeout=rem)
            if b is None:
                break
            blocks.append(b)
        return blocks

    def close(self):
        try:
            self.sock.close()
        except OSError:
            pass


class WsConn:
    def __init__(self, port, path, cookie):
        self.sock = socket.create_connection(("127.0.0.1", port), timeout=5)
        self.sock.settimeout(5)
        self.buf = bytearray()
        self.closed = False
        self.close_code = None
        key = base64.b64encode(b"membership-live!").decode("ascii")
        want_accept = base64.b64encode(
            hashlib.sha1((key + WS_GUID).encode("ascii")).digest()
        ).decode("ascii")
        self.sock.sendall(
            (
                f"GET {path} HTTP/1.1\r\n"
                f"Host: 127.0.0.1:{port}\r\n"
                f"Origin: http://127.0.0.1:{port}\r\n"
                f"Upgrade: websocket\r\n"
                f"Connection: Upgrade\r\n"
                f"Sec-WebSocket-Key: {key}\r\n"
                f"Sec-WebSocket-Version: 13\r\n"
                f"Cookie: {cookie}\r\n\r\n"
            ).encode("ascii")
        )
        while b"\r\n\r\n" not in self.buf:
            chunk = self.sock.recv(4096)
            if not chunk:
                raise AssertionError("WS EOF before 101")
            self.buf.extend(chunk)
        idx = self.buf.index(b"\r\n\r\n")
        head = bytes(self.buf[:idx]).decode("ascii", errors="replace")
        assert head.startswith("HTTP/1.1 101 "), f"WS status: {head}"
        assert want_accept in head, f"WS accept mismatch: {head}"
        del self.buf[: idx + 4]

    def _read_exact(self, n, deadline):
        while len(self.buf) < n:
            rem = deadline - time.monotonic()
            if rem <= 0:
                raise TimeoutError("WS read timeout")
            self.sock.settimeout(rem)
            chunk = self.sock.recv(4096)
            if not chunk:
                raise EOFError("WS EOF")
            self.buf.extend(chunk)
        out = bytes(self.buf[:n])
        del self.buf[:n]
        return out

    def _send_pong(self, payload):
        mask = b"\x01\x02\x03\x04"
        head = bytearray([0x8A, 0x80 | len(payload)]) + mask
        masked = bytes(b ^ mask[i % 4] for i, b in enumerate(payload))
        self.sock.sendall(bytes(head) + masked)

    def next_text(self, timeout=2.5):
        deadline = time.monotonic() + timeout
        while True:
            try:
                hdr = self._read_exact(2, deadline)
            except EOFError:
                self.closed = True
                return None
            opcode = hdr[0] & 0x0F
            length = hdr[1] & 0x7F
            if length == 126:
                length = struct.unpack("!H", self._read_exact(2, deadline))[0]
            elif length == 127:
                length = struct.unpack("!Q", self._read_exact(8, deadline))[0]
            payload = self._read_exact(length, deadline) if length > 0 else b""
            if opcode == 0x8:
                if len(payload) >= 2:
                    self.close_code = struct.unpack("!H", payload[:2])[0]
                self.closed = True
                return None
            if opcode == 0x9:
                try:
                    self._send_pong(payload)
                except OSError:
                    self.closed = True
                    return None
                continue
            if opcode == 0x1:
                return payload.decode("utf-8", errors="replace")

    def drain_to_close(self, timeout=2.5):
        texts = []
        deadline = time.monotonic() + timeout
        while not self.closed:
            rem = deadline - time.monotonic()
            if rem <= 0:
                raise AssertionError(f"WS did not close; got {texts}")
            t = self.next_text(timeout=rem)
            if t is None:
                break
            texts.append(t)
        return texts

    def close(self):
        try:
            self.sock.close()
        except OSError:
            pass


def main():
    binary = sys.argv[1]
    proc = subprocess.Popen(
        [binary, "--membership"],
        stdin=subprocess.PIPE,
        stdout=subprocess.PIPE,
        bufsize=0,
    )
    try:
        if not select.select([proc.stdout], [], [], 5)[0]:
            raise AssertionError("membership server did not print port")
        port_s, ch_key = proc.stdout.readline().decode("ascii").strip().split()
        port = int(port_s)
        path = f"/_cascabel/events?ch={ch_key}"

        c_p1 = login(port, 1)
        c_p2 = login(port, 2)
        c_admin = login(port, 3)

        # Open SSE + WS streams for member p=1 and unrelated member p=2.
        s1_sse = SseConn(port, path, c_p1)
        s1_ws = WsConn(port, path, c_p1)
        s2_sse = SseConn(port, path, c_p2)
        s2_ws = WsConn(port, path, c_p2)

        assert s1_sse.next_block().startswith("retry:")
        assert "event: resync" in s1_sse.next_block()
        assert "event: resync" in s1_ws.next_text()
        assert s2_sse.next_block().startswith("retry:")
        assert "event: resync" in s2_sse.next_block()
        assert "event: resync" in s2_ws.next_text()

        # Remove p=1 in write handler calling Outbox::end_streams (WITHOUT logout).
        st, _, _ = http_req(port, "POST", "/members/remove?p=1&v=10", cookie=c_admin)
        assert st == 200, f"remove status={st}"

        # 1) Open SSE & WS for p=1 close cleanly (resync + EOF / WS 1000, 0 data events).
        sse_tail = s1_sse.drain_to_eof()
        assert any("event: resync" in b for b in sse_tail), f"SSE missing terminal resync: {sse_tail}"
        assert not any("event: c-team_events" in b for b in sse_tail), f"SSE leaked post-removal event: {sse_tail}"

        ws_tail = s1_ws.drain_to_close()
        assert s1_ws.close_code == 1000, f"WS close code want 1000, got {s1_ws.close_code}"
        assert any("event: resync" in t for t in ws_tail), f"WS missing terminal resync: {ws_tail}"
        assert not any("event: c-team_events" in t for t in ws_tail), f"WS leaked post-removal event: {ws_tail}"

        # Verify p=1's cookie session is still signed in.
        st_who, _, body_who = http_req(port, "GET", "/whoami", cookie=c_p1)
        assert st_who == 200 and body_who == "p=1", f"expected still signed in: {st_who} {body_who}"

        # 2) Removed-but-still-signed-in p=1 reconnecting is DENIED on SSE and WS.
        re_sse = SseConn(port, path, c_p1)
        re_sse_blocks = re_sse.drain_to_eof()
        assert any("event: denied" in b for b in re_sse_blocks), f"SSE reconnect not denied: {re_sse_blocks}"
        assert not any("event: c-team_events" in b for b in re_sse_blocks), f"SSE reconnect leaked data: {re_sse_blocks}"
        re_sse.close()

        re_ws = WsConn(port, path, c_p1)
        re_ws_texts = re_ws.drain_to_close()
        assert re_ws.close_code == 1008, f"WS denied close want 1008, got {re_ws.close_code}"
        assert any("event: denied" in t for t in re_ws_texts), f"WS reconnect not denied: {re_ws_texts}"
        assert not any("event: c-team_events" in t for t in re_ws_texts), f"WS reconnect leaked data: {re_ws_texts}"
        re_ws.close()

        # 3) Unrelated member p=2 stays open and receives v=10.
        got_s2_sse = False
        for _ in range(6):
            b = s2_sse.next_block()
            if '"v":10' in b:
                got_s2_sse = True
                break
        assert got_s2_sse, "unrelated p=2 SSE did not receive v=10"
        got_s2_ws = False
        for _ in range(6):
            t = s2_ws.next_text()
            if t and '"v":10' in t:
                got_s2_ws = True
                break
        assert got_s2_ws, "unrelated p=2 WS did not receive v=10"

        # 4) Re-admit p=1: reconnect succeeds with resync first, receives v=12.
        st_add, _, _ = http_req(port, "POST", "/members/add?p=1&v=11", cookie=c_admin)
        assert st_add == 200, f"add status={st_add}"
        ok_sse = SseConn(port, path, c_p1)
        ok_ws = WsConn(port, path, c_p1)
        assert ok_sse.next_block().startswith("retry:")
        assert "event: resync" in ok_sse.next_block()
        assert "event: resync" in ok_ws.next_text()

        st_pub, _, _ = http_req(port, "POST", "/pub?v=12")
        assert st_pub == 200
        assert '"v":12' in ok_sse.next_block()
        assert '"v":12' in ok_ws.next_text()

        for c in (s1_sse, s1_ws, s2_sse, s2_ws, ok_sse, ok_ws):
            c.close()

        proc.stdin.write(b"stop\n")
        assert proc.wait(timeout=5) == 0
        print("membership_live: all passed")
    finally:
        if proc.poll() is None:
            proc.kill()
            proc.wait(timeout=3)


if __name__ == "__main__":
    main()
