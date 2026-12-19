// Converts the JavaScript backend's evaluator traces (client_js's gen_traces output and
// client/runtime/test/fixtures, `NAME.trace.json`: model as JSON, messages as {tag, arg, now})
// into wtraces for the REAL compiled modules in MODULE_DIR (NAME.wasm from gen_wtraces), so
// the traces the JS backend was tested on also run under interp_diff, wrun.js and the shim.
// They record no "dispatches"; wrun.js and interp_diff then skip that one check.
//   node old_traces.js MODULE_DIR OUTDIR TRACE.json...
"use strict";
const fs = require("fs"), path = require("path");
const [moddir, outdir, ...traces] = process.argv.slice(2);
const hex = (b) => Buffer.from(b).toString("hex");
const i64 = (v) => { const b = Buffer.alloc(8); b.writeBigInt64LE(BigInt(v)); return [...b]; };
const u32 = (v) => { const b = Buffer.alloc(4); b.writeUInt32LE(v >>> 0); return [...b]; };
const str = (s) => { const b = [...Buffer.from(s, "utf8")]; return [...u32(b.length), ...b]; };
function val(v, ty) {
  if (ty === "bool") { if (typeof v !== "boolean") return null; return [v ? 1 : 0]; }
  if (ty === "int") { if (typeof v !== "number") return null; return i64(v); }
  if (ty === "str") { if (typeof v !== "string") return null; return str(v); }
  if (ty === "ints") {
    if (!Array.isArray(v) || v.some((x) => typeof x !== "number")) return null;
    const out = [...u32(v.length)];
    for (const x of v) out.push(...i64(x));
    return out;
  }
  if (ty === "strs") {
    if (!Array.isArray(v) || v.some((x) => typeof x !== "string")) return null;
    const out = [...u32(v.length)];
    for (const x of v) out.push(...str(x));
    return out;
  }
  return null;
}
function blob(model, fieldTys) {                       // WASM-DESIGN.md §5.1, fields in declaration order
  const out = [];
  const vs = Object.values(model);
  for (let i = 0; i < vs.length; i++) {
    const v = vs[i];
    if (typeof v === "boolean") out.push(v ? 1 : 0);
    else if (typeof v === "number") out.push(...i64(v));
    else if (typeof v === "string") out.push(...str(v));
    else if (Array.isArray(v)) {
      const ty = fieldTys && fieldTys[i];
      if (ty === "ints" || (!ty && v.length > 0 && typeof v[0] === "number")) out.push(...val(v, "ints"));
      else out.push(...val(v, "strs"));
    } else throw new Error("unsupported model field " + JSON.stringify(v));
  }
  return out;
}
function message(m, meta) {                        // §5.2
  if (m.arg === null || m.arg === undefined) return [...u32(m.tag), ...u32(0), ...i64(m.now)];
  if (typeof m.arg === "number") return [...u32(m.tag), ...u32(1), ...i64(m.now), ...i64(m.arg)];
  if (typeof m.arg === "string") return [...u32(m.tag), ...u32(2), ...i64(m.now), ...str(m.arg)];
  if (typeof m.arg === "object") {
    if (typeof m.arg.e === "number" && Array.isArray(m.arg.i)) {
      const out = [...u32(m.tag), ...u32(4), ...i64(m.now), ...i64(m.arg.e), ...u32(m.arg.i.length)];
      for (const [f, c, msg] of m.arg.i) out.push(...str(f), ...str(c), ...str(msg));
      return out;
    }
    const out = [...u32(m.tag), ...u32(3), ...i64(m.now)];
    const mm = meta && meta.msgs && meta.msgs[m.tag];
    if (mm && mm.payload === "rec") {
      const rec = [];
      let ok = true;
      for (const f of mm.fields) {
        const b = val(m.arg[f.name], f.ty);
        if (!b) { ok = false; break; }
        rec.push(...b);
      }
      if (ok) out.push(...rec);
      else out.push(0xFF);
    } else {
      out.push(0xFF);
    }
    return out;
  }
  throw new Error("unsupported msg arg " + JSON.stringify(m.arg));
}
function convertEffects(effs, meta) {
  return effs.map((e) => {
    if (e[0] !== "call") return e;
    const p = meta.procs[e[1]];
    const blobBytes = [];
    for (const f of p.args) blobBytes.push(...val(e[2][f.name], f.ty));
    return ["call", p.path, p.hash, hex(blobBytes), e[3], e[4]];
  });
}
let n = 0;
for (const file of traces) {
  const t = JSON.parse(fs.readFileSync(file, "utf8"));
  const base = path.basename(file, ".trace.json");
  const dirTag = path.basename(path.dirname(file));
  // fixtures/stopwatch_laps.trace.json intentionally passes out-of-bounds count=-1 without `dec`;
  // Wasm always validates shape bounds, so we convert js/stopwatch_laps.trace.json instead.
  if (dirTag === "fixtures" && base === "stopwatch_laps") { console.log("skip fixtures/" + path.basename(file) + ": unvalidated out-of-bounds count"); continue; }
  const modName = base === "stopwatch_laps" ? "stopwatch_laps" : t.island;
  const wasm = modName + ".wasm";
  if (!fs.existsSync(path.join(moddir, wasm))) { console.log("skip " + path.basename(file) + ": no module " + wasm); continue; }
  // The layout and metadata come from gen_wtraces's own trace of the same island.
  const ref = JSON.parse(fs.readFileSync(path.join(moddir, modName + ".wtrace.json"), "utf8"));
  const fieldTys = ref.meta && ref.meta.fields;
  const steps = t.steps.map((s, i) => {
    const out = {
      in: hex(i === 0 ? blob(s.model, fieldTys) : message(s.msg, ref.meta)),
      call: i === 0 ? "mount" : "step",
      model: hex(blob(s.model, fieldTys)),
      html: s.html,
      subs: s.subs,
      effects: convertEffects(s.effects, ref.meta),
    };
    if (s.listens !== undefined) out.listens = s.listens;
    return out;
  });
  const name = "old-" + path.basename(path.dirname(file)) + "-" + base;
  const out = { island: t.island, wasm, layout: ref.layout, steps };
  if (ref.listen_specs) out.listen_specs = ref.listen_specs;
  fs.writeFileSync(path.join(outdir, name + ".wtrace.json"), JSON.stringify(out, null, 1) + "\n");
  n++;
}
console.log("old_traces: " + n + " converted");
