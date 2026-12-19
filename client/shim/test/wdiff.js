// Differential test of the REAL shim (client/WASM-DESIGN.md §10.3):
//   node wdiff.js shim.js NAME.wasm NAME.wtrace.json [NAME.interp.json]
// Instantiates NAME.wasm with Node's WebAssembly and an EMPTY import object, mounts it through
// CascabelWasm.attach on a fake document (fakedom.js), then delivers every message of the trace
// the way a page does: a queued DISPATCH through the shim's queue, a timer tick through the
// shim's setInterval callback, a click / input / submit through a DOM event dispatched on the
// element the module put an ON on (an input event carries the message's string as the
// element's value), anything else through CascabelWasm.send. After each call it checks:
//   - the bytes the shim wrote at in_ptr equal the trace's `in` (the §5.2 encoding),
//   - snapshot() equals `model`; the island's DOM serialises to `html` (slot contents left
//     out, as render with no slots); the shim's live intervals equal `subs`; the shim's
//     active listens equal `listens`; the REFRESH / CALL / RELOAD commands of the stream equal
//     `effects`, each causing its fetch (coalesced for RELOAD); the messages the shim queued
//     equal `dispatches` (when the trace has that key),
//   - with NAME.interp.json, that V8 returned the same count and wrote byte-identical
//     streams as the reference interpreter. Accepted forms: {"steps": [{"ret", "stream"}]}
//     (client_wasm's interp_diff) or {"streams": [hex]}.
// Refused mounts: `"expect": "invalid"` or `"model": null`. Traps: `"expect": "trap"` or
// `"trap": true` (the island must stop with one logged error and no interval; the model
// stands). `"dead": true`: nothing more may reach the module. Each mount gets a fresh wrapper.
"use strict";
const fs = require("fs"), path = require("path");
const [shimPath, wasmPath, tracePath, interpPath] = process.argv.slice(2);
const C = require(path.resolve(shimPath));                    // loads with no DOM present
const { install } = require("./env.js");
const { html, event } = require("./fakedom.js");
const NONE = 0xFFFFFFFF;
const fails = [];
const check = (ok, what) => { if (!ok && fails.length < 40) fails.push(what); };
const same = (a, b) => JSON.stringify(a) === JSON.stringify(b);

async function main() {
  check(typeof CascabelWasm === "undefined" && Object.keys(C).sort().join() === "attach,mountAll,send",
    "shim: exports exactly mountAll, attach, send");
  const env = install();
  const trace = JSON.parse(fs.readFileSync(tracePath, "utf8"));
  const ij = interpPath ? JSON.parse(fs.readFileSync(interpPath, "utf8")) : null;
  const interp = ij ? (ij.steps || ij.streams.map((s) => ({ stream: s }))) : null;
  const bytes = fs.readFileSync(wasmPath);
  check(WebAssembly.validate(bytes), "module: WebAssembly.validate");
  const mod = await WebAssembly.compile(bytes);
  check(WebAssembly.Module.imports(mod).length === 0, "module: no imports");
  const real = await WebAssembly.instantiate(mod, {});
  const x = real.exports;
  // `patch`: the exact bytes of a message the shim cannot write itself (see "patched" below).
  let last = null, stepCalls = 0, patch = null;
  const inst = { exports: { memory: x.memory, snapshot: () => x.snapshot(),
    mount: (n) => (last = x.mount(n)),
    step: (n) => {
      stepCalls++;
      if (patch) { new Uint8Array(x.memory.buffer).set(patch, L.in_ptr); n = patch.length; patch = null; }
      return (last = x.step(n));
    } } };
  const dv = new DataView(x.memory.buffer), u8 = new Uint8Array(x.memory.buffer);
  const u = (at) => dv.getUint32(at, true);
  const L = { in_ptr: u(8), in_cap: u(12), out_ptr: u(16), out_cap: u(20) };
  check(["in_ptr", "in_cap", "out_ptr", "out_cap"].every((k) => L[k] === trace.layout[k]), "layout: header agrees with the trace");
  const str = (a) => Buffer.from(u8.subarray(a + 4, a + 4 + u(a))).toString("utf8");
  const rawHex = (a) => Buffer.from(u8.subarray(a + 4, a + 4 + u(a))).toString("hex");
  const entries = (n) => Array.from({ length: n }, (_, i) => [0, 1, 2, 3, 4, 5].map((k) => u(L.out_ptr + 24 * i + 4 * k)));
  const snap = () => Buffer.from(u8.subarray(L.out_ptr, L.out_ptr + x.snapshot())).toString("hex");
  const doc = env.doc;
  env.respond = (_url, init) => {
    const isRec = init && init.headers && init.headers["Content-Type"] === "application/vnd.cascabel.record";
    if (isRec) return Promise.resolve({ ok: true, status: 200, headers: { get: () => "application/vnd.cascabel.record" },
      arrayBuffer: () => Promise.resolve(new Uint8Array(0).buffer) });
    return Promise.resolve({ ok: true, status: 200, headers: { get: () => "text/html; charset=utf-8" },
      text: () => Promise.resolve("<li>refreshed</li>") });
  };

  // A page: wrapper, the three hidden inputs, and a server-rendered root whose `entries`
  // element holds one child, which a mount that builds a slot `entries` must move (ROOT).
  let kept = null;
  function wrapper() {
    const w = doc.createElement("div");
    w.setAttribute("class", "cascabel-wasm");
    for (const n of ["cascabel-wasm", "cascabel-sri", "cascabel-model"]) {
      const i = doc.createElement("input"); i.setAttribute("type", "hidden"); i.setAttribute("name", n); w.appendChild(i);
    }
    const old = doc.createElement("div"), ul = doc.createElement("ul");
    kept = doc.createElement("li");
    ul.setAttribute("id", "entries"); kept.appendChild(doc.createTextNode("kept")); ul.appendChild(kept); old.appendChild(ul);
    w.appendChild(old); doc.body.appendChild(w);
    return w;
  }
  const decode = (inb) => {
    const tag = inb.length >= 4 ? inb.readUInt32LE(0) : NONE, kind = inb.length >= 8 ? inb.readUInt32LE(4) : 0;
    const now = inb.length >= 16 ? Number(inb.readBigInt64LE(8)) : 0;
    let payload = inb.length > 16 ? new Uint8Array(inb.subarray(16)) : null;
    if (kind === 1 && inb.length === 24) payload = inb.readBigInt64LE(16);
    if (kind === 2 && inb.length >= 20 && inb.length === 20 + inb.readUInt32LE(16)) {
      const s = inb.subarray(20).toString("utf8");
      if (Buffer.from(s, "utf8").equals(inb.subarray(20))) payload = s;   // else: raw bytes
    }
    const now64 = inb.length >= 16 ? inb.readBigInt64LE(8) : 0n;
    // What the shim can write: 16 bytes or more, within in_cap, a now that is a JS number
    // exactly, and an Int payload of exactly 8 bytes when the kind says Int.
    const shim = inb.length >= 16 && inb.length <= L.in_cap && BigInt(now) === now64 && (kind !== 1 || typeof payload === "bigint");
    return { tag, kind, now, payload, shim };
  };
  const handler = (isl, ev, tag, mode) => [isl.root, ...isl.root.descendants()].find((n) => {
    const h = n["__cw" + ev];
    return h && h[0] === isl && h[1] === tag && h[2] === mode;
  });

  let isl = null, refreshes = 0, calls = 0;
  const via = {}, timerTag = new Map(), count = (k) => { via[k] = (via[k] || 0) + 1; };
  for (const [k, s] of trace.steps.entries()) {
    const at = trace.island + " step " + k + ": ";
    const inb = Buffer.from(s.in, "hex"), errs = env.errors.length, before = stepCalls, f0 = env.fetches.length;
    const refused = s.expect === "invalid" || s.model === null, trap = s.expect === "trap" || s.trap === true;
    last = null;
    if (s.call === "mount") {
      if (isl) { isl.w.remove(); isl.l = {}; for (const h of isl.t) clearInterval(h); }
      env.flush();
      env.timeouts.length = 0; timerTag.clear();
      isl = C.attach(inst, wrapper(), new Uint8Array(inb));
      if (refused) {
        check(last >>> 0 === NONE, at + "mount refused (got " + last + ")");
        check(isl.dead === true && env.errors.length === errs + 1, at + "refused mount: island stopped, one error");
      }
    } else {
      const m = decode(inb);
      env.now = m.now;
      const iv = m.kind === 0 && [...timerTag].find(([i, t]) => t === m.tag && isl.t[i] !== undefined && env.intervals.has(isl.t[i]));
      if (isl.q.length && !(m.kind === 0 && inb.length === 16 && isl.q[0][0] === m.tag)) isl.q.length = 0;
      let el;
      if (!m.shim) { count("patched"); patch = inb; C.send(isl, m.tag, 0, null); }
      else if (isl.q.length) { count("queue"); env.flush(); }
      else if (iv && inb.length === 16) { count("timer"); env.intervals.get(isl.t[iv[0]]).fn(); env.flush(); }
      else if (inb.length === 16 && m.kind === 0 && (el = handler(isl, 0, m.tag, 0))) { count("click"); el.dispatchEvent(event("click")); }
      else if (inb.length === 16 && m.kind === 0 && (el = handler(isl, 2, m.tag, 0))) { count("submit"); el.dispatchEvent(event("submit")); }
      else if (m.kind === 2 && typeof m.payload === "string" && (el = handler(isl, 1, m.tag, 1))) {
        count("input"); el.value = m.payload; el.dispatchEvent(event("input"));
      } else { count("send"); C.send(isl, m.tag, m.kind, m.payload); }
      if (s.dead) { check(stepCalls === before && isl.dead, at + "a stopped island calls nothing"); continue; }
      check(stepCalls === before + 1, at + "exactly one step call (got " + (stepCalls - before) + ")");
      check(Buffer.from(u8.subarray(L.in_ptr, L.in_ptr + inb.length)).equals(inb), at + "message bytes at in_ptr equal `in`");
    }
    if (interp) {
      const want = interp[calls];
      if (want && want.ret === "trap") check(last === null && isl.dead, at + "trapped, as in the interpreter");
      else if (want && want.ret !== undefined) check(want.ret === (last === null ? null : last >>> 0), at + "return value as the interpreter (" + last + " vs " + want.ret + ")");
      if (want && want.stream !== undefined && last !== null && last >>> 0 !== NONE) {
        check(want.stream === Buffer.from(u8.subarray(L.out_ptr, L.out_ptr + 24 * (last >>> 0))).toString("hex"), at + "stream byte-identical to the reference interpreter");
      }
    }
    calls++;
    if (refused) continue;
    if (trap) {
      check(isl.dead === true && env.errors.length === errs + 1, at + "trap: island stopped with one logged error");
      check(isl.t.every((h) => !env.intervals.has(h)), at + "trap: no interval left");
      if (s.model) check(snap() === s.model, at + "trap: the old model stands");
      continue;
    }
    check(!isl.dead && env.errors.length === errs, at + "no error (" + env.errors.slice(errs).join(" | ") + ")");
    const n = last >>> 0, eff = [], newFetches = env.fetches.slice(f0);
    let fi = 0;
    for (const e of entries(n)) {
      if (e[0] === 14) timerTag.set(e[1], e[3]);
      if (e[0] === 15) timerTag.delete(e[1]);
      if (e[0] === 17) {
        eff.push(["refresh", str(e[1]), str(e[2]), e[3] === NONE ? -1 : e[3], e[4] === NONE ? -1 : e[4]]);
        const f = newFetches[fi++];
        check(f && f.init.method === "POST" && f.init.headers["X-Cascabel-Fragment"] === "1", at + "refresh fetch");
        refreshes++;
      }
      if (e[0] === 18) {
        const p = str(e[1]), sig = str(e[2]), bHex = rawHex(e[3]);
        eff.push(["call", p, sig, bHex, e[4] === NONE ? -1 : e[4], e[5] === NONE ? -1 : e[5]]);
        const f = newFetches[fi++];
        check(f && f.url === p && f.init.method === "POST" && f.init.credentials === "same-origin"
          && f.init.headers["Content-Type"] === "application/vnd.cascabel.record"
          && f.init.headers["X-Cascabel-Sig"] === sig && Buffer.from(f.init.body).toString("hex") === bHex,
          at + "call fetch matches path, sig, and body");
      }
      if (e[0] === 19) {
        const tid = str(e[1]), href = str(e[2]), slot = doc.getElementById(tid);
        eff.push(["reload", tid, href, e[3] === NONE ? -1 : e[3], e[4] === NONE ? -1 : e[4]]);
        if (slot && slot.__cws === isl) {
          if (newFetches[fi] && newFetches[fi].url === href) {
            const f = newFetches[fi++];
            check(f.init.credentials === "same-origin" && f.init.headers["X-Cascabel-Fragment"] === "1", at + "reload fetch");
          } else {
            check(slot.__busy && slot.__again && slot.__again[2] === href, at + "coalesced reload recorded in __again");
          }
        }
      }
      if (e[0] === 20 && trace.listen_specs) {
        const sp = trace.listen_specs[e[1]];
        check(sp && str(e[2]) === sp[0] && e[3] === sp[1] && (e[4] === NONE ? -1 : e[4]) === sp[2], at + "listen spec matches");
      }
    }
    check(fi === newFetches.length, at + "exact fetch count (" + fi + " vs " + newFetches.length + ")");
    check(same(eff, s.effects), at + "effects " + JSON.stringify(eff) + " vs " + JSON.stringify(s.effects));
    if (s.dispatches) check(same(isl.q.map((q) => q[0]), s.dispatches), at + "queued " + JSON.stringify(isl.q.map((q) => q[0])) + " vs dispatches " + JSON.stringify(s.dispatches));
    check(snap() === s.model, at + "model " + snap() + " vs " + s.model);
    const got = html(isl.root, true);
    check(got === s.html, at + "html\n  got  " + got + "\n  want " + s.html);
    const subs = s.subs.map((_, i) => isl.t[i] !== undefined && env.intervals.has(isl.t[i]));
    check(same(subs, s.subs), at + "subs " + JSON.stringify(subs) + " vs " + JSON.stringify(s.subs));
    check(isl.t.filter((h) => env.intervals.has(h)).length === s.subs.filter(Boolean).length, at + "no stray interval");
    if (s.listens !== undefined) {
      const ls = s.listens.map((_, i) => !!isl.l[i]);
      check(same(ls, s.listens), at + "listens " + JSON.stringify(ls) + " vs " + JSON.stringify(s.listens));
    }
    if (s.call === "mount" && /<ul id="entries"/.test(s.html)) {
      check(isl.root.querySelectorAll("[id]").some((e) => e.id === "entries" && e.firstChild === kept), at + "ROOT moved the slot's server-rendered child");
    }
  }
  // "patched": a message the shim can never write (shorter than 16 bytes, longer than in_cap,
  // a `now` that is no exact JS number, ...) still goes through CascabelWasm.send, and the
  // instrumented `step` export replaces what the shim wrote by the trace's bytes and length
  // just before calling the module, so the shim applies the resulting stream as usual.
  const activeKeys = Object.values(isl.l).map((l) => l[0]);
  if (activeKeys.length) {
    isl.q.length = 0; env.flush();
    const sock = env.sockets[env.sockets.length - 1];
    check(sock && !sock.closed && sock.url.includes("/_cascabel/events?fmt=hex&"), "push: opened WebSocket for active listens");
  }
  if (refreshes > 0) {                                       // complete the POSTs
    await env.tick(); env.flush();
    const f = env.fetches.find((x) => x.init && x.init.method === "POST" && x.init.headers["X-Cascabel-Fragment"] === "1");
    check(f && f.init.credentials === "same-origin", "refresh: POST with the fragment header");
    check(f && /^[a-z_]+=/.test(f.init.body), "refresh: body is the urlencoded form (" + (f && f.init.body) + ")");
  }
  const name = path.basename(wasmPath) + " " + path.basename(tracePath);
  if (fails.length) { for (const f of fails) console.log("FAIL " + f); process.exit(1); }
  console.log("wdiff " + name + ": " + trace.steps.length + " calls ok (" + Object.entries(via).map(([k, v]) => k + " " + v).join(", ") +
    (interp ? "; same returns and byte-identical streams as the reference interpreter" : "; no interp.json") + ")");
}
main().catch((e) => { console.log("FAIL " + (e && e.stack || e)); process.exit(1); });
