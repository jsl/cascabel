"use strict";
// Two tabs, headless Chromium, driven over the DevTools protocol from Node (Node 24's global
// WebSocket and fetch; no packages). Real time with polling deadlines (virtual time does not
// work with a live event stream). Run through test/two_tabs.sh, which sets:
//   CHROME  the headless shell     OUT  scratch dir      PORT  the server's port
//   MODE    "rattle": BIN is the Rattle-built stopwatch; a signature change is a restart with
//           STOPWATCH_LAP_MAX_MS set (a new hash for save_lap, and new island code)
//           "fake": test/fake_server.js; a signature change is POST /_test/bump (the fixture's
//           island keeps the old hash, so this also checks that the page reloads only once)
// Checks (DESIGN-SERVER-CALLS.md §11): Lap in tab A -> A's count is 1; B's count and list
// reach 1 with no input in B; kill + restart the server -> both tabs resync and agree again;
// a tab loaded before a signature change reloads once.
const { spawn } = require("child_process");
const fs = require("fs");
const path = require("path");

const MODE = process.env.MODE || "rattle";
const PORT = Number(process.env.PORT || 4723);
const OUT = process.env.OUT;
const BASE = "http://127.0.0.1:" + PORT;
let failures = 0, passes = 0;
const log = (s) => console.log(s);
function check(what, ok, detail) {
  if (ok) { passes++; log("PASS " + what); } else { failures++; log("FAIL " + what + (detail !== undefined ? ": " + JSON.stringify(detail) : "")); }
}
const sleep = (ms) => new Promise((r) => setTimeout(r, ms));

let server = null;
function startServer(extraEnv) {
  const env = Object.assign({}, process.env, { HOST: "127.0.0.1", PORT: String(PORT) }, MODE === "replay" ? { CASCABEL_TEST_REPLAY: "1" } : {}, extraEnv || {});
  const logFile = fs.openSync(path.join(OUT, "two_tabs.server.log"), "a");
  server = MODE === "fake"
    ? spawn(process.execPath, [path.join(__dirname, "fake_server.js"), String(PORT), "--hb", "1000"], { env, stdio: ["ignore", logFile, logFile] })
    : spawn(process.env.BIN, [], { env, stdio: ["ignore", logFile, logFile] });
  log("server pid " + server.pid + (extraEnv ? " " + JSON.stringify(extraEnv) : ""));
  return waitUntil("server up", async () => { try { return (await fetch(BASE + "/")).status === 200; } catch (_) { return false; } }, 10000);
}
function stopServer() {
  return new Promise((r) => { if (!server || server.exitCode !== null) return r(); server.once("exit", r); server.kill("SIGTERM"); });
}
async function waitUntil(what, f, ms) {
  const end = Date.now() + (ms || 10000);
  while (Date.now() < end) { if (await f()) return true; await sleep(100); }
  log("  (timed out waiting for " + what + ")");
  return false;
}

// ------------------------------------------------------------------ DevTools protocol
let ws, nextId = 1;
const pending = new Map();
const consoleLines = [];
const transports = [];
function cdp(method, params, sessionId) {
  const id = nextId++;
  ws.send(JSON.stringify({ id, method, params: params || {}, sessionId }));
  return new Promise((resolve, reject) => pending.set(id, { resolve, reject, method }));
}
async function openTab(name) {
  const { targetId } = await cdp("Target.createTarget", { url: "about:blank" });
  const { sessionId } = await cdp("Target.attachToTarget", { targetId, flatten: true });
  await cdp("Runtime.enable", {}, sessionId);
  await cdp("Page.enable", {}, sessionId);
  await cdp("Network.enable", {}, sessionId);
  await cdp("Log.enable", {}, sessionId);
  await cdp("Page.navigate", { url: BASE + "/" }, sessionId);
  return { name, sessionId };
}
async function evaluate(tab, expression) {
  const r = await cdp("Runtime.evaluate", { expression, returnByValue: true, awaitPromise: true }, tab.sessionId);
  if (r.exceptionDetails) return { error: r.exceptionDetails.text + " " + (r.exceptionDetails.exception && r.exceptionDetails.exception.description) };
  return r.result.value;
}
const STATE = `(() => {
  const w = document.querySelector(".cascabel-island");
  const laps = document.querySelector(".stopwatch .laps");
  return { mounted: !!(w && w.__cascabel), laps: laps ? laps.textContent : null,
    list: Array.from(document.querySelectorAll("#lap_list li")).map((li) => li.textContent),
    marker: window.__marker === 1, stale: sessionStorage.getItem("cascabel-stale") };
})()`;
const CLICK_LAP = `(() => { const b = Array.from(document.querySelectorAll(".stopwatch button")).find((b) => b.textContent === "Lap"); b.click(); return !!b; })()`;
const state = (tab) => evaluate(tab, STATE);
async function until(what, tab, pred, ms) {
  let s;
  const ok = await waitUntil(what, async () => { s = await state(tab); return pred(s); }, ms);
  check(what, ok, s);
  return s;
}

(async function main() {
  fs.mkdirSync(OUT, { recursive: true });
  fs.writeFileSync(path.join(OUT, "two_tabs.server.log"), "");
  if (!(await startServer())) { check("server starts", false); return finish(); }
  const profile = path.join(OUT, "two-tabs-profile");
  fs.rmSync(profile, { recursive: true, force: true });
  const chrome = spawn(process.env.CHROME, ["--headless", "--no-sandbox", "--disable-gpu", "--remote-debugging-port=0",
    "--user-data-dir=" + profile, "about:blank"], { stdio: ["ignore", "ignore", fs.openSync(path.join(OUT, "two_tabs.chrome.log"), "w")] });
  log("chrome pid " + chrome.pid);
  const portFile = path.join(profile, "DevToolsActivePort");
  if (!(await waitUntil("DevToolsActivePort", () => fs.existsSync(portFile) && fs.readFileSync(portFile, "utf8").split("\n").length >= 2, 15000))) {
    check("chrome starts with a DevTools port", false); chrome.kill(); return finish();
  }
  const [dport, dpath] = fs.readFileSync(portFile, "utf8").split("\n");
  ws = new WebSocket("ws://127.0.0.1:" + dport + dpath);
  await new Promise((r, j) => { ws.onopen = r; ws.onerror = j; });
  ws.onmessage = (ev) => {
    const m = JSON.parse(ev.data);
    if (m.id && pending.has(m.id)) { const p = pending.get(m.id); pending.delete(m.id); m.error ? p.reject(new Error(p.method + ": " + m.error.message)) : p.resolve(m.result); }
    if (m.method === "Runtime.consoleAPICalled") consoleLines.push(m.params.type + ": " + m.params.args.map((a) => a.value !== undefined ? a.value : a.description).join(" "));
    // The push transport each tab opened (DESIGN-SERVER-CALLS.md §5.4): WebSocket, not EventSource.
    if (m.method === "Network.webSocketCreated") transports.push({ tab: m.sessionId, ws: m.params.url });
    if (m.method === "Network.requestWillBeSent" && m.params.type === "EventSource") transports.push({ tab: m.sessionId, sse: m.params.request.url });
    if (m.method === "Log.entryAdded") consoleLines.push("log " + m.params.entry.level + ": " + m.params.entry.text);
    if (m.method === "Runtime.exceptionThrown") consoleLines.push("exception: " + JSON.stringify(m.params.exceptionDetails.exception && m.params.exceptionDetails.exception.description));
  };
  if (MODE === "replay") return replay(chrome);
  try {
    const A = await openTab("A"), B = await openTab("B");
    await until("A mounted", A, (s) => s && s.mounted, 10000);
    await until("B mounted", B, (s) => s && s.mounted, 10000);
    for (const tab of [A, B]) {
      await waitUntil(tab.name + "'s WebSocket", () => transports.some((t) => t.tab === tab.sessionId && t.ws), 5000);
      const mine = transports.filter((t) => t.tab === tab.sessionId);
      check(tab.name + " listens over a same-origin WebSocket, not EventSource",
        mine.some((t) => t.ws && t.ws.startsWith("ws://127.0.0.1:" + PORT + "/_cascabel/events?")) && !mine.some((t) => t.sse), mine);
    }
    const s0 = await state(A);
    check("A starts with laps 0 and an empty list", s0.laps === "0" && s0.list.length === 0, s0);
    await sleep(300); // not needed for correctness (the cursor makes B replay what it missed), only to test the live path
    check("click Lap in A", await evaluate(A, CLICK_LAP) === true);
    await until("A's count is 1 (procedure reply)", A, (s) => s.laps === "1");
    await until("A's list has 1 lap (its own event -> reload)", A, (s) => s.list.length === 1);
    await until("B's count reaches 1 with no input in B (event)", B, (s) => s.laps === "1");
    const b1 = await until("B's list reaches 1 lap (reload of the fragment)", B, (s) => s.list.length === 1);
    const a1 = await state(A);
    check("A and B show the same list", JSON.stringify(a1.list) === JSON.stringify(b1.list), [a1.list, b1.list]);

    // Kill and restart: the old cursor names another epoch, so both tabs resync (reload the list).
    await stopServer();
    log("server stopped");
    await sleep(500);
    await startServer();
    await until("after restart A resyncs: its list matches the new (empty) server", A, (s) => s.list.length === 0, 15000);
    await until("after restart B resyncs too", B, (s) => s.list.length === 0, 15000);
    check("click Lap in B", await evaluate(B, CLICK_LAP) === true);
    await until("B's count is 1 again", B, (s) => s.laps === "1");
    await until("A's list follows B's lap after the restart", A, (s) => s.list.length === 1);
    const a2 = await state(A), b2 = await state(B);
    check("A and B agree after the restart", JSON.stringify(a2.list) === JSON.stringify(b2.list) && a2.laps === b2.laps, [a2, b2]);

    // A signature change while A is open: A's next call is stale and the page reloads once.
    await evaluate(A, "window.__marker = 1");
    if (MODE === "fake") await fetch(BASE + "/_test/bump", { method: "POST" });
    else { await stopServer(); await startServer({ STOPWATCH_LAP_MAX_MS: "31535999999" }); }
    check("click Lap in A after the signature changed", await evaluate(A, CLICK_LAP) === true);
    const r = await until("A reloaded (stale)", A, (s) => s && !s.marker && s.mounted, 15000);
    check("the stale guard recorded the reload", r && r.stale !== null, r);
    if (MODE === "fake") {
      // The fixture island still carries the old hash: a second stale within 10 s must not reload again.
      await evaluate(A, "window.__marker = 1");
      const before = (await state(A)).laps;
      await evaluate(A, CLICK_LAP);
      await sleep(1500);
      const s = await state(A);
      check("second stale within 10 s: no second reload (no loop)", s.marker === true && s.laps === before, s);
    } else {
      await evaluate(A, CLICK_LAP);
      await until("after the reload A runs the new island: Lap works", A, (s) => s.laps === "1");
    }
  } catch (e) {
    check("driver error", false, String(e && e.stack || e));
  }
  check("no Content-Security-Policy violation in the console", !consoleLines.some((l) => /Content Security Policy/i.test(l)),
    consoleLines.filter((l) => /Content Security Policy/i.test(l)));
  if (MODE !== "replay") {
    // connect-src allows this origin only: a WebSocket to another origin (localhost is not
    // 127.0.0.1) is refused by the browser.
    try {
      const tabs = await cdp("Target.getTargets");
      const page = tabs.targetInfos.find((t) => t.type === "page" && t.url.startsWith(BASE));
      const { sessionId } = await cdp("Target.attachToTarget", { targetId: page.targetId, flatten: true });
      await cdp("Log.enable", {}, sessionId);
      const probe = await cdp("Runtime.evaluate", { expression: `new Promise((r) => { try { const w = new WebSocket("ws://localhost:${PORT}/_cascabel/events?ch=x"); w.onopen = () => r("opened"); w.onerror = () => r("error"); } catch (e) { r("threw " + e.name); } })`, awaitPromise: true, returnByValue: true }, sessionId);
      await sleep(300);
      const v = consoleLines.filter((l) => /Content Security Policy/i.test(l) && /localhost/.test(l));
      check("CSP refuses a WebSocket to another origin", probe.result.value !== "opened" && v.length > 0, [probe.result.value, v]);
    } catch (e) { check("CSP probe", false, String(e)); }
  }
  fs.writeFileSync(path.join(OUT, "two_tabs.console.log"), consoleLines.join("\n") + "\n");
  try { ws.close(); } catch (_) { /* gone */ }
  chrome.kill("SIGTERM");
  await stopServer();
  finish();
})();
// MODE=replay (test/browser.sh): one tab on the page served with CASCABEL_TEST_REPLAY=1;
// examples/stopwatch/src/replay.js clicks through the islands and writes PASS/FAIL lines
// and DONE into #replay-result. Real time: the page holds a live event stream, which
// stalls Chromium's virtual time.
async function replay(chrome) {
  let text = "";
  try {
    const T = await openTab("R");
    await waitUntil("DONE in #replay-result", async () => {
      const v = await evaluate(T, "(document.getElementById('replay-result') || {}).textContent || ''");
      text = typeof v === "string" ? v : "";
      return /DONE/.test(text);
    }, 30000);
  } catch (e) { text += "\nFAIL driver error " + String(e); }
  const lines = text.split("\n").filter((l) => l);
  lines.forEach((l) => log(l));
  const pass = lines.filter((l) => l.startsWith("PASS")).length;
  check("replay finished (DONE)", lines.includes("DONE"));
  check("no FAIL line", !lines.some((l) => l.startsWith("FAIL")));
  check("all 15 replay checks reported PASS", pass === 15, pass);
  log("replay: " + pass + " PASS lines");
  fs.writeFileSync(path.join(OUT, "two_tabs.console.log"), consoleLines.join("\n") + "\n");
  try { ws.close(); } catch (_) { /* gone */ }
  chrome.kill("SIGTERM");
  await stopServer();
  finish();
}
function finish() {
  log("two tabs (" + MODE + "): " + passes + " passed, " + failures + " failed");
  log(failures === 0 ? "two tabs: all passed" : "two tabs: FAILED");
  process.exit(failures === 0 ? 0 : 1);
}
