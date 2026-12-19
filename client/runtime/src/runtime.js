// Cascabel client runtime (hand-written; part of the trusted base, see DESIGN.md §5.1, §7.1).
// Island files compiled by `client_js` call `Cascabel.define`; this file holds the
// integer primitives, the pure step/html/subs, and the DOM side: mounting, adoption,
// patching, delegated events, ticks, effects (refresh, call, reload) and the event stream.
// No eval, no new Function, no inline handlers; innerHTML only for a slot's server response.
"use strict";
var Cascabel = (function () {
  const MAX = 9007199254740991;
  const clamp = function (x) { return Math.min(MAX, Math.max(-MAX, x)) + 0; };
  const pad2 = function (a) { return a < 0 ? "-" + pad2(0 - a) : a < 10 ? "0" + a : String(a); };
  // §6.2, exactly. The `+ 0` turns -0 into 0.
  const prim = {
    add: function (a, b) { return clamp(a + b); }, sub: function (a, b) { return clamp(a - b); },
    mul: function (a, b) { return clamp(a * b); },
    div: function (a, b) { return b === 0 ? 0 : Math.trunc(a / b) + 0; },
    rem: function (a, b) { return b === 0 ? 0 : (a % b) + 0; },
    neg: function (a) { return 0 - a; }, min: function (a, b) { return Math.min(a, b); },
    max: function (a, b) { return Math.max(a, b); }, show: function (a) { return String(a); }, pad2: pad2,
    len: function (a) { return a.length; }, push: function (a, x) { return a.concat([x]); },
    removeAt: function (a, i) { return a.filter(function (_, j) { return j !== i; }); },
    nth: function (a, i, d) { return i >= 0 && i < a.length ? a[i] : d; },
    // DESIGN-SERVER-CALLS.md §4: string operators, total reads of a reply, reply validators.
    utf8len: utf8len, isInt: isInt, toInt: function (a) { return isInt(a) ? Number(a) + 0 : 0; }, wf: wf,
    fint: function (p, f) { return own(p, f) && Number.isSafeInteger(p[f]) ? p[f] + 0 : 0; },
    fbool: function (p, f) { return own(p, f) && typeof p[f] === "boolean" ? p[f] : false; },
    fstr: function (p, f) { return own(p, f) && typeof p[f] === "string" ? p[f] : ""; },
    fints: function (p, f) { return own(p, f) && Array.isArray(p[f]) ? p[f] : []; }, fstrs: function (p, f) { return prim.fints(p, f); },
    ecode: function (p) { return own(p, "e") && typeof p.e === "number" ? clamp(Math.trunc(p.e)) : 0; },
    eissue: function (p, f) {
      const x = (own(p, "i") && Array.isArray(p.i) ? p.i : []).find(function (x) { return Array.isArray(x) && x[0] === f; });
      return x && typeof x[2] === "string" ? x[2] : "";
    },
    vRec: function (v) { return v !== null && typeof v === "object" && !Array.isArray(v); },
    vInt: function (v, f, lo, hi) { return own(v, f) && vint(v[f], lo, hi); },
    vBool: function (v, f) { return own(v, f) && typeof v[f] === "boolean"; },
    vStr: function (v, f, max) { return own(v, f) && vstr(v[f], max); },
    vInts: function (v, f, n, lo, hi) { return own(v, f) && vlist(v[f], n, function (x) { return vint(x, lo, hi); }); },
    vStrs: function (v, f, n, max) { return own(v, f) && vlist(v[f], n, function (x) { return vstr(x, max); }); },
    path: path // client/DESIGN.md §12.2
  };
  // A typed path with one hole: the literals, then `v` as one segment, encoded as the server's
  // PathBuilder does (every byte outside A-Z a-z 0-9 - . _ ~ as %XX); null if `v` is no segment.
  function path(pre, suf, v) {
    const bad = typeof v === "number" ? v < 0 : v === "" || v === "." || v === ".." || /[\/\\]/.test(v);
    if (bad) return null;
    let seg;
    try { seg = encodeURIComponent(String(v)).replace(/[!'()*]/g, function (c) { return "%" + c.charCodeAt(0).toString(16).toUpperCase(); }); } catch (_) { return null; }
    return "/" + pre.concat([seg], suf).join("/");
  }
  function own(o, f) { return o !== null && typeof o === "object" && Object.prototype.hasOwnProperty.call(o, f); }
  function vint(x, lo, hi) { return Number.isSafeInteger(x) && x >= lo && x <= hi; }
  function vstr(x, max) { return typeof x === "string" && utf8len(x) <= max; } // in UTF-8 bytes
  function vlist(x, n, ok) { return Array.isArray(x) && x.length <= n && x.every(ok); }
  function isInt(a) { return /^-?[0-9]{1,15}$/.test(a); }
  // UTF-8 bytes per UTF-16 unit; a lone surrogate counts 3 (it travels as U+FFFD).
  function utf8len(s) {
    let n = 0;
    for (let i = 0, c; i < s.length; i++) {
      c = s.charCodeAt(i);
      if (c >= 0xd800 && c < 0xdc00 && (s.charCodeAt(i + 1) & 0xfc00) === 0xdc00) { n += 4; i++; } else n += c < 0x80 ? 1 : c < 0x800 ? 2 : 3;
    }
    return n;
  }
  // §3.5: every string that enters a model is well-formed UTF-16.
  function wf(s) {
    if (typeof s.toWellFormed === "function") return s.toWellFormed();
    return s.replace(/[\ud800-\udbff][\udc00-\udfff]|[\ud800-\udfff]/g, function (m) { return m.length === 2 ? m : "\ufffd"; });
  }
  // JSON from the network: strings made well-formed as they are parsed.
  function parse(text) { return JSON.parse(text, function (k, v) { return typeof v === "string" ? wf(v) : v; }); }
  const defs = Object.create(null);
  const VOID = { br: 1, hr: 1, img: 1, input: 1, meta: 1, link: 1 };
  const hasDom = typeof document !== "undefined";

  function define(name, def) { defs[name] = def; }
  function get(name) { if (!defs[name]) throw new Error("cascabel: unknown island " + name); return defs[name]; }
  // An Int that enters from outside (now, an argument) is clamped, as on the server.
  // A string is made well-formed; a record or an error payload passes through.
  function enter(x) { return typeof x === "number" ? clamp(Math.trunc(x)) : typeof x === "string" ? wf(x) : x; }
  function step(name, model, tag, arg, now) { return get(name).update(model, tag, enter(arg), enter(now)); }
  function subs(name, model) { return get(name).subs(model); }
  function listens(name, model) { const d = get(name); return d.listens ? d.listens(model) : []; }

  // Normalised vnode: {t, a, c, s, k}. Children are flattened (When gives arrays or
  // null, Each gives {k, n}), adjacent strings merged and empty strings dropped, which is
  // exactly how the server's markup parses back into DOM text nodes.
  function norm(v, key) {
    const out = { t: v.t, a: v.a, c: [], s: v.s === 1, k: key };
    if (!out.s) flat(v.c, out.c);
    return out;
  }
  function flat(kids, out) {
    for (let i = 0; i < kids.length; i++) {
      const c = kids[i];
      if (c === null || c === undefined) continue;
      if (typeof c === "string") {
        if (c === "") continue;
        if (typeof out[out.length - 1] === "string") out[out.length - 1] += c; else out.push(c);
      } else if (Array.isArray(c)) flat(c, out);
      else if (c.n) out.push(norm(c.n, c.k));
      else out.push(norm(c, undefined));
    }
  }

  // Serialisation: byte for byte what client_expr::render gives with empty slots.
  function escText(s) { return s.replace(/[&<>]/g, function (c) { return c === "&" ? "&amp;" : c === "<" ? "&lt;" : "&gt;"; }); }
  function escAttr(s) {
    return s.replace(/[&<>"']/g, function (c) {
      return c === "&" ? "&amp;" : c === "<" ? "&lt;" : c === ">" ? "&gt;" : c === '"' ? "&quot;" : "&#39;";
    });
  }
  function ser(v) {
    if (typeof v === "string") return escText(v);
    let s = "<" + v.t;
    for (let i = 0; i < v.a.length; i++) {
      const a = v.a[i];
      if (a[0] === "a") s += " " + a[1] + '="' + escAttr(String(a[2])) + '"';
      else if (a[0] === "f" && a[2] === true) s += " " + a[1];
    }
    s += ">";
    if (VOID[v.t]) return s;
    for (let i = 0; i < v.c.length; i++) s += ser(v.c[i]);
    return s + "</" + v.t + ">";
  }
  function html(name, model) { return ser(norm(get(name).view(model), undefined)); }

  // ---------------------------------------------------------------- DOM side
  function handler(v, ev) {
    for (let i = 0; i < v.a.length; i++) if (v.a[i][0] === "on" && v.a[i][1] === ev) return v.a[i];
    return null;
  }
  function setAttrs(el, oldA, newA) {
    const keep = Object.create(null);
    for (let i = 0; i < newA.length; i++) {
      const a = newA[i];
      if (a[0] === "on") continue;
      keep[a[1]] = 1;
      if (a[0] === "a") {
        const val = String(a[2]);
        if (a[1] === "value" && "value" in el) { if (el.value !== val) el.value = val; }
        else if (el.getAttribute(a[1]) !== val) el.setAttribute(a[1], val);
      } else if (a[1] === "checked" || a[1] === "selected") { if (el[a[1]] !== a[2]) el[a[1]] = a[2]; }
      else el.toggleAttribute(a[1], a[2] === true);
    }
    for (let i = 0; oldA && i < oldA.length; i++) {
      const a = oldA[i];
      if (a[0] === "on" || keep[a[1]]) continue;
      if (a[1] === "checked" || a[1] === "selected") el[a[1]] = false;
      el.removeAttribute(a[1]);
    }
  }
  function tagOf(v) { return v.t + (v.s ? "#s" : ""); }
  function domTag(n) { return n.__cv ? tagOf(n.__cv) : ""; }
  function bind(inst, el, v) { el.__cv = v; el.__ci = inst; }
  // `rescue` maps id -> old slot element whose children are moved into a rebuilt slot.
  function create(inst, v, rescue) {
    if (typeof v === "string") return document.createTextNode(v);
    const el = document.createElement(v.t);
    setAttrs(el, null, v.a);
    bind(inst, el, v);
    if (v.s) {
      const old = rescue && rescue[el.id];
      while (old && old.firstChild) el.appendChild(old.firstChild);
    } else {
      el.__kids = [];
      for (let i = 0; i < v.c.length; i++) { const k = create(inst, v.c[i], rescue); el.__kids.push(k); el.appendChild(k); }
    }
    return el;
  }
  function slotsUnder(el) {
    const r = Object.create(null);
    const all = el.querySelectorAll("[id]");
    for (let i = 0; i < all.length; i++) r[all[i].id] = all[i];
    if (el.id) r[el.id] = el;
    return r;
  }
  function rebuild(inst, el, v) {
    if (el.querySelector && el.querySelector("[id]")) console.warn("cascabel: rebuilding a subtree that may hold a slot");
    const n = create(inst, v, el.nodeType === 1 ? slotsUnder(el) : null);
    el.parentNode.replaceChild(n, el);
    return n;
  }
  function patchEl(inst, el, v) {
    setAttrs(el, el.__cv ? el.__cv.a : null, v.a);
    bind(inst, el, v);
    if (!v.s) patchKids(inst, el, v.c);
    areaValue(el, v);
  }
  // A typed-in textarea no longer follows its text child: set its value (§12.1).
  function areaValue(el, v) { const t = v.t === "textarea" && typeof v.c[0] === "string" ? v.c[0] : ""; if (v.t === "textarea" && el.value !== t) el.value = t; }
  function patchKids(inst, parent, kids) {
    const old = parent.__kids || [];
    const used = new Array(old.length).fill(false);
    const next = [];
    for (let i = 0; i < kids.length; i++) {
      const v = kids[i];
      const isText = typeof v === "string";
      let m = -1;
      for (let j = 0; j < old.length && m < 0; j++) {
        if (used[j]) continue;
        const o = old[j];
        if (isText) { if (o.nodeType === 3) m = j; }
        else if (o.nodeType === 1 && domTag(o) === tagOf(v) && o.__cv.k === v.k) m = j;
      }
      let node;
      if (m >= 0) {
        used[m] = true;
        node = old[m];
        if (isText) { if (node.data !== v) node.data = v; } else patchEl(inst, node, v);
      } else node = create(inst, v, null);
      next.push(node);
    }
    for (let j = 0; j < old.length; j++) if (!used[j] && old[j].parentNode === parent) parent.removeChild(old[j]);
    let ref = parent.firstChild;
    for (let i = 0; i < next.length; i++) {
      if (next[i] === ref) ref = ref.nextSibling; else parent.insertBefore(next[i], ref);
    }
    parent.__kids = next;
  }
  // Adoption: walk server DOM and vnode together; keep matching elements, fix their
  // attributes, rebuild a child list whose shape differs. Slot children are never touched.
  function adopt(inst, el, v) {
    if (el.nodeType !== 1 || el.tagName.toLowerCase() !== v.t) return rebuild(inst, el, v);
    setAttrs(el, null, v.a);
    bind(inst, el, v);
    if (v.s) return el;
    const dom = [];
    for (let n = el.firstChild; n; n = n.nextSibling) if (n.nodeType === 1 || n.nodeType === 3) dom.push(n);
    let same = dom.length === v.c.length;
    for (let i = 0; same && i < dom.length; i++) {
      const c = v.c[i];
      same = typeof c === "string" ? dom[i].nodeType === 3 : dom[i].nodeType === 1 && dom[i].tagName.toLowerCase() === c.t;
    }
    if (!same) {
      const rescue = slotsUnder(el);
      el.__kids = [];
      while (el.firstChild) el.removeChild(el.firstChild);
      for (let i = 0; i < v.c.length; i++) { const k = create(inst, v.c[i], rescue); el.__kids.push(k); el.appendChild(k); }
      return el;
    }
    el.__kids = [];
    for (let i = 0; i < dom.length; i++) {
      const c = v.c[i];
      if (typeof c === "string") { if (dom[i].data !== c) dom[i].data = c; el.__kids.push(dom[i]); }
      else el.__kids.push(adopt(inst, dom[i], c));
    }
    areaValue(el, v);
    return el;
  }

  function redraw(inst) {
    const v = norm(inst.def.view(inst.model), undefined);
    if (inst.root.tagName.toLowerCase() === v.t) patchEl(inst, inst.root, v);
    else inst.root = rebuild(inst, inst.root, v);
  }
  function stopAll(inst) {
    for (let i = 0; i < inst.timers.length; i++) if (inst.timers[i]) clearInterval(inst.timers[i]);
    inst.timers = [];
  }
  function syncSubs(inst) {
    const list = inst.def.subs(inst.model);
    for (let i = 0; i < list.length; i++) {
      const s = list[i], on = s[1] === true;
      if (on && !inst.timers[i]) {
        inst.timers[i] = setInterval(function () {
          if (!inst.wrapper.isConnected) stopAll(inst); else dispatch(inst, s[2], null);
        }, s[0]);
      } else if (!on && inst.timers[i]) { clearInterval(inst.timers[i]); inst.timers[i] = null; }
    }
  }
  function dispatch(inst, tag, arg) {
    if (tag < 0) return;
    const r = step(inst.name, inst.model, tag, arg, Date.now());
    inst.model = r[0];
    redraw(inst);
    syncSubs(inst);
    page().sync();
    for (let i = 0; i < r[1].length; i++) if (r[1][i] !== null) runEffect(inst, r[1][i]); // null: a Call whose guard is false
  }
  // A reply or an event never reaches an island that has left the document.
  function deliver(inst, tag, arg) { if (tag >= 0 && inst.wrapper.isConnected) dispatch(inst, tag, arg); }
  function runEffect(inst, e) {
    if (e[0] === "call") return call(inst.def.procs[e[1]], e[2], function (ok, p) { deliver(inst, ok ? e[3] : e[4], p); });
    if (e[0] === "reload") return reload(inst, e);
    if (e[0] !== "refresh") return;
    const form = document.getElementById(e[1]), target = document.getElementById(e[2]);
    const fail = function () { dispatch(inst, e[4], null); };
    if (!form || !target || !target.__cv || !target.__cv.s) { console.warn("cascabel: refresh target missing"); fail(); return; }
    fetch(form.action, {
      method: "POST", credentials: "same-origin", body: new URLSearchParams(new FormData(form)).toString(),
      headers: { "Content-Type": "application/x-www-form-urlencoded", "X-Cascabel-Fragment": "1", "X-Cascabel-Csrf": csrf() }
    }).then(function (res) {
      if (!res.ok || !/^text\/html(;|$)/i.test(res.headers.get("Content-Type") || "")) { fail(); return; }
      return res.text().then(function (body) {
        target.innerHTML = body; // a server-built Html fragment; the CSP blocks script anyway
        mountAll(target);
        dispatch(inst, e[3], null);
      });
    }, fail);
  }
  // ["reload", target, url, ok, fail]: GET a fragment into a slot. One request per slot at a
  // time; one asked for meanwhile runs once more when it ends.
  function reload(inst, e) {
    const el = document.getElementById(e[1]);
    if (!el || !el.__cv || !el.__cv.s) { console.warn("cascabel: reload target missing"); deliver(inst, e[4], null); return; }
    if (el.__busy) { el.__again = [inst, e]; return; }
    if (e[2] === null) { deliver(inst, e[4], null); return; } // a ReloadAt value with no path (§12.2), queued as any reload
    el.__busy = true;
    fetch(e[2], { credentials: "same-origin", headers: { "X-Cascabel-Fragment": "1" } }).then(function (res) {
      return res.ok && /^text\/html(;|$)/i.test(res.headers.get("Content-Type") || "") ? res.text() : null;
    }).catch(function () { return null; }).then(function (body) {
      const again = el.__again; el.__busy = false; el.__again = null;
      if (body === null) deliver(inst, e[4], null);
      else { el.innerHTML = body; mountAll(el); deliver(inst, e[3], null); } // server-built Html, as refresh
      if (again) reload(again[0], again[1]);
    });
  }
  // §5.2. `done(true, record)` or `done(false, {e, i})`; a stale reply reloads the page once
  // instead (and then `done` is never called). No retry, no ordering between calls.
  const ERRS = [["invalid", 422], ["forbidden", 403], ["not_found", 404], ["conflict", 409]];
  // The session's CSRF token, which the router puts in the page (`<meta name="cascabel-csrf">`);
  // every write the runtime sends carries it (docs/access-control.md, CSRF).
  function csrf() {
    const d = typeof document === "object" ? document : null;
    const m = d && d.querySelector ? d.querySelector('meta[name="cascabel-csrf"]') : null;
    return m ? m.getAttribute("content") || "" : "";
  }
  function call(pr, args, done) {
    fetch(pr.u, { method: "POST", credentials: "same-origin", body: JSON.stringify(args),
      headers: { "Content-Type": "application/json", "X-Cascabel-Sig": pr.s, "X-Cascabel-Csrf": csrf() } })
      .then(function (res) { return res.text().then(function (t) { return [res.status, t]; }); }).catch(function () { return [0, ""]; })
      .then(function (r) {
        let b = null, v = null; try { b = parse(r[1]); } catch (_) { b = null; }
        const fail = function (code, i) { done(false, { e: code, i: i || [] }); };
        if (!prim.vRec(b)) return fail(5);
        if (r[0] === 200 && own(b, "ok")) return (v = pr.dec(b.ok)) === null ? fail(5) : done(true, v);
        if (r[0] === 409 && b.err === "stale") return stale() || fail(5);
        const k = ERRS.findIndex(function (x) { return b.err === x[0] && r[0] === x[1]; });
        fail(k < 0 ? 5 : k + 1, k === 0 ? issues(b.issues) : []);
      });
  }
  function issues(l) { // at most 64 triples of strings
    return (Array.isArray(l) ? l : []).filter(function (x) { return Array.isArray(x) && x.length === 3 && x.every(function (y) { return typeof y === "string"; }); })
      .slice(0, 64).map(function (x) { return x.slice(); });
  }
  // Built against other signatures: reload once; within 10 s of the last one give up (false).
  function stale() {
    try {
      const n = Date.now();
      if (n - (Number(sessionStorage.getItem("cascabel-stale")) || 0) <= 10000) return false;
      sessionStorage.setItem("cascabel-stale", String(n)); location.reload(); return true;
    } catch (_) { return false; }
  }
  // §7.1: one event stream for a whole page. `actives()` lists the active listens
  // [{k: "NAME.HASH", ch, inst, msg, rs}]; `give(inst, tag, payload)` dispatches. The stream
  // is a WebSocket when there is one (§5.4: each message is an SSE frame's text), with
  // reconnect, backoff and resume from the last id; EventSource where there is no WebSocket,
  // or once the first two sockets of the page failed to open (a proxy that drops upgrades).
  function Push(actives, give, last) {
    const st = { es: null, keys: "", last: last || null, tick: false, retry: 0, delay: 2000, wsFails: 0, wsOk: false };
    const close = function () { if (st.es) st.es.close(); st.es = null; clearTimeout(st.retry); };
    const mark = function (e) { if (e.lastEventId) st.last = e.lastEventId; };
    const again = function () { st.es = null; st.retry = setTimeout(open, st.delay); st.delay = Math.min(st.delay * 2, 60000); };
    function open() {
      close(); if (!st.keys) return;
      const q = "/_cascabel/events?" + st.keys.split(" ").map(function (k) { return "ch=" + encodeURIComponent(k); }).join("&") +
        (st.last ? "&since=" + encodeURIComponent(st.last) : "");
      const h = Object.create(null);
      actives().forEach(function (a) {
        if (!h["c-" + a.ch.n]) h["c-" + a.ch.n] = function (e) {
          let v = null; try { mark(e); v = a.ch.dec(parse(e.data)); } catch (_) { v = null; }
          if (v !== null) actives().filter(function (b) { return b.k === a.k; }).forEach(function (b) { give(b.inst, b.msg, v); });
        };
      });
      h.resync = function (e) { mark(e); actives().forEach(function (b) { if (b.rs >= 0) give(b.inst, b.rs, null); }); };
      h.hb = mark;
      h.stale = function () { close(); if (!stale()) console.warn("cascabel: stale event stream"); };
      h.denied = function () { close(); console.warn("cascabel: event stream denied"); };
      if (typeof WebSocket === "function" && typeof location === "object" && st.wsFails < 2) {
        const ws = st.es = new WebSocket((location.protocol === "https:" ? "wss://" : "ws://") + location.host + q);
        let opened = false;
        ws.onopen = function () { opened = st.wsOk = true; st.delay = 2000; };
        ws.onmessage = function (m) { // "id: …\nevent: …\ndata: …", as SSE
          if (st.es !== ws || typeof m.data !== "string") return;
          const e = { lastEventId: "", data: "" }; let t = "message";
          m.data.split("\n").forEach(function (l) {
            const i = l.indexOf(": "), k = l.slice(0, i), v = l.slice(i + 2);
            if (k === "id") e.lastEventId = v; else if (k === "event") t = v; else if (k === "data") e.data = v;
          });
          if (h[t]) h[t](e);
        };
        ws.onclose = function () { if (st.es === ws) { if (!opened && !st.wsOk) st.wsFails++; again(); } };
        return;
      }
      const es = st.es = new EventSource(q);
      Object.keys(h).forEach(function (t) { es.addEventListener(t, function (e) { if (st.es === es) h[t](e); }); });
      es.onopen = function () { if (st.es === es) st.delay = 2000; };
      es.onerror = function () { // on readyState 0 the browser reconnects with Last-Event-ID itself; 2 is final
        if (st.es === es && es.readyState === 2) again(); };
    }
    function sync() { // on the next tick, reopen only if the set of channel keys changed
      if (st.tick) return;
      st.tick = setTimeout(function () {
        const keys = Array.from(new Set(actives().map(function (a) { return a.k; }))).sort().join(" ");
        st.tick = false; if (keys !== st.keys) { st.keys = keys; open(); }
      }, 0);
    }
    return { sync: sync, state: st, close: close };
  }
  const insts = []; let pushPage = null;
  function actives() {
    const out = [];
    for (let i = insts.length - 1; i >= 0; i--) if (!insts[i].wrapper.isConnected) insts.splice(i, 1);
    insts.forEach(function (inst) {
      if (inst.def.listens) inst.def.listens(inst.model).forEach(function (l) {
        const ch = inst.def.chans[l[0]];
        if (l[1] === true && ch) out.push({ k: ch.n + "." + ch.s, ch: ch, inst: inst, msg: l[2], rs: l[3] });
      });
    });
    return out;
  }
  function page() {
    const meta = hasDom && document.querySelector('meta[name="cascabel-cursor"]');
    return pushPage || (pushPage = Push(actives, deliver, meta && meta.getAttribute("content")));
  }
  function listen(inst, type) {
    inst.wrapper.addEventListener(type, function (ev) {
      for (let n = ev.target; n && n !== inst.wrapper; n = n.parentNode) {
        if (n.nodeType !== 1) continue;
        if (n !== inst.wrapper && n.classList.contains("cascabel-island")) return; // a nested island's own
        if (n.__ci !== inst) continue;
        const h = handler(n.__cv, type);
        if (!h) continue;
        if (type === "submit") ev.preventDefault();
        dispatch(inst, h[2], h[3] === 1 ? n.value : null);
        return;
      }
    });
  }
  function mount(wrapper) {
    if (wrapper.__cascabel) return;
    const nameIn = wrapper.querySelector(':scope > input[name="cascabel-island"]');
    const modelIn = wrapper.querySelector(':scope > input[name="cascabel-model"]');
    const root = wrapper.lastElementChild;
    if (!nameIn || !modelIn || !root || root === modelIn || !defs[nameIn.value]) {
      console.error("cascabel: cannot mount island", nameIn && nameIn.value);
      return;
    }
    const inst = { name: nameIn.value, def: defs[nameIn.value], model: JSON.parse(modelIn.value), wrapper: wrapper, root: root, timers: [] };
    wrapper.__cascabel = inst;
    inst.root = adopt(inst, root, norm(inst.def.view(inst.model), undefined));
    listen(inst, "click"); listen(inst, "input"); listen(inst, "submit");
    syncSubs(inst);
    insts.push(inst);
    page().sync();
    dispatch(inst, inst.def.mount, null);
  }
  function mountAll(root) {
    root = root || document;
    const list = root.querySelectorAll(".cascabel-island");
    const all = (root.classList && root.classList.contains("cascabel-island") ? [root] : []).concat(Array.from(list));
    for (let i = 0; i < all.length; i++) {
      try { mount(all[i]); } catch (e) { console.error("cascabel: mounting failed", e); } // e.g. a tampered model
    }
  }
  if (hasDom) {
    if (document.readyState === "complete") setTimeout(function () { mountAll(document); }, 0);
    else document.addEventListener("DOMContentLoaded", function () { mountAll(document); });
  }
  return { prim: prim, define: define, step: step, html: html, subs: subs, listens: listens, mountAll: mountAll, _call: call, _push: Push };
})();
if (typeof module === "object") module.exports = Cascabel;
