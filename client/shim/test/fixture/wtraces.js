// Converts server-evaluator traces (client_js's gen_traces / client/runtime/test/fixtures,
// `NAME.trace.json`: model as JSON, messages as {tag, arg, now}) into the §10.1 wtrace format
// (model and messages as §5.1/§5.2 bytes in hex), for the fixture modules. This is what
// client_wasm's gen_wtraces will produce directly once it exists. Also writes two synthetic
// traces: an invalid model blob (mount must answer 0xFFFFFFFF) and a step that exhausts the
// arena of `stopwatch_tiny` (a trap; the old model must stand and the island must stop).
//   node wtraces.js FIXTURE_DIR OUTDIR TRACE.json...
"use strict";
const fs = require("fs"), path = require("path");
const [fxdir, outdir, ...traces] = process.argv.slice(2);

const hex = (b) => Buffer.from(b).toString("hex");
const i64 = (v) => { const b = Buffer.alloc(8); b.writeBigInt64LE(BigInt(v)); return [...b]; };
const u32 = (v) => { const b = Buffer.alloc(4); b.writeUInt32LE(v >>> 0); return [...b]; };
function blob(model) {                       // §5.1, fields in declaration (JSON key) order
  const out = [];
  for (const v of Object.values(model)) {
    if (typeof v === "boolean") out.push(v ? 1 : 0);
    else if (typeof v === "number") out.push(...i64(v));
    else if (typeof v === "string") { const s = [...Buffer.from(v, "utf8")]; out.push(...u32(s.length), ...s); }
    else throw new Error("fixture traces use Int and Bool only");
  }
  return out;
}
function message(m) {                        // §5.2
  const kind = m.arg === null ? 0 : typeof m.arg === "number" ? 1 : 2;
  const out = [...u32(m.tag), ...u32(kind), ...i64(m.now)];
  if (kind === 1) out.push(...i64(m.arg));
  if (kind === 2) { const s = [...Buffer.from(m.arg, "utf8")]; out.push(...u32(s.length), ...s); }
  return out;
}
function layoutOf(file) {
  const b = fs.readFileSync(file), m = new WebAssembly.Instance(new WebAssembly.Module(b), {});
  const dv = new DataView(m.exports.memory.buffer), u = (at) => dv.getUint32(at, true);
  return { in_ptr: u(8), in_cap: u(12), out_ptr: u(16), out_cap: u(20) };
}
function convert(t, wasm) {
  const steps = t.steps.map((s, i) => {
    const base = { model: hex(blob(s.model)), html: s.html, subs: s.subs, effects: s.effects };
    return i === 0 ? { in: hex(blob(s.model)), call: "mount", ...base } : { in: hex(message(s.msg)), call: "step", ...base };
  });
  return { island: t.island, layout: layoutOf(wasm), steps };
}
const written = [];
function write(name, w) {
  fs.writeFileSync(path.join(outdir, name + ".wtrace.json"), JSON.stringify(w, null, 1) + "\n");
  written.push(name);
}
for (const file of traces) {
  const t = JSON.parse(fs.readFileSync(file, "utf8"));
  const wasm = path.join(fxdir, t.island + ".wasm");
  if (!fs.existsSync(wasm)) { console.log("skip " + path.basename(file) + " (no fixture module for " + t.island + ")"); continue; }
  // Record or error arguments (procedure replies, channel events): an island the Wasm backend
  // refuses, so not the island of the fixture module with that name (stopwatch_laps is "stopwatch").
  if (t.steps.some((s) => s.msg && s.msg.arg !== null && typeof s.msg.arg === "object")) {
    console.log("skip " + path.basename(file) + " (record or error arguments: refused by client_wasm)"); continue;
  }
  write(path.basename(file, ".trace.json"), convert(t, wasm));
}
// Synthetic 1: invalid model blobs are refused and nothing is mounted.
write("counter-badblob", { island: "counter", layout: layoutOf(path.join(fxdir, "counter.wasm")), steps: [
  { in: "00", call: "mount", model: null }]});
// Synthetic 2: a step that does not fit the (tiny) arena traps; the model stands; fail-stop.
const sw = { running: false, started_at: 0, banked: 0, now: 0, skew: 0 };
const swHtml = "<div class=\"stopwatch\"><span class=\"elapsed\" role=\"timer\">00:00:00</span><button>Start</button>" +
  "<button hidden>Stop</button><button>Reset</button><form id=\"save\" method=\"post\" action=\"/timer/stop\">" +
  "<input type=\"hidden\" name=\"elapsed_ms\" value=\"0\"></form><ul id=\"entries\" class=\"entries\"></ul></div>";
write("stopwatch_tiny-trap", { island: "stopwatch", layout: layoutOf(path.join(fxdir, "stopwatch_tiny.wasm")), steps: [
  { in: hex(blob(sw)), call: "mount", model: hex(blob(sw)), html: swHtml, subs: [false], effects: [] },
  { in: hex(message({ tag: 0, arg: null, now: 7000 })), call: "step", trap: true, model: hex(blob(sw)) },
  { in: hex(message({ tag: 2, arg: null, now: 8000 })), call: "step", dead: true }]});
console.log("wtraces: " + written.join(" "));
