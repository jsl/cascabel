// Run inside Chromium using a real module, the production shim and server evaluator trace.
(async () => {
  const check = (ok, message) => { if (!ok) throw Error(message); };
  const wrap = document.querySelector("section");
  const requests = [];
  window.fetch = (url, init) => new Promise(resolve => requests.push({init, resolve}));
  const bytes = Uint8Array.from(atob(moduleBytes), c => c.charCodeAt(0));
  const instance = await WebAssembly.instantiate(bytes, {});
  const {steps} = trace;
  const blob = Uint8Array.from(steps[0].in.match(/../g), x => parseInt(x, 16));
  const island = CascabelWasm.attach(instance.instance, wrap, blob);
  function state(i) {
    const want = document.createElement("template");
    want.innerHTML = steps[i].html;
    check(!island.dead && wrap.lastElementChild.outerHTML === want.innerHTML, "render " + i);
    for (const row of document.querySelectorAll("#editor > div")) {
      const click = row.querySelector("button").__cw0;
      check(click[0] === island && click[1] === 2, "wrong handler " + row.title);
    }
  }
  function reply(i, text) {
    requests[i].resolve(new Response(text, {headers: {"Content-Type": "text/html"}}));
    return new Promise(resolve => setTimeout(resolve, 10));
  }
  function command(i, expected) {
    const effect = steps[i].effects[0];
    check(effect[0] === "refresh" && effect[1] === "editor" && effect[2] === "preview", "effect");
    const req = requests.at(-1).init;
    check(req.method === "POST" && new URLSearchParams(req.body).getAll("record").join() === expected,
          "wrong submitted records " + i + ": " + req.body);
  }
  state(0);
  const edit = document.querySelector('[title="B"] input');
  edit.focus();
  edit.value = "B draft";
  check(document.activeElement === edit, "failed to focus");
  edit.parentNode.querySelector("button").click();
  command(1, variant === "identity.rebuild" ? "A,B,C" : "A,B draft,C");
  CascabelWasm.send(island, 0, 0, null);
  state(2);
  check(!edit.isConnected && document.activeElement === document.body, "focus followed index");
  const row = document.querySelector('[title="B"] input');
  check(row.value === "B", "edited state migrated");
  row.focus();
  row.value = "discard";
  CascabelWasm.send(island, 1, 0, null);
  state(3);
  check(!row.isConnected && document.activeElement === document.body, "deleted edit survived");
  await reply(0, "late B");
  check(!document.querySelector("#preview").textContent, "stale row response");
  document.querySelector('[title="C"] button').click();
  state(4);
  check(requests.length === 2, "wrong handler count");
  command(4, "C,A");
  await reply(1, "current C");
  check(document.querySelector("#preview").textContent === "current C", "lost current reply");
  document.body.textContent = "PASS identity";
})().catch(e => { document.body.textContent = "FAIL " + e; });
