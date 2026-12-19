"use strict";
// The WebSocket transport live, against the Rattle-built `server_check --serve PORT 1000`
// (heartbeat 1 s, at most 4 streams), with Node 24's built-in WebSocket. This script starts
// the server itself (so it can restart it) and stops it by PID.
//
//   node ws_live.js SERVER_CHECK_BIN PORT RUNTIME_JS ES_SHIM_JS
//
// A. Protocol: the same frames as SSE (ids and payloads compared with a concurrent SSE
//    stream), replay from `since`, nothing replayed from the head, another epoch → resync,
//    heartbeats, clean close, the shared subscriber cap, stale refused in band.
// B. The runtime (`Cascabel._push` in runtime.js) over WebSocket: live events; the socket
//    dropped → reconnect with backoff and replay of exactly the missed events; the server
//    restarted → reconnect and resync.
// C. Fallback to EventSource: no WebSocket at all, and WebSocket upgrades that never open.
const path = require("path");
const { spawn } = require("child_process");
const [bin, portText, runtimePath, shimPath] = process.argv.slice(2);
const port = Number(portText);
const base = "http://127.0.0.1:" + port;
const wsBase = "ws://127.0.0.1:" + port;
const LAPS = "laps.975604f5868c7ef3";
const SIG = "7144cc62abb20877";
const C = require(path.resolve(runtimePath));
const shim = require(path.resolve(shimPath));
const NodeWebSocket = globalThis.WebSocket;

let n = 0, bad = 0;
function check(what, ok, detail) {
  n++;
  if (!ok) { bad++; console.log("FAIL " + what + (detail !== undefined ? ": " + detail : "")); } else console.log("ok   " + what);
}
const sleep = (ms) => new Promise((r) => setTimeout(r, ms));
async function until(pred, ms) { const end = Date.now() + ms; while (Date.now() < end) { if (pred()) return true; await sleep(25); } return pred(); }

let server = null;
async function start() {
  server = spawn(bin, ["--serve", String(port), "1000"], { stdio: ["ignore", "ignore", "ignore"] });
  const ok = await (async () => {
    for (let i = 0; i < 100; i++) { try { await fetch(base + "/"); return true; } catch (_) { await sleep(50); } }
    return false;
  })();
  if (!ok) throw new Error("server did not start");
  console.log("     server pid " + server.pid + " on " + base);
}
async function stop() { const p = server; server = null; p.kill(); await new Promise((r) => p.once("exit", r)); console.log("     server pid " + p.pid + " stopped"); }

async function lap(ms) {
  const r = await fetch(base + "/_cascabel/rpc/save_lap", { method: "POST", body: JSON.stringify({ elapsed_ms: ms }),
    headers: { "Content-Type": "application/json", "X-Cascabel-Sig": SIG } });
  return [r.status, await r.text()];
}
async function cursor() { const t = await (await fetch(base + "/")).text(); return t.match(/cursor (\d+\.\d+)/)[1]; }

/// A raw WebSocket listener: every message parsed as {id, event, data}.
function listen(query) {
  const ws = new NodeWebSocket(wsBase + "/_cascabel/events?" + query);
  const l = { ws, msgs: [], opened: false, closed: null };
  ws.onopen = () => { l.opened = true; };
  ws.onmessage = (m) => {
    const e = { id: "", event: "", data: "" };
    for (const line of m.data.split("\n")) { const i = line.indexOf(": "); e[line.slice(0, i)] = line.slice(i + 2); }
    l.msgs.push(e);
  };
  ws.onclose = (e) => { l.closed = { code: e.code, clean: e.wasClean }; };
  ws.onerror = () => {};
  return l;
}
const nonHb = (l) => l.msgs.filter((e) => e.event !== "hb");

(async function () {
  await start();
  const epoch = (await cursor()).split(".")[0];

  // ------------------------------------------------------------------ A. protocol
  const a = listen("ch=" + LAPS);
  const sseEvents = [];
  const ES = shim(base);
  const sse = new ES("/_cascabel/events?ch=" + LAPS);
  for (const t of ["resync", "c-laps"]) sse.addEventListener(t, (e) => sseEvents.push({ id: e.lastEventId, event: t, data: e.data }));
  await until(() => a.opened && a.msgs.length >= 1 && sseEvents.length >= 1, 3000);
  for (const ms of [1000, 2000, 3000]) { const r = await lap(ms); check("lap " + ms + ": 200", r[0] === 200, r.join(" ")); }
  await until(() => nonHb(a).length >= 4 && sseEvents.length >= 4, 3000);
  const wsEvents = nonHb(a).map((e) => ({ id: e.id, event: e.event, data: e.data }));
  check("ws and SSE carried the same ids, events and payloads", JSON.stringify(wsEvents) === JSON.stringify(sseEvents),
    JSON.stringify(wsEvents) + " vs " + JSON.stringify(sseEvents));
  check("first is a resync at the head, then three c-laps", wsEvents.length === 4 && wsEvents[0].event === "resync" &&
    wsEvents.slice(1).every((e, i) => e.event === "c-laps" && e.data === JSON.stringify({ count: i + 1 })), JSON.stringify(wsEvents));
  const ids = wsEvents.map((e) => e.id);
  sse.close();
  await until(() => a.msgs.some((e) => e.event === "hb"), 2500);
  const hb = a.msgs.find((e) => e.event === "hb");
  check("a heartbeat carries the newest id", !!hb && hb.id === ids[3] && hb.data === "1", JSON.stringify(hb));
  a.ws.close(1000);
  await until(() => a.closed, 3000);
  check("client close 1000: clean close 1000", a.closed && a.closed.code === 1000 && a.closed.clean, JSON.stringify(a.closed));

  // Replay from `since`.
  const b = listen("ch=" + LAPS + "&since=" + ids[1]);
  await until(() => nonHb(b).length >= 2, 3000);
  await sleep(300);
  check("since " + ids[1] + ": exactly the two later events", JSON.stringify(nonHb(b).map((e) => e.id)) === JSON.stringify([ids[2], ids[3]]),
    JSON.stringify(b.msgs));
  b.ws.close();
  const c = listen("ch=" + LAPS + "&since=" + ids[3]);
  await until(() => c.msgs.length >= 1, 2500);
  check("since the head: nothing replayed, first message a heartbeat", c.msgs.length >= 1 && c.msgs[0].event === "hb", JSON.stringify(c.msgs));
  c.ws.close();
  const d = listen("ch=" + LAPS + "&since=1.0");
  await until(() => d.msgs.length >= 1, 2500);
  check("another epoch: resync", d.msgs.length >= 1 && d.msgs[0].event === "resync" && d.msgs[0].id === ids[3], JSON.stringify(d.msgs));
  d.ws.close();
  await until(() => d.closed && b.closed && c.closed, 3000);

  // The cap (4 streams, shared with SSE): a fifth upgrade is refused with 503, so it never opens.
  await sleep(400);
  const four = [listen("ch=" + LAPS), listen("ch=" + LAPS), listen("ch=" + LAPS), listen("ch=" + LAPS)];
  await until(() => four.every((l) => l.opened), 3000);
  const fifth = listen("ch=" + LAPS);
  await until(() => fifth.closed, 3000);
  check("four streams open", four.every((l) => l.opened));
  check("a fifth never opens (503 before the upgrade)", !fifth.opened && fifth.closed && fifth.closed.code === 1006, JSON.stringify(fifth.closed));
  four[0].ws.close();
  await until(() => four[0].closed, 3000);
  await sleep(400);
  const sixth = listen("ch=" + LAPS);
  await until(() => sixth.opened, 3000);
  check("after one closes, a new one opens", sixth.opened);
  for (const l of four.slice(1).concat([sixth])) l.ws.close();
  await until(() => four.every((l) => l.closed) && sixth.closed, 3000);

  // Stale, through the WebSocket API: one message, then the server's clean close 1008.
  const st = listen("ch=laps.0000000000000000");
  await until(() => st.closed, 3000);
  check("stale: message then clean close 1008", st.msgs.length === 1 && st.msgs[0].event === "stale" && st.closed.code === 1008 && st.closed.clean,
    JSON.stringify([st.msgs, st.closed]));

  // ------------------------------------------------------------------ B. the runtime over WebSocket
  globalThis.location = { protocol: "http:", host: "127.0.0.1:" + port };
  globalThis.EventSource = shim(base);
  const given = [];
  const laps = { n: "laps", s: "975604f5868c7ef3", dec: (v) => (C.prim.vRec(v) && C.prim.vInt(v, "count", 0, 9007199254740991)) ? { count: v.count } : null };
  const actives = () => [{ k: LAPS, ch: laps, inst: "i", msg: 7, rs: 8 }];
  const p = C._push(actives, (inst, tag, v) => given.push([tag, v]), await cursor());
  p.sync();
  await until(() => p.state.es && p.state.es.readyState === 1, 3000);
  check("runtime: the stream is a WebSocket", p.state.es instanceof NodeWebSocket);
  await lap(4000);
  await until(() => given.length >= 1, 3000);
  check("runtime: live event over WebSocket", JSON.stringify(given) === JSON.stringify([[7, { count: 4 }]]), JSON.stringify(given));
  // Drop the socket; two writes happen while it is down; the reconnect (after 2 s) replays exactly those.
  const before = p.state.last;
  p.state.es.close();
  await sleep(200);
  await lap(5000); await lap(6000);
  await until(() => given.length >= 3, 6000);
  await sleep(300);
  check("runtime: reconnect replayed exactly the missed events, no resync",
    JSON.stringify(given) === JSON.stringify([[7, { count: 4 }], [7, { count: 5 }], [7, { count: 6 }]]), JSON.stringify(given));
  check("runtime: cursor moved", p.state.last !== before && p.state.last.endsWith(".6"), before + " -> " + p.state.last);
  // Restart the server: the runtime keeps retrying with backoff, then resyncs (new epoch).
  await stop();
  await sleep(500);
  await start();
  await until(() => given.some((g) => g[0] === 8), 12000);
  check("runtime: after a server restart, reconnect and resync", given.some((g) => g[0] === 8) && p.state.es instanceof NodeWebSocket,
    JSON.stringify(given.slice(3)));
  await lap(7000);
  await until(() => given.some((g) => g[0] === 7 && g[1].count === 1), 3000);
  check("runtime: live again after the restart", given.some((g) => g[0] === 7 && g[1].count === 1), JSON.stringify(given.slice(3)));
  p.close();

  // ------------------------------------------------------------------ C. fallback to EventSource
  delete globalThis.WebSocket;
  const g2 = [];
  const p2 = C._push(actives, (inst, tag, v) => g2.push([tag, v]), await cursor());
  p2.sync();
  await until(() => p2.state.es, 1000);
  check("no WebSocket: EventSource", p2.state.es instanceof globalThis.EventSource);
  await sleep(300);
  await lap(8000);
  await until(() => g2.length >= 1, 3000);
  check("no WebSocket: event over SSE", JSON.stringify(g2) === JSON.stringify([[7, { count: 2 }]]), JSON.stringify(g2));
  p2.close();
  globalThis.WebSocket = NodeWebSocket;
  // Upgrades that never open (a port with nothing listening): after two, EventSource.
  globalThis.location = { protocol: "http:", host: "127.0.0.1:1" };
  const g3 = [];
  const p3 = C._push(actives, (inst, tag, v) => g3.push([tag, v]), await cursor());
  p3.sync();
  await until(() => p3.state.es instanceof globalThis.EventSource, 12000);
  check("two failed upgrades: EventSource", p3.state.es instanceof globalThis.EventSource, String(p3.state.wsFails));
  await sleep(300);
  await lap(9000);
  await until(() => g3.length >= 1, 3000);
  check("fallback: event over SSE", JSON.stringify(g3) === JSON.stringify([[7, { count: 3 }]]), JSON.stringify(g3));
  p3.close();

  await stop();
  console.log("ws_live: " + n + " checks, " + bad + " failed");
  process.exit(bad ? 1 : 0);
})().catch(async (e) => { console.log("FAIL exception " + (e && e.stack || e)); if (server) server.kill(); process.exit(1); });
