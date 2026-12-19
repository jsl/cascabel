"use strict";
// Two-tab headless Chromium test + SQLite persistence-across-restart check for examples/todo.
// Driven over CDP from Node 24 (global WebSocket and fetch; no npm packages).
const { spawn } = require("child_process");
const fs = require("fs");
const path = require("path");

const PORT = Number(process.env.PORT || 4791);
const PORT_SQLITE = Number(process.env.PORT_SQLITE || 4792);
const OUT = process.env.OUT;
const BIN = process.env.BIN;
const BIN_SQLITE = process.env.BIN_SQLITE;
const CHROME = process.env.CHROME;
const BASE = "http://127.0.0.1:" + PORT;
const BASE_SQL = "http://127.0.0.1:" + PORT_SQLITE;

let failures = 0, passes = 0;
const log = (s) => console.log(s);
function check(what, ok, detail) {
  if (ok) { passes++; log("PASS " + what); }
  else { failures++; log("FAIL " + what + (detail !== undefined ? ": " + JSON.stringify(detail) : "")); }
}
const sleep = (ms) => new Promise((r) => setTimeout(r, ms));
async function waitUntil(what, f, ms) {
  const end = Date.now() + (ms || 10000);
  while (Date.now() < end) { if (await f()) return true; await sleep(100); }
  log("  (timed out waiting for " + what + ")");
  return false;
}

function startServer(bin, port, envExtra, logName) {
  const env = Object.assign({}, process.env, { HOST: "127.0.0.1", PORT: String(port) }, envExtra || {});
  const logFile = fs.openSync(path.join(OUT, logName), "w");
  const child = spawn(bin, [], { env, stdio: ["ignore", logFile, logFile] });
  const url = "http://127.0.0.1:" + port + "/";
  return {
    child,
    ready: waitUntil("server on " + port, async () => { try { return (await fetch(url)).status === 200; } catch (_) { return false; } }, 10000),
    stop: () => new Promise((r) => { if (!child || child.exitCode !== null) return r(); child.once("exit", r); child.kill("SIGTERM"); }),
  };
}

let ws, nextId = 1;
const pending = new Map();
const consoleLines = [];
const transports = [];
const requests = [];

function cdp(method, params, sessionId) {
  const id = nextId++;
  ws.send(JSON.stringify({ id, method, params: params || {}, sessionId }));
  return new Promise((resolve, reject) => pending.set(id, { resolve, reject, method }));
}
async function openTab(name, url) {
  const { targetId } = await cdp("Target.createTarget", { url: "about:blank" });
  const { sessionId } = await cdp("Target.attachToTarget", { targetId, flatten: true });
  await cdp("Runtime.enable", {}, sessionId);
  await cdp("Page.enable", {}, sessionId);
  await cdp("Network.enable", {}, sessionId);
  await cdp("Log.enable", {}, sessionId);
  await cdp("Page.navigate", { url }, sessionId);
  return { name, sessionId, targetId };
}
async function evaluate(tab, expression) {
  const r = await cdp("Runtime.evaluate", { expression, returnByValue: true, awaitPromise: true }, tab.sessionId);
  if (r.exceptionDetails) return { error: r.exceptionDetails.text + " " + (r.exceptionDetails.exception && r.exceptionDetails.exception.description) };
  return r.result.value;
}

const STATE = `(() => {
  const ws = Array.from(document.querySelectorAll(".cascabel-wasm"));
  const err = document.querySelector('.cascabel-form .field .error');
  const saved = document.querySelector(".cascabel-form .saved");
  const btn = document.querySelector(".cascabel-form button");
  const mounted = ws.length >= 2 && ws.every((w) => !!w.__cw && !w.__cw.dead);
  const scripts = Array.from(document.querySelectorAll("script")).map((s) => s.getAttribute("src"));
  const items = Array.from(document.querySelectorAll("#todos li.todo")).map((li) => ({
    title: (li.querySelector(".title") || {}).textContent || "",
    done: li.classList.contains("done"),
    toggleLabel: (li.querySelector("button.toggle") || {}).textContent || "",
  }));
  return {
    mounted, islands: ws.length, scripts,
    js_islands: document.querySelectorAll(".cascabel-island").length,
    title_err: err ? err.textContent : null,
    saved: saved ? !saved.hidden : null,
    busy: btn ? btn.disabled : null,
    title: (document.querySelector('.cascabel-form input[name="title"]') || {}).value,
    items,
  };
})()`;

const typeTitle = (value) => `(() => { const i = document.querySelector('.cascabel-form input[name="title"]');
  i.value = ${JSON.stringify(value)}; i.dispatchEvent(new Event("input", { bubbles: true })); return true; })()`;
const SUBMIT = `(() => { document.querySelector(".cascabel-form button").click(); return true; })()`;
const clickItemBtn = (title, cls) => `(() => {
  const li = Array.from(document.querySelectorAll("#todos li.todo")).find((li) => li.querySelector(".title").textContent === ${JSON.stringify(title)});
  if (!li) return false;
  const b = li.querySelector("button." + ${JSON.stringify(cls)});
  if (!b) return false; b.click(); return true;
})()`;
const state = (tab) => evaluate(tab, STATE);

async function until(what, tab, pred, ms) {
  let s;
  const ok = await waitUntil(what, async () => { s = await state(tab); return pred(s); }, ms);
  check(what, ok, s);
  return s;
}
async function serverCount(base) {
  const h = await (await fetch(base + "/todos", { headers: { "X-Cascabel-Fragment": "1" } })).text();
  return (h.match(/<li class="todo/g) || []).length;
}

(async function main() {
  fs.mkdirSync(OUT, { recursive: true });
  const profile = path.join(OUT, "todo-tabs-profile");
  fs.rmSync(profile, { recursive: true, force: true });
  const chrome = spawn(CHROME, ["--headless", "--no-sandbox", "--disable-gpu", "--remote-debugging-port=0",
    "--user-data-dir=" + profile, "about:blank"], { stdio: ["ignore", "ignore", fs.openSync(path.join(OUT, "todo_tabs.chrome.log"), "w")] });
  const portFile = path.join(profile, "DevToolsActivePort");
  if (!(await waitUntil("DevToolsActivePort", () => fs.existsSync(portFile) && fs.readFileSync(portFile, "utf8").split("\n").length >= 2, 15000))) {
    check("chrome starts", false); chrome.kill("SIGTERM"); return finish();
  }
  const [dport, dpath] = fs.readFileSync(portFile, "utf8").split("\n");
  ws = new WebSocket("ws://127.0.0.1:" + dport + dpath);
  await new Promise((r, j) => { ws.onopen = r; ws.onerror = j; });
  ws.onmessage = (ev) => {
    const m = JSON.parse(ev.data);
    if (m.id && pending.has(m.id)) { const p = pending.get(m.id); pending.delete(m.id); m.error ? p.reject(new Error(p.method + ": " + m.error.message)) : p.resolve(m.result); }
    if (m.method === "Runtime.consoleAPICalled") consoleLines.push(m.params.type + ": " + m.params.args.map((a) => a.value !== undefined ? a.value : a.description).join(" "));
    if (m.method === "Network.webSocketCreated") transports.push({ tab: m.sessionId, ws: m.params.url });
    if (m.method === "Network.requestWillBeSent") requests.push({ tab: m.sessionId, type: m.params.type, url: m.params.request.url });
    if (m.method === "Network.requestWillBeSent" && m.params.type === "EventSource") transports.push({ tab: m.sessionId, sse: m.params.request.url });
    if (m.method === "Log.entryAdded") consoleLines.push("log " + m.params.entry.level + ": " + m.params.entry.text);
    if (m.method === "Runtime.exceptionThrown") consoleLines.push("exception: " + JSON.stringify(m.params.exceptionDetails.exception && m.params.exceptionDetails.exception.description));
  };

  let srv = null, srvSql = null;
  try {
    // --- Part 1: Two-tab live test on in-memory todo ---
    srv = startServer(BIN, PORT, {}, "todo_tabs.server.log");
    if (!(await srv.ready)) { check("todo server starts", false); return finish(); }

    const A = await openTab("A", BASE + "/");
    const B = await openTab("B", BASE + "/");
    await until("A mounted (todo_form + todo_list)", A, (s) => s && s.mounted, 10000);
    await until("B mounted", B, (s) => s && s.mounted, 10000);

    const as0 = await state(A);
    const reqsA = () => requests.filter((r) => r.tab === A.sessionId).map((r) => r.url);
    check("only /_cascabel/shim.js script loaded (zero JS islands)",
      as0.js_islands === 0 && JSON.stringify(as0.scripts) === JSON.stringify(["/_cascabel/shim.js"]), as0.scripts);
    check("fetched todo_form + todo_list .wasm, never runtime.js or /_cascabel/islands/",
      reqsA().some((u) => u.includes("/_cascabel/wasm/todo_form.") && u.endsWith(".wasm"))
      && reqsA().some((u) => u.includes("/_cascabel/wasm/todo_list.") && u.endsWith(".wasm"))
      && !reqsA().some((u) => u.includes("runtime.js") || u.includes("/_cascabel/islands/")), reqsA());

    for (const tab of [A, B]) {
      await waitUntil(tab.name + " WebSocket", () => transports.some((t) => t.tab === tab.sessionId && t.ws), 5000);
      const mine = transports.filter((t) => t.tab === tab.sessionId);
      check(tab.name + " listens over same-origin WebSocket with fmt=hex (not EventSource)",
        mine.some((t) => t.ws && t.ws.startsWith("ws://127.0.0.1:" + PORT + "/_cascabel/events?") && t.ws.includes("fmt=hex"))
        && !mine.some((t) => t.sse), mine);
    }

    // Empty-title validation in Wasm (nothing sent).
    check("submit empty title in A", await evaluate(A, SUBMIT) === true);
    await until("A shows Wasm validation message", A, (s) => s.title_err === "This text is too short.");
    await sleep(250);
    check("nothing sent on empty title (0 todos on server)", (await serverCount(BASE)) === 0);

    // Add in Tab A -> updates Tab A and Tab B live.
    await evaluate(A, typeTitle("Buy milk"));
    check("submit valid todo in A", await evaluate(A, SUBMIT) === true);
    await until("A shows Saved and clears input", A, (s) => s.saved === true && s.title === "" && s.busy === false);
    await until("A shows Buy milk", A, (s) => s.items.length === 1 && s.items[0].title === "Buy milk" && !s.items[0].done && s.items[0].toggleLabel === "Done");
    await until("B updates live with Buy milk (no input in B)", B, (s) => s.items.length === 1 && s.items[0].title === "Buy milk" && s.mounted);
    check("fetched todo_item .wasm module", reqsA().some((u) => u.includes("/_cascabel/wasm/todo_item.") && u.endsWith(".wasm")));

    // Toggle in Tab A -> updates Tab B live.
    check("toggle Buy milk in A", await evaluate(A, clickItemBtn("Buy milk", "toggle")) === true);
    await until("B shows Buy milk done (Undo button)", B, (s) => s.items.length === 1 && s.items[0].done === true && s.items[0].toggleLabel === "Undo");
    await until("A shows Buy milk done", A, (s) => s.items.length === 1 && s.items[0].done === true);

    // Add second todo, then delete first in Tab A -> updates Tab B live.
    await evaluate(A, typeTitle("Write tests"));
    check("submit second todo in A", await evaluate(A, SUBMIT) === true);
    await until("B shows 2 todos", B, (s) => s.items.length === 2);
    check("delete Buy milk in A", await evaluate(A, clickItemBtn("Buy milk", "delete")) === true);
    await until("B drops to 1 todo (Write tests)", B, (s) => s.items.length === 1 && s.items[0].title === "Write tests");
    await until("A drops to 1 todo (Write tests)", A, (s) => s.items.length === 1 && s.items[0].title === "Write tests");
    check("server has 1 todo", (await serverCount(BASE)) === 1);

    await cdp("Target.closeTarget", { targetId: A.targetId });
    await cdp("Target.closeTarget", { targetId: B.targetId });
    await srv.stop();
    srv = null;

    // --- Part 2: SQLite persistence across restart on PORT_SQLITE ---
    const dbPath = path.join(OUT, "smoke.sqlite3");
    for (const suf of ["", "-wal", "-shm"]) fs.rmSync(dbPath + suf, { force: true });

    srvSql = startServer(BIN_SQLITE, PORT_SQLITE, { TODO_DB: dbPath }, "todo_sqlite.1.server.log");
    if (!(await srvSql.ready)) { check("todo_sqlite server starts (run 1)", false); return finish(); }
    const S1 = await openTab("S1", BASE_SQL + "/");
    await until("S1 mounted", S1, (s) => s && s.mounted, 10000);
    await evaluate(S1, typeTitle("Persist me"));
    check("sqlite: add Persist me", await evaluate(S1, SUBMIT) === true);
    await until("sqlite: Persist me rendered", S1, (s) => s.items.length === 1 && s.items[0].title === "Persist me");
    check("sqlite: toggle Persist me done", await evaluate(S1, clickItemBtn("Persist me", "toggle")) === true);
    await until("sqlite: Persist me marked done", S1, (s) => s.items.length === 1 && s.items[0].done === true);
    await cdp("Target.closeTarget", { targetId: S1.targetId });
    await srvSql.stop();
    srvSql = null;

    srvSql = startServer(BIN_SQLITE, PORT_SQLITE, { TODO_DB: dbPath }, "todo_sqlite.2.server.log");
    if (!(await srvSql.ready)) { check("todo_sqlite server restarts (run 2)", false); return finish(); }
    const S2 = await openTab("S2", BASE_SQL + "/");
    await until("sqlite after restart: Persist me is still present and done", S2,
      (s) => s && s.mounted && s.items.length === 1 && s.items[0].title === "Persist me" && s.items[0].done === true && s.items[0].toggleLabel === "Undo", 10000);
    await cdp("Target.closeTarget", { targetId: S2.targetId });
    await srvSql.stop();
    srvSql = null;
  } catch (e) {
    check("driver error", false, String(e && e.stack || e));
  } finally {
    if (srv) await srv.stop();
    if (srvSql) await srvSql.stop();
  }

  check("no Content-Security-Policy violation or console/page error",
    !consoleLines.some((l) => /^(error|exception):|Content Security Policy/i.test(l)),
    consoleLines.filter((l) => /^(error|exception):|Content Security Policy/i.test(l)));
  fs.writeFileSync(path.join(OUT, "todo_tabs.console.log"), consoleLines.join("\n") + "\n");
  try { ws.close(); } catch (_) {}
  chrome.kill("SIGTERM");
  finish();
})();

function finish() {
  log("todo tabs: " + passes + " passed, " + failures + " failed");
  log(failures === 0 ? "todo tabs: all passed" : "todo tabs: FAILED");
  process.exit(failures === 0 ? 0 : 1);
}
