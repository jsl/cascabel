"use strict";
// Differential check: the server's operators (client_expr::step, via the
// self-check's --prim-cases output) against the JavaScript formulas of
// DESIGN.md §6.2, evaluated on IEEE doubles exactly as written there; then,
// after the `#str` line, the string operators Utf8Len / IsInt / ToInt against
// the `P` formulas of DESIGN-SERVER-CALLS.md §4 (on JavaScript's UTF-16 strings).
//   node prim_diff.js CASES.txt
const fs = require("fs");
const MAX = 9007199254740991;
const clamp = x => Math.min(MAX, Math.max(-MAX, x)) + 0;
const P = {
  add: (a, b) => clamp(a + b), sub: (a, b) => clamp(a - b), mul: (a, b) => clamp(a * b),
  div: (a, b) => b === 0 ? 0 : Math.trunc(a / b) + 0,
  rem: (a, b) => b === 0 ? 0 : (a % b) + 0,
  min: (a, b) => Math.min(a, b), max: (a, b) => Math.max(a, b),
  neg: a => 0 - a,
  lt: (a, b) => a < b, le: (a, b) => a <= b, eq: (a, b) => a === b, ne: (a, b) => a !== b,
  show: a => String(a),
};
P.pad2 = a => a < 0 ? "-" + P.pad2(0 - a) : a < 10 ? "0" + a : String(a);
// DESIGN-SERVER-CALLS.md §4, exactly as specified for runtime.js.
const S = {
  utf8len: a => {
    let n = 0;
    for (let i = 0; i < a.length; i++) {
      const c = a.charCodeAt(i);
      if (c < 0x80) n += 1;
      else if (c < 0x800) n += 2;
      else if (c >= 0xD800 && c <= 0xDBFF && i + 1 < a.length && a.charCodeAt(i + 1) >= 0xDC00 && a.charCodeAt(i + 1) <= 0xDFFF) { n += 4; i++; }
      else n += 3;
    }
    return n;
  },
  isInt: a => /^-?[0-9]{1,15}$/.test(a),
};
S.toInt = a => S.isInt(a) ? Number(a) + 0 : 0;
const all = fs.readFileSync(process.argv[2], "utf8").split("\n").filter(l => l.length > 0);
const split = all.findIndex(l => l.startsWith("#str"));
const lines = split < 0 ? all : all.slice(0, split);
const strLines = split < 0 ? [] : all.slice(split + 1);
const ops = lines[0].split(" ");
let cases = 0, bad = 0, negzero = 0;
for (const line of lines.slice(1)) {
  const cols = line.split(" ").map(s => JSON.parse(s));
  const [a, b] = cols;
  ops.forEach((op, k) => {
    const want = (op === "neg" || op === "show" || op === "pad2") ? P[op](a) : P[op](a, b);
    if (Object.is(want, -0)) negzero++;
    const got = cols[k + 2];
    cases++;
    if (!Object.is(want, got)) {
      if (bad++ < 10) console.log("MISMATCH", op, a, b, "server:", JSON.stringify(got), "js:", JSON.stringify(want));
    }
  });
}
console.log(`prim_diff: ${lines.length - 1} input pairs, ${cases} operator results, ${bad} mismatches, ${negzero} negative zeros (node ${process.version})`);
let sbad = 0, scases = 0, sneg = 0, sints = 0;
for (const line of strLines) {
  const [text, len, isint, toint] = line.split("\t").map(c => JSON.parse(c));
  const want = [S.utf8len(text), S.isInt(text), S.toInt(text)];
  const got = [len, isint, toint];
  if (Object.is(want[2], -0)) sneg++;
  if (want[1]) sints++;
  for (let k = 0; k < 3; k++) {
    scases++;
    if (!Object.is(want[k], got[k])) {
      if (sbad++ < 10) console.log("MISMATCH", ["utf8len", "isint", "toint"][k], JSON.stringify(text), "server:", JSON.stringify(got[k]), "js:", JSON.stringify(want[k]));
    }
  }
}
console.log(`prim_diff strings: ${strLines.length} strings (${sints} integer texts), ${scases} operator results, ${sbad} mismatches, ${sneg} negative zeros`);
process.exit(bad === 0 && negzero === 0 && sbad === 0 && sneg === 0 && strLines.length > 0 ? 0 : 1);
