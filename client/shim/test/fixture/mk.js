// Writes the fixture modules: OUTDIR/NAME.wasm and OUTDIR/NAME.hex (lower-case hex, one line).
// Also a deliberately small-arena stopwatch
// (`stopwatch_tiny`) whose mount fits and whose steps exhaust the arena (a trap, §2.4).
//   node mk.js OUTDIR
"use strict";
const fs = require("fs"), path = require("path");
const isl = require("./islands.js");
const out = process.argv[2] || ".";
const mods = { counter: isl.counter(), stopwatch: isl.stopwatch(), stopwatch_tiny: isl.stopwatch({ arena: 128 }) };
for (const [name, bytes] of Object.entries(mods)) {
  if (!WebAssembly.validate(bytes)) { console.error("INVALID", name); process.exit(1); }
  const m = new WebAssembly.Module(bytes);
  if (WebAssembly.Module.imports(m).length !== 0) { console.error("imports in", name); process.exit(1); }
  fs.writeFileSync(path.join(out, name + ".wasm"), bytes);
  fs.writeFileSync(path.join(out, name + ".hex"), Buffer.from(bytes).toString("hex") + "\n");
  console.log("fixture " + name + ".wasm: " + bytes.length + " bytes, valid, 0 imports, exports " +
    WebAssembly.Module.exports(m).map((e) => e.name).join(","));
}
