"use strict";
// A small `EventSource` over streaming `fetch`, for Node (which has no EventSource by
// default), so the runtime's push manager can talk to a real server. It follows the parts of
// the HTML SSE rules the runtime relies on: `id`/`event`/`data`/`retry` fields, comments,
// a frame with an empty data buffer is not dispatched, `lastEventId` is the last id seen,
// reconnection with `Last-Event-ID` after a dropped stream (readyState 0), and a non-200 or
// non-event-stream answer is final (readyState 2).
//   globalThis.EventSource = require("./es_shim.js")("http://127.0.0.1:PORT");
module.exports = function (base) {
  return class EventSource {
    constructor(url) {
      this.url = new URL(url, base).href;
      this.readyState = 0;
      this.lastEventId = "";
      this.onopen = this.onerror = null;
      this._l = Object.create(null);
      this._retry = 2000;
      this._connect();
    }
    addEventListener(type, f) { (this._l[type] = this._l[type] || []).push(f); }
    close() { this.readyState = 2; clearTimeout(this._t); if (this._ctl) this._ctl.abort(); }
    _emit(type, e) {
      if (type === "open" && this.onopen) this.onopen(e);
      if (type === "error" && this.onerror) this.onerror(e);
      for (const f of this._l[type] || []) f(e);
    }
    _lost() {
      if (this.readyState === 2) return;
      this.readyState = 0;
      this._emit("error", { type: "error" });
      if (this.readyState !== 2) this._t = setTimeout(() => this._connect(), this._retry);
    }
    async _connect() {
      if (this.readyState === 2) return;
      this._ctl = new AbortController();
      const headers = { Accept: "text/event-stream" };
      if (this.lastEventId) headers["Last-Event-ID"] = this.lastEventId;
      let res;
      try { res = await fetch(this.url, { headers, signal: this._ctl.signal }); } catch (_) { return this._lost(); }
      if (res.status !== 200 || !/^text\/event-stream/i.test(res.headers.get("content-type") || "")) {
        this.readyState = 2;
        return this._emit("error", { type: "error", status: res.status });
      }
      this.readyState = 1;
      this._emit("open", { type: "open" });
      const dec = new TextDecoder();
      let buf = "", data = "", type = "", id = this.lastEventId;
      const line = (l) => {
        if (l === "") {
          this.lastEventId = id;
          if (data !== "") this._emit(type || "message", { type: type || "message", data: data.slice(0, -1), lastEventId: id });
          data = ""; type = "";
          return;
        }
        if (l[0] === ":") return;
        const c = l.indexOf(":");
        const field = c < 0 ? l : l.slice(0, c);
        let value = c < 0 ? "" : l.slice(c + 1);
        if (value[0] === " ") value = value.slice(1);
        if (field === "data") data += value + "\n";
        else if (field === "event") type = value;
        else if (field === "id" && !value.includes("\0")) id = value;
        else if (field === "retry" && /^[0-9]+$/.test(value)) this._retry = Number(value);
      };
      try {
        for await (const chunk of res.body) {
          buf += dec.decode(chunk, { stream: true });
          let i;
          while ((i = buf.search(/\r\n|\r|\n/)) >= 0) {
            const l = buf.slice(0, i);
            buf = buf.slice(i + (buf[i] === "\r" && buf[i + 1] === "\n" ? 2 : 1));
            line(l);
          }
        }
      } catch (_) { /* aborted or reset */ }
      this._lost();
    }
  };
};
