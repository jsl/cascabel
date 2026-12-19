// Hand-assembled FIXTURE modules for the `counter` and `stopwatch` islands of
// client_expr::examples, written to the ABI of client/WASM-DESIGN.md §2.2-2.4, §5 and §6.
// They are NOT output of client_wasm (which did not exist when this was written); they stand
// in for it so the shim can be tested end to end. Their streams follow §6.3: mount = build,
// ROOT, start commands; step = commit into the inactive model region, fine patches
// (SETTEXT/ATTR/FLAG), TIMER/UNTIMER, effects; the last state change flips `$cur`.
"use strict";
const { W, I32, I64, assemble } = require("./asm.js");

const MAX = 9007199254740991n;
const NONE = -1;
const OP = { ELEM: 1, TEXT: 2, ATTR: 3, FLAG: 4, ON: 5, APPEND: 6, BEFORE: 7, REMOVE: 8, SETTEXT: 9,
  INST_INS: 10, INST_DEL: 11, INST_RESET: 12, ROOT: 13, TIMER: 14, UNTIMER: 15, DISPATCH: 16, REFRESH: 17 };

function layout(arenaBytes) {
  const L = { IN: 8192, IN_CAP: 8192, OUT: 16384, OUT_CAP: 16384, A: 32768, B: 33792, ARENA: 40960 };
  L.END = L.ARENA + (arenaBytes === undefined ? 90112 : arenaBytes);
  L.PAGES = 2;
  return L;
}

// Static strings: Str objects ([len u32][bytes]) from address 64, 4-aligned.
function strings() {
  const at = new Map(), bytes = [];
  const S = (t) => {
    if (!at.has(t)) {
      const b = [...Buffer.from(t, "utf8")], addr = 64 + bytes.length;
      bytes.push(b.length & 255, (b.length >> 8) & 255, 0, 0, ...b);
      while (bytes.length % 4) bytes.push(0);
      at.set(t, addr);
    }
    return W.i32(at.get(t));
  };
  return { S, bytes };
}

function header(L, nfields, nmsgs) {
  const words = [0x31425343, 1, L.IN, L.IN_CAP, L.OUT, L.OUT_CAP, nfields, nmsgs];
  const out = [];
  for (const w of words) out.push(w & 255, (w >>> 8) & 255, (w >>> 16) & 255, (w >>> 24) & 255);
  while (out.length < 64) out.push(0);
  return out;
}

// Function indices shared by both islands.
const F = { emit: 0, alloc: 1, clamp: 2, show: 3, pad2: 4, concat: 5, streq: 6 };
const G = { bump: 0, cur: 1, n: 2 };
const arg = (x) => (typeof x === "number" ? W.i32(x) : x);
const E = (op, a = 0, b = 0, c = 0, d = 0, e = 0) =>
  [op, a, b, c, d, e].map(arg).flat(Infinity).concat(W.call(F.emit));

function helpers(L, S) {
  const { get, set, i32, i64, call } = W;
  const emit = { params: [I32, I32, I32, I32, I32, I32], results: [], locals: [I32], body: [
    W.gget(G.n), i32(Math.floor(L.OUT_CAP / 24)), W.geu32, W.if_([W.unreachable]),
    W.gget(G.n), i32(24), W.mul32, i32(L.OUT), W.add32, set(6),
    ...[0, 1, 2, 3, 4, 5].map((k) => [get(6), get(k), W.st32(4 * k)]).flat(Infinity),
    W.gget(G.n), i32(1), W.add32, W.gset(G.n),
  ].flat(Infinity) };
  const alloc = { params: [I32], results: [I32], locals: [I32], body: [
    W.gget(G.bump), set(1),
    W.gget(G.bump), get(0), i32(7), W.add32, i32(-8), W.and32, W.add32, W.gset(G.bump),
    W.gget(G.bump), i32(L.END), W.gtu32, W.if_([W.unreachable]),
    get(1),
  ].flat(Infinity) };
  const clamp = { params: [I64], results: [I64], locals: [], body: [
    get(0), i64(MAX), W.gts64, W.if_([i64(MAX), W.return_]),
    get(0), i64(-MAX), W.lts64, W.if_([i64(-MAX), W.return_]),
    get(0),
  ].flat(Infinity) };
  // show: decimal digits written backwards into a 28-byte cell, then [len] in front of them.
  const show = { params: [I64], results: [I32], locals: [I32, I32, I64, I32], body: [
    i32(28), call(F.alloc), set(1),
    get(1), i32(28), W.add32, set(2),
    get(0), i64(0), W.lts64, set(4),
    get(0), set(3), get(4), W.if_([i64(0), get(0), W.sub64, set(3)]),
    W.loop(get(2), i32(1), W.sub32, set(2),
      get(2), get(3), i64(10), W.rems64, i64(48), W.add64, W.wrap, W.st8(),
      get(3), i64(10), W.divs64, set(3),
      get(3), W.eqz64, W.eqz32, W.brif(0)),
    get(4), W.if_([get(2), i32(1), W.sub32, set(2), get(2), i32(45), W.st8()]),
    get(2), i32(4), W.sub32, get(1), i32(28), W.add32, get(2), W.sub32, W.st32(),
    get(2), i32(4), W.sub32,
  ].flat(Infinity) };
  const pad2 = { params: [I64], results: [I32], locals: [I32], body: [
    get(0), i64(0), W.lts64, W.if_([S("-"), i64(0), get(0), W.sub64, call(F.pad2), call(F.concat), W.return_]),
    get(0), i64(10), W.lts64, W.if_([
      i32(8), call(F.alloc), set(1),
      get(1), i32(2), W.st32(),
      get(1), i32(48), W.st8(4),
      get(1), get(0), i64(48), W.add64, W.wrap, W.st8(5),
      get(1), W.return_]),
    get(0), call(F.show),
  ].flat(Infinity) };
  const copy = (dst, src, n, i) => W.block(i32(0), set(i), W.loop(
    get(i), n, W.geu32, W.brif(1),
    dst, get(i), W.add32, src, get(i), W.add32, W.ld8(4), W.st8(),
    get(i), i32(1), W.add32, set(i), W.br(0)));
  const concat = { params: [I32, I32], results: [I32], locals: [I32, I32, I32, I32], body: [
    get(0), W.ld32(), set(2), get(1), W.ld32(), set(3),
    i32(4), get(2), W.add32, get(3), W.add32, call(F.alloc), set(4),
    get(4), get(2), get(3), W.add32, W.st32(),
    copy([get(4), i32(4), W.add32], get(0), get(2), 5),
    copy([get(4), i32(4), W.add32, get(2), W.add32], get(1), get(3), 5),
    get(4),
  ].flat(Infinity) };
  const streq = { params: [I32, I32], results: [I32], locals: [I32, I32], body: [
    get(0), W.ld32(), get(1), W.ld32(), W.ne32, W.if_([i32(0), W.return_]),
    get(0), W.ld32(), set(2),
    W.block(W.loop(get(3), get(2), W.geu32, W.brif(1),
      get(0), get(3), W.add32, W.ld8(4), get(1), get(3), W.add32, W.ld8(4), W.ne32,
      W.if_([i32(0), W.return_]),
      get(3), i32(1), W.add32, set(3), W.br(0))),
    i32(1),
  ].flat(Infinity) };
  return [emit, alloc, clamp, show, pad2, concat, streq];
}

// Common prologue of mount/step: reset the arena and the entry count.
const reset = (L) => [W.i32(L.ARENA), W.gset(G.bump), W.i32(0), W.gset(G.n)].flat(Infinity);
const exportsOf = (base) => [["memory", "memory"], ["mount", "func", base], ["step", "func", base + 1],
  ["snapshot", "func", base + 2]];

// ---------------------------------------------------------------- counter
function counter(opts = {}) {
  const L = layout(opts.arena), { S, bytes } = strings(), { get, set, i32, i64, call } = W;
  S("-");
  const BUILD = 7, base = 8;
  const build = { params: [I64], results: [], locals: [], body: [
    E(OP.ELEM, 0, S("div")), E(OP.ATTR, 0, S("class"), S("counter")),
    E(OP.ELEM, 1, S("button")), E(OP.ON, 1, 0, 1, 0), E(OP.TEXT, 2, S("-")), E(OP.APPEND, 1, 2), E(OP.APPEND, 0, 1),
    E(OP.ELEM, 4, S("span")), E(OP.ATTR, 4, S("class"), S("count")),
    E(OP.TEXT, 5, [get(0), call(F.show)]), E(OP.APPEND, 4, 5), E(OP.APPEND, 0, 4),
    E(OP.ELEM, 7, S("button")), E(OP.ON, 7, 0, 0, 0), E(OP.TEXT, 8, S("+")), E(OP.APPEND, 7, 8), E(OP.APPEND, 0, 7),
    E(OP.ELEM, 10, S("button")), E(OP.FLAG, 10, S("disabled"), [get(0), W.eqz64]), E(OP.ON, 10, 0, 2, 0),
    E(OP.TEXT, 11, S("reset")), E(OP.APPEND, 10, 11), E(OP.APPEND, 0, 10),
    E(OP.ROOT, 0),
  ].flat(Infinity) };
  const mount = { params: [I32], results: [I32], locals: [I64], body: [
    W.gget(G.cur), W.if_([i32(NONE), W.return_]),
    get(0), i32(8), W.ne32, W.if_([i32(NONE), W.return_]),
    reset(L),
    i32(L.IN), W.ld64(), call(F.clamp), set(1),
    i32(L.A), get(1), W.st64(),
    get(1), call(BUILD),
    i32(L.A), W.gset(G.cur),
    W.gget(G.n),
  ].flat(Infinity) };
  // locals: 0 len, 1 tag, 2 old, 3 new, 4 other region
  const step = { params: [I32], results: [I32], locals: [I32, I64, I64, I32], body: [
    W.gget(G.cur), W.eqz32, W.if_([i32(NONE), W.return_]),
    reset(L),
    get(0), i32(16), W.ltu32, get(0), i32(L.IN_CAP), W.gtu32, W.or32, W.if_([i32(0), W.return_]),
    i32(L.IN), W.ld32(), set(1),
    W.gget(G.cur), W.ld64(), set(2),
    get(1), i32(0), W.eq32, W.if_([get(2), i64(1), W.add64, call(F.clamp), set(3)], [
      get(1), i32(1), W.eq32, W.if_([get(2), i64(1), W.sub64, call(F.clamp), set(3)], [
        get(1), i32(2), W.eq32, W.if_([i64(0), set(3)], [i32(0), W.return_])])]),
    W.gget(G.cur), i32(L.A), W.eq32, W.if_([i32(L.B), set(4)], [i32(L.A), set(4)]),
    get(4), get(3), W.st64(),
    get(2), get(3), W.ne64, W.if_([E(OP.SETTEXT, 5, [get(3), call(F.show)])]),
    get(2), W.eqz64, get(3), W.eqz64, W.ne32, W.if_([E(OP.FLAG, 10, S("disabled"), [get(3), W.eqz64])]),
    get(4), W.gset(G.cur),
    W.gget(G.n),
  ].flat(Infinity) };
  const snapshot = { params: [], results: [I32], locals: [], body: [
    W.gget(G.cur), W.eqz32, W.if_([i32(0), W.return_]),
    i32(L.OUT), W.gget(G.cur), W.ld64(), W.st64(), i32(8),
  ].flat(Infinity) };
  const funcs = [...helpers(L, S), build, mount, step, snapshot];
  return assemble({ pages: L.PAGES, globals: [L.ARENA, 0, 0], funcs, exports: exportsOf(base),
    datas: [[0, header(L, 1, 3)], [64, bytes]] });
}

// ---------------------------------------------------------------- stopwatch
// Model region: running (i64 0/1), started_at, banked, now, skew, at offsets 0, 8, 16, 24, 32.
function stopwatch(opts = {}) {
  const L = layout(opts.arena), { S, bytes } = strings(), { get, set, i32, i64, call } = W;
  S("-");
  const ELAPSED = 7, CLOCK = 8, BUILD = 9, base = 10;
  const elapsed = { params: [I32], results: [I64], locals: [I64], body: [
    get(0), W.ld64(24), get(0), W.ld64(8), W.sub64, call(F.clamp), set(1),
    get(1), i64(0), W.lts64, W.if_([i64(0), set(1)]),
    get(0), W.ld64(0), W.eqz64, W.if_([i64(0), set(1)]),
    get(0), W.ld64(16), get(1), W.add64, call(F.clamp),
  ].flat(Infinity) };
  const clock = { params: [I64], results: [I32], locals: [I64], body: [
    get(0), i64(1000), W.divs64, set(1),
    get(1), i64(3600), W.divs64, call(F.pad2), S(":"), call(F.concat),
    get(1), i64(60), W.divs64, i64(60), W.rems64, call(F.pad2), call(F.concat),
    S(":"), call(F.concat),
    get(1), i64(60), W.rems64, call(F.pad2), call(F.concat),
  ].flat(Infinity) };
  const run = (r) => [get(r), W.ld64(0), W.wrap].flat(Infinity);
  const build = { params: [I32], results: [], locals: [], body: [
    E(OP.ELEM, 0, S("div")), E(OP.ATTR, 0, S("class"), S("stopwatch")),
    E(OP.ELEM, 1, S("span")), E(OP.ATTR, 1, S("class"), S("elapsed")), E(OP.ATTR, 1, S("role"), S("timer")),
    E(OP.TEXT, 2, [get(0), call(ELAPSED), call(CLOCK)]), E(OP.APPEND, 1, 2), E(OP.APPEND, 0, 1),
    E(OP.ELEM, 4, S("button")), E(OP.FLAG, 4, S("hidden"), run(0)), E(OP.ON, 4, 0, 2, 0),
    E(OP.TEXT, 5, S("Start")), E(OP.APPEND, 4, 5), E(OP.APPEND, 0, 4),
    E(OP.ELEM, 7, S("button")), E(OP.FLAG, 7, S("hidden"), [run(0), W.eqz32]), E(OP.ON, 7, 0, 3, 0),
    E(OP.TEXT, 8, S("Stop")), E(OP.APPEND, 7, 8), E(OP.APPEND, 0, 7),
    E(OP.ELEM, 10, S("button")), E(OP.FLAG, 10, S("disabled"), run(0)), E(OP.ON, 10, 0, 4, 0),
    E(OP.TEXT, 11, S("Reset")), E(OP.APPEND, 10, 11), E(OP.APPEND, 0, 10),
    E(OP.ELEM, 13, S("form")), E(OP.ATTR, 13, S("id"), S("save")), E(OP.ATTR, 13, S("method"), S("post")),
    E(OP.ATTR, 13, S("action"), S(opts.action || "/timer/stop")),
    E(OP.ELEM, 14, S("input")), E(OP.ATTR, 14, S("type"), S("hidden")), E(OP.ATTR, 14, S("name"), S("elapsed_ms")),
    E(OP.ATTR, 14, S("value"), [get(0), call(ELAPSED), call(F.show)]), E(OP.APPEND, 13, 14), E(OP.APPEND, 0, 13),
    E(OP.ELEM, 16, S("ul"), 1), E(OP.ATTR, 16, S("id"), S("entries")), E(OP.ATTR, 16, S("class"), S("entries")),
    E(OP.APPEND, 0, 16),
    E(OP.ROOT, 0),
  ].flat(Infinity) };
  const mount = { params: [I32], results: [I32], locals: [I32], body: [
    W.gget(G.cur), W.if_([i32(NONE), W.return_]),
    get(0), i32(33), W.ne32, W.if_([i32(NONE), W.return_]),
    i32(L.IN), W.ld8(), set(1), get(1), i32(1), W.gtu32, W.if_([i32(NONE), W.return_]),
    reset(L),
    i32(L.A), get(1), W.extu, W.st64(0),
    ...[1, 2, 3, 4].map((k) => [i32(L.A), i32(L.IN), W.ld64(1 + 8 * (k - 1)), call(F.clamp), W.st64(8 * k)]).flat(Infinity),
    i32(L.A), call(BUILD),
    get(1), W.if_([E(OP.TIMER, 0, 250, 1)]),
    E(OP.DISPATCH, 0),
    i32(L.A), W.gset(G.cur),
    W.gget(G.n),
  ].flat(Infinity) };
  // locals: 0 len, 1 tag, 2 r (old region), 3 nr (new region), 4 now, 5 here, 6 tmp
  const st = (slot, v) => [get(3), v, W.st64(slot)].flat(Infinity);
  const ld = (slot) => [get(2), W.ld64(slot)].flat(Infinity);
  const step = { params: [I32], results: [I32], locals: [I32, I32, I32, I64, I64, I64], body: [
    W.gget(G.cur), W.eqz32, W.if_([i32(NONE), W.return_]),
    reset(L),
    get(0), i32(16), W.ltu32, get(0), i32(L.IN_CAP), W.gtu32, W.or32, W.if_([i32(0), W.return_]),
    i32(L.IN), W.ld32(), set(1),
    i32(L.IN), W.ld64(8), call(F.clamp), set(4),
    W.gget(G.cur), set(2),
    get(2), i32(L.A), W.eq32, W.if_([i32(L.B), set(3)], [i32(L.A), set(3)]),
    ...[0, 8, 16, 24, 32].map((k) => st(k, ld(k))).flat(Infinity),
    get(4), ld(32), W.sub64, call(F.clamp), set(5),
    get(1), i32(0), W.eq32, W.if_([st(32, [get(4), ld(24), W.sub64, call(F.clamp)])], [
      get(1), i32(1), W.eq32, W.if_([st(24, get(5))], [
        get(1), i32(2), W.eq32, W.if_([st(0, i64(1)), st(8, get(5)), st(24, get(5))], [
          get(1), i32(3), W.eq32, W.if_([
            get(5), ld(8), W.sub64, call(F.clamp), set(6),
            get(6), i64(0), W.lts64, W.if_([i64(0), set(6)]),
            st(0, i64(0)), st(16, [ld(16), get(6), W.add64, call(F.clamp)]), st(24, get(5))], [
            get(1), i32(4), W.eq32, W.if_([st(16, i64(0)), st(8, get(5)), st(24, get(5))],
              [i32(0), W.return_])])])])]),
    // DOM patches: the clock text, the three flags, the hidden input's value.
    get(2), call(ELAPSED), call(CLOCK), get(3), call(ELAPSED), call(CLOCK), call(F.streq), W.eqz32,
    W.if_([E(OP.SETTEXT, 2, [get(3), call(ELAPSED), call(CLOCK)])]),
    run(2), run(3), W.ne32, W.if_([
      E(OP.FLAG, 4, S("hidden"), run(3)), E(OP.FLAG, 7, S("hidden"), [run(3), W.eqz32]),
      E(OP.FLAG, 10, S("disabled"), run(3))]),
    get(2), call(ELAPSED), get(3), call(ELAPSED), W.ne64,
    W.if_([E(OP.ATTR, 14, S("value"), [get(3), call(ELAPSED), call(F.show)])]),
    // Subscriptions, then effects.
    run(2), run(3), W.ne32, W.if_([run(3), W.if_([E(OP.TIMER, 0, 250, 1)], [E(OP.UNTIMER, 0)])]),
    get(1), i32(3), W.eq32, W.if_([E(OP.REFRESH, S("save"), S("entries"), NONE, NONE)]),
    get(3), W.gset(G.cur),
    W.gget(G.n),
  ].flat(Infinity) };
  const snapshot = { params: [], results: [I32], locals: [], body: [
    W.gget(G.cur), W.eqz32, W.if_([i32(0), W.return_]),
    i32(L.OUT), W.gget(G.cur), W.ld64(0), W.wrap, W.st8(),
    ...[1, 2, 3, 4].map((k) => [i32(L.OUT), W.gget(G.cur), W.ld64(8 * k), W.st64(1 + 8 * (k - 1))]).flat(Infinity),
    i32(33),
  ].flat(Infinity) };
  const funcs = [...helpers(L, S), elapsed, clock, build, mount, step, snapshot];
  return assemble({ pages: L.PAGES, globals: [L.ARENA, 0, 0], funcs, exports: exportsOf(base),
    datas: [[0, header(L, 5, 5)], [64, bytes]] });
}

module.exports = { counter, stopwatch, OP };
