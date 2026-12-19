"use strict";
// node node_diff.js WASM_RUN WASM_CHECK CORPUS
//
// The differential test of WASM-DESIGN.md §9.1: runs every call of CORPUS/cases.json
// (written by modules.js) under Node's WebAssembly (V8) and under `wasm_run` (the reference
// interpreter of crate `wasm_spec`, built by real Rattle), and compares, call by call, the
// result values, the trap kinds and the dumped memory. A run marked `refOnly` (fuel, or a
// call the JS API cannot express) is compared with its `expect` lines only; a run with
// `expect` lines is compared with them as well as with V8. Then every module of
// CORPUS/rejects.json must make `wasm_check` print exactly its `expect` line, and
// `WebAssembly.validate` must give its `v8valid` (true for what is valid Wasm but outside
// the subset). Exit 0 only if everything agrees.
const fs = require("fs");
const path = require("path");
const { spawnSync } = require("child_process");

const [wasmRun, wasmCheck, corpus] = process.argv.slice(2);
if (!corpus) { console.error("usage: node node_diff.js WASM_RUN WASM_CHECK CORPUS"); process.exit(2); }

let failures = 0, compared = 0, executed = 0, v8calls = 0;
const fail = (msg) => { failures++; if (failures <= 40) console.log("FAIL " + msg); };

// ---- V8 -----------------------------------------------------------------------------
const trapKind = (e) => {
  if (!(e instanceof WebAssembly.RuntimeError)) return "NotATrap(" + e + ")";
  const m = e.message;
  if (/unreachable/.test(m)) return "Unreachable";
  if (/out of bounds/.test(m)) return "OutOfBounds";
  if (/divide by zero|remainder by zero/.test(m)) return "DivideByZero";
  if (/unrepresentable/.test(m)) return "Overflow";
  return "Unknown(" + m + ")";
};
const jsArg = (a) => {
  const [t, n] = a.split(":");
  return t === "i32" ? Number(BigInt.asIntN(32, BigInt(n))) : BigInt.asIntN(64, BigInt(n));
};
const show = (r) => {
  if (r === undefined) return "returned";
  if (typeof r === "number") return "returned i32:" + (r >>> 0);
  if (typeof r === "bigint") return "returned i64:" + BigInt.asUintN(64, r);
  return "returned ?" + r;
};
const hex = (u8) => Buffer.from(u8).toString("hex");

function underV8(bytes, run) {
  const inst = new WebAssembly.Instance(new WebAssembly.Module(bytes), {});
  const mem = Object.values(inst.exports).find((x) => x instanceof WebAssembly.Memory);
  const lines = [];
  for (const c of run.calls) {
    for (const [at, h] of c.writes) new Uint8Array(mem.buffer).set(Buffer.from(h, "hex"), at);
    const f = inst.exports[c.export];
    let what;
    if (typeof f !== "function") what = "no-such-export";
    else {
      try { what = show(f(...c.args.map(jsArg))); } catch (e) { what = "trapped " + trapKind(e); }
    }
    v8calls++;
    lines.push(`call ${c.export}: ${what}`);
    for (const [at, len] of c.dumps) {
      const u8 = new Uint8Array(mem.buffer);
      lines.push(at + len > u8.length ? `dump ${at} ${len}: out-of-range` : `dump ${at} ${len}: ${hex(u8.subarray(at, at + len))}`);
    }
  }
  return lines;
}

// ---- the reference interpreter ---------------------------------------------------------
function underRef(file, run) {
  const argv = [file];
  run.calls.forEach((c, i) => {
    if (i === 0) argv.push(c.export); else argv.push("--then", c.export);
    argv.push(...c.args);
    for (const [at, h] of c.writes) argv.push("--write", String(at), h);
    for (const [at, len] of c.dumps) argv.push("--dump", String(at), String(len));
  });
  if (run.fuel !== undefined) argv.push("--fuel", String(run.fuel));
  const r = spawnSync(wasmRun, argv, { encoding: "utf8", maxBuffer: 1 << 26 });
  if (r.status !== 0) { fail(`${file}: wasm_run exited ${r.status} (signal ${r.signal}): ${r.stdout.slice(-300)} ${r.stderr.slice(-300)}`); return null; }
  const lines = r.stdout.split("\n").filter((l) => l.length);
  for (const l of lines) if (l.startsWith("executed: ")) executed += Number(l.slice(10));
  return lines.filter((l) => !l.startsWith("executed: "));
}

const cases = JSON.parse(fs.readFileSync(path.join(corpus, "cases.json"), "utf8"));
for (const c of cases) {
  const file = path.join(corpus, c.file);
  const bytes = fs.readFileSync(file);
  if (!WebAssembly.validate(bytes)) fail(`${c.file}: V8 does not validate it`);
  const chk = spawnSync(wasmCheck, [file], { encoding: "utf8" });
  if (chk.stdout.trim() !== "valid") fail(`${c.file}: wasm_check says ${chk.stdout.trim()}`);
  c.runs.forEach((run, k) => {
    const ref = underRef(file, run);
    if (!ref) return;
    if (run.expect) {
      // each expected line appears in wasm_run's output, in order
      let j = 0;
      for (const l of ref) if (j < run.expect.length && l === run.expect[j]) j++;
      if (j !== run.expect.length) fail(`${c.file} run ${k}: expected ${JSON.stringify(run.expect)}, wasm_run gave ${JSON.stringify(ref)}`);
    }
    if (run.refOnly) { compared += run.calls.length; return; }
    const v8 = underV8(bytes, run);
    if (v8.length !== ref.length) { fail(`${c.file} run ${k}: ${v8.length} lines under V8, ${ref.length} under wasm_run`); return; }
    for (let i = 0; i < v8.length; i++) if (v8[i] !== ref[i]) fail(`${c.file} run ${k}: V8 "${v8[i]}" vs wasm_run "${ref[i]}"`);
    compared += run.calls.length;
  });
}

const rejects = JSON.parse(fs.readFileSync(path.join(corpus, "rejects.json"), "utf8"));
let outside = 0;
for (const r of rejects) {
  const file = path.join(corpus, r.file);
  const bytes = fs.readFileSync(file);
  const chk = spawnSync(wasmCheck, [file], { encoding: "utf8" });
  const ours = chk.stdout.trim();
  if (ours !== r.expect) fail(`${r.file}: wasm_check "${ours}", expected "${r.expect}"`);
  if (chk.status !== 1) fail(`${r.file}: wasm_check exited ${chk.status}, expected 1`);
  const v8 = WebAssembly.validate(bytes);
  if (v8 !== r.v8valid) fail(`${r.file}: WebAssembly.validate ${v8}, expected ${r.v8valid}`);
  if (v8) outside++;
  if (r.expect.startsWith("instantiate:")) {
    let threw = false;
    try { new WebAssembly.Instance(new WebAssembly.Module(bytes), {}); } catch (e) { threw = true; }
    if (!threw) fail(`${r.file}: V8 instantiated it`);
  }
}

const ncalls = cases.reduce((n, c) => n + c.runs.reduce((k, r) => k + r.calls.length, 0), 0);
console.log(`node_diff: ${cases.length} modules, ${ncalls} calls (${v8calls} also under V8 ${process.versions.v8}), ` +
  `${executed} instructions run by wasm_run; ${rejects.length} modules refused by wasm_check ` +
  `(${outside} of them valid Wasm outside the subset, ${rejects.length - outside} refused by V8 too)`);
if (failures) { console.log(`node_diff: ${failures} FAILURES`); process.exit(1); }
console.log("node_diff: all agree");
