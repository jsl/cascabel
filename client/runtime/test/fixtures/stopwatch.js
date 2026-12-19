"use strict";
// HAND-WRITTEN in the shape of DESIGN.md §6.1 for the stopwatch of §8, standing in for
// `client_js::compile(&examples::stopwatch())` until that crate exists. Node numbering
// is this file's own; client_js may number differently (only behaviour must match).
(function (C) {
  const P = C.prim;
  C.define("stopwatch", {
    fields: ["running", "started_at", "banked", "now", "skew"],
    mount: 0,
    update: function (m, tag, p, now) {
      const t0 = m.running;
      const t1 = m.started_at;
      const t2 = m.banked;
      const t3 = m.now;
      const t4 = m.skew;
      const t5 = now;
      const t6 = P.sub(t5, t4);
      const t7 = P.sub(t5, t3);
      const t8 = true;
      const t9 = false;
      const t10 = 0;
      const t11 = P.sub(t6, t1);
      const t12 = P.max(t10, t11);
      const t13 = P.add(t2, t12);
      switch (tag) {
        case 0: return [{running: m.running, started_at: m.started_at, banked: m.banked, now: m.now, skew: t7}, []];
        case 1: return [{running: m.running, started_at: m.started_at, banked: m.banked, now: t6, skew: m.skew}, []];
        case 2: return [{running: t8, started_at: t6, banked: m.banked, now: t6, skew: m.skew}, []];
        case 3: return [{running: t9, started_at: m.started_at, banked: t13, now: t6, skew: m.skew}, [["refresh", "save", "entries", -1, -1]]];
        case 4: return [{running: m.running, started_at: t6, banked: t10, now: t6, skew: m.skew}, []];
        default: return [m, []];
      }
    },
    view: function (m) {
      const t0 = m.running;
      const t1 = m.started_at;
      const t2 = m.banked;
      const t3 = m.now;
      const t10 = 0;
      const t14 = P.sub(t3, t1);
      const t15 = P.max(t10, t14);
      const t16 = (t0 ? t15 : t10);
      const t17 = P.add(t2, t16);
      const t18 = 1000;
      const t19 = P.div(t17, t18);
      const t20 = 3600;
      const t21 = P.div(t19, t20);
      const t22 = P.pad2(t21);
      const t23 = ":";
      const t24 = 60;
      const t25 = P.div(t19, t24);
      const t26 = P.rem(t25, t24);
      const t27 = P.pad2(t26);
      const t28 = P.rem(t19, t24);
      const t29 = P.pad2(t28);
      const t30 = (t22 + t23);
      const t31 = (t30 + t27);
      const t32 = (t31 + t23);
      const t33 = (t32 + t29);
      const t34 = (!t0);
      const t35 = P.show(t17);
      return {t: "div", a: [["a", "class", "stopwatch"]], c: [
        {t: "span", a: [["a", "class", "elapsed"], ["a", "role", "timer"]], c: [t33]},
        {t: "button", a: [["f", "hidden", t0], ["on", "click", 2, 0]], c: ["Start"]},
        {t: "button", a: [["f", "hidden", t34], ["on", "click", 3, 0]], c: ["Stop"]},
        {t: "button", a: [["f", "disabled", t0], ["on", "click", 4, 0]], c: ["Reset"]},
        {t: "form", a: [["a", "id", "save"], ["a", "method", "post"], ["a", "action", "/timer/stop"]], c: [
          {t: "input", a: [["a", "type", "hidden"], ["a", "name", "elapsed_ms"], ["a", "value", t35]], c: []}
        ]},
        {t: "ul", a: [["a", "id", "entries"], ["a", "class", "entries"]], c: [], s: 1}
      ]};
    },
    subs: function (m) {
      const t0 = m.running;
      return [[250, t0, 1]];
    }
  });
})(Cascabel);
