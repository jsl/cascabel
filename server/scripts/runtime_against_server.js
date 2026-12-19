"use strict";
// The client runtime (client/runtime/src/runtime.js, another lane) against THIS lane's
// Rattle-built server, over real sockets: `Cascabel._call` for every row of §5.2 that a
// handler can produce, and `Cascabel._push` over client/runtime/test/es_shim.js for live
// events, a resync, and reconnect-with-cursor after a write it missed.
//
//   node runtime_against_server.js RUNTIME_JS ES_SHIM_JS http://127.0.0.1:PORT
const path = require("path");
const [runtimePath, shimPath, base] = process.argv.slice(2);
const C = require(path.resolve(runtimePath));
globalThis.EventSource = require(path.resolve(shimPath))(base);
const realFetch = globalThis.fetch;
globalThis.fetch = (url, opts) => realFetch(new URL(url, base).href, opts);
const P = C.prim;

let n = 0, bad = 0;
function check(what, got, want) {
  n++;
  const g = JSON.stringify(got), w = JSON.stringify(want);
  if (g !== w) { bad++; console.log("FAIL " + what + "\n  got:  " + g + "\n  want: " + w); }
}
const tick = (ms) => new Promise((r) => setTimeout(r, ms || 0));
// What client_js emits for save_lap / laps (§4).
const dec = (v) => (P.vRec(v) && P.vInt(v, "count", 0, 9007199254740991)) ? { count: v.count } : null;
const saveLap = { n: "save_lap", u: "/_cascabel/rpc/save_lap", w: 1, s: "7144cc62abb20877", dec };
const laps = { n: "laps", s: "975604f5868c7ef3", dec };
const call = (pr, args) => new Promise((done) => C._call(pr, args, (ok, v) => done([ok, v])));

(async function () {
  const first = await call(saveLap, { elapsed_ms: 1 });
  check("call ok", first[0] === true && typeof first[1].count === "number", true);
  const count0 = first[1].count;
  check("422", await call(saveLap, { elapsed_ms: -1 }), [false, { e: 1, i: [["elapsed_ms", "too_small", "too_small"]] }]);
  check("422 handler", await call(saveLap, { elapsed_ms: 9 }), [false, { e: 1, i: [["elapsed_ms", "not_lucky", "Pick another number."]] }]);
  check("403", await call(saveLap, { elapsed_ms: 7 }), [false, { e: 2, i: [] }]);
  check("404", await call(saveLap, { elapsed_ms: 8 }), [false, { e: 3, i: [] }]);
  check("409 conflict", await call(saveLap, { elapsed_ms: 13 }), [false, { e: 4, i: [] }]);
  check("500", await call(saveLap, { elapsed_ms: 10 }), [false, { e: 5, i: [] }]);
  check("stale (no sessionStorage in Node: fail 5)", await call({ ...saveLap, s: "0000000000000000" }, { elapsed_ms: 1 }), [false, { e: 5, i: [] }]);
  check("unknown key", await call(saveLap, { elapsed_ms: 1, x: 1 }), [false, { e: 1, i: [["x", "unknown_field", "unknown_field"]] }]);
  check("400 (fraction is fine JSON, wrong type)", await call(saveLap, { elapsed_ms: 1.5 }), [false, { e: 1, i: [["elapsed_ms", "wrong_type", "wrong_type"]] }]);
  check("tampered dec refuses the reply", await call({ ...saveLap, dec: () => null }, { elapsed_ms: 2 }), [false, { e: 5, i: [] }]);

  // Push: one island listening on laps; msg 8, resync 9.
  const given = [];
  const inst = { id: "A" };
  let active = [{ k: "laps." + laps.s, ch: laps, inst, msg: 8, rs: 9 }];
  const push = C._push(() => active, (i, tag, p) => given.push([tag, p]), null);
  push.sync();
  for (let t = 0; t < 100 && given.length < 1; t++) await tick(20);
  check("no cursor: resync first", given[0] && given[0][0], 9);
  const mine = await call(saveLap, { elapsed_ms: 3 });
  for (let t = 0; t < 100 && given.length < 2; t++) await tick(20);
  check("live event carries the count", given[1], [8, { count: mine[1].count }]);
  check("cursor advanced", /^\d+\.\d+$/.test(push.state.last), true);
  // Drop the stream, write while it is closed, reopen with since=last: exactly that event.
  const cursor = push.state.last;
  active = [];
  push.sync();
  await tick(50);
  const missed = await call(saveLap, { elapsed_ms: 4 });
  active = [{ k: "laps." + laps.s, ch: laps, inst, msg: 8, rs: 9 }];
  push.sync();
  for (let t = 0; t < 100 && given.length < 3; t++) await tick(20);
  check("replayed from " + cursor, given.slice(2), [[8, { count: missed[1].count }]]);
  check("counts consecutive", missed[1].count - count0, 3);
  push.close();
  console.log("runtime_against_server: " + (n - bad) + "/" + n + " checks passed (runtime.js _call and _push over es_shim against the Rattle-built server)");
  process.exit(bad ? 1 : 0);
})().catch((e) => { console.log("FAIL " + e.stack); process.exit(1); });
