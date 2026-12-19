"use strict";
// Browser replay for examples/topics/test/browser.sh (served only with CASCABEL_TEST_REPLAY=1).
// It drives the island's form controls with real DOM events (client/DESIGN.md §12) and writes
// PASS/FAIL lines, then DONE PATH, into #replay-result, which the test reads from Chromium's
// --dump-dom output. On `/` (JavaScript backend) it also checks the model-dependent reload:
// each pick GETs /topics/{topic}/live for the picked topic, a topic that is no path segment
// fetches nothing, and a 404 dispatches the reload's fail. On `/wasm` the same controls run
// through the WebAssembly module and the shim.
(function () {
  const lines = [], errors = [], fetched = [];
  const origError = console.error;
  console.error = function (...a) { errors.push(a.map(String).join(" ")); origError.apply(console, a); };
  const origFetch = window.fetch;
  window.fetch = function (url, opts) { fetched.push(String(url)); return origFetch.call(window, url, opts); };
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
  const q = (s) => document.querySelector(s);
  const sel = () => q("select#topic"), area = () => q("textarea#note");
  const status = () => q(".notes .status").textContent;
  const live = () => q("#live").innerHTML;
  const selectedValues = () => Array.from(sel().options).filter((o) => o.selected).map((o) => o.value);
  const input = (el) => el.dispatchEvent(new Event("input", { bubbles: true }));
  const click = (el) => el.dispatchEvent(new MouseEvent("click", { bubbles: true }));
  const button = (label) => Array.from(document.querySelectorAll(".notes button")).find((b) => b.textContent === label);
  function pick(value) { sel().value = value; input(sel()); }
  function type(text) { area().value = text; input(area()); }

  // Checks shared by both backends: labels, the select's options, the textarea's value.
  async function controls(mounted) {
    ok(await until(mounted, 10000), "island mounted");
    ok(q("label[for=topic]").control === sel() && q("label[for=note]").control === area(),
      "each label's control is its select or textarea (label.control)");
    ok(sel().value === "general" && sel().options.length === 5 && selectedValues().join() === "general",
      "select: 5 options, general selected (" + selectedValues().join() + ")");
    ok(sel().options[3].value === "caf\u00e9/?" && sel().options[3].text === "Caf\u00e9 <?>",
      "option value and label are text, not markup");
    ok(area().value === "first <note> & \"more\"", "textarea value is the model's note, as text");
    type("");
    await until(() => q(".notes .error") !== null, 2000);
    ok(q(".notes .error") !== null && q(".notes .error").textContent === "Write a note", "typing an empty note shows the error");
    type("hello <b>world</b>");
    await until(() => q(".notes .error") === null, 2000);
    ok(q(".notes .error") === null && area().value === "hello <b>world</b>", "typing a note hides the error, keeps the typed text");
    ok(area().textContent === "hello <b>world</b>", "the textarea's text child follows the model");
    click(button("Clear"));
    await until(() => area().value === "", 2000);
    ok(area().value === "" && area().textContent === "", "Clear (a model change) empties the typed-in textarea's value");
  }

  async function jsPage() {
    await controls(() => typeof Cascabel === "object" && sel() !== null && q(".cascabel-island") !== null && document.readyState === "complete");
    fetched.length = 0;
    pick("x y");
    await until(() => live() !== "", 4000);
    ok(selectedValues().join() === "x y", "pick: the picked option is the selected one");
    ok(live() === "<p class=\"topic\">Live: x y</p>" && status() === "loaded",
      "pick x y: the live region of /topics/x%20y/live (" + live() + ", " + status() + ")");
    ok(fetched.length === 1 && fetched[0] === "/topics/x%20y/live", "pick x y: exactly one GET, of the typed path (" + fetched.join() + ")");
    pick("gone");
    await until(() => status() === "no such topic", 4000);
    ok(status() === "no such topic" && live() === "<p class=\"topic\">Live: x y</p>", "pick gone: 404 dispatches the reload's fail, slot kept");
    ok(fetched.length === 2 && fetched[1] === "/topics/gone/live", "pick gone: GET /topics/gone/live (" + fetched.join() + ")");
    pick("general");
    await until(() => status() === "loaded", 4000);
    ok(live() === "<p class=\"topic\">Live: general</p>", "pick general: its live region");
    pick("caf\u00e9/?");
    await until(() => status() === "no such topic", 4000);
    await wait(300);
    ok(status() === "no such topic" && fetched.length === 3, "pick caf\u00e9/? (a slash): no path, no request, the fail message (" + fetched.join() + ")");
    pick("");
    await wait(300);
    ok(fetched.length === 3 && selectedValues().join() === "", "pick the empty option: no path, no request");
    pick("x y");
    await until(() => status() === "loaded", 4000);
    click(button("Show"));
    await until(() => fetched.length === 5, 4000);
    ok(fetched.length === 5 && fetched[4] === "/topics/x%20y/live", "Show: re-fetches the model's topic (" + fetched.join() + ")");
    // A pick with no path while a reload is in flight waits behind it in the slot's queue, so
    // the older request's ok cannot land after the newer pick's fail (latest pick wins).
    await wait(500); // Show's reload has settled: the slot is idle
    pick("general");
    pick("caf\u00e9/?");
    await until(() => status() === "no such topic", 4000);
    await wait(1500);
    ok(status() === "no such topic" && selectedValues().join() === "caf\u00e9/?" && fetched.length === 6 && fetched[5] === "/topics/general/live",
      "race: general in flight, then caf\u00e9/?: the fail is last (" + status() + ", " + fetched.join() + ")");
    ok(errors.length === 0, "no console error (" + errors.join(" | ") + ")");
  }

  async function wasmPage() {
    const first = q(".cascabel-wasm").lastElementChild;
    await controls(() => q(".cascabel-wasm").lastElementChild !== first && sel() !== null);
    pick("x y");
    await until(() => selectedValues().join() === "x y", 2000);
    ok(selectedValues().join() === "x y" && fetched.filter((u) => u.indexOf("/topics/") >= 0).length === 0,
      "pick x y: selected, and no request (topic_form has no reload)");
    pick("caf\u00e9/?");
    await until(() => selectedValues().join() === "caf\u00e9/?", 2000);
    ok(selectedValues().join() === "caf\u00e9/?", "pick caf\u00e9/?: selected");
    ok(errors.length === 0, "no console error (" + errors.join(" | ") + ")");
  }

  function start() {
    (location.pathname === "/wasm" ? wasmPage() : jsPage())
      .catch((e) => say("FAIL replay threw " + e))
      .then(() => say("DONE " + location.pathname));
  }
  if (document.readyState === "loading") document.addEventListener("DOMContentLoaded", () => setTimeout(start, 0));
  else setTimeout(start, 0);
})();
