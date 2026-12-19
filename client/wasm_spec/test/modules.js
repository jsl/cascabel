"use strict";
// node modules.js OUTDIR: writes the hand-assembled test corpus of crate `wasm_spec`
// (WASM-DESIGN.md §9.1, §10.6) into OUTDIR:
//   *.wasm          modules of the subset, covering every instruction of §3.2 and every trap
//   cases.json      the calls to make on each (node_diff.js runs them under V8 and wasm_run)
//   reject/*.wasm   every construct the subset refuses, plus invalid modules
//   rejects.json    for each: what wasm_check must print, and whether V8 validates it
//   odd/*.wasm      unusual but accepted byte forms (long LEB128, empty sections, UTF-8 names)
const fs = require("fs");
const path = require("path");
const { u32, sleb, vec, name, I32, I64, functype, I, wasmModule: module_, cat } = require("./asm.js");

const out = process.argv[2];
if (!out) { console.error("usage: node modules.js OUTDIR"); process.exit(2); }
fs.mkdirSync(path.join(out, "reject"), { recursive: true });
fs.mkdirSync(path.join(out, "odd"), { recursive: true });

const cases = [];   // {file, runs: [{calls: [{export, args, writes, dumps}], fuel?, refOnly?, expect?}]}
const write = (rel, bytes) => fs.writeFileSync(path.join(out, rel), bytes);
const call = (exp, args = [], extra = {}) => ({ export: exp, args, writes: extra.writes || [], dumps: extra.dumps || [] });

// ---------------------------------------------------------------------------
// 1. arith.wasm: every numeric instruction, on a grid of values
// ---------------------------------------------------------------------------
{
  const t_ii_i = 0, t_i_i = 1, t_ll_i = 2, t_ll_l = 3, t_l_i = 4, t_l_l_unused = 5, t_i_l = 6;
  const types = [functype([I32, I32], [I32]), functype([I32], [I32]), functype([I64, I64], [I32]),
    functype([I64, I64], [I64]), functype([I64], [I32]), functype([I64], [I64]), functype([I32], [I64])];
  const funcs = [], exports = [["memory", 2, 0]];
  const add = (nm, type, body) => { exports.push([nm, 0, funcs.length]); funcs.push({ type, body }); };
  for (const op of ["eq", "ne", "lt_u", "gt_u", "le_u", "ge_u", "add", "sub", "mul", "and", "or"])
    add("i32_" + op, t_ii_i, [I.get(0), I.get(1), I["i32_" + op]]);
  add("i32_eqz", t_i_i, [I.get(0), I.i32_eqz]);
  for (const op of ["eq", "ne", "lt_s", "gt_s", "le_s", "ge_s"]) add("i64_" + op, t_ll_i, [I.get(0), I.get(1), I["i64_" + op]]);
  for (const op of ["add", "sub", "mul", "div_s", "rem_s"]) add("i64_" + op, t_ll_l, [I.get(0), I.get(1), I["i64_" + op]]);
  add("i64_eqz", t_l_i, [I.get(0), I.i64_eqz]);
  add("i32_wrap_i64", t_l_i, [I.get(0), I.i32_wrap_i64]);
  add("i64_extend_i32_u", t_i_l, [I.get(0), I.i64_extend_i32_u]);
  add("consts", t_i_i, [I.i32(-1), I.drop, I.i32(-2147483648), I.drop, I.i32(2147483647), I.drop, I.i32(-29), I.drop, I.get(0), I.i32(99), I.i32_add]);
  add("consts64", t_l_l_unused, [I.i64(-1n), I.drop, I.i64(-(2n ** 63n)), I.drop, I.i64(2n ** 63n - 1n), I.drop, I.i64(9007199254740991n), I.get(0), I.i64_add]);
  write("arith.wasm", module_({ types, funcs, exports, pages: 1 }));

  const v32 = [0, 1, 2, 3, 7, -1, -2, 2147483647, -2147483648, 0x12345678, 1000000007, 65536];
  const v64 = [0n, 1n, 2n, 3n, -1n, -2n, 7n, -7n, 10n, -10n, 2n ** 63n - 1n, -(2n ** 63n), 2n ** 32n, 9007199254740991n, -9007199254740991n, 0x123456789abcdefn];
  const runs = [];
  for (const op of ["eq", "ne", "lt_u", "gt_u", "le_u", "ge_u", "add", "sub", "mul", "and", "or"])
    runs.push({ calls: v32.flatMap((a) => v32.map((b) => call("i32_" + op, ["i32:" + a, "i32:" + b]))) });
  runs.push({ calls: v32.map((a) => call("i32_eqz", ["i32:" + a])) });
  for (const op of ["eq", "ne", "lt_s", "gt_s", "le_s", "ge_s", "add", "sub", "mul", "div_s", "rem_s"])
    runs.push({ calls: v64.flatMap((a) => v64.map((b) => call("i64_" + op, ["i64:" + a, "i64:" + b]))) });
  runs.push({ calls: v64.map((a) => call("i64_eqz", ["i64:" + a])) });
  runs.push({ calls: v64.map((a) => call("i32_wrap_i64", ["i64:" + a])) });
  runs.push({ calls: v32.map((a) => call("i64_extend_i32_u", ["i32:" + a])) });
  runs.push({ calls: [call("consts", ["i32:1"]), call("consts64", ["i64:1"])] });
  // explicit expectations (besides V8): the traps of §4.3.2 and rem_s(MIN, -1) = 0
  runs.push({ calls: [call("i64_div_s", ["i64:5", "i64:0"]), call("i64_rem_s", ["i64:5", "i64:0"]),
    call("i64_div_s", ["i64:-9223372036854775808", "i64:-1"]), call("i64_rem_s", ["i64:-9223372036854775808", "i64:-1"]),
    call("i64_div_s", ["i64:-7", "i64:2"]), call("i64_rem_s", ["i64:-7", "i64:2"])],
    expect: ["call i64_div_s: trapped DivideByZero", "call i64_rem_s: trapped DivideByZero",
      "call i64_div_s: trapped Overflow", "call i64_rem_s: returned i64:0",
      "call i64_div_s: returned i64:18446744073709551613", "call i64_rem_s: returned i64:18446744073709551615"] });
  // wrong argument number and types, a missing export, the memory export
  // (refOnly: the JS API coerces arguments instead of refusing them)
  runs.push({ refOnly: true, calls: [call("i32_add", ["i32:1"]), call("i32_add", ["i64:1", "i32:1"]), call("nope"), call("memory")],
    expect: ["call i32_add: bad-arguments", "call i32_add: bad-arguments", "call nope: no-such-export", "call memory: no-such-export"] });
  cases.push({ file: "arith.wasm", runs });
}

// ---------------------------------------------------------------------------
// 2. control.wasm: block, loop, if/else, br, br_if, return, call, drop, select, locals, globals
// ---------------------------------------------------------------------------
{
  const types = [functype([I64], [I64]), functype([I32], [I32]), functype([I32, I64, I64], [I64]),
    functype([], [I32]), functype([], []), functype([I32, I32, I32], [I32]), functype([I32, I32], [I32]), functype([I32], [])];
  const [tL_L, tI_I, tSel, t_I, t_, tIII_I, tII_I, tI_] = [0, 1, 2, 3, 4, 5, 6, 7];
  const funcs = [], exports = [["memory", 2, 0]];
  const add = (nm, type, body, locals = []) => { const x = funcs.length; if (nm) exports.push([nm, 0, x]); funcs.push({ type, locals, body }); return x; };
  // 1 fact(n) = n ≤ 1 ? 1 : n * fact(n - 1)   (recursion, if without else, return)
  add("fact", tL_L, [I.get(0), I.i64(1), I.i64_le_s, I.if_([I.i64(1), I.ret]), I.get(0), I.get(0), I.i64(1), I.i64_sub, I.call(0), I.i64_mul]);
  // 2 sum(n) = n + … + 1, by block/loop/br_if/br
  add("sum", tI_I, [I.i32(0), I.set(1), I.block(I.loop(I.get(0), I.i32_eqz, I.br_if(1), I.get(1), I.get(0), I.i32_add, I.set(1), I.get(0), I.i32(1), I.i32_sub, I.set(0), I.br(0))), I.get(1)], [[1, I32]]);
  // 3 nest(n): exits the innermost (0 → 111), the middle (1 → 110) or the outer block (else → 100)
  add("nest", tI_I, [I.block(I.block(I.block(I.get(0), I.i32_eqz, I.br_if(0), I.get(0), I.i32(1), I.i32_eq, I.br_if(1), I.br(2)),
    I.get(1), I.i32(1), I.i32_add, I.set(1)), I.get(1), I.i32(10), I.i32_add, I.set(1)), I.get(1), I.i32(100), I.i32_add], [[1, I32]]);
  // 4 brfn(n): `br 2` to the function's own label carries the result (42), else 7
  add("brfn", tI_I, [I.block(I.get(0), I.if_([I.i32(42), I.br(2)])), I.i32(7)]);
  // 5 sel(k, a, b) = k ? a : b
  add("sel", tSel, [I.get(1), I.get(2), I.get(0), I.select]);
  // 6 drp() = 1 (2 dropped)
  add("drp", t_I, [I.i32(1), I.i32(2), I.drop]);
  // 7 tee(n) = n + n via local.tee
  add("tee", tI_I, [I.get(0), I.tee(1), I.get(1), I.i32_add], [[1, I32]]);
  // 8 counter() = ++g0 ; 9 getg() = g1
  add("counter", t_I, [I.gget(0), I.i32(1), I.i32_add, I.gset(0), I.gget(0)]);
  add("getg", t_I, [I.gget(1)]);
  // 10 dead(): code after br, return and unreachable must validate (stack-polymorphic)
  add("dead", t_I, [I.block(I.br(0), I.i32(1), I.drop, I.i32_add, I.drop), I.i32(3), I.ret, I.i64_add, I.i64_eqz]);
  // 11 spin(): loops forever (fuel test; not run under V8)
  add("spin", t_, [I.loop(I.br(0))]);
  // 12 deep(n) = n == 0 ? 0 : 1 + deep(n - 1)
  const deep = funcs.length;
  add("deep", tI_I, [I.get(0), I.i32_eqz, I.if_([I.i32(0), I.ret]), I.i32(1), I.get(0), I.i32(1), I.i32_sub, I.call(deep), I.i32_add]);
  // 13 ifne(n) = n ? 9 : 5 by if without else; ifelse(n) the same by if/else
  add("ifne", tI_I, [I.i32(5), I.set(1), I.get(0), I.if_([I.i32(9), I.set(1)]), I.get(1)], [[1, I32]]);
  add("ifelse", tI_I, [I.get(0), I.if_([I.i32(9), I.set(1)], [I.i32(5), I.set(1)]), I.get(1)], [[1, I32]]);
  // 14 retloop(n): counts n up to 10 and returns from inside the loop
  add("retloop", tI_I, [I.loop(I.get(0), I.i32(1), I.i32_add, I.set(0), I.get(0), I.i32(10), I.i32_ge_u, I.if_([I.get(0), I.ret]), I.br(0)), I.i32(-1)]);
  // 15 sub(a, b) = a - b; 16 order(a, b, c) = sub(a, b) * c (argument order)
  const sub = add("sub", tII_I, [I.get(0), I.get(1), I.i32_sub]);
  add("order", tIII_I, [I.get(0), I.get(1), I.call(sub), I.get(2), I.i32_mul]);
  // 17 values under a block: the outer stack survives a block and a call
  add("under", tI_I, [I.get(0), I.i32(100), I.block(I.i32(1), I.drop), I.get(0), I.call(sub), I.i32_add]);
  // 18 store then trap: memory written before a trap persists
  add("storetrap", tI_, [I.get(0), I.i32(0xab), I.i32_store8(), I.unreachable]);
  // 19 br_if not taken leaves the stack; 20 nested loop with br 1 from the inner loop
  add("brif", tI_I, [I.block(I.get(0), I.br_if(0), I.i32(5), I.set(1)), I.get(1)], [[1, I32]]);
  add("loops", tI_I, [I.i32(0), I.set(1), I.loop(I.loop(I.get(1), I.i32(1), I.i32_add, I.set(1), I.get(1), I.get(0), I.i32_lt_u, I.br_if(1))), I.get(1)], [[1, I32]]);
  write("control.wasm", module_({ types, funcs, exports, globals: [4096, -5], pages: 1 }));
  const runs = [];
  runs.push({ calls: [0, 1, 2, 5, 10, 20, 25, -3].map((n) => call("fact", ["i64:" + n])) });
  runs.push({ calls: [0, 1, 10, 1000].map((n) => call("sum", ["i32:" + n])), expect: ["call sum: returned i32:0", "call sum: returned i32:1", "call sum: returned i32:55", "call sum: returned i32:500500"] });
  runs.push({ calls: [0, 1, 2, -1].map((n) => call("nest", ["i32:" + n])), expect: ["call nest: returned i32:111", "call nest: returned i32:110", "call nest: returned i32:100", "call nest: returned i32:100"] });
  runs.push({ calls: [0, 1].map((n) => call("brfn", ["i32:" + n])) });
  runs.push({ calls: [call("sel", ["i32:1", "i64:5", "i64:6"]), call("sel", ["i32:0", "i64:5", "i64:6"]), call("sel", ["i32:-1", "i64:-5", "i64:6"])] });
  runs.push({ calls: [call("drp"), call("tee", ["i32:21"]), call("counter"), call("counter"), call("counter"), call("getg"), call("dead")] });
  runs.push({ calls: [0, 1, 100, 1000].map((n) => call("deep", ["i32:" + n])) });
  runs.push({ calls: [0, 3].flatMap((n) => [call("ifne", ["i32:" + n]), call("ifelse", ["i32:" + n])]) });
  runs.push({ calls: [0, 9, 10, 50].map((n) => call("retloop", ["i32:" + n])) });
  runs.push({ calls: [call("order", ["i32:10", "i32:3", "i32:5"]), call("sub", ["i32:3", "i32:10"]), call("under", ["i32:7"])] });
  runs.push({ calls: [call("brif", ["i32:0"]), call("brif", ["i32:1"]), call("loops", ["i32:0"]), call("loops", ["i32:5"])] });
  // stores made before a trap persist, and the instance stays usable
  runs.push({ calls: [call("storetrap", ["i32:16"], { dumps: [[16, 1]] }), call("counter"), call("storetrap", ["i32:65536"], { dumps: [[65535, 1]] }), call("counter")],
    expect: ["call storetrap: trapped Unreachable", "dump 16 1: ab", "call counter: returned i32:4097",
      "call storetrap: trapped OutOfBounds", "dump 65535 1: 00", "call counter: returned i32:4098"] });
  // fuel: reference interpreter only (V8 has no fuel)
  runs.push({ refOnly: true, fuel: 1000, calls: [call("spin")], expect: ["call spin: out-of-fuel"] });
  cases.push({ file: "control.wasm", runs });
}

// ---------------------------------------------------------------------------
// 3. memory.wasm: loads and stores at every width, offsets, bounds, data segments
// ---------------------------------------------------------------------------
{
  const types = [functype([I32], [I32]), functype([I32], [I64]), functype([I32, I32], []), functype([I32, I64], [])];
  const funcs = [], exports = [["memory", 2, 0]];
  const add = (nm, type, body) => { exports.push([nm, 0, funcs.length]); funcs.push({ type, body }); };
  add("ld32", 0, [I.get(0), I.i32_load()]);
  add("ld64", 1, [I.get(0), I.i64_load()]);
  add("ld8", 0, [I.get(0), I.i32_load8_u()]);
  add("ld32o", 0, [I.get(0), I.i32_load(65532)]);
  add("ld8big", 0, [I.get(0), I.i32_load8_u(0xffffffff)]);
  add("ld64o", 1, [I.get(0), I.i64_load(3)]);
  add("st32", 2, [I.get(0), I.get(1), I.i32_store()]);
  add("st64", 3, [I.get(0), I.get(1), I.i64_store()]);
  add("st8", 2, [I.get(0), I.get(1), I.i32_store8()]);
  add("st32o", 2, [I.get(0), I.get(1), I.i32_store(4)]);
  const datas = [[0, [...Buffer.from("hello")]], [3, [0x4c, 0x4f]], [65530, [1, 2, 3, 4, 5, 6]], [100, []], [65536, []]];
  write("memory.wasm", module_({ types, funcs, exports, datas, pages: 1 }));
  const a = (n) => "i32:" + n;
  const runs = [];
  runs.push({ calls: [call("ld32", [a(0)], { dumps: [[0, 8], [65528, 8]] }), call("ld64", [a(0)]), call("ld8", [a(4)]),
    call("ld32", [a(65532)]), call("ld32", [a(65533)]), call("ld64", [a(65528)]), call("ld64", [a(65529)]),
    call("ld8", [a(65535)]), call("ld8", [a(65536)]), call("ld32", [a(-1)]), call("ld32o", [a(0)]), call("ld32o", [a(1)]),
    call("ld8big", [a(0)]), call("ld8big", [a(1)]), call("ld64o", [a(0)]), call("ld64o", [a(65525)]), call("ld64o", [a(65526)])] });
  runs.push({ calls: [call("st32", [a(8), a(0x11223344)], { dumps: [[8, 4]] }), call("st64", [a(16), "i64:-2"], { dumps: [[16, 8]] }),
    call("st8", [a(32), a(0x1ff)], { dumps: [[32, 2]] }), call("st32o", [a(40), a(-1)], { dumps: [[40, 12]] }),
    call("st32", [a(65532), a(0x01020304)], { dumps: [[65528, 8]] }),
    call("st32", [a(65533), a(0x0a0b0c0d)], { dumps: [[65528, 8]] }),   // out of bounds: nothing is written
    call("st64", [a(65529), "i64:-1"], { dumps: [[65528, 8]] }), call("st8", [a(65536), a(7)]), call("st32o", [a(65529), a(1)]),
    call("ld32", [a(8)]), call("ld64", [a(16)])] });
  // a host write between calls (the shim's IN region), read back by the module
  runs.push({ calls: [call("ld64", [a(200)], { writes: [[200, "0102030405060708"]] }), call("ld8", [a(207)])] });
  cases.push({ file: "memory.wasm", runs });

  // memory of 0 pages: every access traps; and of 2 pages with a data segment at the very end
  write("mem0.wasm", module_({ types, funcs: [{ type: 0, body: [I.get(0), I.i32_load()] }], exports: [["ld32", 0, 0]], pages: 0 }));
  cases.push({ file: "mem0.wasm", runs: [{ calls: [call("ld32", [a(0)])], expect: ["call ld32: trapped OutOfBounds"] }] });
  write("mem2.wasm", module_({ types, funcs: [{ type: 0, body: [I.get(0), I.i32_load()] }], exports: [["ld32", 0, 0], ["mem", 2, 0]],
    datas: [[131068, [9, 8, 7, 6]]], pages: 2 }));
  cases.push({ file: "mem2.wasm", runs: [{ calls: [call("ld32", [a(131068)], { dumps: [[131064, 8]] }), call("ld32", [a(131069)]), call("ld32", [a(65536)])] }] });
}

// ---------------------------------------------------------------------------
// 4. Accepted but unusual byte forms
// ---------------------------------------------------------------------------
{
  // long LEB128 forms everywhere the spec allows them
  const body = [0x41, 0x80, 0x80, 0x80, 0x80, 0x00,              // i32.const 0, 5 bytes
    0x28, 0x80, 0x00, 0x84, 0x80, 0x80, 0x80, 0x00,                 // i32.load align 0 (2 bytes) offset 4 (5 bytes): 1
    0x20, 0x80, 0x00, 0x6a,                                       // local.get 0 (2-byte index), i32.add
    0x41, 0xff, 0xff, 0xff, 0xff, 0x7f, 0x6a,                     // i32.const -1 (5 bytes), i32.add
    0x42, 0x80, 0x80, 0x80, 0x80, 0x80, 0x80, 0x80, 0x80, 0x80, 0x00, 0x1a]; // i64.const 0 (10 bytes), drop
  const types = [0x81, 0x80, 0x80, 0x80, 0x00, ...functype([I32], [I32])];     // count 1 in 5 bytes
  const m = module_({ types: [functype([I32], [I32])], funcs: [{ type: 0, body }], exports: [["f", 0, 0], ["é→😀", 0, 0], ["", 2, 0]],
    datas: [[4, [1, 0, 0, 0]]], raw: { 1: types, 5: [0x01, 0x01, 0x81, 0x00, 0x01] } });
  write("odd/leb.wasm", m);
  cases.push({ file: "odd/leb.wasm", runs: [{ calls: [call("f", ["i32:5"]), call("é→😀", ["i32:6"])], expect: ["call f: returned i32:5", "call é→😀: returned i32:6"] }] });
  // every section present with an empty vector, no function at all
  write("odd/empty.wasm", module_({ emptySections: true, pages: 1 }));
  cases.push({ file: "odd/empty.wasm", runs: [{ calls: [call("x")], expect: ["call x: no-such-export"] }] });
  // the design's seed: WASM-DESIGN.md §0.2
  const MAX = 9007199254740991n;
  const body0 = [0x41, 16, 0x41, 8, 0x29, 0, 0, 0x20, 0, 0x29, 0, 0, 0x7e, 0x22, 1, 0x42, ...sleb(MAX), 0x20, 1, 0x42, ...sleb(MAX), 0x57, 0x1b, 0x37, 0, 0,
    0x02, 0x40, 0x03, 0x40, 0x20, 0, 0x45, 0x0d, 1, 0x20, 0, 0x41, 1, 0x6b, 0x21, 0, 0x0c, 0, 0x0b, 0x0b, 0x41, 0, 0x23, 0, 0x36, 0, 0, 0x41, 7];
  const body1 = [0x41, 0, 0x41, 99, 0x36, 0, 0, 0x00];
  write("seed.wasm", module_({ types: [functype([I32], [I32])], funcs: [{ type: 0, locals: [[1, I64]], body: body0 }, { type: 0, body: body1 }],
    exports: [["memory", 2, 0], ["step", 0, 0], ["boom", 0, 1]], globals: [4096], datas: [[32, [...Buffer.from("CSB1")]]], pages: 2 }));
  cases.push({ file: "seed.wasm", runs: [{ calls: [
    call("step", ["i32:40"], { writes: [[8, "0300000000000000"], [40, "0500000000000000"]], dumps: [[16, 8], [0, 4], [32, 4]] }),
    call("boom", ["i32:0"], { dumps: [[0, 4]] }), call("step", ["i32:40"], { dumps: [[16, 8]] }),
    call("step", ["i32:40"], { writes: [[8, "ffffffffffff1f00"]], dumps: [[16, 8]] })] }] });
}

// ---------------------------------------------------------------------------
// 4b. ex2.wasm: the second module of proofs/Examples.antt (its bytes are pinned there;
//     check-with-rattle.sh compares them with this file)
// ---------------------------------------------------------------------------
{
  const types = [functype([I64], [I64]), functype([I64, I64], [I64]), functype([I32], [])];
  const funcs = [
    { type: 0, body: [I.get(0), I.i64(1), I.i64_le_s, I.if_([I.i64(1), I.ret]), I.get(0), I.get(0), I.i64(1), I.i64_sub, I.call(0), I.i64_mul] },
    { type: 1, body: [I.get(0), I.get(1), I.i64_div_s] },
    { type: 2, body: [I.get(0), I.i32(42), I.i32_store8(), I.i64(1), I.i64(0), I.i64_div_s, I.drop] },
  ];
  write("ex2.wasm", module_({ types, funcs, exports: [["fact", 0, 0], ["div", 0, 1], ["poke", 0, 2], ["memory", 2, 0]], pages: 1 }));
  cases.push({ file: "ex2.wasm", runs: [{ calls: [call("fact", ["i64:5"]), call("fact", ["i64:20"]), call("div", ["i64:-7", "i64:2"]),
    call("div", ["i64:-9223372036854775808", "i64:-1"]), call("poke", ["i32:5"], { dumps: [[5, 1]] })],
    expect: ["call fact: returned i64:120", "call fact: returned i64:2432902008176640000", "call div: returned i64:18446744073709551613",
      "call div: trapped Overflow", "call poke: trapped DivideByZero", "dump 5 1: 2a"] }] });
}

// ---------------------------------------------------------------------------
// 5. Rejected: outside the subset (V8 may accept) or invalid (V8 rejects too)
// ---------------------------------------------------------------------------
const rejects = [];
const reject = (file, bytes, expect, v8valid) => { write("reject/" + file, bytes); rejects.push({ file: "reject/" + file, expect, v8valid }); };
{
  const t = [functype([], [I32])];
  const f = (body, extra = {}) => module_({ types: t, funcs: [{ type: 0, body, ...extra }], exports: [["f", 0, 0]], pages: 1 });
  const importSec = vec([[...name("env"), ...name("g"), 0x00, 0x00]]);           // a function import
  reject("import.wasm", module_({ types: t, raw: { before: [] , order: (l) => [l[0], [2, importSec], ...l.slice(1)] }, pages: 1 }), "decode: Unsupported(2)", true);
  reject("table.wasm", module_({ types: t, raw: { order: (l) => [l[0], [4, vec([[0x70, 0x00, 0x01]])], ...l.slice(1)] } }), "decode: Unsupported(4)", true);
  reject("start.wasm", module_({ types: [functype([], [])], funcs: [{ type: 0, body: [] }], raw: { order: (l) => [...l.slice(0, 3), [8, u32(0)], ...l.slice(3)] } }), "decode: Unsupported(8)", true);
  reject("element.wasm", module_({ types: t, raw: { order: (l) => [...l, [9, vec([])]] } }), "decode: Unsupported(9)", true);
  reject("custom.wasm", module_({ types: t, raw: { before: [[0, [...name("x"), 1, 2]]] } }), "decode: Unsupported(0)", true);
  reject("datacount.wasm", module_({ types: t, raw: { after: [[12, u32(0)]] } }), "decode: Unsupported(12)", true);
  reject("unknown-section.wasm", module_({ types: t, raw: { after: [[13, []]] } }), "decode: BadSection(13)", false);
  reject("f32-const.wasm", f([0x43, 0, 0, 0, 0, I.drop, I.i32(1)]), "decode: Unsupported(67)", true);
  reject("memory-grow.wasm", f([I.i32(0), 0x40, 0x00]), "decode: Unsupported(64)", true);
  reject("memory-size.wasm", f([0x3f, 0x00]), "decode: Unsupported(63)", true);
  reject("nop.wasm", f([0x01, I.i32(1)]), "decode: Unsupported(1)", true);
  reject("br-table.wasm", f([I.block(I.i32(0), 0x0e, 0x00, 0x00), I.i32(1)]), "decode: Unsupported(14)", true);
  reject("i32-div-s.wasm", f([I.i32(1), I.i32(1), 0x6d]), "decode: Unsupported(109)", true);
  reject("sign-ext.wasm", f([I.i32(1), 0xc0]), "decode: Unsupported(192)", true);
  reject("align2.wasm", f([I.i32(0), 0x28, 0x02, 0x00]), "decode: Unsupported(40)", true);
  reject("blocktype-i32.wasm", f([0x02, 0x7f, I.i32(1), 0x0b]), "decode: Unsupported(2)", true);
  reject("blocktype-index.wasm", module_({ types: [functype([], [I32]), functype([], [])], funcs: [{ type: 0, body: [0x02, 0x01, 0x0b, I.i32(1)] }], pages: 1 }), "decode: Unsupported(2)", true);
  reject("else-in-block.wasm", f([I.block(0x05), I.i32(1)].flat()), "decode: Unsupported(5)", false);
  reject("mem-min-ne-max.wasm", module_({ types: t, raw: { 5: [0x01, 0x01, 0x01, 0x02] } }), "decode: BadSection(5)", true);
  reject("mem-no-max.wasm", module_({ types: t, raw: { 5: [0x01, 0x00, 0x01] } }), "decode: BadSection(5)", true);
  reject("no-memory.wasm", module_({ types: t, omitMemory: true }), "decode: BadSection(5)", true);
  reject("two-memories.wasm", module_({ types: t, raw: { 5: [0x02, 0x01, 0x01, 0x01, 0x01, 0x01, 0x01] } }), "decode: BadSection(5)", true);   // V8 13: multi-memory
  reject("immutable-global.wasm", module_({ types: t, globals: [1], raw: { 6: vec([[I32, 0x00, 0x41, 1, 0x0b]]) } }), "decode: BadSection(6)", true);
  reject("i64-global.wasm", module_({ types: t, globals: [1], raw: { 6: vec([[I64, 0x01, 0x42, 1, 0x0b]]) } }), "decode: BadSection(6)", true);
  reject("global-export.wasm", module_({ types: t, globals: [1], exports: [["g", 3, 0]] }), "decode: BadSection(7)", true);
  reject("two-results.wasm", module_({ types: [functype([], [I32, I32])], pages: 1 }), "decode: BadType", true);
  reject("f64-param.wasm", module_({ types: [functype([0x7c], [])], pages: 1 }), "decode: BadType", true);
  reject("order.wasm", module_({ types: t, funcs: [{ type: 0, body: [I.i32(1)] }], raw: { order: (l) => [l[1], l[0], ...l.slice(2)] } }), "decode: SectionOrder(1)", false);
  reject("repeat.wasm", module_({ types: t, raw: { order: (l) => [l[0], l[0], ...l.slice(1)] } }), "decode: SectionOrder(1)", false);
  reject("bad-magic.wasm", Uint8Array.from([0, 0x61, 0x73, 0x6d, 2, 0, 0, 0]), "decode: BadHeader", false);
  reject("short.wasm", Uint8Array.from([0, 0x61, 0x73]), "decode: BadHeader", false);
  const good = f([I.i32(1)]);
  reject("truncated.wasm", good.slice(0, good.length - 3), "decode: Truncated", false);
  reject("leb-6-bytes.wasm", module_({ types: t, raw: { 1: [0x81, 0x80, 0x80, 0x80, 0x80, 0x00, ...functype([], [I32])] } }), "decode: BadLeb", false);
  reject("leb-unused-bits.wasm", module_({ types: t, raw: { 1: [0x81, 0x80, 0x80, 0x80, 0x10, ...functype([], [I32])] } }), "decode: BadLeb", false);
  reject("sleb32-unused-bits.wasm", f([0x41, 0xff, 0xff, 0xff, 0xff, 0x4f]), "decode: BadLeb", false);
  reject("sleb64-11-bytes.wasm", module_({ types: [functype([], [I64])], funcs: [{ type: 0, body: [0x42, 0x80, 0x80, 0x80, 0x80, 0x80, 0x80, 0x80, 0x80, 0x80, 0x80, 0x00] }], pages: 1 }), "decode: BadLeb", false);
  reject("sleb64-unused-bits.wasm", module_({ types: [functype([], [I64])], funcs: [{ type: 0, body: [0x42, 0x80, 0x80, 0x80, 0x80, 0x80, 0x80, 0x80, 0x80, 0x80, 0x02] }], pages: 1 }), "decode: BadLeb", false);
  reject("section-too-long.wasm", module_({ types: t, raw: { 1: [...vec(t), 0x00] } }), "decode: Trailing", false);
  reject("body-trailing.wasm", module_({ types: t, funcs: [{ type: 0, body: [I.i32(1)] }], raw: { 10: vec([[...u32(5), 0x00, 0x41, 0x01, 0x0b, 0x01]]) } }), "decode: Trailing", false);
  reject("bad-utf8-name.wasm", module_({ types: t, exports: [["m", 2, 0]], raw: { 7: vec([[0x02, 0xc0, 0x80, 0x02, 0x00]]) } }), "decode: BadSection(7)", false);
  reject("surrogate-name.wasm", module_({ types: t, exports: [["m", 2, 0]], raw: { 7: vec([[0x03, 0xed, 0xa0, 0x80, 0x02, 0x00]]) } }), "decode: BadSection(7)", false);
  reject("func-code-mismatch.wasm", module_({ types: t, funcs: [{ type: 0, body: [I.i32(1)] }], raw: { 3: vec([[0], [0]]) } }), "decode: BadSection(10)", false);
  reject("too-many-locals.wasm", f([I.i32(1)], { locals: [[50001, I32]] }), "decode: BadSection(10)", false);
  reject("data-memidx-1.wasm", module_({ types: t, datas: [[0, []]], raw: { 11: vec([[0x01, 0x41, 0x00, 0x0b, 0x00]]) } }), "decode: BadSection(11)", false);
  // invalid (§3): V8 refuses these as well
  reject("type-mismatch.wasm", f([I.i64(1), I.i32(1), I.i32_add]), "validate: TypeMismatch { func: 0 }", false);
  reject("stack-left.wasm", f([I.i32(1), I.i32(2)]), "validate: TypeMismatch { func: 0 }", false);
  reject("no-result.wasm", f([]), "validate: TypeMismatch { func: 0 }", false);
  reject("block-leaves-value.wasm", f([I.block(I.i32(1)), I.i32(1)]), "validate: TypeMismatch { func: 0 }", false);
  reject("dead-push-at-end.wasm", f([I.block(I.unreachable, I.i32(1)), I.i32(1)]), "validate: TypeMismatch { func: 0 }", false);
  reject("select-mixed.wasm", f([I.i32(1), I.i64(1), I.i32(1), I.select, I.drop, I.i32(1)]), "validate: TypeMismatch { func: 0 }", false);
  reject("if-no-cond.wasm", f([I.if_([]), I.i32(1)]), "validate: TypeMismatch { func: 0 }", false);
  reject("br-depth.wasm", f([I.block(I.br(2)), I.i32(1)]), "validate: BadIndex", false);
  reject("local-index.wasm", f([I.get(0)]), "validate: BadIndex", false);
  reject("global-index.wasm", f([I.gget(0)]), "validate: BadIndex", false);
  reject("call-index.wasm", f([I.call(5)]), "validate: BadIndex", false);
  reject("type-index.wasm", module_({ types: t, funcs: [{ type: 3, body: [I.i32(1)] }], pages: 1 }), "validate: BadIndex", false);
  reject("export-index.wasm", module_({ types: t, exports: [["f", 0, 0]], pages: 1 }), "validate: BadExport", false);
  reject("export-duplicate.wasm", module_({ types: t, funcs: [{ type: 0, body: [I.i32(1)] }], exports: [["f", 0, 0], ["f", 2, 0]], pages: 1 }), "validate: BadExport", false);
  reject("memory-too-big.wasm", module_({ types: t, pages: 65537 }), "validate: BadMemory", false);
  // valid, but a data segment does not fit (§4.5.4): V8 validates it and refuses to instantiate
  reject("data-out-of-range.wasm", module_({ types: t, datas: [[65535, [1, 2]]], pages: 1 }), "instantiate: DataOutOfRange", true);
  reject("data-offset-negative.wasm", module_({ types: t, datas: [[-1, [1]]], pages: 1 }), "instantiate: DataOutOfRange", true);
}

fs.writeFileSync(path.join(out, "cases.json"), JSON.stringify(cases, null, 1));
fs.writeFileSync(path.join(out, "rejects.json"), JSON.stringify(rejects, null, 1));
const ncalls = cases.reduce((n, c) => n + c.runs.reduce((k, r) => k + r.calls.length, 0), 0);
console.log(`modules.js: ${cases.length} modules, ${ncalls} calls, ${rejects.length} rejected modules -> ${out}`);
