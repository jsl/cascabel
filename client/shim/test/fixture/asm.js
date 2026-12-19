// A tiny assembler for the Wasm 1.0 subset of client/WASM-DESIGN.md §3 (test fixture only).
// Bodies are flat byte arrays built from the helpers below; `module` lays out the sections
// of §3.3 in order.
"use strict";
const u32 = (n) => { const o = []; n >>>= 0; do { let b = n & 0x7f; n >>>= 7; if (n) b |= 0x80; o.push(b); } while (n); return o; };
const sleb = (v) => {
  v = BigInt(v); const o = [];
  for (;;) {
    const b = Number(v & 0x7fn); v >>= 7n;
    if ((v === 0n && !(b & 0x40)) || (v === -1n && (b & 0x40))) { o.push(b); return o; }
    o.push(b | 0x80);
  }
};
const vec = (xs) => [...u32(xs.length), ...xs.flat(Infinity)];
const sec = (id, body) => (body.length ? [id, ...u32(body.length), ...body] : []);
const name = (t) => { const b = [...Buffer.from(t, "utf8")]; return [...u32(b.length), ...b]; };
const I32 = 0x7f, I64 = 0x7e;

// Instructions. Memory instructions use alignment hint 0 (§3.2) and an offset immediate.
const W = {
  unreachable: [0x00], return_: [0x0f], drop: [0x1a], select: [0x1b],
  get: (i) => [0x20, ...u32(i)], set: (i) => [0x21, ...u32(i)], tee: (i) => [0x22, ...u32(i)],
  gget: (i) => [0x23, ...u32(i)], gset: (i) => [0x24, ...u32(i)],
  i32: (n) => [0x41, ...sleb(n | 0)], i64: (n) => [0x42, ...sleb(n)],
  ld32: (o = 0) => [0x28, 0, ...u32(o)], ld64: (o = 0) => [0x29, 0, ...u32(o)], ld8: (o = 0) => [0x2d, 0, ...u32(o)],
  st32: (o = 0) => [0x36, 0, ...u32(o)], st64: (o = 0) => [0x37, 0, ...u32(o)], st8: (o = 0) => [0x3a, 0, ...u32(o)],
  eqz32: [0x45], eq32: [0x46], ne32: [0x47], ltu32: [0x49], gtu32: [0x4b], leu32: [0x4d], geu32: [0x4f],
  add32: [0x6a], sub32: [0x6b], mul32: [0x6c], and32: [0x71], or32: [0x72],
  eqz64: [0x50], eq64: [0x51], ne64: [0x52], lts64: [0x53], gts64: [0x55], les64: [0x57], ges64: [0x59],
  add64: [0x7c], sub64: [0x7d], mul64: [0x7e], divs64: [0x7f], rems64: [0x81],
  wrap: [0xa7], extu: [0xad],
  call: (f) => [0x10, ...u32(f)], br: (n) => [0x0c, ...u32(n)], brif: (n) => [0x0d, ...u32(n)],
  block: (...b) => [0x02, 0x40, ...b.flat(Infinity), 0x0b],
  loop: (...b) => [0x03, 0x40, ...b.flat(Infinity), 0x0b],
  if_: (t, e) => (e ? [0x04, 0x40, ...t.flat(Infinity), 0x05, ...e.flat(Infinity), 0x0b] : [0x04, 0x40, ...t.flat(Infinity), 0x0b]),
};

// funcs: [{ name?, params: [types], results: [types], locals: [types], body: [bytes] }]
function assemble({ pages, globals, funcs, exports, datas }) {
  const sigs = [], typeOf = funcs.map((f) => {
    const key = f.params.join(",") + ">" + f.results.join(",");
    let i = sigs.findIndex((s) => s.key === key);
    if (i < 0) { i = sigs.length; sigs.push({ key, f }); }
    return i;
  });
  const types = sec(1, vec(sigs.map((s) => [0x60, ...vec(s.f.params.map((t) => [t])), ...vec(s.f.results.map((t) => [t]))])));
  const fsec = sec(3, vec(typeOf.map((i) => u32(i))));
  const mem = sec(5, vec([[0x01, ...u32(pages), ...u32(pages)]]));
  const gsec = sec(6, vec(globals.map((g) => [I32, 0x01, 0x41, ...sleb(g | 0), 0x0b])));
  const esec = sec(7, vec(exports.map(([n, kind, i]) => [...name(n), kind === "memory" ? 2 : 0, ...u32(kind === "memory" ? 0 : i)])));
  const code = sec(10, vec(funcs.map((f) => {
    const b = [...vec(f.locals.map((t) => [1, t])), ...f.body, 0x0b];
    return [...u32(b.length), ...b];
  })));
  const dsec = sec(11, vec(datas.map(([off, bytes]) => [0x00, 0x41, ...sleb(off), 0x0b, ...vec(bytes.map((x) => [x]))])));
  return Uint8Array.from([0, 0x61, 0x73, 0x6d, 1, 0, 0, 0, ...types, ...fsec, ...mem, ...gsec, ...esec, ...code, ...dsec]);
}

module.exports = { W, I32, I64, assemble, u32, sleb };
