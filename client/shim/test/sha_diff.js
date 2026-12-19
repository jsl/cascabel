// Compares client_shim::sha256 and ::base64 (Rattle-built) with Node's crypto on the lines of
// `shim_self_check --sha-cases N`: `HEX_INPUT SHA256_HEX BASE64_OF_DIGEST`.
//   node sha_diff.js CASES.txt
"use strict";
const fs = require("fs"), crypto = require("crypto");
const lines = fs.readFileSync(process.argv[2], "utf8").split("\n").filter(Boolean);
let bad = 0, bytes = 0;
for (const l of lines) {
  const [inp, d, b64] = l.split(" ");
  const buf = Buffer.from(inp || "", "hex"), want = crypto.createHash("sha256").update(buf).digest();
  bytes += buf.length;
  if (want.toString("hex") !== d || want.toString("base64") !== b64) { bad++; if (bad < 5) console.log("FAIL len " + buf.length); }
}
if (bad || lines.length === 0) { console.log("sha_diff: " + bad + " of " + lines.length + " differ"); process.exit(1); }
console.log("sha_diff: " + lines.length + " inputs (" + bytes + " bytes) agree with Node's crypto (sha256 and base64)");
