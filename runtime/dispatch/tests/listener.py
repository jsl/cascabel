"""Run the same admission and lifecycle cases over real TCP and TLS on ephemeral ports."""
import http.client
import os
from pathlib import Path
import socket
import ssl
import subprocess
import tempfile
import time

out = Path(os.environ["OUT"])
certs = out / "pki"
context = ssl.create_default_context(cafile=str(certs / "ca.pem"))


def run(tls, journal):
    args = [out / "bounded_listener", journal]
    if tls:
        args.extend([certs / "chain.pem", certs / "key.pem"])
    child = subprocess.Popen(args, stdout=subprocess.PIPE, text=True)
    try:
        port = int(child.stdout.readline())

        def send(path, data=None):
            sock = socket.create_connection(("127.0.0.1", port), timeout=3)
            if tls:
                sock = context.wrap_socket(sock, server_hostname="localhost")
            method = "POST" if data else "GET"
            sock.sendall((f"{method} /{path} HTTP/1.1\r\nHost: localhost\r\nIdempotency-Key: once\r\n"
                          f"Content-Length: {len(data or b'')}\r\n\r\n").encode() + (data or b""))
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
        assert len(list(Path(f"/proc/{child.pid}/task").iterdir())) <= 3 + len(held)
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
        blocked = send("slow")
        time.sleep(.03)
        reply(send("stop"), 200)
        reply(blocked, 504)
        assert child.wait(timeout=3) == 0
    finally:
        if child.poll() is None:
            child.kill()
            child.wait()


with tempfile.TemporaryDirectory(dir=out) as directory:
    for tls in (False, True):
        for _ in range(2):
            run(tls, Path(directory) / str(tls))
        print("TLS" if tls else "TCP", "admission, deadlines, replay across restart and drain passed")
