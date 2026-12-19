"use strict";
// Two tabs of the Rattle-built board in headless Chromium, driven over the DevTools protocol
// from Node 24 (global WebSocket and fetch; no packages); real time with polling deadlines.
// The DevTools plumbing follows client/runtime/test/two_tabs.js. Run through
// forms/tests/board_tabs.sh, which sets BIN (the board), OUT, PORT, CHROME (and CHROME_LIBS).
// Checks (DESIGN-SERVER-CALLS.md §11, board): both tabs mount; an invalid submit in A shows the
// client's messages and sends nothing; a valid submit in A saves (A shows "Saved") and B's list
// shows the card with no input in B (cards event -> reload); a duplicate title comes back from
// the database as the server's message under the title input; a due day before the start day
// is refused by the compiled check (base line) without a request. Then the per-card islands:
// Move in A (card_actions -> card_move) shows in B's lanes; an edit in B (card_edit ->
// card_update) shows in A; a taken title in the edit form comes back under its title input;
// Delete in A (card_delete) empties B's list. Both tabs are alice's: the script signs in
// with fetch (POST /login) and hands the session cookie to Chromium (Network.setCookie)
// before either tab opens the board. SESSION_KEY and DEMO_PASSWORD come from the environment
// (board_tabs.sh makes fresh ones); BOARD_PASSWORD is the plain password DEMO_PASSWORD encodes.
const { spawn } = require("child_process");
const fs = require("fs");
const path = require("path");

const PORT = Number(process.env.PORT || 4732);
const OUT = process.env.OUT;
const BASE = "http://127.0.0.1:" + PORT;
const ARGS = (process.env.BOARD_ARGS || "").split(/\s+/).filter(Boolean);
const WASM = process.env.BOARD_WASM === "1" || ARGS.includes("--wasm");
let failures = 0, passes = 0;
const log = (s) => console.log(s);
function check(what, ok, detail) {
  if (ok) { passes++; log("PASS " + what); } else { failures++; log("FAIL " + what + (detail !== undefined ? ": " + JSON.stringify(detail) : "")); }
}
const sleep = (ms) => new Promise((r) => setTimeout(r, ms));
async function waitUntil(what, f, ms) {
  const end = Date.now() + (ms || 10000);
  while (Date.now() < end) { if (await f()) return true; await sleep(100); }
  log("  (timed out waiting for " + what + ")");
  return false;
}

let server = null;
function startServer() {
  const env = Object.assign({}, process.env, { HOST: "127.0.0.1", PORT: String(PORT) });
  delete env.BOARD_PASSWORD;
  const logFile = fs.openSync(path.join(OUT, "board_tabs.server.log"), "w");
  server = spawn(process.env.BIN, ARGS, { env, stdio: ["ignore", logFile, logFile] });
  log("server pid " + server.pid);
  return waitUntil("server up", async () => { try { return (await fetch(BASE + "/login")).status === 200; } catch (_) { return false; } }, 10000);
}
// Signs in as alice; the session cookie's name and value.
async function signIn() {
  const body = new URLSearchParams({ user: "alice", password: process.env.BOARD_PASSWORD || "" });
  const r = await fetch(BASE + "/login", { method: "POST", body, redirect: "manual" });
  const set = r.headers.get("set-cookie") || "";
  const m = /^([^=;]+)=([0-9a-f]+);/.exec(set);
  check("signed in as alice (303 and a session cookie)", r.status === 303 && m !== null, { status: r.status, flags: set.replace(/=[0-9a-f]+;/, "=…;") });
  return m ? { name: m[1], value: m[2] } : null;
}
let session = null;
const sessionCookie = () => (session ? session.name + "=" + session.value : "");
function stopServer() {
  return new Promise((r) => { if (!server || server.exitCode !== null) return r(); server.once("exit", r); server.kill("SIGTERM"); });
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
async function openTab(name) {
  const { targetId } = await cdp("Target.createTarget", { url: "about:blank" });
  const { sessionId } = await cdp("Target.attachToTarget", { targetId, flatten: true });
  await cdp("Runtime.enable", {}, sessionId);
  await cdp("Page.enable", {}, sessionId);
  await cdp("Network.enable", {}, sessionId);
  await cdp("Log.enable", {}, sessionId);
  if (session) {
    const r = await cdp("Network.setCookie", { name: session.name, value: session.value, url: BASE + "/", path: "/", httpOnly: true, secure: true, sameSite: "Lax" }, sessionId);
    if (!r.success) log("  (Network.setCookie refused the session cookie)");
  }
  await cdp("Page.navigate", { url: BASE + "/" }, sessionId);
  return { name, sessionId };
}
async function evaluate(tab, expression) {
  const r = await cdp("Runtime.evaluate", { expression, returnByValue: true, awaitPromise: true }, tab.sessionId);
  if (r.exceptionDetails) return { error: r.exceptionDetails.text + " " + (r.exceptionDetails.exception && r.exceptionDetails.exception.description) };
  return r.result.value;
}
const STATE = `(() => {
  const ws = Array.from(document.querySelectorAll(${WASM ? '".cascabel-wasm"' : '".cascabel-island"'}));
  const err = (name) => { const i = document.querySelector('.cascabel-form input[name="' + name + '"]');
    const d = i && i.closest(".field"); const e = d && d.querySelector(".error"); return e ? e.textContent : null; };
  const saved = document.querySelector(".cascabel-form .saved");
  const base = document.querySelector(".cascabel-form .error.base");
  const btn = document.querySelector(".cascabel-form button");
  const mounted = ws.length >= 2 && ws.every((w) => ${WASM ? "!!w.__cw && !w.__cw.dead" : "!!w.__cascabel"});
  const scripts = Array.from(document.querySelectorAll("script")).map((s) => s.getAttribute("src"));
  return { mounted, islands: ws.length, scripts,
    js_islands: document.querySelectorAll(".cascabel-island").length,
    cards: Array.from(document.querySelectorAll("#cards li.card strong")).map((s) => s.textContent),
    lanes: Array.from(document.querySelectorAll("#cards li.card")).map((li) => li.closest("section").querySelector("h2").textContent + ":" + li.querySelector("strong").textContent),

    title_err: err("title"), lane_err: err("lane"), priority_err: err("priority"),
    base: base ? base.textContent : null, saved: saved ? !saved.hidden : null, busy: btn ? btn.disabled : null,
    title: (document.querySelector('.cascabel-form input[name="title"]') || {}).value };
})()`;
// Typing: set the value and fire a bubbling input event, as a keystroke would.
const type = (name, value) => `(() => { const i = document.querySelector('.cascabel-form input[name="${name}"]');
  i.value = ${JSON.stringify(value)}; i.dispatchEvent(new Event("input", { bubbles: true })); return true; })()`;
const pick = (name, value) => `(() => { const i = document.querySelector('.cascabel-form input[name="${name}"][value="${value}"]'); i.click(); return true; })()`;
const SUBMIT = `(() => { document.querySelector(".cascabel-form button").click(); return true; })()`;
const state = (tab) => evaluate(tab, STATE);
// The k-th card's islands: a button of card_actions by its label; typing in / submitting its card_edit form.
const cardButton = (title, label) => `(() => { const li = Array.from(document.querySelectorAll("#cards li.card")).find((li) => li.querySelector("strong").textContent.startsWith(${JSON.stringify(title)}));
  if (!li) return false;
  const b = Array.from(li.querySelectorAll(".actions button")).find((b) => b.textContent === ${JSON.stringify(label)} && !b.hidden);
  if (!b) return false; b.click(); return true; })()`;
const editType = (k, name, value) => `(() => { const f = document.querySelectorAll("#cards li.card .cascabel-form")[${k}];
  const i = f.querySelector('input[name="${name}"]'); i.value = ${JSON.stringify(value)};
  i.dispatchEvent(new Event("input", { bubbles: true })); return true; })()`;
const editSubmit = (k) => `(() => { document.querySelectorAll("#cards li.card .cascabel-form")[${k}].querySelector("button").click(); return true; })()`;
async function until(what, tab, pred, ms) {
  let s;
  const ok = await waitUntil(what, async () => { s = await state(tab); return pred(s); }, ms);
  check(what, ok, s);
  return s;
}
async function serverCards() {
  const h = await (await fetch(BASE + "/cards", { headers: { "X-Cascabel-Fragment": "1", Cookie: sessionCookie() } })).text();
  return (h.match(/<li class="card">/g) || []).length;
}
async function fill(tab, fields) {
  for (const [k, v] of Object.entries(fields)) {
    if (k === "lane") await evaluate(tab, pick("lane", v)); else await evaluate(tab, type(k, v));
  }
}

(async function main() {
  fs.mkdirSync(OUT, { recursive: true });
  if (!(await startServer())) { check("server starts", false); return finish(); }
  session = await signIn();
  if (!session) { await stopServer(); return finish(); }
  const profile = path.join(OUT, "board-tabs-profile");
  fs.rmSync(profile, { recursive: true, force: true });
  const chrome = spawn(process.env.CHROME, ["--headless", "--no-sandbox", "--disable-gpu", "--remote-debugging-port=0",
    "--user-data-dir=" + profile, "about:blank"], { stdio: ["ignore", "ignore", fs.openSync(path.join(OUT, "board_tabs.chrome.log"), "w")] });
  log("chrome pid " + chrome.pid);
  const portFile = path.join(profile, "DevToolsActivePort");
  if (!(await waitUntil("DevToolsActivePort", () => fs.existsSync(portFile) && fs.readFileSync(portFile, "utf8").split("\n").length >= 2, 15000))) {
    check("chrome starts with a DevTools port", false); chrome.kill(); await stopServer(); return finish();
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
    if (m.method === "Network.requestWillBeSent") requests.push({ tab: m.sessionId, type: m.params.type, url: m.params.request.url });
    if (m.method === "Network.requestWillBeSent" && m.params.type === "EventSource") transports.push({ tab: m.sessionId, sse: m.params.request.url });
    if (m.method === "Log.entryAdded") consoleLines.push("log " + m.params.entry.level + ": " + m.params.entry.text);
    if (m.method === "Runtime.exceptionThrown") consoleLines.push("exception: " + JSON.stringify(m.params.exceptionDetails.exception && m.params.exceptionDetails.exception.description));
  };
  try {
    const A = await openTab("A"), B = await openTab("B");
    await until("A mounted (form and list islands)", A, (s) => s && s.mounted, 10000);
    await until("B mounted", B, (s) => s && s.mounted, 10000);
    if (WASM) {
      const as = await state(A);
      const reqsA = requests.filter((r) => r.tab === A.sessionId).map((r) => r.url);
      check("Wasm page loads ONLY /_cascabel/shim.js (no runtime.js, no JS islands, no inline script)",
        as.js_islands === 0 && JSON.stringify(as.scripts) === JSON.stringify(["/_cascabel/shim.js"]), as.scripts);
      check("Wasm page fetched .wasm modules and never fetched runtime.js or /_cascabel/islands/",
        reqsA.some((u) => u.includes("/_cascabel/wasm/card_form.") && u.endsWith(".wasm"))
        && reqsA.some((u) => u.includes("/_cascabel/wasm/card_list.") && u.endsWith(".wasm"))
        && !reqsA.some((u) => u.includes("runtime.js") || u.includes("/_cascabel/islands/")), reqsA);
    }
    for (const tab of [A, B]) {
      await waitUntil(tab.name + "'s WebSocket", () => transports.some((t) => t.tab === tab.sessionId && t.ws), 5000);
      const mine = transports.filter((t) => t.tab === tab.sessionId);
      check(tab.name + " listens over a same-origin WebSocket, not EventSource",
        mine.some((t) => t.ws && t.ws.startsWith("ws://127.0.0.1:" + PORT + "/_cascabel/events?")
          && (!WASM || t.ws.includes("fmt=hex"))) && !mine.some((t) => t.sse), mine);
    }
    await sleep(300);

    check("submit the empty form in A", await evaluate(A, SUBMIT) === true);
    await until("A shows the client's messages (title, lane, priority)", A,
      (s) => s.title_err === "This text is too short." && s.lane_err === "Choose one of the options." && s.priority_err === "This field is required.");
    await sleep(300);
    check("nothing was sent: the server has no card", (await serverCards()) === 0);

    await fill(A, { title: "Ship it", lane: "doing", priority: "2", start_day: "10", due_day: "12" });
    await until("A's messages clear only on the next submit (tried)", A, (s) => s.title_err === "" || s.title_err === "This text is too short.");
    check("submit a valid card in A", await evaluate(A, SUBMIT) === true);
    await until("A shows Saved and clears the form", A, (s) => s.saved === true && s.title === "" && s.busy === false);
    await until("A's own list reloads with the card", A, (s) => s.cards.length === 1 && s.cards[0].startsWith("Ship it (p2)"));
    await until("B's list shows the card with no input in B (cards event -> reload)", B, (s) => s.cards.length === 1 && s.cards[0].startsWith("Ship it"));

    await fill(B, { title: "Ship it", lane: "todo", priority: "3" });
    check("submit a duplicate title in B", await evaluate(B, SUBMIT) === true);
    await until("B shows the database's answer under the title (server message)", B, (s) => s.title_err === "This value is already taken." && s.busy === false);
    check("still one card on the server", (await serverCards()) === 1);

    await fill(B, { title: "Later", start_day: "20", due_day: "5" });
    check("submit due before start in B", await evaluate(B, SUBMIT) === true);
    await until("B shows the compiled check on the base line, no request", B, (s) => s.base === "These values do not fit together.");
    await sleep(300);
    check("still one card on the server after the refused check", (await serverCards()) === 1);
    await fill(B, { due_day: "" });
    check("submit with due day empty (unknown passes)", await evaluate(B, SUBMIT) === true);
    await until("B saved", B, (s) => s.saved === true && s.cards.length === 2);
    await until("A's list follows B (2 cards)", A, (s) => s.cards.length === 2 && s.mounted && s.islands === 6);

    // Per-card islands: typed procedures from compiled islands, pushed to the other tab.
    check("click Move to done on card Ship it in A", await evaluate(A, cardButton("Ship it", "Move to done")) === true);
    await until("B shows card Ship it in lane done (card_move -> cards event -> reload)", B,
      (s) => s.lanes.length === 2 && s.lanes.some((l) => l.startsWith("done:Ship it")));
    await until("A shows it too", A, (s) => s.lanes.some((l) => l.startsWith("done:Ship it")) && s.mounted);
    const bs = await state(B);
    const k = bs.lanes.findIndex((l) => l.startsWith("todo:Later"));
    check("B finds card Later in todo", k >= 0, bs.lanes);
    await evaluate(B, editType(k, "title", "Later, edited"));
    await evaluate(B, editType(k, "priority", "5"));
    check("submit the edit form of card Later in B", await evaluate(B, editSubmit(k)) === true);
    await until("A shows the edited card (card_update -> cards event -> reload)", A,
      (s) => s.cards.some((c) => c.startsWith("Later, edited (p5)")));
    const as = await state(A);
    const j = as.lanes.findIndex((l) => l.startsWith("todo:Later, edited"));
    await evaluate(A, editType(j, "title", "Ship it"));
    check("submit a taken title in A's edit form", await evaluate(A, editSubmit(j)) === true);
    const editTitleErr = `(() => { const f = document.querySelectorAll("#cards li.card .cascabel-form")[${j}];
      const d = f && f.querySelector('input[name="title"]').closest(".field"); const e = d && d.querySelector(".error"); return e ? e.textContent : null; })()`;
    let errText = null;
    await waitUntil("edit error", async () => (errText = await evaluate(A, editTitleErr)) === "This value is already taken.", 10000);
    check("A's edit form shows the database's not_unique message under its title", errText === "This value is already taken.", errText);
    check("the server still has the old title", (await (await fetch(BASE + "/cards", { headers: { Cookie: sessionCookie() } })).text()).includes("Later, edited (p5)"));
    check("click Delete on card Ship it in A", await evaluate(A, cardButton("Ship it", "Delete")) === true);
    await until("B's list drops to 1 card (card_delete -> cards event -> reload)", B, (s) => s.cards.length === 1);
    await until("A's list drops to 1 card", A, (s) => s.cards.length === 1);
    check("the server has 1 card", (await serverCards()) === 1);
  } catch (e) {
    check("driver error", false, String(e && e.stack || e));
  }
  check("no Content-Security-Policy violation or console/page error",
    !consoleLines.some((l) => /^(error|exception):|Content Security Policy/i.test(l)),
    consoleLines.filter((l) => /^(error|exception):|Content Security Policy/i.test(l)));
  fs.writeFileSync(path.join(OUT, "board_tabs.console.log"), consoleLines.join("\n") + "\n");
  try { ws.close(); } catch (_) { /* gone */ }
  chrome.kill("SIGTERM");
  await stopServer();
  finish();
})();
function finish() {
  log("board tabs: " + passes + " passed, " + failures + " failed");
  log(failures === 0 ? "board tabs: all passed" : "board tabs: FAILED");
  process.exit(failures === 0 ? 0 : 1);
}
