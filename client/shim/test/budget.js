// The hard limits on shim.js (client/WASM-DESIGN.md §7, §7.2 H7), checked mechanically:
//   node budget.js shim.js        exit 1 on any violation
// - at most 200 lines in all, each of at most 100 columns (Unicode characters);
// - at most 140 lines outside a `// BEGIN reserved ops` ... `// END reserved ops` block
//   (CALL/RELOAD/LISTEN; this shim has none, so the whole file must fit in 140);
// - "use strict"; exactly one global `var CascabelWasm`; ends with the module.exports line;
// - no eval, no `new Function`/`Function(`, no JSON, no dynamic import(), no `with`, no
//   require/import of anything, no `.innerHTML` except the single slot assignment of REFRESH;
// - the instantiation passes an empty import object: `WebAssembly.instantiate(m, {})`.
// What is not mechanical (no arithmetic on model data, no diff) is a review point (README).
"use strict";
const fs = require("fs");
const file = process.argv[2];
const text = fs.readFileSync(file, "utf8");
const lines = text.replace(/\n$/, "").split("\n");
const fails = [];
const bad = (what) => fails.push(what);
const code = lines.map((l) => l.replace(/\/\/.*$/, "")).join("\n");        // comments removed
let inReserved = false, core = 0;
for (const l of lines) {
  if (/\/\/ BEGIN reserved ops/.test(l)) inReserved = true;
  if (!inReserved) core++;
  if (/\/\/ END reserved ops/.test(l)) inReserved = false;
}
if (lines.length > 200) bad("more than 200 lines: " + lines.length);
if (core > 140) bad("more than 140 lines outside the reserved-ops block: " + core);
lines.forEach((l, i) => { if ([...l].length > 100) bad("line " + (i + 1) + " has " + [...l].length + " columns"); });
if (!/^"use strict";$/m.test(text)) bad('no "use strict"');
if ((code.match(/\bvar\s+CascabelWasm\b/g) || []).length !== 1 || /^\s*(var|let|const)\s+(?!CascabelWasm\b)/m.test(code.split("\n").filter((l) => !/^\s/.test(l)).join("\n"))) {
  bad("exactly one top-level binding, var CascabelWasm");
}
if (lines[lines.length - 1] !== 'if (typeof module === "object") module.exports = CascabelWasm;') bad("does not end with the module.exports line");
for (const [re, what] of [[/\beval\b/, "eval"], [/\bnew\s+Function\b|\bFunction\s*\(/, "Function constructor"], [/\bJSON\b/, "JSON"],
  [/\bimport\s*\(/, "dynamic import"], [/\bwith\s*\(/, "with"], [/\brequire\s*\(/, "require"], [/^\s*import\b/m, "import"],
  [/document\.write|outerHTML|insertAdjacentHTML|setAttribute\(\s*["']on/, "another HTML/script sink"]]) {
  if (re.test(code)) bad("uses " + what);
}
const inner = code.match(/\.innerHTML\b/g) || [];
if (inner.length !== 1 || !/slot\.innerHTML = h;/.test(code)) bad("innerHTML other than the one slot assignment (" + inner.length + ")");
const inst = code.match(/WebAssembly\.instantiate\(([^)]*)\)/g) || [];
if (inst.length !== 1 || !/WebAssembly\.instantiate\(m, \{\}\)/.test(code)) bad("instantiation without exactly an empty import object: " + inst.join(" "));
if (/WebAssembly\.(Instance|instantiateStreaming)\b/.test(code)) bad("another instantiation path");
if (fails.length) { for (const f of fails) console.log("FAIL budget " + file + ": " + f); process.exit(1); }
console.log("budget " + file + ": " + lines.length + " lines (limit 140 without CALL/RELOAD/LISTEN, 200 in all), " +
  "max " + Math.max(...lines.map((l) => [...l].length)) + " columns, no eval/Function/JSON/import, one innerHTML, empty import object");
