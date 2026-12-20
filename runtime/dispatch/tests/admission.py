"""Drive tests/admission.rs with a fixed, bounded set of synthetic loopback clients.

    python3 -B admission.py FIXTURE PORT [REPS]

Concepts adapted from prior dispatch admission work (Co-Authored-By: Claude Opus 5.5).
Each repetition starts the fixture, exercises all five admission/limit boundaries separately
and stops it through the app:
  1. Handshake cap (silent clients hold handshake slots)
  2. Global connection cap (partial-head clients hold connection slots)
  3. Per-peer cap (distinct 127.0.0.x source addresses; unaffected peer still gets 200)
  4. Worker queue cap (2 workers + 1 queued slot = 3 in-flight; 4th gets 503)
  5. Gate rejection (out-of-band probes, execute 503 without dispatch, execute no reply)

The client classifies every connection it opens. On current main, the listener cannot be
asked why it dropped a socket (handshake, global and per-peer refusals all look like
reset/eof_empty, and queue-full and gate-refuse both look like 503), so the client-side
view is all a test on current main can check. If the fixture also prints a `listener ...`
line, every counter and reconciliation invariant must match the client's ledger exactly.
Prints one JSON object per repetition.
"""
import json
import socket
import subprocess
import sys
import time

fixture, port = sys.argv[1], int(sys.argv[2])
reps = int(sys.argv[3]) if len(sys.argv) > 3 else 1
TIMEOUT = 3          # every socket operation; no client waits longer
SETTLE = 0.15        # accept loop polls every 1 ms; leave room on a busy host
STAGGER = 0.02       # between holders, as tests/listener.py does
LIMITS = {"connections": 6, "handshakes": 3, "per_peer": 2, "workers": 2, "requests": 3}
H, G, P, Q, R, D, OK = 4, 4, 4, 4, 4, 3, 10   # attempts per phase
SLOW_HOLDERS = LIMITS["requests"]              # 2 running + 1 queued


def connect(src):
    return socket.create_connection(("127.0.0.1", port), timeout=TIMEOUT, source_address=(src, 0))


def request(path):
    return f"GET {path} HTTP/1.1\r\nHost: localhost\r\nConnection: close\r\n\r\n".encode()


def read_outcome(sock):
    """Read one response to EOF and classify as HTTP status, 'reset' or 'eof_empty'."""
    data = b""
    try:
        while True:
            chunk = sock.recv(4096)
            if not chunk:
                break
            data += chunk
    except (ConnectionResetError, BrokenPipeError):
        if not data:
            return "reset"
    if not data:
        return "eof_empty"
    return int(data.split(b" ", 2)[1])


def exchange(ledger, path, src="127.0.0.1"):
    """One request on a fresh connection. Returns the status or 'reset'/'eof_empty'."""
    ledger["opened"] += 1
    try:
        with connect(src) as sock:
            sock.sendall(request(path))
            return read_outcome(sock)
    except (ConnectionResetError, BrokenPipeError):
        return "reset"


def open_request(ledger, path, src):
    """Open a connection, send a full request, and return the socket without waiting for reply."""
    ledger["opened"] += 1
    sock = connect(src)
    sock.sendall(request(path))
    time.sleep(STAGGER)
    return sock


def hold(ledger, src, partial):
    """Open a connection that occupies a slot: silent (handshake) or partial head (connection)."""
    ledger["opened"] += 1
    sock = connect(src)
    if partial:
        sock.sendall(b"GET /ok HTTP/1.1\r\n")
    # A burst accepted within one accept-loop pass can trip the handshake cap, because a
    # spawned thread counts as a handshake until its wrap returns. Space holders out.
    time.sleep(STAGGER)
    return sock


def held(holders, what):
    """Every holder must still be open on the server side: a peek would block."""
    states = []
    for sock in holders:
        sock.setblocking(False)
        try:
            states.append("closed" if sock.recv(1, socket.MSG_PEEK) == b"" else "data")
        except BlockingIOError:
            states.append("held")
        except ConnectionResetError:
            states.append("reset")
        sock.settimeout(TIMEOUT)
    assert all(s == "held" for s in states), (what, states)


def release(holders):
    for sock in holders:
        sock.close()
    time.sleep(SETTLE)


def expect(outcomes, allowed, what):
    bad = [o for o in outcomes if o not in allowed]
    assert not bad, (what, outcomes)


def run_once():
    ledger = {"opened": 0}
    client = {}
    child = subprocess.Popen([fixture, str(port)], stdout=subprocess.PIPE, text=True)
    try:
        assert child.stdout.readline().strip() == f"ready {port}"

        # 0. Accepted and served baseline.
        outcomes = [exchange(ledger, "/ok") for _ in range(OK)]
        expect(outcomes, {200}, "accepted")

        # 1. Handshake cap: silent clients from distinct peers hold every handshake slot.
        holders = [hold(ledger, f"127.0.0.{11 + i}", False) for i in range(LIMITS["handshakes"])]
        time.sleep(SETTLE)
        held(holders, "handshake holders")
        client["handshake"] = [exchange(ledger, "/ok", "127.0.0.20") for _ in range(H)]
        expect(client["handshake"], {"reset", "eof_empty"}, "handshake cap")
        release(holders)

        # 2. Global connection cap: partial heads from distinct peers, past the handshake.
        holders = [hold(ledger, f"127.0.0.{31 + i}", True) for i in range(LIMITS["connections"])]
        time.sleep(SETTLE)
        held(holders, "connection holders")
        client["global"] = [exchange(ledger, "/ok", "127.0.0.40") for _ in range(G)]
        expect(client["global"], {"reset", "eof_empty"}, "global cap")
        release(holders)

        # 3. Per-peer cap: one peer at its cap while the server has room for another peer.
        holders = [hold(ledger, "127.0.0.50", True) for _ in range(LIMITS["per_peer"])]
        time.sleep(SETTLE)
        held(holders, "peer holders")
        client["peer"] = [exchange(ledger, "/ok", "127.0.0.50") for _ in range(P)]
        expect(client["peer"], {"reset", "eof_empty"}, "per-peer cap")
        other = exchange(ledger, "/ok", "127.0.0.51")
        assert other == 200, ("other peer while one peer is capped", other)
        release(holders)

        # 4. Worker queue cap: 2 /slow occupy workers, 1 /ok fills queue; 4th..7th get 503.
        #    Distinct peers keep per-peer (2), handshake (3) and connection (6) caps clear.
        q_holders = [
            open_request(ledger, "/slow", "127.0.0.60"),
            open_request(ledger, "/slow", "127.0.0.61"),
            open_request(ledger, "/ok", "127.0.0.62"),
        ]
        time.sleep(0.10)
        held(q_holders, "queue holders")
        client["queue_503"] = []
        for i in range(Q):
            client["queue_503"].append(exchange(ledger, "/ok", f"127.0.0.{63 + i}"))
            time.sleep(STAGGER)
        expect(client["queue_503"], {503}, "queue cap")
        q_replies = [read_outcome(s) for s in q_holders]
        expect(q_replies, {200}, "queue holders replies")
        release(q_holders)

        # 5. Gate rejection: probes switch the gate; execute declines without dispatching.
        assert exchange(ledger, "/gate/refuse") == 200
        client["gate_503"] = [exchange(ledger, "/ok") for _ in range(R)]
        expect(client["gate_503"], {503}, "gate refuse")
        assert exchange(ledger, "/gate/drop") == 200
        client["gate_none"] = [exchange(ledger, "/ok") for _ in range(D)]
        expect(client["gate_none"], {"eof_empty", "reset"}, "gate drop")
        assert exchange(ledger, "/gate/open") == 200
        assert exchange(ledger, "/ok") == 200

        assert exchange(ledger, "/stop") == 200
        assert child.wait(timeout=10) == 0
        lines = child.stdout.read().split("\n")
    finally:
        if child.poll() is None:
            child.kill()
            child.wait()

    def fields(prefix):
        for line in lines:
            if line.startswith(prefix + " "):
                return {k: v for k, v in (kv.split("=", 1) for kv in line.split()[1:])}
        return None

    app = fields("fixture")
    assert app is not None, lines
    assert app["drained"] == "true"
    # Served by /ok: phase 0, other peer in phase 3, queued /ok in phase 4, reopened gate.
    assert int(app["hits"]) == OK + 3, app
    assert int(app["slow_hits"]) == 2, app
    assert int(app["probes"]) == 3 and int(app["gate_refused"]) == R and int(app["gate_dropped"]) == D, app

    non_parsed_holders = LIMITS["handshakes"] + LIMITS["connections"] + LIMITS["per_peer"]
    refused = len(client["handshake"]) + len(client["global"]) + len(client["peer"])
    accepted = ledger["opened"] - refused
    dispatched = OK + 1 + SLOW_HOLDERS + 1 + 1  # baseline + other peer + 3 queue holders + reopen + stop
    parsed = accepted - non_parsed_holders
    assert 3 + (R + D) + Q + dispatched == parsed

    record = {
        "port": port,
        "opened": ledger["opened"],
        "client_refused_no_reply": refused,
        "client_queue_503": len(client["queue_503"]),
        "client_gate_503": len(client["gate_503"]),
        "client_gate_no_reply": len(client["gate_none"]),
        "client_outcomes": client,
        "fixture": app,
    }
    stats = fields("listener")
    if stats is None:
        record["listener"] = "not observable"
    else:
        got = {k: int(v) for k, v in stats.items()}
        want = {
            "accepted": accepted,
            "refused_connections": G,
            "refused_handshakes": H,
            "refused_peer": P,
            "refused_resources": 0,
            "gate_probes": 3,
            "gate_rejected": R + D,
            "queue_rejected": Q,
            "dispatched": dispatched,
            "peak_connections": LIMITS["connections"],
        }
        # Exact reconciliation invariants.
        assert (got["accepted"] + got["refused_connections"] + got["refused_handshakes"] +
                got["refused_peer"] + got["refused_resources"] == ledger["opened"]), got
        assert (got["gate_probes"] + got["gate_rejected"] +
                got["queue_rejected"] + got["dispatched"] == parsed), got
        assert got == want, {"listener": got, "expected": want}
        record["listener"] = got
        record["reconciled"] = True
    return record


for _ in range(reps):
    print(json.dumps(run_once(), sort_keys=True), flush=True)
