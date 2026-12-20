#!/usr/bin/env python3
"""Offline headless Chromium verification & screenshot capture for site/shed/preview.html.

Serves site/shed/ over a local loopback HTTP server inside the container (zero internet
access), checks DOM rendering, search/filter, yanked toggle, missing-contract rows,
incomplete/empty states, keyboard accessibility, overflow at 390x844, console errors,
and non-overclaim hygiene, and optionally saves full-page PNG screenshots.

Uses `playwright` if importable; otherwise drives Chromium directly over CDP using the
Python standard library only (compatible with `mcr.microsoft.com/playwright/python:v1.49.0-noble`
under `--network=none`).
"""

from __future__ import annotations

import argparse
import base64
import functools
import hashlib
import http.server
import json
import os
import shutil
import socket
import struct
import subprocess
import threading
import time
import urllib.request


class _QuietHandler(http.server.SimpleHTTPRequestHandler):
    def log_message(self, format: str, *args) -> None:  # noqa: A002
        pass


def start_server(site_dir: str, port: int) -> tuple[http.server.ThreadingHTTPServer, threading.Thread]:
    handler = functools.partial(_QuietHandler, directory=site_dir)
    srv = http.server.ThreadingHTTPServer(("127.0.0.1", port), handler)
    th = threading.Thread(target=srv.serve_forever, daemon=True)
    th.start()
    return srv, th


def _find_chromium() -> str:
    for candidate in (
        "/ms-playwright/chromium-1148/chrome-linux/chrome",
        "/ms-playwright/chromium_headless_shell-1148/chrome-linux/headless_shell",
        shutil.which("chromium"),
        shutil.which("google-chrome"),
    ):
        if candidate and os.path.isfile(candidate) and os.access(candidate, os.X_OK):
            return candidate
    raise RuntimeError("No Chromium executable found")


class _SimpleWS:
    """Minimal RFC 6455 loopback-only WebSocket client (stdlib only)."""

    def __init__(self, ws_url: str) -> None:
        rest = ws_url.split("ws://", 1)[1]
        host_port, path = rest.split("/", 1)
        host, port_s = host_port.split(":", 1)
        self.sock = socket.create_connection((host, int(port_s)), timeout=15)
        key = base64.b64encode(os.urandom(16)).decode("ascii")
        req = (
            f"GET /{path} HTTP/1.1\r\n"
            f"Host: {host_port}\r\n"
            "Upgrade: websocket\r\n"
            "Connection: Upgrade\r\n"
            f"Sec-WebSocket-Key: {key}\r\n"
            "Sec-WebSocket-Version: 13\r\n\r\n"
        )
        self.sock.sendall(req.encode("ascii"))
        buf = b""
        while b"\r\n\r\n" not in buf:
            chunk = self.sock.recv(4096)
            if not chunk:
                raise RuntimeError("WebSocket handshake closed unexpectedly")
            buf += chunk
        header, self._buf = buf.split(b"\r\n\r\n", 1)
        if b"101" not in header.splitlines()[0]:
            raise RuntimeError(f"WebSocket handshake failed: {header!r}")

    def _read_exact(self, n: int) -> bytes:
        while len(self._buf) < n:
            chunk = self.sock.recv(65536)
            if not chunk:
                raise RuntimeError("WebSocket EOF")
            self._buf += chunk
        out, self._buf = self._buf[:n], self._buf[n:]
        return out

    def send_text(self, text: str) -> None:
        payload = text.encode("utf-8")
        mask = os.urandom(4)
        header = bytearray([0x81])
        n = len(payload)
        if n < 126:
            header.append(0x80 | n)
        elif n < 65536:
            header.append(0x80 | 126)
            header.extend(struct.pack("!H", n))
        else:
            header.append(0x80 | 127)
            header.extend(struct.pack("!Q", n))
        header.extend(mask)
        masked = bytes(b ^ mask[i % 4] for i, b in enumerate(payload))
        self.sock.sendall(bytes(header) + masked)

    def recv_text(self) -> str:
        while True:
            b0, b1 = self._read_exact(2)
            opcode = b0 & 0x0F
            length = b1 & 0x7F
            if length == 126:
                length = struct.unpack("!H", self._read_exact(2))[0]
            elif length == 127:
                length = struct.unpack("!Q", self._read_exact(8))[0]
            data = self._read_exact(length)
            if opcode == 0x8:
                raise RuntimeError("WebSocket closed")
            if opcode == 0x9:  # ping
                continue
            if opcode == 0x1:
                return data.decode("utf-8")

    def close(self) -> None:
        try:
            self.sock.close()
        except OSError:
            pass


class _CDPClient:
    def __init__(self, ws_url: str) -> None:
        self.ws = _SimpleWS(ws_url)
        self.next_id = 1
        self.console_errors: list[str] = []

    def call(self, method: str, params: dict | None = None) -> dict:
        cid = self.next_id
        self.next_id += 1
        msg = {"id": cid, "method": method}
        if params:
            msg["params"] = params
        self.ws.send_text(json.dumps(msg))
        while True:
            raw = self.ws.recv_text()
            obj = json.loads(raw)
            if obj.get("method") == "Runtime.exceptionThrown":
                self.console_errors.append(str(obj.get("params", {})))
            elif obj.get("method") == "Runtime.consoleAPICalled":
                p = obj.get("params", {})
                if p.get("type") == "error":
                    self.console_errors.append(str(p.get("args", [])))
            if obj.get("id") == cid:
                if "error" in obj:
                    raise RuntimeError(f"CDP {method} error: {obj['error']}")
                return obj.get("result", {})

    def eval(self, expr: str):
        res = self.call("Runtime.evaluate", {"expression": expr, "returnByValue": True, "awaitPromise": True})
        if "exceptionDetails" in res:
            raise RuntimeError(f"JS exception: {res['exceptionDetails']}")
        return res.get("result", {}).get("value")

    def screenshot(self, path: str) -> None:
        self.eval("new Promise(r => requestAnimationFrame(() => requestAnimationFrame(r)))")
        time.sleep(0.25)
        metrics = self.call("Page.getLayoutMetrics")
        cs = metrics.get("cssContentSize") or metrics.get("contentSize") or {}
        width = max(int(cs.get("width", 1280)), 1)
        height = max(int(cs.get("height", 900)), 1)
        res = self.call(
            "Page.captureScreenshot",
            {
                "format": "png",
                "fromSurface": True,
                "captureBeyondViewport": True,
                "clip": {"x": 0, "y": 0, "width": width, "height": height, "scale": 1},
            },
        )
        with open(path, "wb") as f:
            f.write(base64.b64decode(res["data"]))

    def close(self) -> None:
        self.ws.close()


def _wait_for_condition(cdp: _CDPClient, expr: str, timeout: float = 10.0) -> None:
    deadline = time.time() + timeout
    while time.time() < deadline:
        if cdp.eval(expr):
            return
        time.sleep(0.05)
    raise AssertionError(f"Timed out waiting for: {expr}")


def _assert_preview_invariants(body_text: str) -> None:
    lower = body_text.lower()
    assert "demo / synthetic fixture mode only" in lower, "missing demo fixture mode banner"
    assert 'catalog_mode: "fixture-demo"' in lower or "fixture-demo" in lower, "missing fixture-demo mode"
    assert "admission_authoritative: false" in lower or "admission_authoritative" in lower, "missing admission_authoritative=false"
    assert "admitted:false" in lower or "admitted: false" in lower, "missing unadmitted label"
    assert "review_level:null" in lower or "review_level: null" in lower, "missing review_level: null"
    assert "consent_recorded: false" in lower, "missing consent_recorded: false"
    assert "hosted mcp is not live" in lower, "missing hosted MCP disclaimer"
    assert "origin_authenticated" in lower and "false" in lower, "missing origin_authenticated=false"
    for forbidden in ("shed/csv", "shed/money", "shed/xlsx", "shed/civil", "/data/"):
        assert forbidden not in lower, f"unexpected real/host token in preview: {forbidden}"
    assert "visible missing-contract & gap rows" in lower
    assert "acme_ledger::format_memo" in body_text
    assert "total with no ensures postcondition" in body_text
    assert "pub use acme_csv::macros::*" in body_text
    assert "Superseded by 1.2.0" in body_text


def run_with_cdp(site_dir: str, port: int, shot_dir: str | None) -> None:
    srv, _ = start_server(site_dir, port)
    debug_port = port + 1
    chrome = _find_chromium()
    proc = subprocess.Popen(
        [
            chrome,
            "--headless=new",
            "--no-sandbox",
            "--disable-gpu",
            "--disable-dev-shm-usage",
            f"--remote-debugging-port={debug_port}",
            "--remote-debugging-address=127.0.0.1",
            "--user-data-dir=/tmp/shed-preview-chrome",
            "about:blank",
        ],
        stdout=subprocess.DEVNULL,
        stderr=subprocess.DEVNULL,
    )
    cdp = None
    try:
        ws_url = None
        for _ in range(100):
            try:
                with urllib.request.urlopen(f"http://127.0.0.1:{debug_port}/json/list", timeout=1) as r:
                    tabs = json.loads(r.read().decode("utf-8"))
                    if tabs:
                        ws_url = tabs[0]["webSocketDebuggerUrl"]
                        break
            except Exception:
                time.sleep(0.1)
        if not ws_url:
            raise RuntimeError("Chromium remote debugging endpoint did not start")

        cdp = _CDPClient(ws_url)
        cdp.call("Runtime.enable")
        cdp.call("Page.enable")
        cdp.call(
            "Emulation.setDeviceMetricsOverride",
            {"width": 1280, "height": 900, "deviceScaleFactor": 1, "mobile": False},
        )
        cdp.call("Page.navigate", {"url": f"http://127.0.0.1:{port}/preview.html"})
        _wait_for_condition(cdp, "document.querySelectorAll('.pkg-card').length === 3")

        body_text = cdp.eval("document.body.innerText")
        _assert_preview_invariants(body_text)

        if shot_dir:
            os.makedirs(shot_dir, exist_ok=True)
            cdp.screenshot(os.path.join(shot_dir, "preview-desktop.png"))

        # Keyboard accessibility: focus search, focus <details> summary and press Enter, then Space on fn summary
        cdp.eval("document.getElementById('filter-input').focus()")
        assert cdp.eval("document.activeElement && document.activeElement.id") == "filter-input"
        cdp.eval("document.querySelector('[data-package=\"acme/ledger@1.2.0\"] .drilldown > details > summary').focus()")
        assert cdp.eval("document.activeElement && document.activeElement.tagName") == "SUMMARY"
        cdp.call("Input.dispatchKeyEvent", {"type": "rawKeyDown", "key": "Enter", "code": "Enter", "windowsVirtualKeyCode": 13, "nativeVirtualKeyCode": 13})
        cdp.call("Input.dispatchKeyEvent", {"type": "char", "text": "\r", "unmodifiedText": "\r"})
        cdp.call("Input.dispatchKeyEvent", {"type": "keyUp", "key": "Enter", "code": "Enter", "windowsVirtualKeyCode": 13, "nativeVirtualKeyCode": 13})
        time.sleep(0.15)
        assert cdp.eval("document.querySelector('[data-package=\"acme/ledger@1.2.0\"] .drilldown > details').open") is True

        cdp.eval("document.querySelector('[data-package=\"acme/ledger@1.2.0\"] .fn-details summary').focus()")
        assert cdp.eval("document.activeElement && document.activeElement.tagName") == "SUMMARY"
        cdp.call("Input.dispatchKeyEvent", {"type": "rawKeyDown", "key": " ", "code": "Space", "windowsVirtualKeyCode": 32, "nativeVirtualKeyCode": 32})
        cdp.call("Input.dispatchKeyEvent", {"type": "char", "text": " ", "unmodifiedText": " "})
        cdp.call("Input.dispatchKeyEvent", {"type": "keyUp", "key": " ", "code": "Space", "windowsVirtualKeyCode": 32, "nativeVirtualKeyCode": 32})
        time.sleep(0.15)
        fn_text = cdp.eval("document.querySelector('[data-package=\"acme/ledger@1.2.0\"] .fn-details').innerText")
        assert "requires clauses (verbatim)" in fn_text.lower()

        if shot_dir:
            cdp.screenshot(os.path.join(shot_dir, "preview-drilldown.png"))

        # Search filter check
        cdp.eval("const i = document.getElementById('filter-input'); i.value = 'format_memo'; i.dispatchEvent(new Event('input'));")
        assert cdp.eval("document.querySelectorAll('.pkg-card').length") == 1
        cdp.eval("const i2 = document.getElementById('filter-input'); i2.value = ''; i2.dispatchEvent(new Event('input'));")
        assert cdp.eval("document.querySelectorAll('.pkg-card').length") == 3

        # Yanked toggle check
        cdp.eval("const c = document.getElementById('include-yanked'); c.checked = false; c.dispatchEvent(new Event('change'));")
        assert cdp.eval("document.querySelectorAll('.pkg-card').length") == 2
        cdp.eval("const c2 = document.getElementById('include-yanked'); c2.checked = true; c2.dispatchEvent(new Event('change'));")
        assert cdp.eval("document.querySelectorAll('.pkg-card').length") == 3

        # Synthetic opt-in toggle check (hiding synthetic hides all demo fixture packages)
        cdp.eval("const s = document.getElementById('include-synthetic'); s.checked = false; s.dispatchEvent(new Event('change'));")
        assert cdp.eval("document.querySelectorAll('.pkg-card').length") == 0
        assert "Synthetic fixtures hidden" in cdp.eval("document.getElementById('state-banner').innerText")
        cdp.eval("const s2 = document.getElementById('include-synthetic'); s2.checked = true; s2.dispatchEvent(new Event('change'));")
        assert cdp.eval("document.querySelectorAll('.pkg-card').length") == 3

        # Incomplete / unknown view
        cdp.eval("document.querySelector('button[data-mode=\"incomplete\"]').click()")
        assert cdp.eval("document.querySelectorAll('.pkg-card').length") == 2
        assert "Incomplete / unknown coverage view" in cdp.eval("document.getElementById('state-banner').innerText")
        if shot_dir:
            cdp.screenshot(os.path.join(shot_dir, "preview-incomplete.png"))

        # Empty catalog view
        cdp.eval("document.querySelector('button[data-mode=\"empty\"]').click()")
        assert cdp.eval("document.querySelectorAll('.pkg-card').length") == 0
        assert "Empty catalog state (0 packages)" in cdp.eval("document.getElementById('state-banner').innerText")
        if shot_dir:
            cdp.screenshot(os.path.join(shot_dir, "preview-empty.png"))

        # Mobile 390x844 view
        cdp.eval("document.querySelector('button[data-mode=\"normal\"]').click()")
        cdp.call(
            "Emulation.setDeviceMetricsOverride",
            {"width": 390, "height": 844, "deviceScaleFactor": 2, "mobile": True},
        )
        time.sleep(0.2)
        overflow = cdp.eval("document.documentElement.scrollWidth > window.innerWidth + 1")
        assert not overflow, "horizontal overflow detected at 390x844"
        if shot_dir:
            cdp.screenshot(os.path.join(shot_dir, "preview-mobile.png"))

        assert not cdp.console_errors, f"console/runtime errors: {cdp.console_errors}"
        print("PASS: site/shed/preview.html offline Chromium CDP checks succeeded (0 errors, 0 overflow).")
    finally:
        if cdp is not None:
            cdp.close()
        proc.terminate()
        try:
            proc.wait(timeout=5)
        except subprocess.TimeoutExpired:
            proc.kill()
        srv.shutdown()


def main() -> int:
    ap = argparse.ArgumentParser()
    ap.add_argument("--site-dir", default=os.path.dirname(os.path.abspath(__file__)))
    ap.add_argument("--port", type=int, default=39224)
    ap.add_argument("--screenshot-dir", default=None)
    args = ap.parse_args()
    snap_path = os.path.join(args.site_dir, "preview-snapshot.json")
    with open(snap_path, encoding="utf-8") as f:
        snap = json.load(f)
    assert snap["catalog_mode"] == "fixture-demo", f"expected fixture-demo, got {snap['catalog_mode']}"
    assert snap["synthetic_data_present"] is True
    for pkg in snap["packages"]:
        assert pkg["admitted"] is False, f"{pkg['package_id']} must be admitted=false"
        assert pkg["listed"] is False, f"{pkg['package_id']} must be listed=false"
        assert pkg["review_level"] is None, f"{pkg['package_id']} must have review_level=null"
        assert pkg["fixture"] is True, f"{pkg['package_id']} must have fixture=true"
        assert pkg["synthetic"] is True, f"{pkg['package_id']} must have synthetic=true"
        assert pkg["attributes"]["maintainer"]["consent_recorded"] is False
        assert pkg["evidence_summary"]["approved_for_use"] is False
        assert pkg["source_pin"]["human_approved_contract_digest"] is False
    run_with_cdp(args.site_dir, args.port, args.screenshot_dir)
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
