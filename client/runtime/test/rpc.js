"use strict";
// node test/rpc.js runtime.js
// Cascabel._call against DESIGN-SERVER-CALLS.md §5.2: first with a fake `fetch` (every row of
// the table, tampered replies, the stale rule with a fake sessionStorage/location), then live
// against test/fake_server.js over real HTTP (Node's fetch).
const path = require("path");
const C = require(path.resolve(process.argv[2] || "src/runtime.js"));
const fake = require("./fake_server.js");
const P = C.prim;
const nodeFetch = globalThis.fetch;

let n = 0, bad = 0;
function check(what, got, want) {
  n++;
  const g = JSON.stringify(got), w = JSON.stringify(want);
  if (g !== w) { bad++; console.log("FAIL " + what + "\n  got:  " + g + "\n  want: " + w); }
}
const dec = (v) => (P.vRec(v) && P.vInt(v, "count", 0, 9007199254740991)) ? { count: v.count } : null;
const proc = { n: "save_lap", u: "/_cascabel/rpc/save_lap", w: 1, s: "7144cc62abb20877", dec };
const callP = (pr, args) => new Promise((resolve) => {
  let done = false;
  C._call(pr, args, (ok, p) => { done = true; resolve([ok, p]); });
  setTimeout(() => { if (!done) resolve("no answer"); }, 1500);
});

let reply = null, seen = [];
function fakeFetch(url, init) {
  seen.push([url, init]);
  if (reply === "network") return Promise.reject(new TypeError("network"));
  return Promise.resolve({ status: reply[0], text: () => Promise.resolve(reply[1]) });
}
const store = new Map();
let reloads = 0;
let clock = 1e12;

(async function () {
  // ---------------------------------------------------------------- fake fetch
  globalThis.fetch = fakeFetch;
  const rows = [
    ["200 ok", [200, '{"ok":{"count":3}}'], [true, { count: 3 }]],
    ["200 ok, extra fields dropped", [200, '{"ok":{"count":3,"evil":1,"__proto__":{"x":1}}}'], [true, { count: 3 }]],
    ["200 tampered: count a string", [200, '{"ok":{"count":"3"}}'], [false, { e: 5, i: [] }]],
    ["200 tampered: count out of bounds", [200, '{"ok":{"count":-1}}'], [false, { e: 5, i: [] }]],
    ["200 tampered: count a fraction", [200, '{"ok":{"count":1.5}}'], [false, { e: 5, i: [] }]],
    ["200 tampered: ok missing", [200, '{"okay":{"count":3}}'], [false, { e: 5, i: [] }]],
    ["200 tampered: ok inherited", [200, '{}'], [false, { e: 5, i: [] }]],
    ["200 tampered: an array", [200, '[{"count":3}]'], [false, { e: 5, i: [] }]],
    ["422 invalid", [422, '{"err":"invalid","issues":[["elapsed_ms","too_small","too_small"],["","malformed","malformed"]]}'],
      [false, { e: 1, i: [["elapsed_ms", "too_small", "too_small"], ["", "malformed", "malformed"]] }]],
    ["422 invalid, junk issues dropped", [422, '{"err":"invalid","issues":[["a","b"],["a","b","c","d"],[1,"b","c"],"x",["f","c","m"]]}'],
      [false, { e: 1, i: [["f", "c", "m"]] }]],
    ["422 invalid, issues not a list", [422, '{"err":"invalid","issues":"x"}'], [false, { e: 1, i: [] }]],
    ["403 forbidden", [403, '{"err":"forbidden"}'], [false, { e: 2, i: [] }]],
    ["404 not_found", [404, '{"err":"not_found"}'], [false, { e: 3, i: [] }]],
    ["409 conflict", [409, '{"err":"conflict"}'], [false, { e: 4, i: [] }]],
    ["400 bad_request", [400, '{"err":"bad_request"}'], [false, { e: 5, i: [] }]],
    ["415 bad_request", [415, '{"err":"bad_request"}'], [false, { e: 5, i: [] }]],
    ["500 internal", [500, '{"err":"internal"}'], [false, { e: 5, i: [] }]],
    ["status and body disagree (200 forbidden)", [200, '{"err":"forbidden"}'], [false, { e: 5, i: [] }]],
    ["status and body disagree (403 conflict)", [403, '{"err":"conflict"}'], [false, { e: 5, i: [] }]],
    ["unknown err", [418, '{"err":"teapot"}'], [false, { e: 5, i: [] }]],
    ["err is constructor", [409, '{"err":"constructor"}'], [false, { e: 5, i: [] }]],
    ["non-JSON body (a proxy's HTML)", [502, "<html>bad gateway</html>"], [false, { e: 5, i: [] }]],
    ["empty body", [200, ""], [false, { e: 5, i: [] }]],
    ["network error", "network", [false, { e: 5, i: [] }]],
    ["stale without sessionStorage (Node): e 5", [409, '{"err":"stale"}'], [false, { e: 5, i: [] }]],
  ];
  for (const [what, r, want] of rows) { reply = r; check(what, await callP(proc, { elapsed_ms: 1500 }), want); }
  const many = JSON.stringify({ err: "invalid", issues: Array.from({ length: 100 }, (_, k) => ["f" + k, "c", "m"]) });
  reply = [422, many];
  const r100 = await callP(proc, { elapsed_ms: 1 });
  check("at most 64 issues", r100[1].i.length, 64);
  reply = [200, '{"ok":{"count":1}}'];
  seen = [];
  await callP(proc, { elapsed_ms: 1500, s: "a\u00e9" }); // arguments come from a model, whose strings are well-formed (enter)
  const [url, init] = seen[0];
  check("request: url", url, "/_cascabel/rpc/save_lap");
  check("request: method, credentials", [init.method, init.credentials], ["POST", "same-origin"]);
  check("request: headers", init.headers, { "Content-Type": "application/json", "X-Cascabel-Sig": "7144cc62abb20877" });
  check("request: body", init.body, '{"elapsed_ms":1500,"s":"a\u00e9"}');
  // Strings in a reply are made well-formed on parse.
  const strProc = { u: "/x", s: "0", dec: (v) => (P.vRec(v) && P.vStr(v, "s", 8)) ? { s: v.s } : null };
  reply = [200, '{"ok":{"s":"a\\ud800b"}}'];
  check("reply: a lone surrogate becomes U+FFFD", await callP(strProc, {}), [true, { s: "a\ufffdb" }]);
  reply = [200, '{"ok":{"s":"\\u00e9\\u00e9\\u00e9\\u00e9\\u00e9"}}'];
  check("reply: vStr counts UTF-8 bytes (10 > 8)", await callP(strProc, {}), [false, { e: 5, i: [] }]);

  // The stale rule: reload once; a second stale within 10 s is e 5; after 10 s, reload again.
  globalThis.sessionStorage = { getItem: (k) => (store.has(k) ? store.get(k) : null), setItem: (k, v) => store.set(k, String(v)) };
  globalThis.location = { reload: () => { reloads++; } };
  const realNow = Date.now;
  Date.now = () => clock;
  reply = [409, '{"err":"stale"}'];
  check("stale: first time reloads and answers nothing", await callP(proc, { elapsed_ms: 1 }), "no answer");
  check("stale: one reload", reloads, 1);
  check("stale: the time is stored", store.get("cascabel-stale"), String(clock));
  clock += 9000;
  check("stale: again within 10 s is e 5", await callP(proc, { elapsed_ms: 1 }), [false, { e: 5, i: [] }]);
  check("stale: no second reload", reloads, 1);
  clock += 2000;
  check("stale: after 10 s it reloads again", await callP(proc, { elapsed_ms: 1 }), "no answer");
  check("stale: two reloads", reloads, 2);
  globalThis.sessionStorage = { getItem: () => { throw new Error("denied"); } };
  check("stale: sessionStorage throws: e 5, no reload", await callP(proc, { elapsed_ms: 1 }), [false, { e: 5, i: [] }]);
  check("stale: still two reloads", reloads, 2);
  Date.now = realNow;
  delete globalThis.sessionStorage;
  delete globalThis.location;

  // ---------------------------------------------------------------- live, fake_server.js
  const srv = await fake.start({ port: Number(process.env.PORT || 0) });
  const base = "http://127.0.0.1:" + srv.port;
  check("fake server: save_lap hash is the §2.3 vector", srv.procs.save_lap.hash, "7144cc62abb20877");
  check("fake server: laps hash is the §2.3 vector", srv.chans.laps.hash, "975604f5868c7ef3");
  check("fnv1a of the empty text", fake.fnv1a(""), "cbf29ce484222325");
  globalThis.fetch = (u, init) => nodeFetch(new URL(u, base).href, init);
  check("live: save_lap", await callP(proc, { elapsed_ms: 1500 }), [true, { count: 1 }]);
  check("live: save_lap again", await callP(proc, { elapsed_ms: 2500 }), [true, { count: 2 }]);
  check("live: too small", await callP(proc, { elapsed_ms: -1 }), [false, { e: 1, i: [["elapsed_ms", "too_small", "too_small"]] }]);
  check("live: too large", await callP(proc, { elapsed_ms: 31536000001 }), [false, { e: 1, i: [["elapsed_ms", "too_large", "too_large"]] }]);
  check("live: unknown and missing", await callP(proc, { x: 1 }),
    [false, { e: 1, i: [["x", "unknown_field", "unknown_field"], ["elapsed_ms", "required", "required"]] }]);
  check("live: wrong type", await callP(proc, { elapsed_ms: "1" }), [false, { e: 1, i: [["elapsed_ms", "wrong_type", "wrong_type"]] }]);
  check("live: stale hash (no sessionStorage: e 5)", await callP(Object.assign({}, proc, { s: "0000000000000000" }), { elapsed_ms: 1 }), [false, { e: 5, i: [] }]);
  const ask = { n: "ask", u: "/_cascabel/rpc/ask", w: 0, s: srv.procs.ask.hash, dec };
  const asks = [[0, [true, { count: 0 }]], [1, [false, { e: 2, i: [] }]], [2, [false, { e: 3, i: [] }]], [3, [false, { e: 4, i: [] }]],
    [4, [false, { e: 1, i: [["s", "too_short", "Say more."]] }]], [5, [false, { e: 5, i: [] }]], [7, [true, { count: 7 }]]];
  for (const [k, want] of asks) check("live: ask n=" + k, await callP(ask, { n: k, s: "\u00e9\u00e9\u00e9\u00e9" }), want);
  check("live: ask s too long (9 bytes)", await callP(ask, { n: 0, s: "\u00e9\u00e9\u00e9\u00e9a" }), [false, { e: 1, i: [["s", "too_long", "too_long"]] }]);
  check("live: unknown procedure is 404, non-JSON (e 5)", await callP({ u: "/_cascabel/rpc/nope", s: "x", dec }, {}), [false, { e: 5, i: [] }]);
  // Raw protocol checks on the fake (what the runtime never sends).
  const raw = async (init) => { const r = await nodeFetch(base + "/_cascabel/rpc/save_lap", init); return [r.status, await r.text()]; };
  const h = { "Content-Type": "application/json", "X-Cascabel-Sig": proc.s };
  check("raw: cross-site 403", await raw({ method: "POST", headers: Object.assign({ "Sec-Fetch-Site": "cross-site" }, h), body: "{}" }), [403, '{"err":"forbidden"}']);
  check("raw: no sig 409 stale", await raw({ method: "POST", headers: { "Content-Type": "application/json" }, body: "{}" }), [409, '{"err":"stale"}']);
  check("raw: form body 415", await raw({ method: "POST", headers: { "Content-Type": "text/plain", "X-Cascabel-Sig": proc.s }, body: "{}" }), [415, '{"err":"bad_request"}']);
  check("raw: bad JSON 400", await raw({ method: "POST", headers: h, body: "{" }), [400, '{"err":"bad_request"}']);
  check("raw: too deep 400", await raw({ method: "POST", headers: h, body: '{"a":{"b":{"c":{}}}}' }), [400, '{"err":"bad_request"}']);
  check("raw: GET 405", (await raw({ method: "GET" }))[0], 405);
  srv.close();
  console.log("rpc: " + n + " checks, " + bad + " failures");
  process.exit(bad === 0 ? 0 : 1);
})();
