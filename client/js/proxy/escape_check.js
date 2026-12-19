"use strict";
// node proxy/escape_check.js OUT: loads OUT/escape_check.js (a literal made by
// push_js_string) and compares its UTF-16 code units with OUT/escape_check.json.
const fs = require("fs"), path = require("path");
const dir = process.argv[2];
const s = require(path.resolve(dir, "escape_check.js"));
const want = JSON.parse(fs.readFileSync(path.join(dir, "escape_check.json"), "utf8"));
const got = Array.from({ length: s.length }, (_, i) => s.charCodeAt(i));
if (JSON.stringify(got) !== JSON.stringify(want)) { console.log("FAIL escape_check", got, want); process.exit(1); }
console.log("ok escape_check: " + got.length + " code units round-trip through a JS literal");
