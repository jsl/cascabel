"use strict";
// A small hand assembler for the Wasm binary format (§5 of the core spec), for the test
// corpus. It writes exactly what it is told: the subset's shapes by default, and anything
// else (imports, floats, odd LEB forms) when a test asks for it. No dependency.

const u32 = (n) => { // unsigned LEB128, shortest form
  const o = []; n = Number(n) >>> 0;
  do { let b = n & 0x7f; n >>>= 7; if (n) b |= 0x80; o.push(b); } while (n);
  return o;
};
const sleb = (v) => { // signed LEB128 of a BigInt or number, shortest form
  v = BigInt(v); const o = [];
  for (;;) {
    const b = Number(v & 0x7fn); v >>= 7n;
    if ((v === 0n && !(b & 0x40)) || (v === -1n && (b & 0x40))) { o.push(b); return o; }
    o.push(b | 0x80);
  }
};
const vec = (items) => [...u32(items.length), ...items.flat()];
const section = (id, body) => [id, ...u32(body.length), ...body];
const name = (text) => { const b = [...Buffer.from(text, "utf8")]; return [...u32(b.length), ...b]; };
const I32 = 0x7f, I64 = 0x7e;
const functype = (params, results) => [0x60, ...vec(params.map((t) => [t])), ...vec(results.map((t) => [t]))];

// Instructions. Structured ones take bodies (arrays of byte arrays) and add `40 … 0B`.
const cat = (xs) => xs.flat(Infinity);
const I = {
  unreachable: [0x00], ret: [0x0f], drop: [0x1a], select: [0x1b],
  block: (...b) => [0x02, 0x40, ...cat(b), 0x0b],
  loop: (...b) => [0x03, 0x40, ...cat(b), 0x0b],
  if_: (then, els) => [0x04, 0x40, ...cat(then), ...(els ? [0x05, ...cat(els)] : []), 0x0b],
  br: (l) => [0x0c, ...u32(l)], br_if: (l) => [0x0d, ...u32(l)], call: (x) => [0x10, ...u32(x)],
  get: (x) => [0x20, ...u32(x)], set: (x) => [0x21, ...u32(x)], tee: (x) => [0x22, ...u32(x)],
  gget: (x) => [0x23, ...u32(x)], gset: (x) => [0x24, ...u32(x)],
  i32_load: (o = 0) => [0x28, 0, ...u32(o)], i64_load: (o = 0) => [0x29, 0, ...u32(o)],
  i32_load8_u: (o = 0) => [0x2d, 0, ...u32(o)], i32_store: (o = 0) => [0x36, 0, ...u32(o)],
  i64_store: (o = 0) => [0x37, 0, ...u32(o)], i32_store8: (o = 0) => [0x3a, 0, ...u32(o)],
  i32: (n) => [0x41, ...sleb(BigInt.asIntN(32, BigInt(n)))],
  i64: (n) => [0x42, ...sleb(BigInt.asIntN(64, BigInt(n)))],
  i32_eqz: [0x45], i32_eq: [0x46], i32_ne: [0x47], i32_lt_u: [0x49], i32_gt_u: [0x4b],
  i32_le_u: [0x4d], i32_ge_u: [0x4f],
  i64_eqz: [0x50], i64_eq: [0x51], i64_ne: [0x52], i64_lt_s: [0x53], i64_gt_s: [0x55],
  i64_le_s: [0x57], i64_ge_s: [0x59],
  i32_add: [0x6a], i32_sub: [0x6b], i32_mul: [0x6c], i32_and: [0x71], i32_or: [0x72],
  i64_add: [0x7c], i64_sub: [0x7d], i64_mul: [0x7e], i64_div_s: [0x7f], i64_rem_s: [0x81],
  i32_wrap_i64: [0xa7], i64_extend_i32_u: [0xad],
};

// A module. funcs: [{type, locals: [[n, t]…], body: bytes (without the final 0B)}];
// exports: [[name, kind, index]] with kind 0 func, 2 memory; datas: [[offset, bytes]];
// globals: [init] (mut i32). `raw` replaces or adds sections: {id: bytes-of-content} or
// {before: [[id, content]…], after: […]}; `omitMemory` leaves the memory section out.
function wasmModule(m) {
  const secs = [];
  const types = m.types || [];
  const funcs = m.funcs || [];
  if (types.length || m.emptySections) secs.push([1, vec(types)]);
  if (funcs.length || m.emptySections) secs.push([3, vec(funcs.map((f) => u32(f.type)))]);
  if (!m.omitMemory) secs.push([5, [...u32(1), 0x01, ...u32(m.pages ?? 1), ...u32(m.pages ?? 1)]]);
  if ((m.globals || []).length || m.emptySections)
    secs.push([6, vec((m.globals || []).map((g) => [I32, 0x01, 0x41, ...sleb(BigInt.asIntN(32, BigInt(g))), 0x0b]))]);
  if ((m.exports || []).length || m.emptySections)
    secs.push([7, vec((m.exports || []).map(([n, k, x]) => [...name(n), k, ...u32(x)]))]);
  if (funcs.length || m.emptySections)
    secs.push([10, vec(funcs.map((f) => {
      const b = [...vec((f.locals || []).map(([n, t]) => [...u32(n), t])), ...cat(f.body), 0x0b];
      return [...u32(b.length), ...b];
    }))]);
  if ((m.datas || []).length || m.emptySections)
    secs.push([11, vec((m.datas || []).map(([off, bytes]) => [0x00, 0x41, ...sleb(BigInt.asIntN(32, BigInt(off))), 0x0b, ...vec(bytes.map((b) => [b]))]))]);
  const raw = m.raw || {};
  let list = secs.map(([id, c]) => [id, raw[id] !== undefined ? raw[id] : c]);
  if (raw.before) list = [...raw.before, ...list];
  if (raw.after) list = [...list, ...raw.after];
  if (raw.order) list = raw.order(list);
  return Uint8Array.from([0x00, 0x61, 0x73, 0x6d, 0x01, 0x00, 0x00, 0x00, ...list.flatMap(([id, c]) => section(id, c))]);
}

module.exports = { u32, sleb, vec, section, name, I32, I64, functype, I, wasmModule, cat };
