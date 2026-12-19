// The Node environment the shim is driven in: a fake document, recorded timers, a recorded
// fetch, mocked WebSocket / EventSource / sessionStorage / location, a controlled Date.now and
// captured console errors/warnings. Shared by wdiff.js and units.js. Nothing here runs on its own.
"use strict";
const { Document } = require("./fakedom.js");

function install() {
  const env = {
    timeouts: [], delayed: [], intervals: new Map(), nextId: 1, fetches: [],
    sockets: [], eventSources: [], errors: [], warnings: [], now: 0, reloads: 0,
    storage: new Map(),
  };
  env.doc = new Document();
  globalThis.document = env.doc;
  globalThis.location = {
    protocol: "http:", host: "127.0.0.1:4771",
    reload: () => { env.reloads++; },
  };
  globalThis.sessionStorage = {
    getItem: (k) => (env.storage.has(k) ? env.storage.get(k) : null),
    setItem: (k, v) => env.storage.set(k, String(v)),
    removeItem: (k) => env.storage.delete(k),
  };
  globalThis.setTimeout = (fn, ms = 0) => {
    const id = env.nextId++, t = { id, fn, ms, cleared: false };
    if (ms > 0) env.delayed.push(t); else env.timeouts.push(t);
    return id;
  };
  globalThis.clearTimeout = (id) => {
    for (const t of env.timeouts) if (t.id === id) t.cleared = true;
    for (const t of env.delayed) if (t.id === id) t.cleared = true;
  };
  globalThis.setInterval = (fn, ms) => { const id = env.nextId++; env.intervals.set(id, { fn, ms }); return id; };
  globalThis.clearInterval = (id) => { env.intervals.delete(id); };
  Date.now = () => env.now;
  console.error = (...a) => env.errors.push(a.map(String).join(" "));
  console.warn = (...a) => env.warnings.push(a.map(String).join(" "));
  // FormData over the fake DOM: [name, value] of every named input under the form.
  globalThis.FormData = function (form) {
    return form.descendants().filter((n) => n.nodeType === 1 && n.localName === "input" && n.name)
      .map((n) => [n.name, n.value]);
  };
  env.respond = null;                         // (url, init) -> Promise<Response-like>
  globalThis.fetch = (url, init) => {
    env.fetches.push({ url, init });
    return env.respond ? env.respond(url, init) : new Promise(() => {});
  };
  class MockWS {
    constructor(url) {
      this.url = url; this.closed = false; this.readyState = 0;
      env.sockets.push(this);
    }
    open() { this.readyState = 1; if (this.onopen) this.onopen(); }
    sendText(data) { if (this.onmessage) this.onmessage({ data }); }
    close() { this.closed = true; this.readyState = 3; }
    drop() { this.closed = true; this.readyState = 3; if (this.onclose) this.onclose(); }
  }
  class MockES {
    constructor(url) {
      this.url = url; this.closed = false; this.readyState = 0; this.ls = new Map();
      env.eventSources.push(this);
    }
    addEventListener(type, fn) {
      if (!this.ls.has(type)) this.ls.set(type, []);
      this.ls.get(type).push(fn);
    }
    open() { this.readyState = 1; if (this.onopen) this.onopen(); }
    emit(type, lastEventId, data) {
      for (const fn of this.ls.get(type) || []) fn({ lastEventId, data });
    }
    close() { this.closed = true; this.readyState = 2; }
    failFinal() { this.readyState = 2; if (this.onerror) this.onerror(); }
  }
  globalThis.WebSocket = MockWS;
  globalThis.EventSource = MockES;
  // Runs queued 0ms timeouts (the shim's message queue and syncPush) until none is left.
  env.flush = () => {
    while (env.timeouts.length) {
      const t = env.timeouts.shift();
      if (!t.cleared) t.fn();
    }
  };
  env.tick = async () => { for (let i = 0; i < 5; i++) await new Promise((r) => setImmediate(r)); };
  return env;
}
module.exports = { install };
