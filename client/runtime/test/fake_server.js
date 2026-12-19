"use strict";
// A Node `http` server that speaks DESIGN-SERVER-CALLS.md §5 (procedures and the event
// stream), so the runtime can be tested before the `cascabel` lane lands, and the stopwatch
// page of §9.2 (rendered with runtime.js + the hand-written island fixture), so a browser
// can be pointed at it. It is a TEST DOUBLE: it is not the server and proves nothing about it.
//
//   node test/fake_server.js PORT [--hb MS]      serve until killed (prints "listening PORT")
//   require("./fake_server.js").start({port, hb}) -> Promise<{port, publish, bump, stats, close}>
//
// Test-only routes: POST /_test/bump changes save_lap's signature (a "deploy"), so a page
// built before it sees `stale`; POST /_test/publish publishes a laps event without a lap.
const http = require("http");
const path = require("path");
const fs = require("fs");

const MAX = 9007199254740991;
// §2.3: signature text and FNV-1a 64.
function boundText(b) {
  switch (b.t) {
    case "int": return "int " + b.min + " " + b.max;
    case "bool": return "bool";
    case "str": return "str " + b.max;
    case "ints": return "ints " + b.len + " " + b.min + " " + b.max;
    default: return "strs " + b.len + " " + b.max;
  }
}
function procText(p) {
  return "proc 1 " + p.name + " " + (p.write ? "w" : "r") + "\n" +
    p.args.map((f) => "a " + f[0] + " " + boundText(f[1]) + "\n").join("") +
    p.result.map((f) => "r " + f[0] + " " + boundText(f[1]) + "\n").join("");
}
function chanText(c) { return "chan 1 " + c.name + "\n" + c.event.map((f) => "e " + f[0] + " " + boundText(f[1]) + "\n").join(""); }
function fnv1a(text) {
  let h = 0xcbf29ce484222325n;
  for (const byte of Buffer.from(text, "utf8")) { h ^= BigInt(byte); h = (h * 0x100000001b3n) & 0xffffffffffffffffn; }
  return h.toString(16).padStart(16, "0");
}
const utf8 = (s) => Buffer.byteLength(s, "utf8");
const own = (o, k) => Object.prototype.hasOwnProperty.call(o, k);

// §5.1 step 5: every issue, as [field, code, code].
function validate(shape, v) {
  if (v === null || typeof v !== "object" || Array.isArray(v)) return [["", "wrong_type", "wrong_type"]];
  const out = [];
  for (const k of Object.keys(v)) if (!shape.some((f) => f[0] === k)) out.push([k, "unknown_field", "unknown_field"]);
  for (const [name, b] of shape) {
    if (!own(v, name)) { out.push([name, "required", "required"]); continue; }
    const x = v[name];
    const code = (() => {
      if (b.t === "int") return !Number.isSafeInteger(x) ? "wrong_type" : x < b.min ? "too_small" : x > b.max ? "too_large" : null;
      if (b.t === "bool") return typeof x === "boolean" ? null : "wrong_type";
      if (b.t === "str") return typeof x !== "string" ? "wrong_type" : utf8(x) > b.max ? "too_long" : null;
      if (!Array.isArray(x)) return "wrong_type";
      if (x.length > b.len) return "too_many";
      for (const y of x) {
        if (b.t === "ints" && !Number.isSafeInteger(y)) return "wrong_type";
        if (b.t === "ints" && (y < b.min || y > b.max)) return y < b.min ? "too_small" : "too_large";
        if (b.t === "strs" && typeof y !== "string") return "wrong_type";
        if (b.t === "strs" && utf8(y) > b.max) return "too_long";
      }
      return null;
    })();
    if (code) out.push([name, code, code]);
  }
  return out.slice(0, 64);
}
function depth(v) { return v !== null && typeof v === "object" ? 1 + Math.max(0, ...Object.values(v).map(depth)) : 0; }

const RUNTIME = path.join(__dirname, "..", "src", "runtime.js");
const ISLAND = path.join(__dirname, "fixtures", "stopwatch_laps.js");

function start(opts) {
  opts = opts || {};
  const hb = opts.hb || 15000;
  const epoch = Date.now();
  const laps = [];
  const chans = { laps: { name: "laps", event: [["count", { t: "int", min: 0, max: MAX }]], allow: () => true } };
  for (const c of Object.values(chans)) c.hash = fnv1a(chanText(c));
  const procs = {
    save_lap: { name: "save_lap", write: true, args: [["elapsed_ms", { t: "int", min: 0, max: 31536000000 }]],
      result: [["count", { t: "int", min: 0, max: MAX }]],
      run(a, out) { laps.push(a.elapsed_ms); out.push(["laps", { count: laps.length }]); return { ok: { count: laps.length } }; } },
    // A read procedure that answers each row of §5.2 on demand: n selects the outcome.
    ask: { name: "ask", write: false, args: [["n", { t: "int", min: 0, max: 999 }], ["s", { t: "str", max: 8 }]],
      result: [["count", { t: "int", min: 0, max: MAX }]],
      run(a) {
        return [{ ok: { count: a.n } }, { status: 403, err: "forbidden" }, { status: 404, err: "not_found" },
          { status: 409, err: "conflict" }, { status: 422, err: "invalid", issues: [["s", "too_short", "Say more."]] },
          { status: 500, err: "internal" }][a.n] || { ok: { count: a.n } };
      } }
  };
  for (const p of Object.values(procs)) p.hash = fnv1a(procText(p));
  // The hub: one global sequence, a 256-event ring, 64-frame subscriber queues.
  let head = 0;
  const ring = [];
  const subs = new Set();
  const stats = { published: 0, resyncs: 0, subscribers: () => subs.size, refusals: [] };
  const frame = (id, ev, data) => (id ? "id: " + id + "\n" : "") + "event: " + ev + "\ndata: " + data + "\n\n";
  function publish(name, value) {
    head += 1;
    stats.published += 1;
    const f = frame(epoch + "." + head, "c-" + name, JSON.stringify(value));
    ring.push({ seq: head, ch: name, f });
    if (ring.length > 256) ring.shift();
    for (const s of subs) if (s.chs.includes(name)) s.res.write(f);
  }
  function events(req, res, url) {
    const keys = url.searchParams.getAll("ch");
    if (keys.length === 0 || keys.length > 16) return send(res, 400, "text/plain", "bad ch");
    const head0 = { "Content-Type": "text/event-stream", "Cache-Control": "no-store", "X-Content-Type-Options": "nosniff", Connection: "close" };
    const refuse = (what) => { stats.refusals.push(what); res.writeHead(200, head0); res.end(frame(null, what, "1")); };
    const chs = [];
    for (const k of keys) {
      const dot = k.lastIndexOf("."), c = chans[k.slice(0, dot)];
      if (!c || !own(chans, k.slice(0, dot)) || c.hash !== k.slice(dot + 1)) return refuse("stale");
      if (!c.allow(req)) return refuse("denied");
      chs.push(c.name);
    }
    if (subs.size >= (opts.maxSubscribers || 256)) return send(res, 503, "text/plain", "busy");
    const text = req.headers["last-event-id"] || url.searchParams.get("since") || "";
    const m = /^([0-9]+)\.([0-9]+)$/.exec(text);
    res.writeHead(200, head0);
    res.write("retry: 2000\n\n");
    const seq = m ? Number(m[2]) : -1;
    const missed = m ? ring.filter((e) => e.seq > seq && chs.includes(e.ch)) : [];
    const oldest = ring.length ? ring[0].seq : head + 1;
    if (!m || Number(m[1]) !== epoch || seq > head || seq + 1 < oldest || missed.length > 64) {
      stats.resyncs += 1;
      res.write(frame(epoch + "." + head, "resync", "1"));
    } else for (const e of missed) res.write(e.f);
    const s = { res, chs };
    subs.add(s);
    const beat = setInterval(() => res.write(frame(epoch + "." + head, "hb", "1")), hb);
    const gone = () => { clearInterval(beat); subs.delete(s); };
    res.on("close", gone);
    res.on("error", gone);
  }
  function send(res, status, type, body, extra) {
    res.writeHead(status, Object.assign({ "Content-Type": type, "Cache-Control": "no-store", "X-Content-Type-Options": "nosniff" }, extra || {}));
    res.end(body);
  }
  const sendJson = (res, status, v) => send(res, status, "application/json", JSON.stringify(v));
  function originOk(req) {
    const site = req.headers["sec-fetch-site"];
    if (site && site !== "same-origin" && site !== "none") return false;
    const origin = req.headers.origin;
    return !origin || origin === "http://" + req.headers.host;
  }
  function rpc(req, res, name, body) {
    const p = procs[name];
    if (!p || !own(procs, name)) return send(res, 404, "text/plain", "not found");
    if (req.method !== "POST") return send(res, 405, "text/plain", "method not allowed", { Allow: "POST" });
    if (!originOk(req)) return sendJson(res, 403, { err: "forbidden" });
    if (req.headers["x-cascabel-sig"] !== p.hash) return sendJson(res, 409, { err: "stale" });
    if (!/^application\/json(;|$)/i.test(req.headers["content-type"] || "")) return sendJson(res, 415, { err: "bad_request" });
    let v;
    try { v = JSON.parse(body); } catch (_) { return sendJson(res, 400, { err: "bad_request" }); }
    if (body.length > 262144 || depth(v) > 3) return sendJson(res, 400, { err: "bad_request" });
    const issues = validate(p.args, v);
    if (issues.length) return sendJson(res, 422, { err: "invalid", issues });
    const out = [];
    const r = p.run(v, out);
    if (r.ok) { for (const [c, e] of out) publish(c, e); return sendJson(res, 200, { ok: r.ok }); }
    return sendJson(res, r.status, r.issues ? { err: r.err, issues: r.issues } : { err: r.err });
  }
  const esc = (s) => String(s).replace(/[&<>"']/g, (c) => ({ "&": "&amp;", "<": "&lt;", ">": "&gt;", '"': "&quot;", "'": "&#39;" })[c]);
  const lapList = () => laps.map((ms, i) => "<li>Lap " + (i + 1) + ": " + ms + " ms</li>").join("");
  function home(res) {
    globalThis.Cascabel = require(RUNTIME);
    require(ISLAND);
    const model = { running: false, started_at: 0, banked: 0, now: Date.now(), skew: 0, laps: laps.length };
    const html = Cascabel.html("stopwatch", model)
      .replace('<ol id="lap_list"></ol>', '<ol id="lap_list">' + lapList() + "</ol>");
    send(res, 200, "text/html; charset=utf-8",
      "<!DOCTYPE html><html lang=\"en\"><head><meta charset=\"utf-8\"><title>Stopwatch (fake server)</title>" +
      "<meta name=\"cascabel-cursor\" content=\"" + epoch + "." + head + "\">" +
      "<script src=\"/_cascabel/runtime.js\" defer></script><script src=\"/_cascabel/islands/stopwatch.js\" defer></script></head><body>" +
      "<div class=\"cascabel-island\"><input type=\"hidden\" name=\"cascabel-island\" value=\"stopwatch\" autocomplete=\"off\">" +
      "<input type=\"hidden\" name=\"cascabel-model\" value=\"" + esc(JSON.stringify(model)) + "\" autocomplete=\"off\">" + html + "</div></body></html>",
      { "Content-Security-Policy": "default-src 'self'; script-src 'self'; object-src 'none'; base-uri 'none'" });
  }
  const server = http.createServer((req, res) => {
    const chunks = [];
    req.on("data", (c) => chunks.push(c));
    req.on("end", () => {
      const body = Buffer.concat(chunks).toString("utf8");
      const url = new URL(req.url, "http://x");
      const p = url.pathname;
      if (p.startsWith("/_cascabel/rpc/")) return rpc(req, res, p.slice(15), body);
      if (p === "/_cascabel/events" && req.method === "GET") {
        if (!originOk(req)) return send(res, 403, "text/plain", "forbidden");
        return events(req, res, url);
      }
      if (p === "/_cascabel/runtime.js") return send(res, 200, "text/javascript; charset=utf-8", fs.readFileSync(RUNTIME));
      if (p === "/_cascabel/islands/stopwatch.js") return send(res, 200, "text/javascript; charset=utf-8", fs.readFileSync(ISLAND));
      if (p === "/laps") return send(res, 200, "text/html; charset=utf-8", lapList(), { Vary: "X-Cascabel-Fragment" });
      if (p === "/timer/stop") return send(res, 200, "text/html; charset=utf-8", "");
      if (p === "/_test/bump" && req.method === "POST") { procs.save_lap.hash = fnv1a(procText(procs.save_lap) + "bump" + Date.now()); return send(res, 200, "text/plain", "ok"); }
      if (p === "/_test/publish" && req.method === "POST") { publish("laps", { count: laps.length }); return send(res, 200, "text/plain", "ok"); }
      if (p === "/") return home(res);
      send(res, 404, "text/plain", "not found");
    });
  });
  return new Promise((resolve) => server.listen(opts.port || 0, "127.0.0.1", () => resolve({
    port: server.address().port, epoch, publish, stats, procs, chans, laps,
    cursor: () => epoch + "." + head,
    close: () => { for (const s of subs) s.res.destroy(); server.close(); }
  })));
}
module.exports = { start, fnv1a, procText, chanText, validate };
if (require.main === module) {
  const port = Number(process.argv[2] || 4721);
  const hbAt = process.argv.indexOf("--hb");
  start({ port, hb: hbAt > 0 ? Number(process.argv[hbAt + 1]) : 15000 }).then((s) => console.log("listening " + s.port));
}
