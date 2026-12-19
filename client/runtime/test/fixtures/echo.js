"use strict";
// HAND-WRITTEN fixture (not one of §8's islands): exercises strings (escaping, a
// non-ASCII character), mistyped arguments, When (null / array children), and Each with
// Key::Index over a Strs field, plus push / removeAt / len.
// Fields: text: Str, log: Strs. Messages: edit (0, Str, on input), save (1), drop (2, Int).
(function (C) {
  const P = C.prim;
  C.define("echo", {
    fields: ["text", "log"],
    mount: -1,
    update: function (m, tag, p, now) {
      const t0 = m.text;
      const t1 = m.log;
      const t2 = (typeof p === "string" ? p : "");
      const t3 = (typeof p === "number" ? p : 0);
      const t4 = "";
      const t5 = P.push(t1, t0);
      const t6 = P.removeAt(t1, t3);
      switch (tag) {
        case 0: return [{text: t2, log: m.log}, []];
        case 1: return [{text: t4, log: t5}, []];
        case 2: return [{text: m.text, log: t6}, []];
        default: return [m, []];
      }
    },
    view: function (m) {
      const t0 = m.text;
      const t1 = m.log;
      const t7 = (t0 === "");
      const t8 = (!t7);
      const t9 = P.len(t1);
      const t10 = P.show(t9);
      const t11 = "You typed: ";
      const t12 = (t11 + t0);
      const t13 = " saved";
      const t14 = (t10 + t13);
      return {t: "div", a: [["a", "class", "echo"]], c: [
        {t: "input", a: [["a", "type", "text"], ["a", "value", t0], ["on", "input", 0, 1]], c: []},
        {t: "p", a: [], c: [t12]},
        (t8 ? [{t: "small", a: [], c: ["non-empty"]}] : null),
        {t: "button", a: [["f", "disabled", t7], ["on", "click", 1, 0]], c: ["save"]},
        {t: "span", a: [["a", "class", "count"]], c: [t14]},
        {t: "ul", a: [], c: [t1.map(function (item, index) {
          return {k: index, n: {t: "li", a: [], c: [item]}};
        })]}
      ]};
    },
    subs: function (m) { return []; }
  });
})(Cascabel);
