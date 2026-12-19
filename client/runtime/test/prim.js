"use strict";
// node test/prim.js runtime.js [cases]
// Checks Cascabel.prim (the §6.2 table as shipped in runtime.js) against a BigInt
// reference of the server's meaning, with a seeded PRNG so a failure reproduces.
const path = require("path");
const P = require(path.resolve(process.argv[2] || "runtime.js")).prim;
const CASES = Number(process.argv[3] || 1000000);
const MAX = 9007199254740991, BM = BigInt(MAX);
const bclamp = (x) => (x > BM ? BM : x < -BM ? -BM : x);
const R = {
  add: (a, b) => bclamp(a + b), sub: (a, b) => bclamp(a - b), mul: (a, b) => bclamp(a * b),
  div: (a, b) => (b === 0n ? 0n : a / b), rem: (a, b) => (b === 0n ? 0n : a % b),
  min: (a, b) => (a < b ? a : b), max: (a, b) => (a > b ? a : b),
};
let seed = 0x9e3779b9;
function rand() { // xorshift32 in [0, 1)
  seed ^= seed << 13; seed >>>= 0; seed ^= seed >>> 17; seed ^= seed << 5; seed >>>= 0;
  return seed / 4294967296;
}
const EDGES = [0, 1, -1, 2, -2, 3, 9, 10, 59, 60, 1000, 3600, MAX, -MAX, MAX - 1, -MAX + 1, 94906265, 94906266, 94906267];
function rnd() {
  if (rand() < 0.2) return EDGES[Math.floor(rand() * EDGES.length)];
  let v = Math.floor(rand() * Math.pow(2, Math.floor(rand() * 54)));
  if (v > MAX) v = MAX;
  if (rand() < 0.2) v = MAX - Math.floor(rand() * 1000);
  return rand() < 0.5 ? v : 0 - v;
}
function refPad2(a) { const s = (a < 0n ? -a : a).toString(); return (a < 0n ? "-" : "") + (s.length < 2 ? "0" + s : s); }
let bad = 0, n = 0;
function check(what, got, want) {
  n++;
  if (Object.is(got, -0) || got !== want) { if (bad++ < 10) console.log("MISMATCH", what, JSON.stringify(got), JSON.stringify(want)); }
}
for (let i = 0; i < CASES; i++) {
  const a = rnd(), b = rnd(), A = BigInt(a), B = BigInt(b);
  for (const op of Object.keys(R)) {
    const got = P[op](a, b);
    check(op + "(" + a + "," + b + ")", Number.isSafeInteger(got) ? BigInt(got) : got, R[op](A, B));
    if (Object.is(got, -0)) check(op + " -0", "-0", "0");
  }
  check("neg(" + a + ")", BigInt(P.neg(a)), -A);
  check("show(" + a + ")", P.show(a), A.toString());
  check("pad2(" + a + ")", P.pad2(a), refPad2(A));
}
// Lists: never mutate, out-of-range behaviour.
const xs = [5, 6, 7];
check("push", JSON.stringify(P.push(xs, 8)), "[5,6,7,8]");
check("removeAt 1", JSON.stringify(P.removeAt(xs, 1)), "[5,7]");
check("removeAt -1", JSON.stringify(P.removeAt(xs, -1)), "[5,6,7]");
check("removeAt 3", JSON.stringify(P.removeAt(xs, 3)), "[5,6,7]");
check("nth 2", P.nth(xs, 2, 0), 7);
check("nth 3", P.nth(xs, 3, 0), 0);
check("nth -1", P.nth(["a"], -1, ""), "");
check("len", P.len(xs), 3);
check("unmutated", JSON.stringify(xs), "[5,6,7]");
for (const [a, b] of [[-5, 0], [0, -5]]) check("mul -0 " + a + "*" + b, P.mul(a, b), 0);
check("div -1/2", P.div(-1, 2), 0);
check("rem -1%1", P.rem(-1, 1), 0);
check("rem -4%2", P.rem(-4, 2), 0);

// DESIGN-SERVER-CALLS.md §4: Utf8Len against TextEncoder (after the §3.5 replacement, which
// is what the server sees), IsInt/ToInt against a BigInt reading of the digits.
const enc = new TextEncoder();
const UNITS = [0x41, 0x7f, 0x80, 0x7ff, 0x800, 0xfffd, 0xffff, 0xd800, 0xdbff, 0xdc00, 0xdfff, 0xd83d, 0xde00, 0x0, 0x10, 0xe9];
for (let i = 0; i < CASES / 10; i++) {
  let str = "";
  const len = Math.floor(rand() * 8);
  for (let k = 0; k < len; k++) str += String.fromCharCode(rand() < 0.5 ? UNITS[Math.floor(rand() * UNITS.length)] : Math.floor(rand() * 0x10000));
  const w = P.wf(str);
  check("utf8len(" + JSON.stringify(str) + ")", P.utf8len(str), enc.encode(w).length);
  check("utf8len wf", P.utf8len(w), P.utf8len(str));
  check("wf is well-formed", w.isWellFormed(), true);
  check("wf keeps well-formed text", str.isWellFormed() ? w === str : true, true);
}
for (const [str, bytes] of [["", 0], ["abc", 3], ["\u00e9", 2], ["\u20ac", 3], ["\ud83d\ude00", 4], ["\ufffd", 3], ["\ud800", 3], ["\udc00\ud800", 6], ["a\ud83d", 4]]) {
  check("utf8len " + JSON.stringify(str), P.utf8len(str), bytes);
}
function refIsInt(t) {
  if (t.length === 0 || t.length > 16) return false;
  const d = t[0] === "-" ? t.slice(1) : t;
  return d.length >= 1 && d.length <= 15 && [...d].every((c) => c >= "0" && c <= "9");
}
const DIGITS = "0123456789-+ .e";
for (let i = 0; i < CASES / 10; i++) {
  let t = "";
  const len = Math.floor(rand() * 18);
  for (let k = 0; k < len; k++) t += rand() < 0.9 ? DIGITS[Math.floor(rand() * 10)] : DIGITS[Math.floor(rand() * DIGITS.length)];
  if (rand() < 0.3) t = "-" + t;
  const ok = refIsInt(t);
  check("isInt(" + t + ")", P.isInt(t), ok);
  check("toInt(" + t + ")", ok ? BigInt(P.toInt(t)) : P.toInt(t), ok ? BigInt(t) : 0);
  if (Object.is(P.toInt(t), -0)) check("toInt -0 " + t, "-0", "0");
}
for (const [t, want] of [["-0", 0], ["007", 7], ["999999999999999", 999999999999999], ["-999999999999999", -999999999999999],
  ["1000000000000000", 0], ["", 0], ["-", 0], [" 1", 0], ["1 ", 0], ["+1", 0], ["1e3", 0], ["0x10", 0], ["١", 0]]) {
  check("toInt " + JSON.stringify(t), P.toInt(t), want);
  if (Object.is(P.toInt(t), -0)) check("toInt -0", "-0", "0");
}
// Total reads and validators: own properties only, right type, bounds.
const rec = JSON.parse('{"count":5,"b":true,"s":"x\u00e9","l":[1,2],"constructor":3,"f":1.5,"big":9007199254740992}');
check("fint", P.fint(rec, "count"), 5);
check("fint own constructor", P.fint(rec, "constructor"), 3);
check("fint inherited toString", P.fint({}, "toString"), 0);
check("fint fraction", P.fint(rec, "f"), 0);
check("fint unsafe", P.fint(rec, "big"), 0);
check("fint null", P.fint(null, "count"), 0);
check("fint string", P.fint("abc", "length"), 0);
check("fbool", P.fbool(rec, "b"), true);
check("fbool mistyped", P.fbool(rec, "count"), false);
check("fstr", P.fstr(rec, "s"), "x\u00e9");
check("fstr inherited", P.fstr({}, "constructor"), "");
check("fints", JSON.stringify(P.fints(rec, "l")), "[1,2]");
check("fstrs mistyped", JSON.stringify(P.fstrs(rec, "s")), "[]");
check("ecode", P.ecode({ e: 4, i: [] }), 4);
check("ecode record", P.ecode(rec), 0);
check("ecode null", P.ecode(null), 0);
check("eissue first", P.eissue({ e: 1, i: [["a", "c", "one"], ["a", "c", "two"]] }, "a"), "one");
check("eissue base", P.eissue({ e: 1, i: [["", "c", "base"]] }, ""), "base");
check("eissue none", P.eissue({ e: 1, i: [["b", "c", "x"]] }, "a"), "");
check("eissue malformed", P.eissue({ e: 1, i: "x" }, "a"), "");
check("vRec", [P.vRec({}), P.vRec([]), P.vRec(null), P.vRec(1), P.vRec("x")].join(), "true,false,false,false,false");
check("vInt", [P.vInt(rec, "count", 0, 5), P.vInt(rec, "count", 6, 9), P.vInt(rec, "f", 0, 9), P.vInt(rec, "big", 0, 1e300),
  P.vInt(Object.create({ count: 1 }), "count", 0, 9), P.vInt(rec, "constructor", 0, 9)].join(), "true,false,false,false,false,true");
check("vBool", [P.vBool(rec, "b"), P.vBool(rec, "count")].join(), "true,false");
check("vStr bytes", [P.vStr(rec, "s", 3), P.vStr(rec, "s", 2), P.vStr(rec, "count", 9)].join(), "true,false,false");
check("vInts", [P.vInts(rec, "l", 2, 1, 2), P.vInts(rec, "l", 1, 1, 2), P.vInts(rec, "l", 2, 2, 2), P.vInts({ l: [1.5] }, "l", 9, 0, 9)].join(), "true,false,false,false");
check("vStrs", [P.vStrs({ l: ["\u00e9", "a"] }, "l", 2, 2), P.vStrs({ l: ["\u00e9"] }, "l", 2, 1), P.vStrs({ l: [1] }, "l", 2, 9)].join(), "true,false,false");
// The fallback of `wf` (an engine without String.prototype.toWellFormed).
const saved = String.prototype.toWellFormed;
delete String.prototype.toWellFormed;
for (const [str, want] of [["a\ud800b", "a\ufffdb"], ["\udc00\ud83d\ude00\ud83d", "\ufffd\ud83d\ude00\ufffd"], ["ok", "ok"]]) check("wf fallback " + JSON.stringify(str), P.wf(str), want);
String.prototype.toWellFormed = saved;
console.log("prim: " + n + " checks, " + bad + " mismatches");
process.exit(bad === 0 ? 0 : 1);
