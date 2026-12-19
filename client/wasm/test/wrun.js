// node wrun.js MODULE.wasm TRACE.wtrace.json [TRACE.MODULE.interp.json]
// client_wasm's own Node harness (WASM-DESIGN.md §10.6): no shim. It validates the
// module, instantiates it with NO imports, replays the trace and checks per step:
// the return value, snapshot = model, the model DOM's html = render, timers =
// active_subs, the effect commands = effect_json, and the DISPATCH tags. The DOM
// here is a second, independent implementation of the semantics of src/dom.rs.
// With the third argument (written by tests/interp_diff.rs under wasm_spec's
// reference interpreter) it also checks that V8 produced byte-identical streams.
"use strict";
const fs = require("fs");
const [file, tracePath, interpPath] = process.argv.slice(2);
const bytes = fs.readFileSync(file), trace = JSON.parse(fs.readFileSync(tracePath, "utf8"));
const fail = (m) => { console.error(`FAIL ${file} ${tracePath}: ${m}`); process.exit(1); };
if (!WebAssembly.validate(bytes)) fail("WebAssembly.validate is false");
const mod = new WebAssembly.Module(bytes);
const ex = WebAssembly.Module.exports(mod).map((e) => e.name + ":" + e.kind).join(",");
if (ex !== "memory:memory,mount:function,step:function,snapshot:function") fail("exports " + ex);
if (WebAssembly.Module.imports(mod).length !== 0) fail("module has imports");
const inst = new WebAssembly.Instance(mod, {}), X = inst.exports, mem = () => new Uint8Array(X.memory.buffer);
const u32 = (a) => new DataView(X.memory.buffer).getUint32(a, true);
if (u32(0) !== 0x31425343 || u32(4) !== 1) fail("bad header");
const [inPtr, inCap, outPtr] = [u32(8), u32(12), u32(16)];
for (const k of ["in_ptr", "in_cap", "out_ptr", "out_cap"]) if (trace.layout[k] !== u32({ in_ptr: 8, in_cap: 12, out_ptr: 16, out_cap: 20 }[k])) fail("layout " + k);
const str = (a) => Buffer.from(mem().slice(a + 4, a + 4 + u32(a)));
const hex = (b) => Buffer.from(b).toString("hex");
const esc = (s, attr) => s.replace(/[&<>"']/g, (c) => (c === '"' || c === "'") && !attr ? c : ({ "&": "&amp;", "<": "&lt;", ">": "&gt;", '"': "&quot;", "'": "&#39;" })[c]);
// The model DOM: tbl[tok][inst] -> node; node = {tag, attrs:[[name, value, flag]], kids, parent} or {text, parent}.
const tbl = [], timers = [], listens = [];
let root = null;
const ent = (t) => (tbl[t] ??= [undefined]);
const get = (r) => { const n = ent(r % 4096)[Math.floor(r / 4096)]; if (!n) throw new Error("no node " + r); return n; };
const put = (r, n) => { const e = ent(r % 4096), i = Math.floor(r / 4096); if (i >= e.length) throw new Error("no entry " + r); e[i] = n; };
const detach = (n) => { if (n.parent) { n.parent.kids.splice(n.parent.kids.indexOf(n), 1); n.parent = null; } };
const html = (n) => n.text !== undefined ? esc(n.text, false) : "<" + n.tag + n.attrs.map(([k, v, f]) => " " + k + (f ? "" : '="' + esc(v, true) + '"')).join("") + ">" +
  (/^(br|hr|img|meta|link|input)$/.test(n.tag) ? "" : n.kids.map(html).join("") + "</" + n.tag + ">");
const streams = [];
for (const [i, s] of trace.steps.entries()) {
  const input = Buffer.from(s.in, "hex");
  if (input.length > inCap) fail("input too long");
  mem().set(input, inPtr);
  let ret;
  try { ret = X[s.call](input.length) >>> 0; } catch (e) {
    if (s.expect === "trap" && e instanceof WebAssembly.RuntimeError) { ret = "trap"; } else fail(`step ${i}: threw ${e}`);
  }
  if (s.expect === "invalid") { if (ret !== 0xFFFFFFFF) fail(`step ${i}: mount accepted an invalid blob`); streams.push(""); continue; }
  if (s.expect === "trap" && ret !== "trap") fail(`step ${i}: expected a trap, got ${ret}`);
  const effects = [], dispatches = [];
  for (let k = 0; ret !== "trap" && k < ret; k++) {
    const w = [0, 1, 2, 3, 4, 5].map((j) => u32(outPtr + 24 * k + 4 * j)), [op, a, b, c, d, e] = w;
    if (op === 1) put(a, { tag: str(b).toString("latin1"), attrs: [], kids: [], parent: null, slot: c });
    else if (op === 2) put(a, { text: str(b).toString("utf8"), parent: null });
    else if (op === 3 || op === 4) {
      const n = get(a), name = str(b).toString("latin1"), at = n.attrs.findIndex((x) => x[0] === name);
      if (op === 3) { if (at >= 0) n.attrs[at] = [name, str(c).toString("utf8"), false]; else n.attrs.push([name, str(c).toString("utf8"), false]); }
      else if (c && at < 0) n.attrs.push([name, "", true]); else if (!c && at >= 0) n.attrs.splice(at, 1);
    } else if (op === 5) get(a);
    else if (op === 6) { const p = get(a), n = get(b); detach(n); p.kids.push(n); n.parent = p; }
    else if (op === 7) { const x = get(a), n = get(b), p = x.parent; detach(n); p.kids.splice(p.kids.indexOf(x), 0, n); n.parent = p; }
    else if (op === 8) detach(get(a));
    else if (op === 9) get(a).text = str(b).toString("utf8");
    else if (op === 10) for (let t = a; t < b; t++) { if (ent(t).length < c + 1) fail("INST_INS gap"); ent(t).splice(c + 1, 0, undefined); }
    else if (op === 11) for (let t = a; t < b; t++) { if (ent(t).length < c + 2) fail("INST_DEL gap"); ent(t).splice(c + 1, 1); }
    else if (op === 12) for (let t = a; t < b; t++) ent(t).length = 1;
    else if (op === 13) root = get(a);
    else if (op === 14) timers[a] = true; else if (op === 15) timers[a] = false;
    else if (op === 16) dispatches.push(a);
    else if (op === 17) effects.push(["refresh", str(a).toString(), str(b).toString(), c | 0, d | 0]);
    else if (op === 18) effects.push(["call", str(a).toString(), str(b).toString(), hex(str(c)), d | 0, e | 0]);
    else if (op === 19) effects.push(["reload", str(a).toString(), str(b).toString(), c | 0, d | 0]);
    else if (op === 20) {
      listens[a] = true;
      if (trace.listen_specs) {
        const sp = trace.listen_specs[a];
        if (!sp || str(b).toString() !== sp[0] || c !== sp[1] || (d | 0) !== sp[2]) fail(`step ${i}: listen spec mismatch`);
      }
    }
    else if (op === 21) listens[a] = false;
    else fail(`step ${i}: unknown op ${op}`);
  }
  streams.push(ret === "trap" ? "" : hex(mem().slice(outPtr, outPtr + 24 * ret)));
  const n = X.snapshot() >>> 0, snap = hex(mem().slice(outPtr, outPtr + n));
  if (snap !== s.model) fail(`step ${i}: snapshot ${snap} != model ${s.model}`);
  if (ret === "trap") continue;
  const got = root ? Buffer.from(html(root), "utf8").toString("utf8") : "";
  if (got !== s.html) fail(`step ${i}: html\n got  ${got}\n want ${s.html}`);
  const subs = s.subs.map((_, k) => !!timers[k]);
  if (JSON.stringify(subs) !== JSON.stringify(s.subs)) fail(`step ${i}: timers ${subs} != subs ${s.subs}`);
  if (s.listens !== undefined) {
    const ls = s.listens.map((_, k) => !!listens[k]);
    if (JSON.stringify(ls) !== JSON.stringify(s.listens)) fail(`step ${i}: listens ${ls} != ${s.listens}`);
  }
  if (JSON.stringify(effects) !== JSON.stringify(s.effects)) fail(`step ${i}: effects ${JSON.stringify(effects)} != ${JSON.stringify(s.effects)}`);
  if (s.dispatches !== undefined && JSON.stringify(dispatches) !== JSON.stringify(s.dispatches)) fail(`step ${i}: dispatches ${dispatches}`);
}
let same = "";
if (interpPath) {
  const ref = JSON.parse(fs.readFileSync(interpPath, "utf8")).steps.map((x) => x.stream);
  if (ref.length !== streams.length) fail("interp step count differs");
  ref.forEach((r, i) => { if (r !== streams[i]) fail(`stream ${i} differs from the reference interpreter's`); });
  same = ", streams byte-identical to wasm_spec's";
}
console.log(`ok ${file.split("/").pop()} ${tracePath.split("/").pop()}: ${trace.steps.length} steps, ${streams.reduce((a, w) => a + w.length / 48, 0)} commands${same}`);
