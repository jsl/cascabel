// Unit checks of the REAL shim for what the traces do not reach (client/WASM-DESIGN.md §6, §7.2):
//   node units.js shim.js FIXTURE_DIR
// - mountAll: markup validation, one fetch per URL with integrity, an EMPTY import object
//   (a module that imports anything fails to link and the page stays inert), the CSB1 header.
// - every §6.2 op on a scripted "module" (an instance-like object whose mount/step write
//   canned entries into a memory), including Each refs (INST_INS/DEL/RESET), BEFORE, REMOVE,
//   value/checked properties, input (mode 1) and submit events, nested islands,
// - fail-stop (H6) on: an unknown or reserved op, a bad string, a missing node, a bad event,
//   a refused call, a trap; each logs exactly one error and leaves no interval.
// - an input value larger than in_cap is dropped with a warning (H5); timers stop when the
//   island leaves the page.
"use strict";
const fs = require("fs"), path = require("path");
const [shimPath, fxdir] = process.argv.slice(2);
const C = require(path.resolve(shimPath));
const { install } = require("./env.js");
const { html, event } = require("./fakedom.js");
const env = install(), doc = env.doc;
const fails = [];
let checks = 0;
const check = (ok, what) => { checks++; if (!ok) fails.push(what); };

// A scripted module: memory with the §2.3 header; `streams` is a list of entry lists (the
// first answers mount, the rest answer successive steps); a string argument is given as
// {s: "text"} and placed in memory.
function scripted(streams, opts = {}) {
  const buf = new ArrayBuffer(65536), dv = new DataView(buf), u8 = new Uint8Array(buf);
  const IN = 1024, IN_CAP = opts.inCap || 256, OUT = 4096;
  [opts.magic || 0x31425343, opts.version || 1, IN, IN_CAP, OUT, 24 * 100].forEach((w, i) => dv.setUint32(4 * i, w, true));
  let heap = 16384, call = 0;
  const S = (t) => { const b = Buffer.from(t, "utf8"), at = heap; dv.setUint32(at, b.length, true); u8.set(b, at + 4); heap += 4 + b.length + 4; return at; };
  const write = (list) => {
    if (list === "trap") throw new Error("RuntimeError: unreachable (scripted trap)");
    if (list === "none") return -1;
    list.forEach((e, i) => e.forEach((w, k) => dv.setUint32(OUT + 24 * i + 4 * k, typeof w === "object" ? S(w.s) : w >>> 0, true)));
    return list.length;
  };
  const m = { calls: [], exports: { memory: { buffer: buf },
    mount: (n) => { m.calls.push(["mount", Buffer.from(u8.subarray(IN, IN + n))]); return write(streams[call++] || []); },
    step: (n) => { m.calls.push(["step", Buffer.from(u8.subarray(IN, IN + n))]); return write(streams[call++] || []); },
    snapshot: () => 0 } };
  return m;
}
function wrapper() {
  const w = doc.createElement("div"), r = doc.createElement("div");
  w.setAttribute("class", "cascabel-wasm"); r.setAttribute("id", "old"); w.appendChild(r); doc.body.appendChild(w);
  return w;
}
const s = (t) => ({ s: t });
const errorsSince = (n) => env.errors.length - n;

async function main() {
  // ---- scripted streams: build, Each refs, BEFORE/REMOVE, properties
  {
    const tok = (t, inst) => inst * 4096 + t;
    const m = scripted([
      [[1, 0, s("ul"), 0], [1, tok(2, 0), s("input"), 0], [3, 2, s("value"), s("a")], [5, 2, 1, 7, 1],
        [6, 0, 2], [10, 3, 5, 0], [1, tok(3, 1), s("li"), 0], [2, tok(4, 1), s("one")], [6, tok(3, 1), tok(4, 1)],
        [6, 0, tok(3, 1)], [2, 9, s("")], [6, 0, 9], [13, 0]],
      // insert instance 0 before the existing one: old refs (inst 1) move to inst 2
      [[10, 3, 5, 0], [1, tok(3, 1), s("li"), 0], [2, tok(4, 1), s("zero")], [6, tok(3, 1), tok(4, 1)],
        [7, tok(3, 2), tok(3, 1)], [9, tok(4, 2), s("ONE")], [3, 2, s("value"), s("b")], [4, 2, s("checked"), 1]],
      // delete instance 0 (refs of inst 2 come back to inst 1), then remove it from the DOM
      [[8, tok(3, 1)], [11, 3, 5, 0], [9, tok(4, 1), s("one!")]],
      // reset the Each; the old inst-1 ref is then gone: a command on it is a failed command
      [[8, tok(3, 1)], [12, 3, 5], [9, tok(4, 1), s("x")]],
    ]);
    const w = wrapper(), e0 = env.errors.length;
    const isl = C.attach(m, w, new Uint8Array([1, 2, 3]));
    check(m.calls[0][0] === "mount" && m.calls[0][1].equals(Buffer.from([1, 2, 3])), "attach writes the blob at in_ptr and calls mount(len)");
    check(html(w) === '<div class="cascabel-wasm"><ul><input value="a"><li>one</li></ul></div>', "build + ROOT: " + html(w));
    const input = isl.root.childNodes[0];
    input.value = "typed";
    check(C.send(isl, 1, 0, null) === 8, "send returns the entry count");
    check(html(isl.root) === '<ul><input value="b" checked><li>zero</li><li>ONE</li></ul>', "INST_INS + BEFORE + SETTEXT on shifted ref: " + html(isl.root));
    check(input.value === "b" && input.checked === true, "ATTR value sets the property; FLAG checked too");
    C.send(isl, 1, 0, null);
    check(html(isl.root) === "<ul><input value=\"b\" checked><li>one!</li></ul>", "REMOVE + INST_DEL: " + html(isl.root));
    check(errorsSince(e0) === 0, "no error so far (" + env.errors.slice(e0).join(" | ") + ")");
    C.send(isl, 1, 0, null);
    check(isl.dead === true && errorsSince(e0) === 1 && /no node/.test(env.errors[e0]), "INST_RESET drops instances; using one is a failed command");
    // input events (mode 1): kind 2 with the element's value as UTF-8
    const m2 = scripted([[[1, 0, s("form"), 0], [5, 0, 2, 9, 0], [1, 1, s("input"), 0], [5, 1, 1, 4, 1], [6, 0, 1], [13, 0]], [], []], { inCap: 64 });
    const w2 = wrapper(), isl2 = C.attach(m2, w2, new Uint8Array(0));
    const inp = isl2.root.childNodes[0];
    inp.value = "é<\"&";
    env.now = -5;
    inp.dispatchEvent(event("input"));
    const msg = m2.calls[1] && m2.calls[1][1];
    const text = Buffer.from("é<\"&", "utf8");
    const want = Buffer.concat([Buffer.from([4, 0, 0, 0, 2, 0, 0, 0]), Buffer.from("fbffffffffffffff", "hex"), Buffer.from([text.length, 0, 0, 0]), text]);
    check(msg && msg.equals(want), "input event: tag, kind 2, now -5, [len][UTF-8] (" + (msg && msg.toString("hex")) + ")");
    inp.value = "x".repeat(60);
    const w0 = env.warnings.length;
    inp.dispatchEvent(event("input"));
    check(m2.calls.length === 2 && env.warnings.length === w0 + 1, "a value larger than in_cap is dropped with a warning");
    const sub = event("submit");
    inp.dispatchEvent(sub);
    check(sub.defaultPrevented && m2.calls.length === 3 && m2.calls[2][1].readUInt32LE(0) === 9, "submit: handled, default prevented");
  }
  // ---- INST_INS in the middle: instance k + 1 and later move up by one; DISPATCH is queued
  {
    const t = (inst) => inst * 4096 + 3;
    const m = scripted([
      [[1, 0, s("ul"), 0], [16, 6], [1, t(1), s("li"), 0], [6, 0, t(1)], [1, t(2), s("li"), 0], [6, 0, t(2)], [13, 0]],
      [[10, 3, 4, 1], [1, t(2), s("li"), 0], [3, t(2), s("class"), s("new")], [7, t(3), t(2)], [3, t(3), s("class"), s("b")],
        [3, t(1), s("class"), s("a")]],
      [[8, t(2)], [11, 3, 4, 1], [3, t(1), s("id"), s("x")], [3, t(2), s("id"), s("y")]]]);
    const isl = C.attach(m, wrapper(), new Uint8Array(0));
    check(m.calls.length === 1 && isl.q.length === 1, "DISPATCH is queued until the stream is applied, not sent inside it");
    isl.q.length = 0;
    C.send(isl, 1, 0, null);
    check(html(isl.root) === '<ul><li class="a"></li><li class="new"></li><li class="b"></li></ul>', "INST_INS at k = 1: " + html(isl.root));
    C.send(isl, 1, 0, null);
    check(html(isl.root) === '<ul><li class="a" id="x"></li><li class="b" id="y"></li></ul>', "REMOVE + INST_DEL at k = 1: " + html(isl.root));
  }
  // ---- nested island: an event inside it never reaches the outer island
  {
    const m = scripted([[[1, 0, s("div"), 0], [5, 0, 0, 3, 0], [1, 1, s("div"), 0], [3, 1, s("class"), s("cascabel-wasm")],
      [1, 2, s("button"), 0], [6, 1, 2], [6, 0, 1], [1, 4, s("b"), 0], [6, 0, 4], [13, 0]]]);
    const w = wrapper(), isl = C.attach(m, w, new Uint8Array(0));
    isl.root.childNodes[0].childNodes[0].dispatchEvent(event("click"));
    check(m.calls.length === 1, "click inside a nested wrapper is not the outer island's");
    isl.root.childNodes[1].dispatchEvent(event("click"));
    check(m.calls.length === 2 && m.calls[1][1].readUInt32LE(0) === 3, "click on a plain child walks up to the handler");
  }
  // ---- fail-stop (H6): one error, no interval, nothing more sent
  const bads = {
    "unknown op 22": [[14, 0, 1000, 1], [22, 0]],
    "bad body in op 18 (CALL)": [[14, 0, 1000, 1], [18, s("/p"), s("h"), 70000, 1, 2]],
    "string outside memory": [[14, 0, 1000, 1], [1, 0, 70000, 0]],
    "missing node": [[14, 0, 1000, 1], [6, 0, 1]],
    "event index 3": [[14, 0, 1000, 1], [1, 0, s("b"), 0], [5, 0, 3, 1, 0]],
    "element kind 2": [[14, 0, 1000, 1], [1, 0, s("b"), 2]],
    "bad tag name": [[14, 0, 1000, 1], [1, 0, s("no tag"), 0]],
  };
  for (const [what, list] of Object.entries(bads)) {
    const e0 = env.errors.length, m = scripted([list, []]);
    const isl = C.attach(m, wrapper(), new Uint8Array(0));
    check(isl.dead && errorsSince(e0) === 1 && isl.t.every((h) => !env.intervals.has(h)), "fail-stop at mount on " + what);
    check(C.send(isl, 0, 0, null) === -1 && m.calls.length === 1, "after fail-stop nothing reaches the module (" + what + ")");
  }
  for (const [what, second] of [["refused step (0xFFFFFFFF)", "none"], ["trap in step", "trap"]]) {
    const e0 = env.errors.length, m = scripted([[[1, 0, s("p"), 0], [13, 0], [14, 0, 250, 1], [14, 1, 500, 2]], second]);
    const isl = C.attach(m, wrapper(), new Uint8Array(0));
    check(!isl.dead && env.intervals.size >= 2, "two timers running before the " + what);
    const before = env.intervals.size;
    check(C.send(isl, 0, 0, null) === -1 && isl.dead && errorsSince(e0) === 1, "fail-stop on " + what);
    check(env.intervals.size === before - 2, "its timers are cleared on " + what);
  }
  // ---- timers: ticks go through the queue; an island removed from the page stops quietly
  {
    const m = scripted([[[1, 0, s("p"), 0], [13, 0], [14, 0, 250, 5]], [], [[15, 0]]]);
    const w = wrapper(), isl = C.attach(m, w, new Uint8Array(0)), iv = env.intervals.get(isl.t[0]);
    check(iv && iv.ms === 250, "TIMER starts setInterval with the module's period");
    iv.fn(); check(m.calls.length === 1, "a tick is queued, not sent inside the timer callback"); env.flush();
    check(m.calls.length === 2 && m.calls[1][1].readUInt32LE(0) === 5, "the tick sends the timer's tag");
    const h = isl.t[0];
    env.flush(); C.send(isl, 1, 0, null);
    check(isl.t[0] === undefined && !env.intervals.has(h), "UNTIMER clears it");
    const m2 = scripted([[[1, 0, s("p"), 0], [13, 0], [14, 0, 250, 5]]]);
    const w2 = wrapper(), isl2 = C.attach(m2, w2, new Uint8Array(0)), e0 = env.errors.length;
    const h2 = isl2.t[0];
    w2.remove(); env.intervals.get(h2).fn();
    check(isl2.dead && errorsSince(e0) === 0 && !env.intervals.has(h2) && m2.calls.length === 1, "a removed island stops its timers without an error");
  }
  // ---- H1: header
  {
    const e0 = env.errors.length, m = scripted([[]], { magic: 0x31425344 });
    const isl = C.attach(m, wrapper(), new Uint8Array(0));
    check(isl.dead && m.calls.length === 0 && errorsSince(e0) === 1, "a module without the CSB1 magic is refused before mount");
    const m2 = scripted([[]], { version: 2 });
    check(C.attach(m2, wrapper(), new Uint8Array(0)).dead && m2.calls.length === 0, "ABI version 2 is refused");
    const m3 = scripted([[]], { inCap: 4 });
    check(C.attach(m3, wrapper(), new Uint8Array(8)).dead && m3.calls.length === 0, "a model larger than IN is refused");
  }
  // ---- mountAll: markup, one fetch per URL with integrity, empty import object
  {
    const counter = fs.readFileSync(path.join(fxdir, "counter.wasm"));
    // A module that imports one function: instantiate(m, {}) must fail to link.
    const withImport = Uint8Array.from([0, 0x61, 0x73, 0x6d, 1, 0, 0, 0, 1, 4, 1, 0x60, 0, 0, 2, 7, 1, 1, 0x6d, 1, 0x66, 0, 0]);
    check(WebAssembly.validate(withImport) && WebAssembly.Module.imports(new WebAssembly.Module(withImport)).length === 1, "the import fixture is a valid module with one import");
    const mk = (file, sri, model) => {
      const w = doc.createElement("div"); w.setAttribute("class", "cascabel-wasm");
      for (const [n, v] of [["cascabel-wasm", file], ["cascabel-sri", sri], ["cascabel-model", model]]) {
        const i = doc.createElement("input"); i.setAttribute("type", "hidden"); i.setAttribute("name", n); i.setAttribute("value", v); w.appendChild(i);
      }
      const r = doc.createElement("div"); r.appendChild(doc.createTextNode("server")); w.appendChild(r);
      return w;
    };
    const page = doc.createElement("main"); doc.body.appendChild(page);
    const good1 = mk("counter.0123456789abcdef", "sha256-AAAA", "2a00000000000000");
    const good2 = mk("counter.0123456789abcdef", "sha256-AAAA", "0000000000000000");
    const badHex = mk("counter.0123456789abcdef", "sha256-AAAA", "2a0");
    const badName = mk("../x.0123456789abcdef", "sha256-AAAA", "");
    const imp = mk("imports.0123456789abcdef", "sha256-BBBB", "");
    [good1, good2, badHex, badName, imp].forEach((w) => page.appendChild(w));
    env.respond = (url) => Promise.resolve(new Response(url.includes("imports") ? withImport : counter, { headers: { "Content-Type": "application/wasm" } }));
    const f0 = env.fetches.length, e0 = env.errors.length;
    C.mountAll(page);
    C.mountAll(page);                                         // idempotent
    const settled = () => good1.__cw.x && good2.__cw.x && env.errors.length >= e0 + 3;
    for (let i = 0; i < 500 && !settled(); i++) await new Promise((r) => setImmediate(r));
    const urls = env.fetches.slice(f0).map((f) => f.url).sort();
    check(JSON.stringify(urls) === JSON.stringify(["/_cascabel/wasm/counter.0123456789abcdef.wasm", "/_cascabel/wasm/imports.0123456789abcdef.wasm"]), "one fetch per module URL: " + urls);
    const fc = env.fetches.slice(f0).find((f) => f.url.includes("counter"));
    check(fc && fc.init.integrity === "sha256-AAAA" && fc.init.credentials === "same-origin", "fetch carries the SRI and same-origin credentials");
    check(html(good1.lastElementChild) === '<div class="counter"><button>-</button><span class="count">42</span><button>+</button><button>reset</button></div>', "mountAll mounts with the hex model: " + html(good1.lastElementChild));
    check(/<span class="count">0<\/span><button>\+<\/button><button disabled>/.test(html(good2.lastElementChild)), "second wrapper of the same module mounts its own instance");
    const errs = env.errors.slice(e0);
    check(errs.filter((e) => /bad island markup/.test(e)).length === 2, "malformed hex and a bad file name are refused (" + errs.join(" | ") + ")");
    check(errs.filter((e) => /cannot load \/_cascabel\/wasm\/imports/.test(e) && /LinkError|import/i.test(e)).length === 1, "a module with an import fails to link against {} (one error)");
    check(html(imp.lastElementChild) === "<div>server</div>" && html(badHex.lastElementChild) === "<div>server</div>", "failed islands stay as the server rendered them");
    check(errs.length === 3, "exactly three errors for three bad wrappers (" + errs.length + ")");
    good1.lastElementChild.childNodes[2].dispatchEvent(event("click"));
    check(/<span class="count">43<\/span>/.test(html(good1.lastElementChild)), "the mounted island answers clicks");
  }
  // ---- op 18 CALL: binary record/error, stale reload + 10s guard, transport errors, detach
  {
    const c18 = [18, s("/_cascabel/rpc/go"), s("deadbeef01234567"), s("AB"), 10, 11];
    const m = scripted([
      [[1, 0, s("div"), 0], [13, 0]],
      [c18], [], [c18], [], [c18], [c18], [], [c18], [], [c18], [],
    ]);
    const w = wrapper(), isl = C.attach(m, w, new Uint8Array(0));
    const reply = (status, ct, data, stale) => Promise.resolve({
      ok: status >= 200 && status < 300, status,
      headers: { get: (k) => k === "Content-Type" ? ct : (stale && k === "X-Cascabel-Stale" ? "1" : null) },
      arrayBuffer: () => Promise.resolve(Uint8Array.from(data).buffer),
    });
    // 1) 200 record
    env.respond = () => reply(200, "application/vnd.cascabel.record; charset=utf-8", [1, 2, 3]);
    const f0 = env.fetches.length;
    C.send(isl, 0, 0, null);
    // overwrite Wasm memory before fetch settles: CALL must have copied body!
    new Uint8Array(m.exports.memory.buffer).fill(0x99, 16384, 16600);
    await env.tick(); env.flush();
    const f = env.fetches[f0];
    check(f && f.url === "/_cascabel/rpc/go" && f.init.headers["Content-Type"] === "application/vnd.cascabel.record"
      && f.init.headers["X-Cascabel-Sig"] === "deadbeef01234567" && Buffer.from(f.init.body).equals(Buffer.from("AB")),
      "CALL sends POST record with sig and copied body");
    check(m.calls.length === 3 && m.calls[2][1].readUInt32LE(0) === 10 && m.calls[2][1].readUInt32LE(4) === 3
      && Buffer.from(m.calls[2][1].subarray(16)).equals(Buffer.from([1, 2, 3])), "CALL 200 delivers kind-3 payload");
    // 2) 422 error
    env.respond = () => reply(422, "application/vnd.cascabel.error", [1, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0]);
    C.send(isl, 0, 0, null); await env.tick(); env.flush();
    check(m.calls.length === 5 && m.calls[4][1].readUInt32LE(0) === 11 && m.calls[4][1].readUInt32LE(4) === 4,
      "CALL error delivers kind-4 payload");
    // 3) 409 X-Cascabel-Stale: first reloads, second within 10s delivers ERR5
    env.now = 20000; env.reloads = 0; env.storage.clear();
    env.respond = () => reply(409, "application/vnd.cascabel.error", [5, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0], true);
    C.send(isl, 0, 0, null); await env.tick(); env.flush();
    check(env.reloads === 1 && m.calls.length === 6, "CALL stale triggers location.reload and drops reply");
    env.now = 25000;
    C.send(isl, 0, 0, null); await env.tick(); env.flush();
    check(env.reloads === 1 && m.calls.length === 8 && m.calls[7][1].readUInt32LE(0) === 11
      && m.calls[7][1].readUInt32LE(4) === 4 && m.calls[7][1].readBigInt64LE(16) === 5n,
      "CALL stale within 10s skips reload and delivers ERR5");
    // 4) Non-cascabel response and network failure both deliver ERR5
    env.respond = () => reply(502, "text/plain", [9]);
    C.send(isl, 0, 0, null); await env.tick(); env.flush();
    check(m.calls.length === 10 && m.calls[9][1].readBigInt64LE(16) === 5n, "CALL non-cascabel delivers ERR5");
    env.respond = () => Promise.reject(new Error("offline"));
    C.send(isl, 0, 0, null); await env.tick(); env.flush();
    check(m.calls.length === 12 && m.calls[11][1].readBigInt64LE(16) === 5n, "CALL network error delivers ERR5");
    // 5) Detached island stops cleanly without calling step
    const mDet = scripted([[[1, 0, s("div"), 0], [13, 0]], [[18, s("/_cascabel/rpc/go"), s("h"), s("AB"), 10, 11]], []]);
    const wDet = wrapper(), islDet = C.attach(mDet, wDet, new Uint8Array(0));
    let resFn = null; env.respond = () => new Promise((r) => { resFn = r; });
    C.send(islDet, 0, 0, null);
    wDet.remove();
    resFn({ ok: true, status: 200, headers: { get: () => "application/vnd.cascabel.record" },
      arrayBuffer: () => Promise.resolve(new Uint8Array([7]).buffer) });
    await env.tick(); env.flush();
    check(islDet.dead && mDet.calls.length === 2, "CALL on detached island stops without delivering");
    w.remove();
  }
  // ---- op 19 RELOAD: slot HTML swap, coalescing (__busy/__again), missing slot, error
  {
    const m = scripted([
      [[1, 0, s("div"), 0], [1, 1, s("ul"), 1], [3, 1, s("id"), s("s")], [6, 0, 1], [13, 0]],
      [[19, s("s"), s("/frag/1"), 1, 2]],
      [[19, s("s"), s("/frag/2"), 1, 2]],
      [[19, s("s"), s("/frag/3"), 1, 2]],
      [], [],
      [[19, s("missing"), s("/frag/4"), 1, 2]],
      [],
    ]);
    const w = wrapper(), isl = C.attach(m, w, new Uint8Array(0));
    const pending = [];
    env.respond = (url) => new Promise((r) => pending.push({ url, r }));
    const f0 = env.fetches.length;
    C.send(isl, 0, 0, null);
    C.send(isl, 0, 0, null);
    C.send(isl, 0, 0, null);
    check(env.fetches.length - f0 === 1 && env.fetches[f0].url === "/frag/1"
      && env.fetches[f0].init.headers["X-Cascabel-Fragment"] === "1", "RELOAD coalesces overlapping requests");
    pending.shift().r({ ok: true, headers: { get: () => "text/html" }, text: () => Promise.resolve("<li>one</li>") });
    await env.tick(); env.flush();
    check(env.fetches.length - f0 === 2 && env.fetches[f0 + 1].url === "/frag/3"
      && /<li>one<\/li>/.test(html(isl.root)), "RELOAD runs latest __again (/frag/3) after /frag/1");
    pending.shift().r({ ok: false, headers: { get: () => "text/html" }, text: () => Promise.resolve("") });
    await env.tick(); env.flush();
    check(m.calls[m.calls.length - 1][1].readUInt32LE(0) === 2, "RELOAD HTTP error posts fail tag");
    const w0 = env.warnings.length;
    C.send(isl, 0, 0, null); env.flush();
    check(env.warnings.length === w0 + 1 && m.calls[m.calls.length - 1][1].readUInt32LE(0) === 2, "RELOAD missing slot posts fail tag");
    w.remove();
  }
  // ---- op 20/21 LISTEN / UNLISTEN & Push: meta cursor, WebSocket fmt=hex, fallback to EventSource, backoff
  {
    const meta = doc.createElement("meta");
    meta.setAttribute("name", "cascabel-cursor"); meta.setAttribute("content", "99.7");
    doc.body.appendChild(meta);
    const mA = scripted([
      [[1, 0, s("div"), 0], [13, 0], [20, 0, s("beta.2222"), 5, 6]],
      [], [],
    ]);
    const mB = scripted([
      [[1, 0, s("div"), 0], [13, 0], [20, 0, s("alpha.1111"), 7, 8], [20, 1, s("beta.2222"), 9, 10]],
      [], [], [], [[21, 0], [21, 1]],
    ]);
    const s0 = env.sockets.length;
    const wA = wrapper(), islA = C.attach(mA, wA, new Uint8Array(0));
    const wB = wrapper(), islB = C.attach(mB, wB, new Uint8Array(0));
    env.flush();
    check(env.sockets.length === s0 + 1, "LISTEN coalesces multiple islands into one WebSocket");
    const ws1 = env.sockets[s0];
    check(ws1.url === "ws://127.0.0.1:4771/_cascabel/events?fmt=hex&ch=alpha.1111&ch=beta.2222&since=99.7",
      "Push URL uses fmt=hex, sorted unique channels, and meta cursor: " + ws1.url);
    ws1.open();
    ws1.sendText("id: 99.8\nevent: c-beta\ndata: 0a0b\n\n");
    env.flush();
    check(mA.calls.length === 2 && mA.calls[1][1].readUInt32LE(4) === 3
      && Buffer.from(mA.calls[1][1].subarray(16)).equals(Buffer.from([0x0a, 0x0b])),
      "c-beta hex frame delivers kind-3 bytes to island A");
    check(mB.calls.length === 2 && mB.calls[1][1].readUInt32LE(0) === 9
      && Buffer.from(mB.calls[1][1].subarray(16)).equals(Buffer.from([0x0a, 0x0b])),
      "c-beta hex frame also delivers to island B");
    ws1.sendText("id: 99.9\nevent: resync\ndata: \n\n");
    env.flush();
    check(mA.calls.length === 3 && mA.calls[2][1].readUInt32LE(0) === 6
      && mB.calls.length === 4 && mB.calls[2][1].readUInt32LE(0) === 8 && mB.calls[3][1].readUInt32LE(0) === 10,
      "resync delivers kind-0 to every active listen");
    // Unlisten B + remove A -> closes WebSocket when keys become empty
    C.send(islB, 0, 0, null);
    wA.remove();
    env.flush();
    check(ws1.closed, "UNLISTEN + detached island closes the push stream");
    // Test WebSocket fallback to EventSource after 2 failures + exponential backoff
    const mC = scripted([[[1, 0, s("div"), 0], [13, 0], [20, 0, s("gamma.3333"), 1, 2]], []]);
    // Reset wsOk/wsFails? Note P.wsOk was true above, so test backoff on ws1 drop when keys active!
    // Re-attach mC, drop connection -> delayed retry with 2000ms then 4000ms; test EventSource when WebSocket absent
    const wC = wrapper(), islC = C.attach(mC, wC, new Uint8Array(0));
    env.flush();
    const ws2 = env.sockets[env.sockets.length - 1];
    check(ws2.url.includes("&since=99.9"), "Push reconnects with last received id: " + ws2.url);
    const d0 = env.delayed.length;
    ws2.drop();
    check(env.delayed.length === d0 + 1 && env.delayed[d0].ms === 2000, "first backoff is 2000ms");
    env.delayed[d0].fn();
    env.sockets[env.sockets.length - 1].drop();
    check(env.delayed.length === d0 + 2 && env.delayed[d0 + 1].ms === 4000, "second backoff doubles to 4000ms");
    const RealWS = globalThis.WebSocket;
    delete globalThis.WebSocket;
    const es0 = env.eventSources.length;
    env.delayed[d0 + 1].fn();
    globalThis.WebSocket = RealWS;
    check(env.eventSources.length === es0 + 1, "falls back to EventSource when WebSocket is absent");
    const es1 = env.eventSources[es0];
    es1.open();
    es1.emit("c-gamma", "99.10", "cafe");
    env.flush();
    check(mC.calls.length === 2 && Buffer.from(mC.calls[1][1].subarray(16)).equals(Buffer.from([0xca, 0xfe])),
      "EventSource c-gamma decodes hex and delivers kind-3 bytes");
    const warn0 = env.warnings.length;
    es1.emit("denied", "", "");
    check(es1.closed && env.warnings.length === warn0 + 1, "denied closes stream and warns");
    wB.remove(); wC.remove(); meta.remove(); env.flush();
  }
  if (fails.length) { for (const f of fails) console.log("FAIL " + f); process.exit(1); }
  console.log("units: " + checks + " checks passed");
}
main().catch((e) => { console.log("FAIL " + (e && e.stack || e)); process.exit(1); });
