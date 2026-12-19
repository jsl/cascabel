"use strict";
// PROXY STUB of Cascabel's runtime (DESIGN.md §9.4): only `prim` (the §6.2
// table, copied from the design, plus DESIGN-SERVER-CALLS.md §4), `define`, and
// pure `step`/`html`/`subs`/`listens`.
// No DOM. The real runtime is client/runtime/runtime.js (another lane).
const MAX = 9007199254740991, clamp = (x) => Math.min(MAX, Math.max(-MAX, x)) + 0;
const pad2 = (a) => (a < 0 ? "-" + pad2(0 - a) : a < 10 ? "0" + a : String(a));
const prim = {
  add: (a, b) => clamp(a + b), sub: (a, b) => clamp(a - b), mul: (a, b) => clamp(a * b),
  div: (a, b) => (b === 0 ? 0 : Math.trunc(a / b) + 0), rem: (a, b) => (b === 0 ? 0 : (a % b) + 0),
  neg: (a) => 0 - a, min: (a, b) => Math.min(a, b), max: (a, b) => Math.max(a, b),
  show: (a) => String(a), pad2, len: (a) => a.length, push: (a, x) => a.concat([x]),
  removeAt: (a, i) => a.filter(function (_, j) { return j !== i; }),
  nth: (a, i, d) => (i >= 0 && i < a.length ? a[i] : d),
};
// DESIGN-SERVER-CALLS.md §4 and §7.1: operators, total payload reads, reply validators.
// Written from the design's table so the replay runs before the runtime lane lands.
// Every read tests OWN properties: a field may be named `constructor`.
const own = (o, k) => o !== null && typeof o === "object" && Object.prototype.hasOwnProperty.call(o, k);
function utf8len(s) {
  let n = 0;
  for (let i = 0; i < s.length; i++) {
    const u = s.charCodeAt(i);
    if (u < 0x80) n += 1;
    else if (u < 0x800) n += 2;
    else if (u >= 0xd800 && u <= 0xdbff && i + 1 < s.length && s.charCodeAt(i + 1) >= 0xdc00 && s.charCodeAt(i + 1) <= 0xdfff) { n += 4; i++; }
    else n += 3;
  }
  return Math.min(n, MAX);
}
const isInt = (a) => typeof a === "string" && /^-?[0-9]{1,15}$/.test(a);
const safeIn = (x, lo, hi) => Number.isSafeInteger(x) && x >= lo && x <= hi;
const strIn = (x, max) => typeof x === "string" && utf8len(x) <= max;
Object.assign(prim, {
  utf8len, isInt, toInt: (a) => (isInt(a) ? Number(a) + 0 : 0),
  fint: (p, f) => (own(p, f) && Number.isSafeInteger(p[f]) ? p[f] + 0 : 0),
  fbool: (p, f) => (own(p, f) && typeof p[f] === "boolean" ? p[f] : false),
  fstr: (p, f) => (own(p, f) && typeof p[f] === "string" ? p[f] : ""),
  fints: (p, f) => (own(p, f) && Array.isArray(p[f]) ? p[f] : []),
  fstrs: (p, f) => (own(p, f) && Array.isArray(p[f]) ? p[f] : []),
  ecode: (p) => (own(p, "e") && typeof p.e === "number" ? clamp(Math.trunc(p.e)) : 0),
  eissue: (p, f) => {
    if (!own(p, "i") || !Array.isArray(p.i)) return "";
    for (const t of p.i) if (Array.isArray(t) && t[0] === f) return typeof t[2] === "string" ? t[2] : "";
    return "";
  },
  vRec: (v) => v !== null && typeof v === "object" && !Array.isArray(v),
  vInt: (v, f, lo, hi) => own(v, f) && safeIn(v[f], lo, hi),
  vBool: (v, f) => own(v, f) && typeof v[f] === "boolean",
  vStr: (v, f, max) => own(v, f) && strIn(v[f], max),
  vInts: (v, f, n, lo, hi) => own(v, f) && Array.isArray(v[f]) && v[f].length <= n && v[f].every((x) => safeIn(x, lo, hi)),
  vStrs: (v, f, n, max) => own(v, f) && Array.isArray(v[f]) && v[f].length <= n && v[f].every((x) => strIn(x, max)),
});
const defs = {};
const VOID = { br: 1, hr: 1, img: 1, input: 1, meta: 1, link: 1 };
const esc = (s, attr) => String(s).replace(attr ? /[&<>"']/g : /[&<>]/g, (c) =>
  ({ "&": "&amp;", "<": "&lt;", ">": "&gt;", '"': "&quot;", "'": "&#39;" })[c]);
function html(v) {
  if (v === null) return "";
  if (typeof v === "string") return esc(v, false);
  if (Array.isArray(v)) return v.map(html).join("");
  if (v.n !== undefined && v.k !== undefined) return html(v.n);
  let s = "<" + v.t;
  for (const a of v.a) {
    if (a[0] === "a") s += " " + a[1] + '="' + esc(a[2], true) + '"';
    else if (a[0] === "f" && a[2] === true) s += " " + a[1];
  }
  return VOID[v.t] ? s + ">" : s + ">" + html(v.c) + "</" + v.t + ">";
}
const Cascabel = {
  prim,
  define: (name, def) => { defs[name] = def; },
  step: (name, m, tag, arg, now) => defs[name].update(m, tag, arg, now),
  html: (name, m) => html(defs[name].view(m)),
  subs: (name, m) => defs[name].subs(m),
  listens: (name, m) => (defs[name].listens ? defs[name].listens(m) : []),
  defs,
};
module.exports = Cascabel;
