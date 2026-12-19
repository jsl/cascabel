"use strict";
(function (C) {
  const P = C.prim;
  C.define("counter", {
    fields: ["count"],
    mount: -1,
    update: function (m, tag, p, now) {
      const t0 = m.count;
      const t1 = 1;
      const t2 = P.add(t0, t1);
      const t3 = P.sub(t0, t1);
      const t4 = 0;
      switch (tag) {
        case 0: return [{count: t2}, []];
        case 1: return [{count: t3}, []];
        case 2: return [{count: t4}, []];
        default: return [m, []];
      }
    },
    view: function (m) {
      const t0 = m.count;
      const t4 = 0;
      const t5 = P.show(t0);
      const t6 = (t0 === t4);
      return {t: "div", a: [["a", "class", "counter"]], c: [
        {t: "button", a: [["on", "click", 1, 0]], c: ["-"]},
        {t: "span", a: [["a", "class", "count"]], c: [t5]},
        {t: "button", a: [["on", "click", 0, 0]], c: ["+"]},
        {t: "button", a: [["f", "disabled", t6], ["on", "click", 2, 0]], c: ["reset"]}
      ]};
    },
    subs: function (m) { return []; }
  });
})(Cascabel);
