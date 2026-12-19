"use strict";
// Differential test (DESIGN.md §9): node test/diff.js runtime.js NAME.js NAME.trace.json
// Replays the trace's messages through the runtime and the compiled island file and
// compares model, Cascabel.html, the `active` column of Cascabel.subs, the `active` column
// of Cascabel.listens (when the trace has `listens`), and effects. A message argument may
// be an object (a record, or an error {e, i}: DESIGN-SERVER-CALLS.md §3.4); `null` effects
// (a Call whose guard is false) are dropped, as the runtime drops them.
const fs = require("fs");
const path = require("path");

const [runtimePath, islandPath, tracePath] = process.argv.slice(2);
if (!tracePath) {
  console.error("usage: node test/diff.js runtime.js NAME.js NAME.trace.json");
  process.exit(2);
}
globalThis.Cascabel = require(path.resolve(runtimePath));
require(path.resolve(islandPath));
const trace = JSON.parse(fs.readFileSync(tracePath, "utf8"));
const name = trace.island;

function same(a, b) {
  if (typeof a === "number" && Object.is(a, -0)) return false; // -0 must never appear
  if (Array.isArray(a) || Array.isArray(b)) {
    return Array.isArray(a) && Array.isArray(b) && a.length === b.length && a.every((x, i) => same(x, b[i]));
  }
  if (a && b && typeof a === "object" && typeof b === "object") {
    const ka = Object.keys(a), kb = Object.keys(b);
    return same(ka, kb) && ka.every((k) => same(a[k], b[k]));
  }
  return a === b;
}
function fail(i, what, got, want) {
  console.log("FAIL " + name + " step " + i + ": " + what);
  console.log("  got:  " + JSON.stringify(got));
  console.log("  want: " + JSON.stringify(want));
  process.exit(1);
}

let model = null;
trace.steps.forEach((s, i) => {
  let effects = [];
  if (s.msg === null) {
    model = s.model; // step 0: the initial model, as JSON.parse would give it in the browser
  } else {
    const r = Cascabel.step(name, model, s.msg.tag, s.msg.arg, s.msg.now);
    model = r[0];
    effects = r[1].filter((e) => e !== null);
  }
  if (!same(model, s.model)) fail(i, "model", model, s.model);
  // The model must survive the trip through JSON (it travels in the page that way).
  if (!same(JSON.parse(JSON.stringify(model)), s.model)) fail(i, "model after JSON", model, s.model);
  const html = Cascabel.html(name, model);
  if (html !== s.html) fail(i, "html", html, s.html);
  const active = Cascabel.subs(name, model).map((x) => x[1]);
  if (!same(active, s.subs)) fail(i, "subs", active, s.subs);
  if ("listens" in s) {
    const on = Cascabel.listens(name, model).map((x) => x[1]);
    if (!same(on, s.listens)) fail(i, "listens", on, s.listens);
  }
  if (!same(effects, s.effects)) fail(i, "effects", effects, s.effects);
});
console.log("ok " + name + ": " + trace.steps.length + " steps");
