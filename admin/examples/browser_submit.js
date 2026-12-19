"use strict";
// The back office's generated forms, submitted by a real browser: headless Chromium driven
// over the DevTools protocol from Node 24 (global WebSocket; no packages). Run by
// admin/examples/live.sh with BASE (the running backoffice), OUT, CHROME and LIVE_PASSWORD
// (alice's password; never printed). The browser signs in through the login form, then:
// creates a task through /admin/task/new with `done` ticked and `billable` left as rendered
// (checked), edits it to untick `billable`, and saves the edit form unchanged. Each step is a
// click on the page's own Save button, so the body is whatever Chromium encodes from the
// HTML the library rendered. Last line: "browser: N checks, M failed".
const { spawn } = require("child_process");
const fs = require("fs");
const path = require("path");

const BASE = process.env.BASE;
const OUT = process.env.OUT;
let failures = 0, passes = 0;
function check(what, ok, detail) {
  if (ok) { passes++; console.log("ok   " + what); } else { failures++; console.log("FAIL " + what + (detail !== undefined ? ": " + JSON.stringify(detail) : "")); }
}
const sleep = (ms) => new Promise((r) => setTimeout(r, ms));

let ws, nextId = 1, sessionId;
const pending = new Map();
function cdp(method, params, sid) {
  const id = nextId++;
  ws.send(JSON.stringify({ id, method, params: params || {}, sessionId: sid }));
  return new Promise((resolve, reject) => pending.set(id, { resolve, reject, method }));
}
async function evaluate(expression) {
  const r = await cdp("Runtime.evaluate", { expression, returnByValue: true, awaitPromise: true }, sessionId);
  return r.result ? r.result.value : undefined;
}
// Waits until the page is loaded and its path matches `re`; the path, or null.
async function loaded(re, ms) {
  const end = Date.now() + (ms || 10000);
  while (Date.now() < end) {
    const s = await evaluate("document.readyState === 'complete' ? location.pathname : ''").catch(() => "");
    if (s && re.test(s)) return s;
    await sleep(100);
  }
  return null;
}
async function go(p) {
  await cdp("Page.navigate", { url: BASE + p }, sessionId);
  return loaded(new RegExp("^" + p.replace(/[/]/g, "\\/") + "$"));
}
// The detail page's value of field `name` (its <dt>/<dd> pair).
const FIELD = (name) => `(() => { const dts = [...document.querySelectorAll("dt")]; const dt = dts.find((d) => d.textContent === ${JSON.stringify(name)}); return dt ? dt.nextElementSibling.textContent : null; })()`;
const STATUS = "document.querySelector('main') ? document.querySelector('main').textContent.slice(0, 300) : document.body.textContent.slice(0, 300)";

(async function main() {
  const profile = path.join(OUT, "browser-profile");
  fs.rmSync(profile, { recursive: true, force: true });
  const chrome = spawn(process.env.CHROME, ["--headless", "--no-sandbox", "--disable-gpu", "--remote-debugging-port=0",
    "--user-data-dir=" + profile, "about:blank"], { stdio: ["ignore", "ignore", fs.openSync(path.join(OUT, "browser.chrome.log"), "w")] });
  const portFile = path.join(profile, "DevToolsActivePort");
  const end = Date.now() + 15000;
  while (!(fs.existsSync(portFile) && fs.readFileSync(portFile, "utf8").split("\n").length >= 2) && Date.now() < end) await sleep(100);
  if (!fs.existsSync(portFile)) { check("chrome starts with a DevTools port", false); chrome.kill(); return finish(); }
  const [dport, dpath] = fs.readFileSync(portFile, "utf8").split("\n");
  ws = new WebSocket("ws://127.0.0.1:" + dport + dpath);
  await new Promise((r, j) => { ws.onopen = r; ws.onerror = j; });
  ws.onmessage = (ev) => {
    const m = JSON.parse(ev.data);
    if (m.id && pending.has(m.id)) { const p = pending.get(m.id); pending.delete(m.id); m.error ? p.reject(new Error(p.method + ": " + m.error.message)) : p.resolve(m.result); }
  };
  try {
    const { targetId } = await cdp("Target.createTarget", { url: "about:blank" });
    ({ sessionId } = await cdp("Target.attachToTarget", { targetId, flatten: true }));
    await cdp("Runtime.enable", {}, sessionId);
    await cdp("Page.enable", {}, sessionId);
    // Sign in through the login form.
    check("the login page loads", (await go("/login")) !== null);
    await evaluate(`(() => { document.querySelector("input[name=user]").value = "alice"; document.querySelector("input[name=password]").value = ${JSON.stringify(process.env.LIVE_PASSWORD || "")}; document.querySelector("form button[type=submit]").click(); return true; })()`);
    check("alice signs in through the form (home page)", (await loaded(/^\/$/)) !== null);
    // Create: tick done; billable is rendered checked and left so.
    check("the task create form loads", (await go("/admin/task/new")) !== null);
    const rendered = await evaluate(`(() => { const b = document.querySelector("input[name=billable]"); const f = document.querySelector("form[method=post]"); const t = f && f.querySelector("input[name=_csrf]"); const m = document.querySelector("meta[name=cascabel-csrf]"); return { billable: b && b.checked, inputs: document.querySelectorAll("form[method=post] [name=done]").length, csrf: !!t && t.type === "hidden" && /^[0-9a-f]{64}$/.test(t.value) && f.firstElementChild === t, meta: !!m && !!t && m.content === t.value }; })()`);
    check("create form: billable starts checked, one control named done", rendered && rendered.billable === true && rendered.inputs === 1, rendered);
    check("create form: the router put the session's CSRF token in as the first, hidden field (and the meta)", rendered && rendered.csrf === true && rendered.meta === true, rendered);
    await evaluate(`(() => { document.querySelector("input[name=title]").value = "Chromium task"; document.querySelector("input[name=done]").checked = true; document.querySelector("form[method=post] button[type=submit]").click(); return true; })()`);
    const detail = await loaded(/^\/admin\/task\/\d+$/);
    check("Chromium submits the create form with two boxes checked: saved (the row's page)", detail !== null, await evaluate(STATUS));
    if (detail) {
      check("the row: done true, billable true", (await evaluate(FIELD("done"))) === "true" && (await evaluate(FIELD("billable"))) === "true", [await evaluate(FIELD("done")), await evaluate(FIELD("billable"))]);
      // Edit: untick billable.
      check("the edit form loads", (await go(detail + "/edit")) !== null);
      await evaluate(`(() => { document.querySelector("input[name=billable]").checked = false; document.querySelector("form[method=post] button[type=submit]").click(); return true; })()`);
      check("Chromium submits the edit form with a box unticked: saved", (await loaded(new RegExp("^" + detail + "$"))) !== null, await evaluate(STATUS));
      check("the row: billable false, done still true", (await evaluate(FIELD("billable"))) === "false" && (await evaluate(FIELD("done"))) === "true", [await evaluate(FIELD("billable")), await evaluate(FIELD("done"))]);
      // A form whose token was tampered with is refused (403), and nothing changes.
      await go(detail + "/edit");
      await evaluate(`(() => { document.querySelector("input[name=_csrf]").value = "0".repeat(64); document.querySelector("input[name=billable]").checked = true; document.querySelector("form[method=post] button[type=submit]").click(); return true; })()`);
      await sleep(500);
      const refused = await evaluate("document.title + ' ' + document.body.textContent.slice(0, 200)");
      check("Chromium submits a form with a wrong CSRF token: refused (Forbidden page)", /Forbidden|not allowed|403/i.test(refused || ""), refused);
      await go(detail);
      check("the refused edit changed nothing (billable still false)", (await evaluate(FIELD("billable"))) === "false", await evaluate(FIELD("billable")));
      // Save the edit form as rendered.
      await go(detail + "/edit");
      await evaluate(`(() => { document.querySelector("form[method=post] button[type=submit]").click(); return true; })()`);
      check("Chromium saves the edit form unchanged: saved", (await loaded(new RegExp("^" + detail + "$"))) !== null, await evaluate(STATUS));
    }
  } catch (e) {
    check("no DevTools error", false, String(e));
  }
  try { ws.close(); } catch (_) {}
  chrome.kill();
  await new Promise((r) => (chrome.exitCode !== null ? r() : chrome.once("exit", r)));
  finish();
})();

function finish() {
  console.log("browser: " + (passes + failures) + " checks, " + failures + " failed");
  process.exit(failures === 0 ? 0 : 1);
}
