"use strict";
// Raw-socket WebSocket tests against the Rattle-built `server_check --serve PORT 1000`
// (WebSocket idle limit 3 s). Each case opens its own TCP connection, does the opening
// handshake by hand, sends one hand-built frame, and checks the server's answer: the close
// code it sends (RFC 6455 §7.4), a pong, or an HTTP refusal of the handshake.
//
//   node ws_raw.js PORT
const net = require("net");
const crypto = require("crypto");
const port = Number(process.argv[2]);
const CH = "laps.975604f5868c7ef3";
const GUID = "258EAFA5-E914-47DA-95CA-C5AB0DC85B11";

let n = 0, bad = 0;
function check(what, ok, detail) {
  n++;
  if (!ok) { bad++; console.log("FAIL " + what + (detail ? ": " + detail : "")); } else console.log("ok   " + what);
}

/// A client frame: FIN/opcode byte as given, masked with a fixed key, with `len` (default:
/// the payload's length) written in the shortest form unless `form` forces one.
function frame(first, payload, opts) {
  opts = opts || {};
  const p = Buffer.from(payload);
  const len = opts.len === undefined ? p.length : opts.len;
  const maskBit = opts.unmasked ? 0 : 0x80;
  let head;
  if (len < 126) head = Buffer.from([first, maskBit | len]);
  else if (len < 65536) { head = Buffer.alloc(4); head[0] = first; head[1] = maskBit | 126; head.writeUInt16BE(len, 2); }
  else { head = Buffer.alloc(10); head[0] = first; head[1] = maskBit | 127; head.writeBigUInt64BE(BigInt(len), 2); }
  if (opts.unmasked) return Buffer.concat([head, p]);
  const key = Buffer.from([0x11, 0x22, 0x33, 0x44]);
  const body = Buffer.alloc(p.length);
  for (let i = 0; i < p.length; i++) body[i] = p[i] ^ key[i % 4];
  return Buffer.concat([head, key, body]);
}

/// Parses the server's (unmasked) frames out of `buf`.
function frames(buf) {
  const out = [];
  let i = 0;
  while (i + 2 <= buf.length) {
    const op = buf[i] & 15, fin = buf[i] >> 7, masked = buf[i + 1] >> 7;
    let len = buf[i + 1] & 127, at = i + 2;
    if (len === 126) { if (at + 2 > buf.length) break; len = buf.readUInt16BE(at); at += 2; }
    else if (len === 127) { if (at + 8 > buf.length) break; len = Number(buf.readBigUInt64BE(at)); at += 8; }
    if (at + len > buf.length) break;
    out.push({ op, fin, masked, data: buf.subarray(at, at + len) });
    i = at + len;
  }
  return out;
}

/// Connects, sends the handshake (`headers` override the defaults), and resolves with
/// { status, head, sock, rest } once the response head is in.
function handshake(query, headers) {
  return new Promise((resolve, reject) => {
    const key = crypto.randomBytes(16).toString("base64");
    const h = Object.assign({
      Host: "127.0.0.1:" + port, Upgrade: "websocket", Connection: "Upgrade",
      "Sec-WebSocket-Key": key, "Sec-WebSocket-Version": "13",
    }, headers || {});
    const sock = net.connect(port, "127.0.0.1");
    let buf = Buffer.alloc(0);
    const onData = (d) => {
      buf = Buffer.concat([buf, d]);
      const end = buf.indexOf("\r\n\r\n");
      if (end < 0) return;
      sock.removeListener("data", onData);
      const head = buf.subarray(0, end).toString("latin1");
      const status = Number(head.split(" ")[1]);
      const accept = crypto.createHash("sha1").update(h["Sec-WebSocket-Key"] + GUID).digest("base64");
      resolve({ status, head, sock, rest: buf.subarray(end + 4), accept });
    };
    sock.on("data", onData);
    sock.on("error", reject);
    sock.on("connect", () => {
      let text = "GET /_cascabel/events?" + query + " HTTP/1.1\r\n";
      for (const k of Object.keys(h)) if (h[k] !== null) text += k + ": " + h[k] + "\r\n";
      sock.write(text + "\r\n");
    });
  });
}

/// Collects frames until the server closes the TCP connection (or `ms` passes).
function collect(sock, rest, ms) {
  return new Promise((resolve) => {
    let buf = Buffer.from(rest);
    const done = () => { clearTimeout(t); resolve({ frames: frames(buf), ended }); };
    let ended = false;
    sock.on("data", (d) => {
      buf = Buffer.concat([buf, d]);
      // Answer the server's close, as a client must, so the server can finish.
      for (const f of frames(buf)) if (f.op === 8 && !sock.__closed) { sock.__closed = true; sock.end(frame(0x88, f.data.subarray(0, 2))); }
    });
    sock.on("end", () => { ended = true; done(); });
    sock.on("close", () => { ended = true; done(); });
    const t = setTimeout(() => { sock.destroy(); done(); }, ms);
  });
}

const closeCode = (fs) => {
  const c = fs.find((f) => f.op === 8);
  return c ? (c.data.length >= 2 ? c.data.readUInt16BE(0) : 0) : null;
};

async function closedWith(what, bytes, want) {
  const hs = await handshake("ch=" + CH);
  check(what + ": handshake 101", hs.status === 101, hs.head.split("\r\n")[0]);
  hs.sock.write(bytes);
  const got = await collect(hs.sock, hs.rest, 4000);
  const code = closeCode(got.frames);
  check(what + ": closed with " + want, code === want && got.ended, "close code " + code + ", connection ended " + got.ended);
}

(async function () {
  // The handshake itself.
  const ok = await handshake("ch=" + CH);
  const lines = ok.head.split("\r\n");
  check("101 status line", lines[0] === "HTTP/1.1 101 Switching Protocols", lines[0]);
  check("Upgrade: websocket", lines.includes("Upgrade: websocket"));
  check("Connection: Upgrade", lines.includes("Connection: Upgrade"));
  check("Sec-WebSocket-Accept matches Node's SHA-1", lines.includes("Sec-WebSocket-Accept: " + ok.accept), ok.head);
  check("no subprotocol chosen", !/sec-websocket-protocol/i.test(ok.head));
  // A ping gets a pong with the same payload; then a clean close.
  ok.sock.write(frame(0x89, "are you there"));
  ok.sock.write(frame(0x88, Buffer.from([0x03, 0xe8])));
  const okFrames = await collect(ok.sock, ok.rest, 3000);
  const texts = okFrames.frames.filter((f) => f.op === 1).map((f) => f.data.toString());
  check("first message is the resync", /^id: \d+\.\d+\nevent: resync\ndata: 1$/.test(texts[0] || ""), JSON.stringify(texts));
  const pong = okFrames.frames.find((f) => f.op === 10);
  check("ping answered with a pong carrying the payload", !!pong && pong.data.toString() === "are you there");
  check("server frames are unmasked and final", okFrames.frames.every((f) => f.masked === 0 && f.fin === 1));
  check("close 1000 answered with close 1000", closeCode(okFrames.frames) === 1000 && okFrames.ended);

  // Refused handshakes (plain HTTP answers, no upgrade).
  const v8 = await handshake("ch=" + CH, { "Sec-WebSocket-Version": "8" });
  check("version 8: 426 naming version 13", v8.status === 426 && /\r\nSec-WebSocket-Version: 13\r\n/.test(v8.head + "\r\n"), v8.head);
  v8.sock.destroy();
  const badKey = await handshake("ch=" + CH, { "Sec-WebSocket-Key": "not-a-key" });
  check("malformed key: 400", badKey.status === 400, badKey.head.split("\r\n")[0]);
  badKey.sock.destroy();
  const evil = await handshake("ch=" + CH, { Origin: "http://evil.example" });
  check("foreign Origin: 403", evil.status === 403, evil.head.split("\r\n")[0]);
  evil.sock.destroy();
  const site = await handshake("ch=" + CH, { "Sec-Fetch-Site": "cross-site" });
  check("Sec-Fetch-Site cross-site: 403", site.status === 403, site.head.split("\r\n")[0]);
  site.sock.destroy();
  const own = await handshake("ch=" + CH, { Origin: "http://127.0.0.1:" + port });
  check("own Origin: 101", own.status === 101, own.head.split("\r\n")[0]);
  own.sock.destroy();

  // In-band refusals: 101, one text message, close 1008.
  for (const [what, query, text] of [["stale hash", "ch=laps.0000000000000000", "event: stale\ndata: 1"],
                                      ["denied channel", "ch=secret.11f14bc7c99ad85d", "event: denied\ndata: 1"]]) {
    const hs = await handshake(query);
    const got = await collect(hs.sock, hs.rest, 3000);
    const t = got.frames.filter((f) => f.op === 1).map((f) => f.data.toString());
    check(what + ": in-band message", hs.status === 101 && t.length === 1 && t[0] === text, JSON.stringify(t));
    check(what + ": then close 1008", closeCode(got.frames) === 1008 && got.ended);
  }

  // Malformed client frames.
  await closedWith("unmasked client frame", frame(0x89, "x", { unmasked: true }), 1002);
  await closedWith("oversized frame (5000 > 4096)", frame(0x82, Buffer.alloc(5000)), 1009);
  await closedWith("text that is not UTF-8", frame(0x81, Buffer.from([0x68, 0xc0, 0x80])), 1007);
  await closedWith("UTF-8 cut at the final fragment", Buffer.concat([frame(0x01, Buffer.from([0xe2, 0x82])), frame(0x80, Buffer.alloc(0))]), 1007);
  await closedWith("reserved bit RSV1", frame(0xc1, "x"), 1002);
  await closedWith("reserved opcode 3", frame(0x83, "x"), 1002);
  await closedWith("fragmented ping (FIN clear)", frame(0x09, "x"), 1002);
  await closedWith("ping longer than 125", frame(0x89, Buffer.alloc(126)), 1002);
  await closedWith("close code 1005 (reserved)", frame(0x88, Buffer.from([0x03, 0xed])), 1002);
  await closedWith("close code 999", frame(0x88, Buffer.from([0x03, 0xe7])), 1002);
  await closedWith("close with a one-byte payload", frame(0x88, Buffer.from([0x03])), 1002);
  await closedWith("close reason not UTF-8", frame(0x88, Buffer.from([0x03, 0xe8, 0xff])), 1007);
  await closedWith("continuation with no message", frame(0x80, "x"), 1002);
  await closedWith("16-bit length not minimal", (function () {
    const f = Buffer.from([0x82, 0x80 | 126, 0, 5, 1, 2, 3, 4, 0, 0, 0, 0, 0]); return f; })(), 1002);
  await closedWith("a whole text message from the client", frame(0x81, "resume 1.2"), 1008);
  await closedWith("a fragmented text message from the client", Buffer.concat([frame(0x01, "res"), frame(0x80, "ume")]), 1008);

  // Idle: answer nothing (not even the pings) and the server closes with 1001 after
  // 3 × the heartbeat (3 s here).
  const idle = await handshake("ch=" + CH);
  const t0 = Date.now();
  const idleGot = await collect(idle.sock, idle.rest, 8000);
  const took = Date.now() - t0;
  const pings = idleGot.frames.filter((f) => f.op === 9).length;
  check("idle client: pings sent with heartbeats", pings >= 2, pings + " pings");
  check("idle client: closed with 1001 after about 3 s", closeCode(idleGot.frames) === 1001 && took >= 2800 && took < 5000, "code " + closeCode(idleGot.frames) + " after " + took + " ms");

  console.log("ws_raw: " + n + " checks, " + bad + " failed");
  process.exit(bad ? 1 : 0);
})().catch((e) => { console.log("FAIL exception " + (e && e.stack || e)); process.exit(1); });
