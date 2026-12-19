"use strict";
// node proxy/replay.js RUNTIME.js ISLAND.js TRACE.json...
// Replays each trace through the island file (same checks as §9's diff.js:
// model deep-equal and JSON round trip, html string, subs' active column,
// effects with nulls dropped, the listens column when the trace has one; and no -0 anywhere). Prints "ok NAME (FILE): N steps" per trace.
const fs = require("fs"), path = require("path");
const [runtimePath, islandPath, ...traces] = process.argv.slice(2);
globalThis.Cascabel = require(path.resolve(runtimePath));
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
for (const t of traces) {
  const trace = JSON.parse(fs.readFileSync(t, "utf8"));
  const name = trace.island;
  let model = null, failed = false;
  trace.steps.forEach((s, i) => {
    if (failed) return;
    let effects = [];
    if (s.msg === null) model = s.model;
    else {
      const r = Cascabel.step(name, model, s.msg.tag, s.msg.arg, s.msg.now);
      model = r[0];
      // A guarded call whose `when` is false is `null` in the island's output and absent
      // from the trace (DESIGN-SERVER-CALLS.md §4): drop nulls before comparing.
      effects = r[1].filter((e) => e !== null);
    }
    const checks = [
      ["model", model, s.model, same(model, s.model) && same(JSON.parse(JSON.stringify(model)), s.model)],
      ["html", Cascabel.html(name, model), s.html, Cascabel.html(name, model) === s.html],
      ["subs", Cascabel.subs(name, model).map((x) => x[1]), s.subs, same(Cascabel.subs(name, model).map((x) => x[1]), s.subs)],
      ["effects", effects, s.effects, same(effects, s.effects)],
    ];
    if (s.listens !== undefined) {
      const got = Cascabel.listens(name, model).map((x) => x[1]);
      checks.push(["listens", got, s.listens, same(got, s.listens)]);
    }
    for (const [what, got, want, ok] of checks) {
      if (!ok && !failed) {
        console.log("FAIL " + name + " (" + path.basename(t) + ") step " + i + ": " + what);
        console.log("  got:  " + JSON.stringify(got));
        console.log("  want: " + JSON.stringify(want));
        failed = true; bad++;
      }
    }
  });
  if (!failed) console.log("ok " + name + " (" + path.basename(t) + "): " + trace.steps.length + " steps");
}
process.exit(bad ? 1 : 0);
