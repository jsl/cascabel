"use strict";
// HAND-WRITTEN in the shape of DESIGN-SERVER-CALLS.md §4 for the stopwatch of §9.2
// (`client_expr::examples::stopwatch_laps`), standing in for `client_js::compile` until that
// lane lands. Fields: the stopwatch's five, then laps. Messages: mounted (0), tick (1),
// start (2), stop (3), reset (4), lap (5), lap_saved (6, Rec {count}), lap_failed (7, Err),
// lap_event (8, Rec {count}), lap_resync (9). Node numbering is this file's own.
(function (C) {
  const P = C.prim;
  C.define("stopwatch", {
    fields: ["running", "started_at", "banked", "now", "skew", "laps"],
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
      const t14 = P.sub(t3, t1);
      const t15 = P.max(t10, t14);
      const t16 = (t0 ? t15 : t10);
      const t17 = P.add(t2, t16);
      const t40 = P.fint(p, "count");
      switch (tag) {
        case 0: return [{running: m.running, started_at: m.started_at, banked: m.banked, now: m.now, skew: t7, laps: m.laps}, []];
        case 1: return [{running: m.running, started_at: m.started_at, banked: m.banked, now: t6, skew: m.skew, laps: m.laps}, []];
        case 2: return [{running: t8, started_at: t6, banked: m.banked, now: t6, skew: m.skew, laps: m.laps}, []];
        case 3: return [{running: t9, started_at: m.started_at, banked: t13, now: t6, skew: m.skew, laps: m.laps}, [["refresh", "save", "entries", -1, -1]]];
        case 4: return [{running: m.running, started_at: t6, banked: t10, now: t6, skew: m.skew, laps: m.laps}, []];
        case 5: return [m, [(t8 ? ["call", 0, {elapsed_ms: t17}, 6, 7] : null)]];
        case 6: return [{running: m.running, started_at: m.started_at, banked: m.banked, now: m.now, skew: m.skew, laps: t40}, []];
        case 8: return [{running: m.running, started_at: m.started_at, banked: m.banked, now: m.now, skew: m.skew, laps: t40}, [["reload", "lap_list", "/laps", -1, -1]]];
        case 9: return [m, [["reload", "lap_list", "/laps", -1, -1]]];
        default: return [m, []];
      }
    },
    view: function (m) {
      const t0 = m.running;
      const t1 = m.started_at;
      const t2 = m.banked;
      const t3 = m.now;
      const t5 = m.laps;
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
      const t36 = P.show(t5);
      return {t: "div", a: [["a", "class", "stopwatch"]], c: [
        {t: "span", a: [["a", "class", "elapsed"], ["a", "role", "timer"]], c: [t33]},
        {t: "button", a: [["f", "hidden", t0], ["on", "click", 2, 0]], c: ["Start"]},
        {t: "button", a: [["f", "hidden", t34], ["on", "click", 3, 0]], c: ["Stop"]},
        {t: "button", a: [["f", "disabled", t0], ["on", "click", 4, 0]], c: ["Reset"]},
        {t: "form", a: [["a", "id", "save"], ["a", "method", "post"], ["a", "action", "/timer/stop"]], c: [
          {t: "input", a: [["a", "type", "hidden"], ["a", "name", "elapsed_ms"], ["a", "value", t35]], c: []}
        ]},
        {t: "ul", a: [["a", "id", "entries"], ["a", "class", "entries"]], c: [], s: 1},
        {t: "button", a: [["on", "click", 5, 0]], c: ["Lap"]},
        {t: "span", a: [["a", "class", "laps"]], c: [t36]},
        {t: "ol", a: [["a", "id", "lap_list"]], c: [], s: 1}
      ]};
    },
    subs: function (m) {
      const t0 = m.running;
      return [[250, t0, 1]];
    },
    procs: [{n: "save_lap", u: "/_cascabel/rpc/save_lap", w: 1, s: "7144cc62abb20877",
      dec: function (v) { return (P.vRec(v) && P.vInt(v, "count", 0, 9007199254740991)) ? {count: v.count} : null; }}],
    chans: [{n: "laps", s: "975604f5868c7ef3",
      dec: function (v) { return (P.vRec(v) && P.vInt(v, "count", 0, 9007199254740991)) ? {count: v.count} : null; }}],
    listens: function (m) { const t8 = true; return [[0, t8, 8, 9]]; }
  });
})(Cascabel);
