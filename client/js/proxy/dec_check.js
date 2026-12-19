"use strict";
// node proxy/dec_check.js RUNTIME.js ISLAND.js DEC.json...
// Checks the procs/chans/listens tables against `Checked` (as gen_traces wrote them), and
// the compiled reply/event validators (`procs[K].dec`, `chans[K].dec`,
// DESIGN-SERVER-CALLS.md §4) of one island file:
//  1. differential: for every case written by gen_traces, `dec(v) !== null` exactly when
//     the server's `wire::Record::new` accepted the same values, and an accepted value comes
//     back equal (same keys, same order, no -0);
//  2. JavaScript-only cases the server never sees from its own JSON writer: an extra key
//     (accepted, dropped), each declared key missing, the fields only on the prototype,
//     non-objects, a fraction, an unsafe integer, a `__proto__` key.
// Prints "ok dec NAME: N cases" per file.
const fs = require("fs"), path = require("path");
const [runtimePath, islandPath, ...files] = process.argv.slice(2);
const rt = require(path.resolve(runtimePath));
const defs = {};
const define = rt.define;
rt.define = (name, def) => { defs[name] = def; define(name, def); };
globalThis.Cascabel = rt;
require(path.resolve(islandPath));
function same(a, b) {
  if (typeof a === "number" && Object.is(a, -0)) return false;
  if (Array.isArray(a) || Array.isArray(b))
    return Array.isArray(a) && Array.isArray(b) && a.length === b.length && a.every((x, i) => same(x, b[i]));
  if (a && b && typeof a === "object" && typeof b === "object") {
    const ka = Object.keys(a), kb = Object.keys(b);
    return same(ka, kb) && ka.every((k) => same(a[k], b[k]));
  }
  return a === b;
}
let bad = 0;
const fail = (what, got, want) => { bad++; console.log("FAIL " + what + "\n  got:  " + JSON.stringify(got) + "\n  want: " + JSON.stringify(want)); };
for (const f of files) {
  const file = JSON.parse(fs.readFileSync(f, "utf8"));
  const def = defs[file.island];
  if (!def) { fail("no island " + file.island, null, file.island); continue; }
  let n = 0;
  // The tables: procs [n, u, w, s], chans [n, s], listens rows [chan, msg, resync] (the
  // `active` column is compared by replay.js on every trace step).
  const procs = (def.procs || []).map((p) => [p.n, p.u, p.w, p.s]);
  const chans = (def.chans || []).map((c) => [c.n, c.s]);
  if (!same(procs, file.procs)) fail(file.island + " procs table", procs, file.procs);
  if (!same(chans, file.chans)) fail(file.island + " chans table", chans, file.chans);
  if (def.procs && def.procs.length === 0) fail(file.island + " empty procs emitted", [], "absent");
  if (def.chans && def.chans.length === 0) fail(file.island + " empty chans emitted", [], "absent");
  const rows = def.listens ? def.listens(file.model).map((r) => [r[0], r[2], r[3]]) : [];
  if (!same(rows, file.listens)) fail(file.island + " listens rows", rows, file.listens);
  if (def.listens && file.listens.length === 0) fail(file.island + " empty listens emitted", "listens", "absent");
  n += 3;
  const firstOk = {};
  for (const c of file.cases) {
    const table = c.k === "proc" ? def.procs : def.chans;
    const dec = table[c.i].dec;
    const got = dec(JSON.parse(JSON.stringify(c.v)));
    n++;
    if ((got !== null) !== c.ok) fail(file.island + " " + c.k + " " + c.i + " accepts " + JSON.stringify(c.v), got !== null, c.ok);
    else if (c.ok && !same(got, c.v)) fail(file.island + " " + c.k + " " + c.i + " copy", got, c.v);
    const key = c.k + c.i;
    if (c.ok && !(key in firstOk)) firstOk[key] = { dec, v: c.v };
  }
  for (const key of Object.keys(firstOk)) {
    const { dec, v } = firstOk[key];
    const keys = Object.keys(v);
    const expect = (what, input, ok, want) => {
      n++;
      const got = dec(input);
      if ((got !== null) !== ok) fail(file.island + " " + key + " " + what, got, ok ? want : null);
      else if (ok && !same(got, want)) fail(file.island + " " + key + " " + what + " copy", got, want);
      else if (ok && Object.getPrototypeOf(got) !== Object.prototype) fail(file.island + " " + key + " " + what + " prototype", "changed", "Object.prototype");
    };
    expect("extra key", Object.assign({}, v, { zz: 1 }), true, v);
    expect("__proto__ key", JSON.parse(JSON.stringify(v).replace(/^\{/, '{"__proto__":{"polluted":1}' + (keys.length ? "," : ""))), true, v);
    for (const k of keys) {
      const w = Object.assign({}, v);
      delete w[k];
      expect("missing " + k, w, false);
      if (typeof v[k] === "number") {
        expect("fraction " + k, Object.assign({}, v, { [k]: 0.5 }), false);
        expect("unsafe " + k, Object.assign({}, v, { [k]: 9007199254740992 }), false);
        expect("NaN " + k, Object.assign({}, v, { [k]: NaN }), false);
      }
    }
    if (keys.length > 0) expect("inherited", Object.create(v), false);
    for (const x of [null, [], "x", 5, true, undefined]) expect("non-object " + JSON.stringify(x), x, false);
  }
  if (({}).polluted !== undefined) fail("prototype polluted", ({}).polluted, undefined);
  if (!bad) console.log("ok dec " + file.island + " (" + path.basename(f) + "): " + n + " cases");
}
process.exit(bad ? 1 : 0);
