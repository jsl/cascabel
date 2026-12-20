"""Live stream lifecycle cases over loopback (README.md in this directory).

Starts the Rattle-built probe (`--serve PORT`), drives SSE and WebSocket streams with raw
sockets, and prints one `RESULT <case> holds|absent <detail>` line per case. It never
decides pass/fail itself: grade.py compares each line with cases.json, where every case is
a documented guarantee, a documented limit, or a known gap (a desired change).

Standard library only; run with `python3 -I`. Synthetic principals (1..9) only; binds
nothing itself and connects only to 127.0.0.1 on the ports it is given (39210..39299).
Every server it starts is stopped by PID.
"""

import argparse
import base64
import os
import socket
import struct
import subprocess
import sys
import time

HOST = "127.0.0.1"
HEARTBEAT = 0.4          # push.heartbeat_ms in probe.rs
END_WINDOW = 3 * HEARTBEAT + 0.6   # "the stream ended" must be seen within this long
REPLAY_EVENTS = 8        # push.replay_events in probe.rs


def result(case, holds, detail):
    print("RESULT %s %s %s" % (case, "holds" if holds else "absent", detail), flush=True)


# ---------------------------------------------------------------- HTTP

def http(port, method, target, cookie=None, timeout=5.0):
    s = socket.create_connection((HOST, port), timeout=timeout)
    head = "%s %s HTTP/1.1\r\nHost: %s:%d\r\nContent-Length: 0\r\nConnection: close\r\n" % (method, target, HOST, port)
    if cookie:
        head += "Cookie: %s\r\n" % cookie
    s.sendall((head + "\r\n").encode())
    data = b""
    while True:
        try:
            chunk = s.recv(65536)
        except socket.timeout:
            break
        if not chunk:
            break
        data += chunk
    s.close()
    head_bytes, _, body = data.partition(b"\r\n\r\n")
    lines = head_bytes.decode("latin-1").split("\r\n")
    status = int(lines[0].split(" ")[1]) if lines and len(lines[0].split(" ")) > 1 else 0
    headers = []
    for line in lines[1:]:
        if ":" in line:
            k, v = line.split(":", 1)
            headers.append((k.strip().lower(), v.strip()))
    return status, headers, body.decode("utf-8", "replace")


def login(port, principal, account=1):
    status, headers, _ = http(port, "POST", "/login?p=%d&a=%d" % (principal, account))
    for k, v in headers:
        if k == "set-cookie":
            return v.split(";", 1)[0]
    raise RuntimeError("login %d: no cookie (status %d)" % (principal, status))


def post(port, path, cookie=None):
    status, _, body = http(port, "POST", path, cookie=cookie)
    if status != 200:
        raise RuntimeError("POST %s: %d %s" % (path, status, body))
    return body


def stats(port):
    status, _, body = http(port, "GET", "/stats")
    epoch, head, subs = body.split()
    return int(epoch), int(head), int(subs)


# ---------------------------------------------------------------- streams

def parse_frame(text):
    ev = {}
    for line in text.split("\n"):
        if ": " in line:
            k, v = line.split(": ", 1)
            ev[k] = v
    return ev


class Stream:
    """One event stream over SSE or WebSocket. `events` are dicts with id/event/data;
    `ended` says how the server ended it (None while open)."""

    def __init__(self, transport, port, chans, cookie=None, since=None, last_event_id=None, answer_pings=True):
        self.transport = transport
        self.answer_pings = answer_pings
        self.events = []
        self.ended = None
        self.pings = 0
        self.buf = b""
        self.status = None
        q = "&".join("ch=%s" % c for c in chans)
        if since is not None:
            q += "&since=%s" % since
        target = "/_cascabel/events?%s" % q
        self.sock = socket.create_connection((HOST, port), timeout=5.0)
        head = "GET %s HTTP/1.1\r\nHost: %s:%d\r\n" % (target, HOST, port)
        if cookie:
            head += "Cookie: %s\r\n" % cookie
        if last_event_id is not None:
            head += "Last-Event-ID: %s\r\n" % last_event_id
        if transport == "ws":
            key = base64.b64encode(os.urandom(16)).decode()
            head += "Upgrade: websocket\r\nConnection: Upgrade\r\nSec-WebSocket-Version: 13\r\nSec-WebSocket-Key: %s\r\n" % key
        else:
            head += "Accept: text/event-stream\r\n"
        self.sock.sendall((head + "\r\n").encode())
        # Read the response head.
        deadline = time.time() + 5.0
        while b"\r\n\r\n" not in self.buf and time.time() < deadline:
            chunk = self.sock.recv(65536)
            if not chunk:
                break
            self.buf += chunk
        head_bytes, _, rest = self.buf.partition(b"\r\n\r\n")
        first = head_bytes.split(b"\r\n", 1)[0].decode("latin-1")
        parts = first.split(" ")
        self.status = int(parts[1]) if len(parts) > 1 else 0
        self.buf = rest

    # -- SSE
    def _sse_parse(self):
        while b"\n\n" in self.buf:
            block, _, self.buf = self.buf.partition(b"\n\n")
            text = block.decode("utf-8", "replace")
            if text.startswith("retry:"):
                continue
            self.events.append(parse_frame(text))

    # -- WebSocket
    def _ws_send(self, opcode, payload=b""):
        mask = os.urandom(4)
        n = len(payload)
        header = bytes([0x80 | opcode])
        if n < 126:
            header += bytes([0x80 | n])
        else:
            header += bytes([0x80 | 126]) + struct.pack("!H", n)
        masked = bytes(b ^ mask[i % 4] for i, b in enumerate(payload))
        try:
            self.sock.sendall(header + mask + masked)
        except OSError:
            pass

    def _ws_parse(self):
        while len(self.buf) >= 2:
            b0, b1 = self.buf[0], self.buf[1]
            opcode = b0 & 0x0F
            n = b1 & 0x7F
            off = 2
            if n == 126:
                if len(self.buf) < 4:
                    return
                n = struct.unpack("!H", self.buf[2:4])[0]
                off = 4
            elif n == 127:
                if len(self.buf) < 10:
                    return
                n = struct.unpack("!Q", self.buf[2:10])[0]
                off = 10
            if len(self.buf) < off + n:
                return
            payload = self.buf[off:off + n]
            self.buf = self.buf[off + n:]
            if opcode == 1:
                self.events.append(parse_frame(payload.decode("utf-8", "replace")))
            elif opcode == 9:
                self.pings += 1
                if self.answer_pings:
                    self._ws_send(10, payload)
            elif opcode == 8:
                code = struct.unpack("!H", payload[:2])[0] if len(payload) >= 2 else None
                self.ended = "close %s" % code
                self._ws_send(8, payload[:2])

    def pump(self, seconds):
        """Reads for `seconds` (or until the server ends the stream)."""
        deadline = time.time() + seconds
        while self.ended is None:
            left = deadline - time.time()
            if left <= 0:
                break
            self.sock.settimeout(min(left, 0.1))
            try:
                chunk = self.sock.recv(65536)
            except socket.timeout:
                continue
            except OSError as e:
                self.ended = "error %s" % e
                break
            if not chunk:
                self.ended = self.ended or "eof"
                break
            self.buf += chunk
            if self.transport == "ws":
                self._ws_parse()
            else:
                self._sse_parse()
        if self.transport == "ws":
            self._ws_parse()
        else:
            self._sse_parse()
        return self

    def kinds(self):
        return [e.get("event", "?") for e in self.events]

    def take(self):
        evs, self.events = self.events, []
        return evs

    def last_id(self):
        for e in reversed(self.events):
            if "id" in e:
                return e["id"]
        return None

    def close(self):
        try:
            if self.transport == "ws" and self.ended is None:
                self._ws_send(8, struct.pack("!H", 1000))
            self.sock.close()
        except OSError:
            pass


def short(evs):
    out = []
    for e in evs:
        k = e.get("event", "?")
        if k.startswith("c-"):
            out.append("%s %s %s" % (k, e.get("id"), e.get("data")))
        else:
            out.append("%s %s" % (k, e.get("id", "")))
    return out


def seqs(evs, kind_prefix="c-"):
    return [int(e["id"].split(".")[1]) for e in evs if e.get("event", "").startswith(kind_prefix) and "id" in e]


# ---------------------------------------------------------------- the server

class Server:
    def __init__(self, binary, port, log):
        self.port = port
        self.log = open(log, "w")
        self.proc = subprocess.Popen([binary, "--serve", str(port)], stdout=self.log, stderr=subprocess.STDOUT)
        deadline = time.time() + 10
        while time.time() < deadline:
            try:
                stats(port)
                break
            except OSError:
                time.sleep(0.05)
        else:
            self.stop()
            raise RuntimeError("server on %d did not start" % port)
        s, _, body = http(port, "GET", "/chans")
        names = {}
        for item in body.split():
            name, h = item.split(".", 1)
            names[name] = item
        self.tbl, self.seat = names["tbl"], names["seat"]
        self.next_id = 1   # hub subscription ids start at 1 (HARNESS ONLY, see probe.rs /unsub)

    def stream(self, transport, chans, cookie=None, **kw):
        st = Stream(transport, self.port, chans, cookie=cookie, **kw)
        st.pump(0.3)
        # A refusal (stale/denied) never subscribes; anything else did.
        if not any(k in ("stale", "denied") for k in st.kinds()) and st.status in (101, 200):
            st.hub_id = self.next_id
            self.next_id += 1
        else:
            st.hub_id = None
        return st

    def stop(self):
        if self.proc.poll() is None:
            self.proc.terminate()
            try:
                self.proc.wait(timeout=5)
            except subprocess.TimeoutExpired:
                self.proc.kill()
                self.proc.wait()
        self.log.close()


# ---------------------------------------------------------------- cases

def ended_ok(st):
    """The stream was ended cleanly by the server (SSE EOF; WebSocket close 1000)."""
    if st.transport == "sse":
        return st.ended == "eof"
    return st.ended == "close 1000"


def run_transport(srv, T, base):
    """Every case for one transport. `base` is a principal offset so SSE and WS use
    different synthetic principals."""
    P = "S" if T == "sse" else "W"
    port = srv.port
    a, b, c = base + 1, base + 2, base + 3
    ca, cb, cc = login(port, a), login(port, b), login(port, c)
    # The member who removes others (kick/revoke are guarded writes: the account comes from
    # this caller's policy decision, the principal is the app's own number in it).
    ck = login(port, base + 9)
    # The same principal number as `a`, in another account: never matched by a's end.
    ca2 = login(port, a, account=2)
    for p in (a, b, c):
        post(port, "/seat?p=%d" % p)

    # ---- unsubscribe (U)
    # Open the witness `y` before `x`: `srv.stream` pumps for 0.3s (< 0.4s heartbeat),
    # so `x` has not already crossed a heartbeat+ping tick when `/unsub` runs.
    y = srv.stream(T, [srv.seat], cb)
    x = srv.stream(T, [srv.seat], ca)
    x.take(); y.take()
    pings_before = x.pings
    _, _, subs_before = stats(port)
    post(port, "/unsub?id=%d" % x.hub_id)
    _, _, subs_after = stats(port)
    post(port, "/act")
    x.pump(0.4)
    y.pump(0.4)
    xe, ye = x.take(), y.take()
    x_frames = [e for e in xe if e.get("event", "").startswith("c-")]
    y_frames = [e for e in ye if e.get("event", "").startswith("c-")]
    result("%s-U1" % P, subs_after == subs_before - 1 and not x_frames and len(y_frames) == 1,
           "subscribers %d->%d (unsubscribe id %d, inferred by the harness); unsubscribed stream got %s; other got %s"
           % (subs_before, subs_after, x.hub_id, short(xe), short(ye)))
    x.pump(END_WINDOW)
    xe2 = x.take()
    hb_ids = [e.get("id") for e in xe2 if e.get("event") == "hb"]
    new_pings = x.pings - pings_before
    _, head, _ = stats(port)
    result("%s-U2" % P, ended_ok(x) and not hb_ids and (T != "ws" or new_pings == 0),
           "within %.1fs after unsubscribe: ended=%s, heartbeats %s, pings=%d while head=%d"
           % (END_WINDOW, x.ended, hb_ids, new_pings, head))
    frozen = hb_ids[-1] if hb_ids else (xe[-1].get("id") if xe else None)
    x.close()
    post(port, "/act")
    y.pump(0.3)
    # The witness `y` stayed subscribed to the same channel the whole time: an exact replay
    # is exactly what it saw after the frozen cursor.
    witness = seqs(ye) + seqs(y.take())
    if frozen:
        r = srv.stream(T, [srv.seat], ca, **({"last_event_id": frozen} if T == "sse" else {"since": frozen}))
        r.pump(0.2)
        re_ = r.take()
        got = seqs(re_)
        fz = int(frozen.split(".")[1])
        want = [q for q in witness if q > fz]
        result("%s-U3" % P, bool(want) and got == want and "resync" not in [e.get("event") for e in re_],
               "resume from frozen cursor %s: got seq %s, witness saw %s after it (exact replay, no resync): %s"
               % (frozen, got, want, short(re_)))
        r.close()
    else:
        result("%s-U3" % P, False, "no frozen cursor observed")
    y.close()

    # ---- stale resume (R)
    w = srv.stream(T, [srv.tbl], cb)
    s1 = srv.stream(T, [srv.tbl], ca)
    s1.pump(0.2)
    w.take()
    last = s1.last_id()
    s1.close()
    post(port, "/act"); post(port, "/act")
    w.pump(0.3)
    witness = seqs(w.take())
    w.close()
    r = srv.stream(T, [srv.tbl], ca, **({"last_event_id": last} if T == "sse" else {"since": last}))
    r.pump(0.2)
    re_ = r.take()
    lseq = int(last.split(".")[1])
    want = [q for q in witness if q > lseq]
    result("%s-R1" % P, len(want) == 2 and seqs(re_) == want and "resync" not in [e.get("event") for e in re_],
           "resume from %s after 2 writes: %s; witness saw %s" % (last, short(re_), want))
    r.close()
    epoch, head, _ = stats(port)
    variants = [
        ("R2", "another epoch", "%d.%d" % (epoch - 1, max(head - 1, 0))),
        ("R3", "ahead of the head", "%d.%d" % (epoch, head + 100)),
        ("R4", "unparsable", "not-a-cursor"),
    ]
    for case, name, cur in variants:
        r = srv.stream(T, [srv.tbl], ca, **({"last_event_id": cur} if T == "sse" else {"since": cur}))
        r.pump(0.2)
        evs = r.take()
        ok = bool(evs) and evs[0].get("event") == "resync" and evs[0].get("id") == "%d.%d" % (epoch, head) \
            and not any(e.get("event", "").startswith("c-") for e in evs)
        result("%s-%s" % (P, case), ok, "%s cursor %r: %s (want resync %d.%d first, no replay)" % (name, cur, short(evs), epoch, head))
        r.close()
    old = "%d.%d" % (epoch, head)
    for _ in range(REPLAY_EVENTS + 2):
        post(port, "/act")
    epoch, head, _ = stats(port)
    r = srv.stream(T, [srv.tbl], ca, **({"last_event_id": old} if T == "sse" else {"since": old}))
    r.pump(0.2)
    evs = r.take()
    ok = bool(evs) and evs[0].get("event") == "resync" and evs[0].get("id") == "%d.%d" % (epoch, head) \
        and not any(e.get("event", "").startswith("c-") for e in evs)
    result("%s-R5" % P, ok, "cursor %s older than the ring (head %d, %d retained): %s" % (old, head, REPLAY_EVENTS, short(evs)))
    r.close()
    bad = srv.tbl.split(".")[0] + ".0000000000000000"
    r = srv.stream(T, [bad], ca)
    r.pump(END_WINDOW)
    kinds = r.kinds()
    if T == "sse":
        ok = r.status == 200 and kinds == ["stale"] and r.ended == "eof"
    else:
        ok = r.status == 101 and kinds == ["stale"] and r.ended == "close 1008"
    result("%s-R6" % P, ok, "wrong channel hash: status %s, %s, ended=%s" % (r.status, kinds, r.ended))
    r.close()

    # ---- membership change (M): kick `a` while a's streams are open
    seat_a = srv.stream(T, [srv.seat], ca)
    tbl_a = srv.stream(T, [srv.tbl], ca)
    seat_b = srv.stream(T, [srv.seat], cb)
    tbl_a2 = srv.stream(T, [srv.tbl], ca2)
    for st in (seat_a, tbl_a, seat_b, tbl_a2):
        st.take()
    _, _, subs_before = stats(port)
    post(port, "/kick?p=%d" % a, ck)
    _, _, subs_after = stats(port)
    post(port, "/act")
    for st in (seat_a, tbl_a, seat_b, tbl_a2):
        st.pump(END_WINDOW / 2)
    _, head, _ = stats(port)
    ka, kt, kb, k2 = seat_a.take(), tbl_a.take(), seat_b.take(), tbl_a2.take()
    result("%s-M7" % P, subs_after == subs_before - 2,
           "subscribers %d before the kick, %d when the kick write returned (a's 2 streams' slots freed at the write)"
           % (subs_before, subs_after))
    result("%s-M8" % P, len(seqs(k2)) == 2 and tbl_a2.ended is None,
           "principal %d of account 2 (same number as the kicked member of account 1), open `tbl` stream: %s, ended=%s"
           % (a, short(k2), tbl_a2.ended))
    tbl_a2.close()
    # Desired: the kick write ends a's streams with a final resync, then the transport closes;
    # nothing after the kick reaches a.
    def ended_by_write(st, evs):
        return ended_ok(st) and not any(e.get("event", "").startswith("c-") for e in evs) \
            and bool(evs) and evs[-1].get("event") == "resync"
    result("%s-M1" % P, ended_by_write(seat_a, ka),
           "kicked member's open `seat` stream (allow checks the seat): %s, ended=%s" % (short(ka), seat_a.ended))
    result("%s-M2" % P, ended_by_write(tbl_a, kt),
           "kicked member's open `tbl` stream (channel_for, collection rule): %s, ended=%s" % (short(kt), tbl_a.ended))
    result("%s-M5" % P, len(seqs(kb)) == 2 and kb and seat_b.ended is None,
           "seated member b's open stream, same writes (scoped: unaffected): %s" % short(kb))
    for st in (seat_a, tbl_a, seat_b):
        st.close()
    r = srv.stream(T, [srv.seat], ca)
    r.pump(END_WINDOW)
    kinds = r.kinds()
    if T == "sse":
        ok = r.status == 200 and kinds == ["denied"] and r.ended == "eof"
    else:
        ok = r.status == 101 and kinds == ["denied"] and r.ended == "close 1008"
    result("%s-M3" % P, ok, "kicked member reconnects on `seat`: status %s, %s, ended=%s" % (r.status, kinds, r.ended))
    r.close()
    r = srv.stream(T, [srv.tbl], ca)
    r.pump(0.3)
    kinds = r.kinds()
    result("%s-M4" % P, bool(kinds) and kinds[0] == "resync" and "denied" not in kinds,
           "kicked but signed-in member reconnects on `tbl` (channel_for): %s" % kinds)
    r.close()
    post(port, "/seat?p=%d" % a)
    r = srv.stream(T, [srv.seat], ca)
    r.pump(0.3)
    kinds = r.kinds()
    result("%s-M6" % P, bool(kinds) and kinds[0] == "resync" and "denied" not in kinds,
           "re-seated member reconnects on `seat`: %s" % kinds)
    r.close()

    # `.on(&seat)`: only the member's `seat` stream ends; their `tbl` stream stays.
    seat_a = srv.stream(T, [srv.seat], ca)
    tbl_a = srv.stream(T, [srv.tbl], ca)
    for st in (seat_a, tbl_a):
        st.take()
    post(port, "/kick_seat?p=%d" % a, ck)
    for st in (seat_a, tbl_a):
        st.pump(END_WINDOW / 2)
    ks, kt = seat_a.take(), tbl_a.take()
    result("%s-M9" % P, ended_by_write(seat_a, ks) and tbl_a.ended is None and len(seqs(kt)) == 1,
           "kick_seat (EndStreams .on(seat)): seat %s ended=%s; tbl %s ended=%s"
           % (short(ks), seat_a.ended, short(kt), tbl_a.ended))
    for st in (seat_a, tbl_a):
        st.close()

    # ---- session revocation (V): revoke c while c's streams are open
    seat_c = srv.stream(T, [srv.seat], cc)
    tbl_c = srv.stream(T, [srv.tbl], cc)
    seat_b = srv.stream(T, [srv.seat], cb)
    for st in (seat_c, tbl_c, seat_b):
        st.take()
    body = post(port, "/revoke?p=%d" % c, ck)
    post(port, "/act")
    for st in (seat_c, tbl_c, seat_b):
        st.pump(END_WINDOW / 2)
    vc, vt, vb = seat_c.take(), tbl_c.take(), seat_b.take()
    result("%s-V1" % P, ended_by_write(seat_c, vc) and ended_by_write(tbl_c, vt),
           "%s; revoked principal's open streams: seat %s ended=%s; tbl %s ended=%s"
           % (body.strip(), short(vc), seat_c.ended, short(vt), tbl_c.ended))
    result("%s-V4" % P, len(seqs(vb)) == 1 and seat_b.ended is None,
           "another principal's open stream, same write (scoped: unaffected): %s" % short(vb))
    for st in (seat_c, tbl_c, seat_b):
        st.close()
    outs = []
    ok = True
    for ch in (srv.seat, srv.tbl):
        r = srv.stream(T, [ch], cc)
        r.pump(END_WINDOW)
        kinds = r.kinds()
        want_end = "eof" if T == "sse" else "close 1008"
        ok = ok and kinds == ["denied"] and r.ended == want_end
        outs.append("%s: %s ended=%s" % (ch.split(".")[0], kinds, r.ended))
        r.close()
    result("%s-V2" % P, ok, "reconnect with the revoked cookie: %s" % "; ".join(outs))
    status, _, _ = http(port, "GET", "/snapshot", cookie=cc)
    result("%s-V3" % P, status == 401, "guarded read with the revoked cookie: %d" % status)


def restart_cases(binary, srv, port2, log):
    """T-R7: a restarted server (new process, new epoch) answers an old cursor with resync."""
    epoch1, head1, _ = stats(srv.port)
    old = "%d.%d" % (epoch1, head1)
    srv.stop()
    time.sleep(0.01)
    srv2 = Server(binary, port2, log)
    try:
        for T, P in (("sse", "S"), ("ws", "W")):
            ck = login(port2, 50)
            epoch2, head2, _ = stats(port2)
            r = srv2.stream(T, [srv2.tbl], ck, **({"last_event_id": old} if T == "sse" else {"since": old}))
            r.pump(0.3)
            evs = r.take()
            ok = epoch2 > epoch1 and bool(evs) and evs[0].get("event") == "resync" and evs[0].get("id") == "%d.%d" % (epoch2, head2)
            result("%s-R7" % P, ok, "old cursor %s after restart (epoch %d -> %d): %s" % (old, epoch1, epoch2, short(evs)))
            r.close()
    finally:
        srv2.stop()


def main():
    ap = argparse.ArgumentParser()
    ap.add_argument("--bin", required=True)
    ap.add_argument("--port", type=int, required=True)
    ap.add_argument("--port2", type=int, required=True)
    ap.add_argument("--log", required=True)
    args = ap.parse_args()
    for p in (args.port, args.port2):
        if not 39210 <= p <= 39299:
            sys.exit("port %d outside 39210..39299" % p)
    srv = Server(args.bin, args.port, args.log + "-1.log")
    try:
        run_transport(srv, "sse", 0)
        run_transport(srv, "ws", 10)
        restart_cases(args.bin, srv, args.port2, args.log + "-2.log")
    finally:
        srv.stop()
    print("live: done", flush=True)


if __name__ == "__main__":
    main()
