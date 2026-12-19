// Browser replay for client/shim/test/browser.sh (served only with CASCABEL_TEST_REPLAY=1,
// loaded before the shim so that its console hook sees every error the shim logs).
// On `/` it drives both Wasm islands with real clicks and timers and compares each island
// root's outerHTML with the server's render for the same model, parsed through a <template>
// so both sides use the browser's spelling (a boolean attribute becomes name=""). On `/plain`
// (the default CSP, no 'wasm-unsafe-eval') it checks that the page stays inert and that the
// shim logged one error per island. Results are lines in #replay-result: PASS, FAIL, DONE.
"use strict";
(function () {
  const errors = [], lines = [];
  const origError = console.error;
  console.error = function (...a) { errors.push(a.map(String).join(" ")); origError.apply(console, a); };
  const say = (l) => {
    lines.push(l);
    const r = document.getElementById("replay-result");
    if (r) r.textContent = "\n" + lines.join("\n") + "\n";
  };
  const ok = (cond, what) => say((cond ? "PASS " : "FAIL ") + what);
  const wait = (ms) => new Promise((r) => setTimeout(r, ms));
  async function until(cond, ms) {
    for (let t = 0; t < ms; t += 50) { if (cond()) return true; await wait(50); }
    return cond();
  }
  const wrappers = () => Array.from(document.querySelectorAll(".cascabel-wasm"));
  const first = wrappers().map((w) => w.lastElementChild);       // the server-rendered roots
  const root = (cls) => wrappers().map((w) => w.lastElementChild).find((r) => r.classList.contains(cls));
  async function expected(url) {
    const t = document.createElement("template");
    t.innerHTML = await (await fetch(url, { credentials: "same-origin" })).text();
    return t.content.firstElementChild.outerHTML;
  }
  const click = (el) => el.dispatchEvent(new MouseEvent("click", { bubbles: true }));

  async function wasmPage() {
    const mounted = await until(() => wrappers().every((w, i) => w.lastElementChild !== first[i]), 10000);
    ok(typeof CascabelWasm === "object" && Object.keys(CascabelWasm).join() === "mountAll,attach,send", "one global CascabelWasm with mountAll, attach, send");
    ok(mounted && wrappers().length === 2, "both islands mounted (ROOT replaced the server's roots)");
    ok(typeof eval === "function" && (() => { try { eval("1"); return false; } catch (e) { return e instanceof EvalError; } })(),
      "eval is still refused under 'wasm-unsafe-eval'");
    // counter
    let c = root("counter"), [minus, , plus, reset] = Array.from(c.children);
    ok(c.outerHTML === await expected("/test/expect/counter/0"), "counter at mount equals the server render");
    click(plus); click(plus); click(plus); click(minus);
    await until(() => root("counter").querySelector(".count").textContent === "2", 2000);
    ok(root("counter").outerHTML === await expected("/test/expect/counter/2"), "counter after + + + - equals render(count = 2): " + root("counter").outerHTML);
    click(reset);
    await until(() => root("counter").querySelector(".count").textContent === "0", 2000);
    ok(root("counter").outerHTML === await expected("/test/expect/counter/0"), "counter after reset equals render(count = 0)");
    // stopwatch
    const sw = () => root("stopwatch"), btn = (i) => sw().querySelectorAll("button")[i];
    const clock = () => sw().querySelector(".elapsed").textContent;
    ok(clock() === "00:00:00" && !btn(0).hidden && btn(1).hidden, "stopwatch at mount: 00:00:00, Start shown, Stop hidden");
    click(btn(0));
    await until(() => btn(0).hidden, 2000);
    ok(btn(0).hidden && !btn(1).hidden && btn(2).disabled, "Start: Start hidden, Stop shown, Reset disabled");
    const ticked = await until(() => clock() >= "00:00:03", 8000);
    ok(ticked, "the clock ticks through the module's TIMER (now " + clock() + ")");
    click(btn(1));
    const saved = await until(() => sw().querySelector("#entries").children.length === 1, 4000);
    const shown = clock(), li = sw().querySelector("#entries li");
    ok(saved && li && li.textContent === shown, "Stop: REFRESH posted the form and filled the slot (" + (li && li.textContent) + " = " + shown + ")");
    ok(!btn(0).hidden && btn(1).hidden && !btn(2).disabled, "Stop: Start shown, Stop hidden, Reset enabled");
    click(btn(2));
    await until(() => clock() === "00:00:00", 2000);
    ok(sw().outerHTML === await expected("/test/expect/stopwatch"), "stopwatch after reset equals the server render with the saved run in its slot");
    ok(errors.length === 0, "no console error (" + errors.join(" | ") + ")");
  }
  async function plainPage() {
    await until(() => errors.length >= 2, 20000);
    await wait(1000);
    ok(wrappers().length === 2 && wrappers().every((w, i) => w.lastElementChild === first[i]), "no island mounted under script-src 'self'");
    const plus = root("counter").children[2];
    click(plus); await wait(300);
    ok(root("counter").querySelector(".count").textContent === "0", "the page stays inert: + does nothing");
    ok(errors.length === 2 && errors.every((e) => /cannot load \/_cascabel\/wasm\//.test(e)), "one logged error per island (" + errors.length + "): " + errors.join(" | "));
  }
  (location.pathname === "/plain" ? plainPage() : wasmPage())
    .catch((e) => say("FAIL replay threw " + e))
    .then(() => say("DONE " + location.pathname));
})();
