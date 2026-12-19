"use strict";
// node test/push.js runtime.js
// The page-level push manager of DESIGN-SERVER-CALLS.md §7.1 (Cascabel._push), first with a
// fake EventSource (URLs, listeners, replay order, resync, hb, reconnect with since=,
// channel-set changes, in-band stale/denied), then live: test/es_shim.js against
// test/fake_server.js (cursor replay with no gap, resync after a missed window and after a
// server restart, heartbeats that move the cursor, a stale channel hash).
const path = require("path");
const C = require(path.resolve(process.argv[2] || "src/runtime.js"));
const fake = require("./fake_server.js");
const P = C.prim;

let n = 0, bad = 0;
function check(what, got, want) {
  n++;
  const g = JSON.stringify(got), w = JSON.stringify(want);
  if (g !== w) { bad++; console.log("FAIL " + what + "\n  got:  " + g + "\n  want: " + w); }
}
const tick = (ms) => new Promise((r) => setTimeout(r, ms || 0));
const dec = (v) => (P.vRec(v) && P.vInt(v, "count", 0, 9007199254740991)) ? { count: v.count } : null;
const laps = { n: "laps", s: "975604f5868c7ef3", dec };
const other = { n: "other", s: "00000000000000aa", dec };

class FakeES {
  constructor(url) { this.url = url; this.readyState = 0; this.l = {}; this.closed = false; FakeES.all.push(this); }
  addEventListener(t, f) { (this.l[t] = this.l[t] || []).push(f); }
  close() { this.closed = true; this.readyState = 2; }
  fire(t, id, data) { for (const f of this.l[t] || []) f({ type: t, lastEventId: id || "", data: data === undefined ? "1" : data }); }
}
FakeES.all = [];
const last = () => FakeES.all[FakeES.all.length - 1];

(async function () {
  // ---------------------------------------------------------------- fake EventSource
  globalThis.EventSource = FakeES;
  let act = [];
  const given = [];
  const A = { id: "A" }, B = { id: "B" };
  const L = (inst, ch, msg, rs) => ({ k: ch.n + "." + ch.s, ch, inst, msg, rs });
  const push = C._push(() => act, (inst, tag, p) => given.push([inst.id, tag, p]), "1700.5");
  push.sync(); await tick();
  check("no active listen: no stream", FakeES.all.length, 0);
  act = [L(A, laps, 8, 9)];
  push.sync(); push.sync(); push.sync();
  check("opens on the next tick, not at once", FakeES.all.length, 0);
  await tick();
  check("one stream after three syncs", FakeES.all.length, 1);
  check("url: ch and since from the page cursor", last().url, "/_cascabel/events?ch=laps.975604f5868c7ef3&since=1700.5");
  act = [L(A, laps, 8, 9), L(B, laps, 3, -1)];
  push.sync(); await tick();
  check("same key set (a second island on laps): no reopen", FakeES.all.length, 1);
  const es1 = last();
  es1.fire("c-laps", "1700.6", '{"count":1}');
  es1.fire("c-laps", "1700.7", '{"count":2}');
  es1.fire("c-laps", "1700.8", '{"count":3}');
  check("events reach both listeners, in order", given.splice(0), [["A", 8, { count: 1 }], ["B", 3, { count: 1 }], ["A", 8, { count: 2 }], ["B", 3, { count: 2 }], ["A", 8, { count: 3 }], ["B", 3, { count: 3 }]]);
  check("cursor follows lastEventId", push.state.last, "1700.8");
  es1.fire("c-laps", "1700.9", '{"count":"x"}');
  es1.fire("c-laps", "1700.10", "not json");
  es1.fire("c-laps", "1700.11", '{"count":-4}');
  check("events failing dec are dropped", given.splice(0), []);
  check("...but the cursor moves past them", push.state.last, "1700.11");
  es1.fire("hb", "1700.12");
  check("hb: nothing dispatched", given.splice(0), []);
  check("hb: cursor moves", push.state.last, "1700.12");
  es1.fire("resync", "1700.40");
  check("resync: each active listen's resync tag (not -1)", given.splice(0), [["A", 9, null]]);
  check("resync: cursor moves", push.state.last, "1700.40");
  es1.readyState = 0; es1.onerror({});
  await tick(20);
  check("error with readyState 0: the browser reconnects itself", [FakeES.all.length, push.state.es === es1], [1, true]);
  push.state.delay = 10;
  es1.readyState = 2; es1.onerror({});
  check("error with readyState 2: closed for now", push.state.es, null);
  await tick(40);
  check("reopened after the delay", FakeES.all.length, 2);
  check("reopened with since=last", last().url, "/_cascabel/events?ch=laps.975604f5868c7ef3&since=1700.40");
  check("backoff doubled", push.state.delay, 20);
  last().onopen({});
  check("backoff reset on open", push.state.delay, 2000);
  es1.fire("c-laps", "1700.99", '{"count":9}');
  check("a replaced stream's events are ignored", [given.splice(0), push.state.last], [[], "1700.40"]);
  act = [L(A, laps, 8, 9), L(B, other, 4, 5)];
  push.sync(); await tick();
  check("channel set changed: one new stream", FakeES.all.length, 3);
  check("old stream closed", FakeES.all[1].closed, true);
  check("url lists both keys, sorted", last().url, "/_cascabel/events?ch=laps.975604f5868c7ef3&ch=other.00000000000000aa&since=1700.40");
  last().fire("c-other", "1700.41", '{"count":5}');
  last().fire("resync", "1700.41");
  check("other channel to B only; resync to both", given.splice(0), [["B", 4, { count: 5 }], ["A", 9, null], ["B", 5, null]]);
  act = [];
  push.sync(); await tick();
  check("no active listen: stream closed, none open", [last().closed, push.state.es, FakeES.all.length], [true, null, 3]);
  act = [L(A, laps, 8, 9)];
  push.sync(); await tick();
  const es4 = last();
  es4.fire("denied");
  check("denied: closed", [es4.closed, push.state.es], [true, null]);
  push.sync(); await tick();
  check("denied: no retry while the set is unchanged", FakeES.all.length, 4);
  act = [L(A, laps, 8, 9), L(A, other, 4, -1)];
  push.sync(); await tick();
  const es5 = last();
  es5.fire("stale");
  check("stale: closed (no sessionStorage here: no reload)", [es5.closed, push.state.es, FakeES.all.length], [true, null, 5]);
  push.close();

  // ---------------------------------------------------------------- live: es_shim + fake_server
  let srv = await fake.start({ port: Number(process.env.PORT || 0), hb: 150 });
  let base = "http://127.0.0.1:" + srv.port;
  const shim = require("./es_shim.js");
  globalThis.EventSource = shim(base);
  const nodeFetch = globalThis.fetch;
  globalThis.fetch = (u, init) => nodeFetch(new URL(u, base).href, init);
  const save = { n: "save_lap", u: "/_cascabel/rpc/save_lap", w: 1, s: "7144cc62abb20877", dec };
  const call = (ms) => new Promise((r) => C._call(save, { elapsed_ms: ms }, (ok, p) => r([ok, p])));
  const waitFor = async (what, f, ms) => {
    const end = Date.now() + (ms || 3000);
    while (Date.now() < end) { if (f()) return true; await tick(10); }
    check("timed out: " + what, false, true);
    return false;
  };
  const got = [];
  let live = [L(A, laps, 8, 9)];
  const cursor0 = srv.cursor();
  const p1 = C._push(() => live, (inst, tag, p) => got.push([tag, p]), cursor0);
  p1.sync();
  await waitFor("open", () => p1.state.es && p1.state.es.readyState === 1);
  check("live: page cursor, nothing missed: no frame", got.splice(0), []);
  check("live: call", await call(1000), [true, { count: 1 }]);
  await waitFor("event", () => got.length === 1);
  check("live: the write's event arrives", got.splice(0), [[8, { count: 1 }]]);
  check("live: cursor is E.1", p1.state.last, srv.epoch + ".1");
  // Drop the subscriber, write three times, come back with the cursor: exact replay, no resync.
  p1.close();
  check("live: three calls while away", [await call(1), await call(2), await call(3)].map((x) => x[1].count), [2, 3, 4]);
  live = [];
  p1.sync(); await tick();
  live = [L(A, laps, 8, 9)];
  p1.sync();
  await waitFor("replay", () => got.length === 3);
  check("live: replay of exactly the missed events, in order", got.splice(0), [[8, { count: 2 }], [8, { count: 3 }], [8, { count: 4 }]]);
  check("live: resyncs so far", srv.stats.resyncs, 0);
  // Heartbeat moves the cursor to the head on a quiet stream.
  srv.publish("laps", { count: 4 });
  await waitFor("published", () => got.length === 1);
  got.splice(0);
  const head = srv.cursor();
  p1.state.last = "x";
  await waitFor("hb moves the cursor", () => p1.state.last === head, 1000);
  // A cursor older than the ring: resync first.
  p1.close();
  for (let k = 0; k < 300; k++) srv.publish("laps", { count: 4 });
  live = []; p1.sync(); await tick(); live = [L(A, laps, 8, 9)]; p1.sync();
  await waitFor("resync after a missed window", () => got.length >= 1);
  check("live: 300 missed (> 256 ring): one resync", got.splice(0), [[9, null]]);
  check("live: the cursor is the head", p1.state.last, srv.cursor());
  // Server restart: a new epoch, so the old cursor does not match: resync.
  const port = srv.port;
  srv.close();
  await tick(50);
  srv = await fake.start({ port, hb: 150 });
  await waitFor("resync after restart", () => got.length >= 1, 6000);
  check("live: after a restart the browser-style reconnect gets resync", got.splice(0, 1), [[9, null]]);
  check("live: cursor in the new epoch", p1.state.last.split(".")[0], String(srv.epoch));
  check("live: and new events flow", (await call(5))[1], { count: 1 });
  await waitFor("event after restart", () => got.length >= 1);
  check("live: event after restart", got.splice(0), [[8, { count: 1 }]]);
  p1.close();
  // A channel whose hash the server does not know: in-band stale, the stream is closed.
  const p2 = C._push(() => [L(A, { n: "laps", s: "0000000000000000", dec }, 8, 9)], () => {}, null);
  p2.sync();
  await waitFor("stale refusal", () => srv.stats.refusals.length === 1);
  await waitFor("closed", () => p2.state.es === null);
  check("live: stale channel refused in-band and closed", [srv.stats.refusals, p2.state.es], [["stale"], null]);
  srv.close();
  console.log("push: " + n + " checks, " + bad + " failures");
  process.exit(bad === 0 ? 0 : 1);
})();
