"use strict";
// The compiled-island leg of the forms differential (DESIGN-SERVER-CALLS.md §11):
//   node island_diff.js runtime.js DIR
// For every DIR/NAME.js (written by forms_check from client_js::compile of the derived
// island) and DIR/NAME.cases.jsonl, runs `submit` through the compiled `update` with the
// runtime's primitives (client/runtime/src/runtime.js) and checks, per case:
//   - the call fires iff the reference `client_accepts` holds (island_agrees, in JS);
//   - the non-null effects equal the server evaluator's `effects_json` (arguments included);
//   - the model after `submit` equals the server evaluator's, also after a JSON round trip;
//   - for a sample of cases, `Cascabel.html` of that model equals the server's `render`.
const fs = require("fs");
const path = require("path");

const [runtimePath, dir] = process.argv.slice(2);
if (!dir) {
  console.error("usage: node island_diff.js runtime.js DIR");
  process.exit(2);
}
globalThis.Cascabel = require(path.resolve(runtimePath));

function same(a, b) {
  if (typeof a === "number" && Object.is(a, -0)) return false;
  if (Array.isArray(a) || Array.isArray(b)) {
    return Array.isArray(a) && Array.isArray(b) && a.length === b.length && a.every((x, i) => same(x, b[i]));
  }
  if (a && b && typeof a === "object" && typeof b === "object") {
    const ka = Object.keys(a), kb = Object.keys(b);
    return same(ka, kb) && ka.every((k) => same(a[k], b[k]));
  }
  return a === b;
}

let total = 0;
for (const file of fs.readdirSync(dir).filter((f) => f.endsWith(".js")).sort()) {
  const name = file.slice(0, -3);
  require(path.resolve(dir, file));
  const lines = fs.readFileSync(path.join(dir, name + ".cases.jsonl"), "utf8").split("\n").filter((l) => l.length > 0);
  let fired = 0, html = 0, bad = 0;
  lines.forEach((line, i) => {
    const c = JSON.parse(line);
    const r = Cascabel.step(name, c.m, c.tag, null, 0);
    const effects = r[1].filter((e) => e !== null);
    const fires = effects.some((e) => e[0] === "call");
    const problems = [];
    if (fires !== c.accepts) problems.push("fires=" + fires + " reference=" + c.accepts);
    if (!same(effects, c.e)) problems.push("effects " + JSON.stringify(effects) + " want " + JSON.stringify(c.e));
    if (!same(r[0], c.m2)) problems.push("model after submit");
    if (!same(JSON.parse(JSON.stringify(r[0])), c.m2)) problems.push("model after JSON");
    if ("h" in c) {
      html++;
      const h = Cascabel.html(name, r[0]);
      if (h !== c.h) problems.push("html\n  got:  " + h + "\n  want: " + c.h);
    }
    if (fires) fired++;
    if (problems.length > 0) {
      bad++;
      if (bad <= 5) console.log("FAIL " + name + " case " + i + ": " + problems.join("; ") + "\n  model: " + JSON.stringify(c.m));
    }
  });
  if (bad > 0) {
    console.log("FAIL " + name + ": " + bad + " of " + lines.length + " cases differ");
    process.exit(1);
  }
  console.log("ok " + name + ": " + lines.length + " cases under the compiled island (" + fired + " fire the call, " + html + " HTML compared)");
  total += lines.length;
}
console.log("island_diff: all " + total + " cases agree");
