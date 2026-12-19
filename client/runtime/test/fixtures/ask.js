"use strict";
// HAND-WRITTEN fixture for DESIGN-SERVER-CALLS.md §3-§4 (not an example island): a guarded
// call with an object argument, a record reply, an error reply, the three string operators
// and a listen that switches on and off. Fields: text: Str, n: Int, err: Str, live: Bool.
// Messages: edit (0, Str, on input), send (1), sent (2, Rec {count}), failed (3, Err),
// toggle (4), event (5, Rec {count}). procs[0] = ask {n: Int 0..=999, s: Str 8} -> {count}.
(function (C) {
  const P = C.prim;
  C.define("ask", {
    fields: ["text", "n", "err", "live"],
    mount: -1,
    update: function (m, tag, p, now) {
      const t0 = m.text;
      const t1 = (typeof p === "string" ? p : "");
      const t2 = P.isInt(t0);
      const t3 = P.toInt(t0);
      const t4 = P.fint(p, "count");
      const t5 = P.eissue(p, "n");
      const t6 = P.show(P.ecode(p));
      const t7 = (t6 + ":");
      const t8 = (t7 + t5);
      const t9 = (!m.live);
      switch (tag) {
        case 0: return [{text: t1, n: m.n, err: m.err, live: m.live}, []];
        case 1: return [m, [(t2 ? ["call", 0, {n: t3, s: t0}, 2, 3] : null)]];
        case 2: return [{text: m.text, n: t4, err: m.err, live: m.live}, []];
        case 3: return [{text: m.text, n: m.n, err: t8, live: m.live}, []];
        case 4: return [{text: m.text, n: m.n, err: m.err, live: t9}, []];
        case 5: return [{text: m.text, n: t4, err: m.err, live: m.live}, [["reload", "out", "/out", -1, 3]]];
        default: return [m, []];
      }
    },
    view: function (m) {
      const t0 = m.text;
      const t1 = P.show(P.utf8len(t0));
      const t2 = P.show(m.n);
      return {t: "div", a: [["a", "class", "ask"]], c: [
        {t: "input", a: [["a", "type", "text"], ["a", "value", t0], ["on", "input", 0, 1]], c: []},
        {t: "span", a: [["a", "class", "bytes"]], c: [t1]},
        {t: "button", a: [["on", "click", 1, 0]], c: ["Send"]},
        {t: "span", a: [["a", "class", "n"]], c: [t2]},
        {t: "span", a: [["a", "class", "err"]], c: [m.err]},
        {t: "div", a: [["a", "id", "out"]], c: [], s: 1}
      ]};
    },
    subs: function (m) { return []; },
    procs: [{n: "ask", u: "/_cascabel/rpc/ask", w: 0, s: "0123456789abcdef",
      dec: function (v) { return (P.vRec(v) && P.vInt(v, "count", 0, 9007199254740991)) ? {count: v.count} : null; }}],
    chans: [{n: "laps", s: "975604f5868c7ef3",
      dec: function (v) { return (P.vRec(v) && P.vInt(v, "count", 0, 9007199254740991)) ? {count: v.count} : null; }}],
    listens: function (m) { const t9 = m.live; return [[0, t9, 5, -1]]; }
  });
})(Cascabel);
