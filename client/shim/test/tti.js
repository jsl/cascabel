// Time to first interaction of the counter island, measured in headless Chromium over the
// DevTools protocol (Node 24's global WebSocket; no Playwright). A script injected before the
// page's own scripts (CDP injection is not subject to the page's CSP) clicks the counter's "+"
// on every task from DOMContentLoaded on, and records performance.now() when the count first
// changes: the first moment a click does something, whichever backend served the page.
//   node tti.js CHROME URL [RUNS]   prints one JSON line {url, runs, ms: [...], median}
// The browser profile goes under $TTI_TMP (default: the current directory) and is removed.
// Real time, no virtual-time budget; numbers are for one host and a localhost server.
"use strict";
const { spawn } = require("child_process");
const fs = require("fs"), path = require("path");
const [chrome, url, runsArg] = process.argv.slice(2);
const runs = Number(runsArg || 15);
const probe = `(() => {
  const go = () => {
    const c = document.querySelector(".counter .count");
    const plus = c && Array.from(c.parentElement.querySelectorAll("button")).find((b) => b.textContent === "+");
    if (c && c.textContent !== "0") { window.__tti = performance.now(); return; }
    if (plus) plus.click();
    setTimeout(go, 0);
  };
  document.addEventListener("DOMContentLoaded", go);
})();`;
function cdp(ws) {
  let id = 0;
  const waiting = new Map(), events = [];
  ws.addEventListener("message", (e) => {
    const m = JSON.parse(e.data);
    if (m.id && waiting.has(m.id)) { waiting.get(m.id)(m); waiting.delete(m.id); } else events.push(m);
  });
  return (method, params = {}, sessionId) => new Promise((res) => {
    const k = ++id;
    waiting.set(k, res);
    ws.send(JSON.stringify({ id: k, method, params, sessionId }));
  });
}
const sleep = (ms) => new Promise((r) => setTimeout(r, ms));
(async () => {
  const profile = fs.mkdtempSync(path.join(process.env.TTI_TMP || process.cwd(), ".tti-"));
  const proc = spawn(chrome, ["--headless", "--no-sandbox", "--disable-gpu", "--remote-debugging-port=0",
    "--user-data-dir=" + profile, "about:blank"], { stdio: ["ignore", "ignore", "pipe"] });
  const wsUrl = await new Promise((res) => {
    let buf = "";
    proc.stderr.on("data", (d) => { buf += d; const m = buf.match(/ws:\/\/\S+/); if (m) res(m[0]); });
  });
  const ws = new WebSocket(wsUrl);
  await new Promise((r) => ws.addEventListener("open", r));
  const send = cdp(ws);
  const ms = [];
  for (let i = 0; i < runs; i++) {
    const { result: { targetId } } = await send("Target.createTarget", { url: "about:blank" });
    const { result: { sessionId } } = await send("Target.attachToTarget", { targetId, flatten: true });
    await send("Network.enable", {}, sessionId);
    await send("Network.setCacheDisabled", { cacheDisabled: true }, sessionId);
    await send("Page.enable", {}, sessionId);
    await send("Page.addScriptToEvaluateOnNewDocument", { source: probe }, sessionId);
    await send("Page.navigate", { url }, sessionId);
    let v;
    for (let t = 0; t < 200 && v === undefined; t++) {
      await sleep(25);
      const r = await send("Runtime.evaluate", { expression: "window.__tti", returnByValue: true }, sessionId);
      v = r.result && r.result.result && r.result.result.value;
    }
    if (v === undefined) { console.error("no interaction within 5 s on run " + i); process.exit(1); }
    ms.push(Math.round(v * 10) / 10);
    await send("Target.closeTarget", { targetId });
  }
  ws.close();
  proc.kill();
  fs.rmSync(profile, { recursive: true, force: true });
  const sorted = [...ms].sort((a, b) => a - b);
  console.log(JSON.stringify({ url, runs, ms, median: sorted[Math.floor(sorted.length / 2)] }));
})();
