// Cascabel Wasm shim. Row removal invalidates outstanding fragment refreshes.
"use strict";
var CascabelWasm = (function () {
  const NONE = 0xFFFFFFFF, EVENTS = ["click", "input", "submit"], mods = Object.create(null);
  const TD = new TextDecoder(), TE = new TextEncoder(), SAME = "same-origin"; let isls = [];
  const HTML_RE = /^text\/html(;|$)/i, CT = "Content-Type", doc = typeof document === "object";
  const hd = (r, n) => r.headers.get(n) || "", W = (s) => console.warn("cascabel-wasm: " + s);
  const unhex = (s) => /^([0-9a-f]{2})*$/.test(s)
    ? Uint8Array.from(s.match(/../g) || [], (b) => parseInt(b, 16)) : null;
  function bad(what) { throw new Error(what); }
  const Q = (q) => doc && document.querySelector ? document.querySelector(q) : null;
  const tok = () => (Q("meta[name=cascabel-csrf]") || {}).content || "";
  function stop(isl) { isl.dead = true; isl.q = []; isl.l = {};
    isl.t.forEach((h) => clearInterval(h)); syncPush(); }
  function fail(isl, w, e) { if (!isl.dead) console.error("cascabel-wasm: " + w, e); stop(isl); }
  function span(isl, at) { const end = at + 4 + isl.dv.getUint32(at, true);
    return end > isl.u8.length ? bad("bad string") : isl.u8.subarray(at + 4, end); }
  const str = (isl, at) => TD.decode(span(isl, at)), G = (id) => document.getElementById(id);
  const row = (isl, t) => isl.tbl[t] || (isl.tbl[t] = []);
  const put = (isl, ref, n) => (row(isl, ref & 4095)[ref >>> 12] = n);
  const node = (isl, ref) => row(isl, ref & 4095)[ref >>> 12] || bad("no node " + ref);
  const rows = (isl, lo, hi, f) => { for (let t = lo; t < hi; t++) f(row(isl, t)); };
  function root(isl, nu) {                          // ROOT: new slots adopt the old children
    const old = isl.root, ids = Array.from(old.querySelectorAll("[id]")).concat([old]);
    for (const s of isl.ns) ids.forEach((o) => s.id && o.id === s.id && s.append(...o.childNodes));
    old.replaceWith(isl.root = nu); }
  function attr(el, name, v) {                      // ATTR, or FLAG when v is a boolean
    const f = typeof v === "boolean";
    if (f) el.toggleAttribute(name, v); else el.setAttribute(name, v);
    if ((f ? /^(checked|selected)$/.test(name) : name === "value") && el[name] !== v) el[name] = v;
  }
  const tick = (isl, tag) => isl.w.isConnected ? post(isl, tag, 0, null) : stop(isl);
  function exec(isl, at) {                          // one entry: exactly its row of §6.2 (H4)
    const [op, a, b, c, d, e] = [0, 4, 8, 12, 16, 20].map((k) => isl.dv.getUint32(at + k, true));
    const S = (p) => str(isl, p), N = (r) => node(isl, r); let el;
    switch (op) {
      case 1: el = put(isl, a, document.createElement(S(b))); if (c > 1) bad("kind " + c);
        if (c === 1) { el.__cws = isl; isl.ns.push(el); } return;
      case 2: put(isl, a, document.createTextNode(S(b))); return;
      case 3: return attr(N(a), S(b), S(c));
      case 4: return attr(N(a), S(b), c !== 0);
      case 5: N(a)["__cw" + (b < 3 ? b : bad("event " + b))] = [isl, c, d]; return;
      case 6: N(a).appendChild(N(b)); return;
      case 7: N(a).parentNode.insertBefore(N(b), N(a)); return;
      case 8: N(a).remove(); return;
      case 9: el = N(a); el.data = S(b); el = el.parentNode;     // a typed-in textarea: its value
        if (el && el.tagName === "TEXTAREA" && el.value !== S(b)) el.value = S(b); return;
      case 10: return rows(isl, a, b, (r) => r.splice(c + 1, 0, undefined));
      case 11: isl.rev = {}; return rows(isl, a, b, (r) => r.splice(c + 1, 1));
      case 12: isl.rev = {}; return rows(isl, a, b, (r) => { r.length = Math.min(r.length, 1); });
      case 13: return root(isl, N(a));
      case 14: clearInterval(isl.t[a]); isl.t[a] = setInterval(() => tick(isl, c), b); return;
      case 15: clearInterval(isl.t[a]); isl.t[a] = undefined; return;
      case 16: return post(isl, a, 0, null);
      case 17: return refresh(isl, S(a), S(b), c, d);
// BEGIN reserved ops
      case 18: return call(isl, S(a), S(b), span(isl, c).slice(), d, e);
      case 19: return reload(isl, S(a), S(b), c, d);
      case 20: isl.l[a] = [S(b), c, d]; return syncPush();
      case 21: delete isl.l[a]; return syncPush();
// END reserved ops
      default: bad("unknown op " + op);
    }
  }
  function run(isl, n) {                            // H3: the whole stream, in order
    isl.ns = n === NONE ? bad("the module refused the call") : [];
    for (let i = 0; i < n; i++) exec(isl, isl.op + 24 * i); return n; }
  function payload(isl, kind, p) {                  // written at in_ptr + 16; gives its length
    const at = isl.ip + 16, room = isl.ic - 16;
    if (kind === 1) return isl.dv.setBigInt64(at, BigInt(p), true), 8;
    if (p instanceof Uint8Array) return p.length > room ? -1 : (isl.u8.set(p, at), p.length);
    const r = typeof p === "string" && TE.encodeInto(p, isl.u8.subarray(at + 4, at + room));
    return !r ? 0 : r.read < p.length ? -1 : (isl.dv.setUint32(at, r.written, true), 4 + r.written);
  }
  function send(isl, tag, kind, p) {                // §5.2 at in_ptr; the entry count, or -1
    if (isl.dead) return -1;
    try {
      const n = payload(isl, kind, p), dv = isl.dv;
      if (n < 0) return W("event value too long, dropped"), -1;
      dv.setUint32(isl.ip, tag, true); dv.setUint32(isl.ip + 4, kind, true);
      dv.setBigInt64(isl.ip + 8, BigInt(Date.now()), true);
      return run(isl, isl.x.step(16 + n) >>> 0);
    } catch (e) { return fail(isl, "step failed", e), -1; }
  }
  function post(isl, tag, kind, p) {               // H3: runs after the current stream
    if (tag === NONE || isl.dead || !isl.w.isConnected) return !isl.w.isConnected && stop(isl);
    isl.q.push([tag, kind, p]); setTimeout(() => { const m = isl.q.shift();
      if (m && !isl.dead) isl.w.isConnected ? send(isl, ...m) : stop(isl); }, 0);
  }
  function swap(slot, h, isl, ok) { if (!isl.w.isConnected) return stop(isl);
    slot.innerHTML = h; mountAll(slot); post(isl, ok, 0, null); syncPush(); }
  function refresh(isl, fId, sId, ok, no) {         // client/DESIGN.md §7.1
    const form = G(fId), slot = G(sId), rev = isl.rev;
    const fresh = () => !isl.dead && rev === isl.rev, nok = () => fresh() && post(isl, no, 0, null);
    if (!form || !slot || slot.__cws !== isl) return nok(W("no slot"));
    const body = new URLSearchParams(new FormData(form)).toString();
    const hdr = { [CT]: "application/x-www-form-urlencoded", "X-Cascabel-Fragment": "1",
      "X-Cascabel-Csrf": tok() };
    fetch(form.action, { method: "POST", credentials: SAME, body, headers: hdr }).then((r) =>
      r.ok && HTML_RE.test(hd(r, CT)) ? r.text() : null).then((h) => {
      if (fresh()) h === null ? nok() : swap(slot, h, isl, ok); }, nok);
  }
// BEGIN reserved ops
  const ERR5 = Uint8Array.of(5, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0);
  const P = { es: null, keys: "", tick: false, retry: 0, delay: 2000, wsFails: 0, wsOk: false };
  async function call(isl, path, sig, body, ok, fail) {
    const err = (b) => post(isl, fail, 4, b), rec = "application/vnd.cascabel.record";
    try { const r = await fetch(path, { method: "POST", credentials: SAME, body,
      headers: { [CT]: rec, "X-Cascabel-Sig": sig, "X-Cascabel-Csrf": tok() } });
      if (r.status === 409 && hd(r, "X-Cascabel-Stale") === "1") return !stale() && err(ERR5);
      const m = /^application\/vnd\.cascabel\.(record|error)(;|$)/i.exec(hd(r, CT));
      const t = m ? m[1].toLowerCase() : "", b = new Uint8Array(await r.arrayBuffer());
      r.status === 200 && t === "record" ? post(isl, ok, 3, b) : err(t === "error" ? b : ERR5);
    } catch (_) { err(ERR5); } }
  function reload(isl, target, href, ok, fail) {
    const slot = G(target), nok = () => post(isl, fail, 0, null);
    if (!slot || slot.__cws !== isl) return nok(W("no slot"));
    if (slot.__busy) return (slot.__again = [isl, target, href, ok, fail]); slot.__busy = true;
    fetch(href, { credentials: SAME, headers: { "X-Cascabel-Fragment": "1" } }).then((r) =>
      r.ok && HTML_RE.test(hd(r, CT)) ? r.text() : null).catch(() => null).then((h) => {
      const a = slot.__again; slot.__busy = false; slot.__again = null;
      h === null ? nok() : swap(slot, h, isl, ok); if (a) reload(...a); }); }
  function stale() { try { const n = Date.now(), k = "cascabel-stale", ss = sessionStorage;
    if (n - (Number(ss.getItem(k)) || 0) <= 10000) return false;
    return ss.setItem(k, String(n)), location.reload(), true; } catch (_) { return false; } }
  function actives() { isls = isls.filter((x) => !x.dead && x.w.isConnected);
    return isls.flatMap((x) => Object.values(x.l).map((l) => [x, ...l])); }
  function closePush() { const s = P.es; P.es = null; s?.close(); clearTimeout(P.retry); }
  function onFrame(t, id, data) { if (id) P.last = id;
    if (t === "stale" || t === "denied") { closePush(); if (t === "denied" || !stale()) W(t); }
    else if (t === "resync") actives().forEach((a) => post(a[0], a[3], 0, null));
    else if (t.startsWith("c-")) { const b = unhex(data); if (b) actives().forEach((a) =>
      "c-" + a[1].split(".")[0] === t && post(a[0], a[2], 3, b)); } }
  function openPush() { closePush(); if (!P.keys) return;
    if (P.last === undefined) P.last = document.querySelector?.(
      'meta[name="cascabel-cursor"]')?.getAttribute("content") || null;
    const E = encodeURIComponent, ks = P.keys.split(" "), q = "/_cascabel/events?fmt=hex&" +
      ks.map((k) => "ch=" + E(k)).join("&") + (P.last ? "&since=" + E(P.last) : "");
    const again = () => { P.es = null; P.retry = setTimeout(openPush, P.delay);
      P.delay = Math.min(P.delay * 2, 60000); };
    if (typeof WebSocket === "function" && typeof location === "object" && P.wsFails < 2) {
      const u = (location.protocol === "https:" ? "wss://" : "ws://") + location.host + q;
      const ws = P.es = new WebSocket(u); let ok = false;
      ws.onopen = () => { ok = P.wsOk = true; P.delay = 2000; };
      ws.onmessage = (m) => { if (P.es !== ws || typeof m.data !== "string") return;
        const f = Object.create(null); m.data.split("\n").forEach((l) => {
          const i = l.indexOf(": "); if (i > 0) f[l.slice(0, i)] = l.slice(i + 2); });
        onFrame(f.event || "", f.id || "", f.data || ""); };
      return void (ws.onclose = () => P.es === ws && (!ok && !P.wsOk && P.wsFails++, again()));
    }
    const es = P.es = new EventSource(q), evs = ["resync", "hb", "stale", "denied"];
    ks.forEach((k) => evs.push("c-" + k.split(".")[0])); new Set(evs).forEach((t) =>
      es.addEventListener(t, (e) => P.es === es && onFrame(t, e.lastEventId, e.data)));
    es.onopen = () => P.es === es && (P.delay = 2000);
    es.onerror = () => P.es === es && es.readyState === 2 && again(); }
  function syncPush() { if (P.tick || (!P.keys && !actives().length)) return; P.tick = true;
    setTimeout(() => { P.tick = false; const ks = [...new Set(actives().map((a) => a[1]))]
      .sort().join(" "); if (ks !== P.keys) { P.keys = ks; openPush(); } }, 0); }
// END reserved ops
  function onEvent(isl, ev, e) {                    // the first element with a handler
    for (let n = e.target; n && n !== isl.w && !isl.dead; n = n.parentNode) {
      if (n.classList.contains("cascabel-wasm")) return;        // a nested island's own
      const h = n["__cw" + ev]; if (!h || h[0] !== isl) continue;
      if (ev === 2) e.preventDefault();
      return send(isl, h[1], h[2] === 1 ? 2 : 0, h[2] === 1 ? String(n.value) : null);
    }
  }
  function attach(inst, w, blob) {                  // H1: check the header, then mount
    const isl = { w, root: w.lastElementChild, tbl: [], t: [], q: [], ns: [], l: {} };
    w.__cw = isl; isls.push(isl);
    try {
      const x = inst.exports, dv = new DataView(x.memory.buffer), u = (k) => dv.getUint32(k, true);
      if (u(0) !== 0x31425343 || u(4) !== 1) bad("not a CSB1 version 1 module");
      const u8 = new Uint8Array(x.memory.buffer);
      Object.assign(isl, { x, dv, u8, ip: u(8), ic: u(12), op: u(16) });
      isl.u8.set(blob.length <= isl.ic ? blob : bad("model larger than IN"), isl.ip);
      run(isl, x.mount(blob.length) >>> 0);
    } catch (e) { return fail(isl, "mount failed", e), isl; }
    EVENTS.forEach((n, i) => w.addEventListener(n, (e) => onEvent(isl, i, e))); return isl;
  }
  const field = (w, n) =>
    Array.from(w.children).find((c) => c.tagName === "INPUT" && c.name === n)?.value || "";
  function load(w) {
    w.__cw = { dead: true }; const file = field(w, "cascabel-wasm"), sri = field(w, "cascabel-sri");
    const blob = unhex(field(w, "cascabel-model")), url = "/_cascabel/wasm/" + file + ".wasm";
    if (!/^[a-z][a-z0-9_]*\.[0-9a-f]{16}$/.test(file) || !/^sha256-[A-Za-z0-9+/]+=*$/.test(sri)
      || !blob) return console.error("cascabel-wasm: bad island markup");
    (mods[url] || (mods[url] = WebAssembly.compileStreaming(fetch(url, { integrity: sri,
      credentials: SAME })))).then((m) => WebAssembly.instantiate(m, {})).then((i) =>
      attach(i, w, blob), (e) => console.error("cascabel-wasm: cannot load " + url, e));
  }
  function mountAll(root = document) {              // root and every wrapper under it
    const all = [root].concat(Array.from(root.querySelectorAll(".cascabel-wasm")));
    for (const w of all) if (w.classList?.contains("cascabel-wasm") && !w.__cw) load(w);
  }
  if (doc) (document.readyState === "loading"
    ? document.addEventListener("DOMContentLoaded", mountAll) : mountAll());
  return { mountAll, attach, send };
})();
if (typeof module === "object") module.exports = CascabelWasm;
